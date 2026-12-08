//! Terminal client for the Feilian daemon.
//!
//! The UI is deliberately split from the state: [`AppState`] is pure and unit
//! tested, [`run`] wires it to a terminal, a socket, and crossterm events.
//! Anything that can be tested without a terminal is tested that way.

use feilian_client::Client;
use feilian_protocol::{ServerEvent, SessionInfo, StoredMessage, TurnSummary};
use std::io::IsTerminal;

use ratatui::DefaultTerminal;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::text::{Line, Text};
use tokio::sync::mpsc;

mod actions;
mod commands;
mod render;

#[cfg(test)]
mod tests;

use actions::{
    SessionUpdate, spawn_compact, spawn_list_sessions, spawn_new_session, spawn_redirect,
    spawn_set_mode, spawn_steer, spawn_subscriber,
};
use commands::{SlashAction, help_text, parse_slash_command};

/// A line in the transcript.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Entry {
    User(String),
    Assistant(String),
    /// Tool activity, shown inline so the user sees progress during a long turn.
    Status(String),
    Error(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Phase {
    #[default]
    Idle,
    Running,
}

/// Everything the UI needs to draw itself.
/// A tool call waiting for the user's yes/no.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingApproval {
    pub id: u64,
    pub tool: String,
    pub preview: String,
}

#[derive(Debug, Default)]
pub struct AppState {
    pub entries: Vec<Entry>,
    pub input: String,
    pub phase: Phase,
    /// Text of the assistant message currently streaming in.
    pub streaming: String,
    pub should_quit: bool,
    /// Set while a tool call needs the user's answer.
    pub pending_approval: Option<PendingApproval>,
    /// Lines scrolled up from the bottom. `0` keeps the view on the newest text.
    pub scroll: u16,
    /// Session the next turn is sent to.
    pub session_id: String,
    /// Last known session list, used by the switcher.
    pub sessions: Vec<SessionInfo>,
    /// Current session approval mode badge (`auto` by default).
    pub approval_mode: Option<String>,
    /// Most recent turn token usage `(input, output, cache_read)`.
    pub token_summary: Option<(u32, u32, u32)>,
    /// Selected index when the interactive `/sessions` picker overlay is open.
    pub session_picker: Option<usize>,
}

impl AppState {
    pub fn push_user(&mut self, text: impl Into<String>) {
        self.entries.push(Entry::User(text.into()));
    }

    /// Append a streamed delta to the in-flight assistant message.
    pub fn push_delta(&mut self, delta: &str) {
        self.streaming.push_str(delta);
    }

    /// Move the streamed text into the transcript.
    pub fn finish_streaming(&mut self) {
        if !self.streaming.is_empty() {
            let text = std::mem::take(&mut self.streaming);
            self.entries.push(Entry::Assistant(text));
        }
    }

    pub fn push_status(&mut self, text: impl Into<String>) {
        self.entries.push(Entry::Status(text.into()));
    }

    /// Start showing a different session. The transcript is not replayed yet,
    /// so entries are cleared rather than silently mixing two conversations.
    pub fn begin_session(&mut self, session_id: String, note: impl Into<String>) {
        self.entries.clear();
        self.streaming.clear();
        self.session_id = session_id;
        self.push_status(note);
    }

    pub fn request_approval(&mut self, pending: PendingApproval) {
        self.pending_approval = Some(pending);
    }

    /// Take the pending approval, if any; used when answering it.
    pub fn take_approval(&mut self) -> Option<PendingApproval> {
        self.pending_approval.take()
    }

    pub fn push_error(&mut self, text: impl Into<String>) {
        self.finish_streaming();
        self.entries.push(Entry::Error(text.into()));
    }

    /// Take the composed input, if it is worth sending.
    pub fn take_submission(&mut self) -> Option<String> {
        let text = self.input.trim().to_owned();
        if text.is_empty() {
            return None;
        }
        self.input.clear();
        Some(text)
    }

    /// Render the transcript as text. Streaming output is appended last so the
    /// user sees tokens as they arrive.
    pub fn transcript(&self) -> Text<'static> {
        let mut lines: Vec<Line<'static>> = Vec::new();
        for entry in &self.entries {
            match entry {
                Entry::User(text) => {
                    lines.push(Line::from(format!("› {text}")));
                }
                Entry::Assistant(text) => {
                    for line in text.lines() {
                        lines.push(Line::from(line.to_owned()));
                    }
                }
                Entry::Status(text) => lines.push(Line::from(format!("  · {text}"))),
                Entry::Error(text) => lines.push(Line::from(format!("! {text}"))),
            }
            lines.push(Line::from(""));
        }
        for line in self.streaming.lines() {
            lines.push(Line::from(line.to_owned()));
        }
        Text::from(lines)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum TuiError {
    // Keep the cause: the client's message names the socket path and suggests
    // `feilian serve`. Swallowing it produced "daemon connection failed" with no
    // way to find out why.
    #[error("{0}")]
    Client(#[from] feilian_client::ClientError),
    #[error("terminal error")]
    Terminal(#[from] std::io::Error),
    #[error("feilian tui needs an interactive terminal; stdout is not a tty")]
    NotATerminal,
}

pub type Result<T> = std::result::Result<T, TuiError>;

/// Connect, create a session, and run the UI until the user quits.
pub async fn run() -> Result<()> {
    let mut client = Client::connect_default().await?;
    let cwd = std::env::current_dir()?.display().to_string();
    // The TUI can show an approval prompt, so the daemon may ask.
    let session = client
        .create_session("tui session".to_owned(), cwd, true)
        .await?;

    let mut state = AppState {
        session_id: session.id.clone(),
        ..AppState::default()
    };
    // Rebuild what happened before this client connected.
    state.entries = load_entries(&mut client, &session.id).await;
    state.push_status(format!("session {}", session.id));
    if let Some(crash) =
        feilian_config::diagnostics::peek_pending_crash(&feilian_config::feilian_home())
    {
        state.push_status(format!(
            "previous crash ({}) — send a message to review/file a GitHub issue, or run `feilian logs --crash`",
            crash.location
        ));
    }

    let (key_tx, mut key_rx) = mpsc::unbounded_channel::<Event>();
    std::thread::spawn(move || {
        // Blocking reads are fine on a dedicated thread; the async side never
        // touches the terminal directly.
        while let Ok(event) = event::read() {
            if key_tx.send(event).is_err() {
                break;
            }
        }
    });

    let (event_tx, mut event_rx) = mpsc::unbounded_channel::<ServerEvent>();
    let (ext_tx, mut ext_rx) = mpsc::unbounded_channel::<ServerEvent>();
    let (done_tx, mut done_rx) = mpsc::unbounded_channel::<DoneMessage>();
    let (session_tx, mut session_rx) = mpsc::unbounded_channel::<SessionUpdate>();

    let mut watcher_task = Some(spawn_subscriber(session.id.clone(), ext_tx.clone()));

    if !std::io::stdout().is_terminal() {
        if let Some(handle) = watcher_task.take() {
            handle.abort();
        }
        return Err(TuiError::NotATerminal);
    }

    let mut terminal = ratatui::init();
    let mut client_slot = Some(client);

    let outcome = event_loop(
        &mut terminal,
        &mut state,
        &mut key_rx,
        &mut event_rx,
        &mut ext_rx,
        &mut done_rx,
        &mut client_slot,
        &event_tx,
        &ext_tx,
        &done_tx,
        &mut session_rx,
        &session_tx,
        &mut watcher_task,
    )
    .await;

    if let Some(handle) = watcher_task.take() {
        handle.abort();
    }
    ratatui::restore();
    outcome
}

type DoneMessage = std::result::Result<(Client, TurnSummary), feilian_client::ClientError>;

fn strip_system_reminders(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(start) = rest.find("<system-reminder>") {
        out.push_str(&rest[..start]);
        let after_start = &rest[start + "<system-reminder>".len()..];
        if let Some(end) = after_start.find("</system-reminder>") {
            rest = &after_start[end + "</system-reminder>".len()..];
        } else {
            rest = "";
            break;
        }
    }
    out.push_str(rest);
    out.trim().to_owned()
}

/// Turn stored message bodies back into transcript entries.
///
/// The bodies are the JSON form of the provider's message model. Parsing them
/// here (rather than in the protocol crate) keeps display concerns out of the
/// wire contract.
fn entries_from_messages(messages: &[StoredMessage]) -> Vec<Entry> {
    let mut entries = Vec::new();
    for message in messages {
        let value: serde_json::Value = match serde_json::from_str(&message.content) {
            Ok(value) => value,
            Err(_) => continue,
        };
        let text = value
            .get("content")
            .and_then(|content| content.as_str())
            .unwrap_or_default();

        match message.role.as_str() {
            "user" => {
                let visible = strip_system_reminders(text);
                if !visible.is_empty() {
                    entries.push(Entry::User(visible));
                }
            }
            "assistant" if !text.is_empty() => {
                entries.push(Entry::Assistant(text.to_owned()));
            }
            "tool" => {
                let first_line = text.lines().next().unwrap_or_default();
                entries.push(Entry::Status(format!(
                    "tool: {}",
                    truncate_preview(first_line)
                )));
            }
            _ => {}
        }
    }
    entries
}

async fn load_entries(client: &mut Client, session_id: &str) -> Vec<Entry> {
    match client.messages(session_id).await {
        Ok(messages) => entries_from_messages(&messages),
        // A missing history is not worth failing the UI over.
        Err(_) => Vec::new(),
    }
}

#[allow(clippy::too_many_arguments)]
async fn event_loop(
    terminal: &mut DefaultTerminal,
    state: &mut AppState,
    key_rx: &mut mpsc::UnboundedReceiver<Event>,
    event_rx: &mut mpsc::UnboundedReceiver<ServerEvent>,
    ext_rx: &mut mpsc::UnboundedReceiver<ServerEvent>,
    done_rx: &mut mpsc::UnboundedReceiver<DoneMessage>,
    client_slot: &mut Option<Client>,
    event_tx: &mpsc::UnboundedSender<ServerEvent>,
    ext_tx: &mpsc::UnboundedSender<ServerEvent>,
    done_tx: &mpsc::UnboundedSender<DoneMessage>,
    session_rx: &mut mpsc::UnboundedReceiver<SessionUpdate>,
    session_tx: &mpsc::UnboundedSender<SessionUpdate>,
    watcher_task: &mut Option<tokio::task::JoinHandle<()>>,
) -> Result<()> {
    loop {
        terminal.draw(|frame| render::draw(frame, state))?;

        tokio::select! {
            maybe_key = key_rx.recv() => {
                let Some(Event::Key(key)) = maybe_key else { continue };
                if key.kind == KeyEventKind::Press {
                    handle_key_event(state, key, client_slot, event_tx, done_tx, session_tx);
                }
            }
            maybe_event = event_rx.recv() => {
                if let Some(event) = maybe_event {
                    apply_event(state, event);
                }
            }
            maybe_ext = ext_rx.recv() => {
                if let Some(event) = maybe_ext && state.phase == Phase::Idle {
                    apply_event(state, event);
                }
            }
            maybe_update = session_rx.recv() => {
                if let Some(update) = maybe_update {
                    handle_session_update(state, update, watcher_task, ext_tx);
                }
            }
            maybe_done = done_rx.recv() => {
                let Some(result) = maybe_done else { continue };
                while let Ok(event) = event_rx.try_recv() {
                    apply_event(state, event);
                }
                while ext_rx.try_recv().is_ok() {}
                handle_turn_done(state, result, client_slot);
                continue;
            }
            _ = tokio::time::sleep(std::time::Duration::from_millis(120)) => {}
        }

        if state.should_quit {
            return Ok(());
        }
    }
}

fn handle_key_event(
    state: &mut AppState,
    key: KeyEvent,
    client_slot: &mut Option<Client>,
    event_tx: &mpsc::UnboundedSender<ServerEvent>,
    done_tx: &mpsc::UnboundedSender<DoneMessage>,
    session_tx: &mpsc::UnboundedSender<SessionUpdate>,
) {
    if let Some(selected) = state.session_picker {
        handle_picker_key(state, selected, key.code, session_tx);
        return;
    }

    match key.code {
        KeyCode::Esc => state.should_quit = true,
        KeyCode::Char('n') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            spawn_new_session(session_tx, None);
        }
        KeyCode::Char('l') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            spawn_list_sessions(session_tx);
        }
        KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            if state.phase == Phase::Running {
                let session = state.session_id.clone();
                tokio::spawn(async move {
                    if let Ok(mut control) = Client::connect_default().await {
                        let _ = control.interrupt(&session).await;
                    }
                });
                state.push_status("interrupting…");
            } else {
                state.should_quit = true;
            }
        }
        KeyCode::Char('d') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            state.should_quit = true;
        }
        KeyCode::Char('y' | 'Y') if state.pending_approval.is_some() => {
            answer_approval(state, true);
        }
        KeyCode::Char('n' | 'N') if state.pending_approval.is_some() => {
            answer_approval(state, false);
        }
        KeyCode::Enter => submit_input(state, client_slot, event_tx, done_tx, session_tx),
        KeyCode::PageUp => state.scroll = state.scroll.saturating_add(10),
        KeyCode::PageDown => state.scroll = state.scroll.saturating_sub(10),
        KeyCode::Up => state.scroll = state.scroll.saturating_add(1),
        KeyCode::Down => state.scroll = state.scroll.saturating_sub(1),
        KeyCode::Backspace => {
            state.input.pop();
        }
        KeyCode::Char(ch) => state.input.push(ch),
        _ => {}
    }
}

fn handle_picker_key(
    state: &mut AppState,
    selected: usize,
    code: KeyCode,
    session_tx: &mpsc::UnboundedSender<SessionUpdate>,
) {
    match code {
        KeyCode::Esc => state.session_picker = None,
        KeyCode::Up => state.session_picker = Some(selected.saturating_sub(1)),
        KeyCode::Down => {
            let max = state.sessions.len().saturating_sub(1);
            state.session_picker = Some((selected + 1).min(max));
        }
        KeyCode::Enter => {
            let picked = state.sessions.get(selected).cloned();
            state.session_picker = None;
            if let Some(session) = picked {
                let updates = session_tx.clone();
                tokio::spawn(async move {
                    if let Ok(mut control) = Client::connect_default().await {
                        let entries = load_entries(&mut control, &session.id).await;
                        let _ = updates.send(SessionUpdate::History {
                            session_id: session.id,
                            title: session.title,
                            entries,
                        });
                    }
                });
            }
        }
        _ => {}
    }
}

fn answer_approval(state: &mut AppState, approved: bool) {
    if let Some(pending) = state.take_approval() {
        let verb = if approved { "approved" } else { "denied" };
        state.push_status(format!("{verb} {}", pending.tool));
        tokio::spawn(async move {
            if let Ok(mut control) = Client::connect_default().await {
                let _ = control.respond_approval(pending.id, approved).await;
            }
        });
    }
}

fn submit_input(
    state: &mut AppState,
    client_slot: &mut Option<Client>,
    event_tx: &mpsc::UnboundedSender<ServerEvent>,
    done_tx: &mpsc::UnboundedSender<DoneMessage>,
    session_tx: &mpsc::UnboundedSender<SessionUpdate>,
) {
    let Some(prompt) = state.take_submission() else {
        return;
    };
    if let Some(cmd) = parse_slash_command(&prompt) {
        execute_slash_command(state, cmd, session_tx);
        return;
    }

    if state.phase == Phase::Running {
        // Clone first: the helpers take `&mut state`, which cannot coexist with a
        // borrow of its own field.
        let session = state.session_id.clone();
        spawn_steer(&session, prompt, state, session_tx);
        return;
    }

    if let Some(mut client) = client_slot.take() {
        state.push_user(prompt.clone());
        state.phase = Phase::Running;
        let events = event_tx.clone();
        let done = done_tx.clone();
        let session_id = state.session_id.clone();
        tokio::spawn(async move {
            let result = client
                .run_turn(&session_id, &prompt, events)
                .await
                .map(|summary| (client, summary));
            let _ = done.send(result);
        });
    }
}

fn execute_slash_command(
    state: &mut AppState,
    cmd: SlashAction,
    session_tx: &mpsc::UnboundedSender<SessionUpdate>,
) {
    match cmd {
        SlashAction::Help => state.push_status(help_text()),
        SlashAction::Skills => state.push_status(
            "enabled skills are listed in prompts; ask the assistant or use `skills_list`",
        ),
        SlashAction::New { title } => spawn_new_session(session_tx, title),
        SlashAction::Clear => spawn_new_session(session_tx, Some("cleared session".to_owned())),
        SlashAction::Sessions => spawn_list_sessions(session_tx),
        SlashAction::Compact => {
            let session = state.session_id.clone();
            spawn_compact(&session, state, session_tx)
        }
        SlashAction::Mode { mode: None } => {
            let current = state.approval_mode.as_deref().unwrap_or("auto");
            state.push_status(format!("current approval mode: {current}"));
        }
        SlashAction::Mode { mode: Some(mode) } => {
            spawn_set_mode(&state.session_id, mode, session_tx)
        }
        SlashAction::Steer(msg) if msg.is_empty() => state.push_error("usage: /steer <message>"),
        SlashAction::Steer(msg) => {
            let session = state.session_id.clone();
            spawn_steer(&session, msg, state, session_tx)
        }
        SlashAction::Redirect(msg) if msg.is_empty() => {
            state.push_error("usage: /redirect <message>");
        }
        SlashAction::Redirect(msg) => {
            let session = state.session_id.clone();
            spawn_redirect(&session, msg, state, session_tx)
        }
        SlashAction::Unknown(name) => {
            state.push_error(format!("unknown command /{name}; try /help"))
        }
    }
}

fn handle_session_update(
    state: &mut AppState,
    update: SessionUpdate,
    watcher_task: &mut Option<tokio::task::JoinHandle<()>>,
    ext_tx: &mpsc::UnboundedSender<ServerEvent>,
) {
    match update {
        SessionUpdate::Created(session) => {
            state.token_summary = None;
            state.begin_session(session.id.clone(), format!("new session {}", session.id));
            if let Some(prev) = watcher_task.replace(spawn_subscriber(session.id, ext_tx.clone())) {
                prev.abort();
            }
        }
        SessionUpdate::History {
            session_id,
            title,
            entries,
        } => {
            state.token_summary = None;
            state.begin_session(session_id.clone(), format!("switched to {title}"));
            state.entries.extend(entries);
            if let Some(prev) = watcher_task.replace(spawn_subscriber(session_id, ext_tx.clone())) {
                prev.abort();
            }
        }
        SessionUpdate::Listed(sessions) => {
            state.sessions = sessions;
            if state.sessions.is_empty() {
                state.push_status("no sessions found");
            } else {
                let current_idx = state
                    .sessions
                    .iter()
                    .position(|s| s.id == state.session_id)
                    .unwrap_or(0);
                state.session_picker = Some(current_idx);
            }
        }
        SessionUpdate::Compacted {
            before_messages,
            after_messages,
        } => state.push_status(format!(
            "compacted {before_messages} -> {after_messages} messages"
        )),
        SessionUpdate::ModeUpdated(mode) => {
            state.approval_mode = Some(mode.clone());
            state.push_status(format!("approval mode set to {mode}"));
        }
        SessionUpdate::Error(err) => state.push_error(err),
    }
}

fn handle_turn_done(state: &mut AppState, result: DoneMessage, client_slot: &mut Option<Client>) {
    match result {
        Ok((client, summary)) => {
            state.finish_streaming();
            if let (Some(i), Some(o), Some(c)) = (
                summary.input_tokens,
                summary.output_tokens,
                summary.cache_read_tokens,
            ) {
                state.token_summary = Some((i, o, c));
            }
            state.push_status(format!(
                "{} step(s) · {} tool call(s)",
                summary.steps, summary.tools_run
            ));
            *client_slot = Some(client);
        }
        Err(feilian_client::ClientError::Interrupted) => {
            state.finish_streaming();
            state.push_status("cancelled");
        }
        Err(error) => state.push_error(error.to_string()),
    }
    state.phase = Phase::Idle;
}

/// Apply one server event to the transcript.
fn apply_event(state: &mut AppState, event: ServerEvent) {
    match event {
        // Renames, pins and archives are sidebar concerns; the transcript is unchanged.
        ServerEvent::SessionRenamed { .. } | ServerEvent::SessionUpdated { .. } => {}
        ServerEvent::TurnStarted { .. } => state.phase = Phase::Running,
        ServerEvent::TextDelta { text, .. } => state.push_delta(&text),
        ServerEvent::ToolStarted { name, .. } => state.push_status(format!("running {name}…")),
        ServerEvent::ToolFinished { name, is_error, .. } => {
            state.push_status(format!("{} {name}", if is_error { "✗" } else { "✓" }))
        }
        ServerEvent::TurnFailed { message, .. } => {
            state.push_error(message);
            state.phase = Phase::Idle;
        }
        ServerEvent::SuspectedInjection { tool, patterns, .. } => state.push_status(format!(
            "warning: {tool} output matched {patterns} instruction-like pattern(s)"
        )),
        ServerEvent::ApprovalRequested {
            id, tool, preview, ..
        } => {
            state.request_approval(PendingApproval { id, tool, preview });
        }
        ServerEvent::TurnSteered { prompt, .. } => {
            state.push_status(format!("steered: {}", truncate_preview(&prompt)));
        }
        ServerEvent::TurnRedirected { prompt, .. } => {
            state.finish_streaming();
            state.push_status(format!("redirected: {}", truncate_preview(&prompt)));
        }
        ServerEvent::SessionCompacted {
            before_messages,
            after_messages,
            ..
        } => state.push_status(format!(
            "compacted {before_messages} -> {after_messages} messages"
        )),
        ServerEvent::SubagentSpawned {
            agent_type,
            description,
            child_session_id,
            ..
        } => state.push_status(format!(
            "subagent [{agent_type}] {} ({})",
            truncate_preview(&description),
            short_id(&child_session_id)
        )),
        ServerEvent::SubagentFinished {
            child_session_id,
            summary,
            is_error,
            ..
        } => state.push_status(format!(
            "subagent {} {}: {}",
            short_id(&child_session_id),
            if is_error { "failed" } else { "done" },
            truncate_preview(&summary)
        )),
        ServerEvent::TurnCancelled { .. } => {
            state.finish_streaming();
            state.push_status("cancelled");
            state.phase = Phase::Idle;
        }
        ServerEvent::TurnCompleted {
            input_tokens,
            output_tokens,
            cache_read_tokens,
            ..
        } => {
            state.finish_streaming();
            if let (Some(i), Some(o), Some(c)) = (input_tokens, output_tokens, cache_read_tokens) {
                state.token_summary = Some((i, o, c));
            }
            state.phase = Phase::Idle;
        }
        ServerEvent::Unknown => {}
    }
}

pub(crate) fn short_id(session_id: &str) -> &str {
    session_id.get(..8).unwrap_or(session_id)
}

pub(crate) fn truncate_preview(preview: &str) -> String {
    let single_line = preview.replace('\n', " ");
    match single_line.char_indices().nth(80) {
        Some((cut, _)) => format!("{}…", &single_line[..cut]),
        None => single_line,
    }
}
