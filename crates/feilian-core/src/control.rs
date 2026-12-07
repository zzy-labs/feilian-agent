//! Live turn control for the interruption triad (`interrupt`, `steer`, `redirect`).
//!
//! - `interrupt`: aborts both model streaming and running tools cleanly.
//! - `steer`: queues user guidance to inject right after the current tool batch.
//! - `redirect`: aborts only the active model call so the turn resumes immediately
//!   with the user's new direction.

use std::collections::VecDeque;
use std::sync::Mutex;

use tokio::sync::Notify;

#[derive(Debug, Default)]
struct ControlState {
    interrupted: bool,
    steer_queue: VecDeque<String>,
    redirect_queue: VecDeque<String>,
}

/// Shared synchronization handle attached to one in-flight turn.
#[derive(Debug, Default)]
pub struct TurnControl {
    state: Mutex<ControlState>,
    interrupt_notify: Notify,
    redirect_notify: Notify,
}

impl TurnControl {
    pub fn new() -> Self {
        Self::default()
    }

    /// Abort the active turn immediately.
    pub fn interrupt(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.interrupted = true;
        }
        self.interrupt_notify.notify_waiters();
        self.redirect_notify.notify_waiters();
    }

    pub fn is_interrupted(&self) -> bool {
        self.state
            .lock()
            .map(|state| state.interrupted)
            .unwrap_or(false)
    }

    /// Queue follow-up guidance to inject cleanly at the next turn boundary.
    pub fn steer(&self, prompt: impl Into<String>) {
        if let Ok(mut state) = self.state.lock() {
            state.steer_queue.push_back(prompt.into());
        }
    }

    /// Queue an immediate course correction and wake any in-flight model call.
    pub fn redirect(&self, prompt: impl Into<String>) {
        if let Ok(mut state) = self.state.lock() {
            state.redirect_queue.push_back(prompt.into());
        }
        self.redirect_notify.notify_waiters();
    }

    pub(crate) fn drain_steers(&self) -> Vec<String> {
        self.state
            .lock()
            .map(|mut state| state.steer_queue.drain(..).collect())
            .unwrap_or_default()
    }

    pub(crate) fn pop_redirect(&self) -> Option<String> {
        self.state
            .lock()
            .ok()
            .and_then(|mut state| state.redirect_queue.pop_front())
    }

    pub(crate) fn has_redirect(&self) -> bool {
        self.state
            .lock()
            .map(|state| !state.redirect_queue.is_empty())
            .unwrap_or(false)
    }

    /// Resolves once `interrupt()` has been called.
    pub async fn interrupted(&self) {
        loop {
            let notified = self.interrupt_notify.notified();
            if self.is_interrupted() {
                return;
            }
            notified.await;
        }
    }

    /// Resolves once a redirect prompt is queued (or `interrupt()` fires).
    pub(crate) async fn redirected(&self) {
        loop {
            let notified = self.redirect_notify.notified();
            if self.has_redirect() || self.is_interrupted() {
                return;
            }
            notified.await;
        }
    }
}
