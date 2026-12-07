//! Asynchronous RPC actions dispatched off the UI thread.

use feilian_client::Client;
use feilian_protocol::{ServerEvent, SessionInfo};
use tokio::sync::mpsc;

use crate::{AppState, Entry};

#[derive(Debug)]
pub(crate) enum SessionUpdate {
    Created(SessionInfo),
    Listed(Vec<SessionInfo>),
    History {
        session_id: String,
        title: String,
        entries: Vec<Entry>,
    },
    Compacted {
        before_messages: usize,
        after_messages: usize,
    },
    ModeUpdated(String),
    Error(String),
}

pub(crate) fn spawn_subscriber(
    session_id: String,
    tx: mpsc::UnboundedSender<ServerEvent>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        if let Ok(mut watcher) = Client::connect_default().await {
            let _ = watcher.subscribe(&session_id, Some(i64::MAX), tx).await;
        }
    })
}

pub(crate) fn spawn_steer(
    session_id: &str,
    msg: String,
    state: &mut AppState,
    session_tx: &mpsc::UnboundedSender<SessionUpdate>,
) {
    state.push_user(format!("[steer] {msg}"));
    spawn_turn_signal(session_id, msg, true, session_tx);
}

pub(crate) fn spawn_redirect(
    session_id: &str,
    msg: String,
    state: &mut AppState,
    session_tx: &mpsc::UnboundedSender<SessionUpdate>,
) {
    state.push_user(format!("[redirect] {msg}"));
    spawn_turn_signal(session_id, msg, false, session_tx);
}

fn spawn_turn_signal(
    session_id: &str,
    msg: String,
    is_steer: bool,
    session_tx: &mpsc::UnboundedSender<SessionUpdate>,
) {
    let sid = session_id.to_owned();
    let updates = session_tx.clone();
    tokio::spawn(async move {
        match Client::connect_default().await {
            Ok(mut control) => {
                let res = if is_steer {
                    control.steer(&sid, &msg).await
                } else {
                    control.redirect(&sid, &msg).await
                };
                if let Err(err) = res {
                    let _ = updates.send(SessionUpdate::Error(err.to_string()));
                }
            }
            Err(err) => {
                let _ = updates.send(SessionUpdate::Error(err.to_string()));
            }
        }
    });
}

pub(crate) fn spawn_compact(
    session_id: &str,
    state: &mut AppState,
    session_tx: &mpsc::UnboundedSender<SessionUpdate>,
) {
    let sid = session_id.to_owned();
    let updates = session_tx.clone();
    state.push_status("compacting conversation…");
    tokio::spawn(async move {
        match Client::connect_default().await {
            Ok(mut control) => match control.compact(&sid).await {
                Ok((before_messages, after_messages)) => {
                    let _ = updates.send(SessionUpdate::Compacted {
                        before_messages,
                        after_messages,
                    });
                }
                Err(err) => {
                    let _ = updates.send(SessionUpdate::Error(err.to_string()));
                }
            },
            Err(err) => {
                let _ = updates.send(SessionUpdate::Error(err.to_string()));
            }
        }
    });
}

pub(crate) fn spawn_set_mode(
    session_id: &str,
    mode: String,
    session_tx: &mpsc::UnboundedSender<SessionUpdate>,
) {
    let sid = session_id.to_owned();
    let updates = session_tx.clone();
    tokio::spawn(async move {
        match Client::connect_default().await {
            Ok(mut control) => match control.set_mode(&sid, &mode).await {
                Ok(updated) => {
                    let _ = updates.send(SessionUpdate::ModeUpdated(updated));
                }
                Err(err) => {
                    let _ = updates.send(SessionUpdate::Error(err.to_string()));
                }
            },
            Err(err) => {
                let _ = updates.send(SessionUpdate::Error(err.to_string()));
            }
        }
    });
}

pub(crate) fn spawn_new_session(
    session_tx: &mpsc::UnboundedSender<SessionUpdate>,
    title: Option<String>,
) {
    let updates = session_tx.clone();
    let cwd = std::env::current_dir()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    let title = title.unwrap_or_else(|| "tui session".to_owned());
    tokio::spawn(async move {
        if let Ok(mut control) = Client::connect_default().await
            && let Ok(session) = control.create_session(title, cwd, true).await
        {
            let _ = updates.send(SessionUpdate::Created(session));
        }
    });
}

pub(crate) fn spawn_list_sessions(session_tx: &mpsc::UnboundedSender<SessionUpdate>) {
    let updates = session_tx.clone();
    tokio::spawn(async move {
        if let Ok(mut control) = Client::connect_default().await {
            match control.list_sessions().await {
                Ok(sessions) => {
                    let _ = updates.send(SessionUpdate::Listed(sessions));
                }
                Err(err) => {
                    let _ = updates.send(SessionUpdate::Error(err.to_string()));
                }
            }
        }
    });
}
