//! Terminal client for the Feilian daemon.
//!
//! The UI is deliberately split from the state: [`AppState`] is pure and unit
//! tested, [`run`] wires it to a terminal, a socket, and crossterm events.
//! Anything that can be tested without a terminal is tested that way.

use feilian_client::Client;
use feilian_protocol::{ServerEvent, SessionInfo, StoredMessage, TurnSummary};
use std::io::IsTerminal;

use ratatui::crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use ratatui::layout::{Constraint, Layout};
use ratatui::text::{Line, Text};
use ratatui::widgets::{Block, Borders, Paragraph, Wrap};
use ratatui::{DefaultTerminal, Frame};
use tokio::sync::mpsc;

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
    let (done_tx, mut done_rx) = mpsc::unbounded_channel::<DoneMessage>();

    let (session_tx, mut session_rx) = mpsc::unbounded_channel::<SessionUpdate>();

    // `ratatui::init` panics with "Device not configured" when stdout is not a
    // tty. A panic tells the user nothing; refuse with a sentence instead.
    if !std::io::stdout().is_terminal() {
        return Err(TuiError::NotATerminal);
    }

    let mut terminal = ratatui::init();
    let mut client_slot = Some(client);

    let outcome = event_loop(
        &mut terminal,
        &mut state,
        &mut key_rx,
        &mut event_rx,
        &mut done_rx,
        &mut client_slot,
        &event_tx,
        &done_tx,
        &mut session_rx,
        &session_tx,
    )
    .await;

    ratatui::restore();
    outcome
}

type DoneMessage = std::result::Result<(Client, TurnSummary), feilian_client::ClientError>;

/// Results of session management work that runs off the UI thread.
#[derive(Debug)]
enum SessionUpdate {
    Created(SessionInfo),
    Listed(Vec<SessionInfo>),
    /// Rebuilt transcript for a session the user just switched to.
    History(Vec<Entry>),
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
            "user" => entries.push(Entry::User(text.to_owned())),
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
    done_rx: &mut mpsc::UnboundedReceiver<DoneMessage>,
    client_slot: &mut Option<Client>,
    event_tx: &mpsc::UnboundedSender<ServerEvent>,
    done_tx: &mpsc::UnboundedSender<DoneMessage>,
    session_rx: &mut mpsc::UnboundedReceiver<SessionUpdate>,
    session_tx: &mpsc::UnboundedSender<SessionUpdate>,
) -> Result<()> {
    loop {
        terminal.draw(|frame| draw(frame, state))?;

        tokio::select! {
            maybe_key = key_rx.recv() => {
                let Some(Event::Key(key)) = maybe_key else { continue };
                if key.kind != KeyEventKind::Press {
                    continue;
                }
                match key.code {
                    KeyCode::Esc => state.should_quit = true,
                    KeyCode::Char('n') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                        let updates = session_tx.clone();
                        let cwd = std::env::current_dir()
                            .map(|p| p.display().to_string())
                            .unwrap_or_default();
                        tokio::spawn(async move {
                            if let Ok(mut control) = Client::connect_default().await
                                && let Ok(session) =
                                    control.create_session("tui session".to_owned(), cwd, true).await
                            {
                                let _ = updates.send(SessionUpdate::Created(session));
                            }
                        });
                    }
                    KeyCode::Char('l') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                        let updates = session_tx.clone();
                        tokio::spawn(async move {
                            if let Ok(mut control) = Client::connect_default().await
                                && let Ok(sessions) = control.list_sessions().await
                            {
                                let _ = updates.send(SessionUpdate::Listed(sessions));
                            }
                        });
                    }
                    KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                        if state.phase == Phase::Running {
                            // Interrupt travels on its own connection: this one
                            // is busy reading the turn's events.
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
                    KeyCode::Char('y') | KeyCode::Char('Y') if state.pending_approval.is_some() => {
                        if let Some(pending) = state.take_approval() {
                            state.push_status(format!("approved {}", pending.tool));
                            tokio::spawn(async move {
                                if let Ok(mut control) = Client::connect_default().await {
                                    let _ = control.respond_approval(pending.id, true).await;
                                }
                            });
                        }
                    }
                    KeyCode::Char('n') | KeyCode::Char('N') if state.pending_approval.is_some() => {
                        if let Some(pending) = state.take_approval() {
                            state.push_status(format!("denied {}", pending.tool));
                            tokio::spawn(async move {
                                if let Ok(mut control) = Client::connect_default().await {
                                    let _ = control.respond_approval(pending.id, false).await;
                                }
                            });
                        }
                    }
                    KeyCode::Enter => {
                        if state.phase == Phase::Idle
                            && let Some(prompt) = state.take_submission()
                            && let Some(mut client) = client_slot.take()
                        {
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

            maybe_event = event_rx.recv() => {
                let Some(event) = maybe_event else { continue };
                apply_event(state, event);
            }

            maybe_update = session_rx.recv() => {
                let Some(update) = maybe_update else { continue };
                match update {
                    SessionUpdate::Created(session) => {
                        state.begin_session(session.id.clone(), format!("new session {}", session.id));
                    }
                    SessionUpdate::History(entries) => {
                        // Keep the one-line "switched to …" note above the replay.
                        let note = match state.entries.first() {
                            Some(Entry::Status(text)) => Some(text.clone()),
                            _ => None,
                        };
                        state.entries = entries;
                        if let Some(text) = note {
                            state.entries.insert(0, Entry::Status(text));
                        }
                    }
                    SessionUpdate::Listed(sessions) => {
                        let next = sessions
                            .iter()
                            .find(|session| session.id != state.session_id)
                            .map(|session| (session.id.clone(), session.title.clone()));
                        state.sessions = sessions;
                        match next {
                            Some((id, title)) => {
                                state.begin_session(id.clone(), format!("switched to {title}"));
                                let updates = session_tx.clone();
                                tokio::spawn(async move {
                                    if let Ok(mut control) = Client::connect_default().await
                                        && let Ok(messages) = control.messages(&id).await
                                    {
                                        let _ = updates.send(SessionUpdate::History(
                                            entries_from_messages(&messages),
                                        ));
                                    }
                                });
                            }
                            None => state.push_status("no other session to switch to"),
                        }
                    }
                }
            }

            maybe_done = done_rx.recv() => {
                let Some(result) = maybe_done else { continue };

                // The turn task sends every event before the completion message,
                // but they travel on two channels with no ordering between them.
                // Without this drain, a late batch of deltas lands after the step
                // line and the reply is rendered in two pieces.
                while let Ok(event) = event_rx.try_recv() {
                    apply_event(state, event);
                }

                match result {
                    Ok((client, summary)) => {
                        state.finish_streaming();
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
                continue;
            }

            _ = tokio::time::sleep(std::time::Duration::from_millis(120)) => {}
        }

        if state.should_quit {
            return Ok(());
        }
    }
}

/// Apply one server event to the transcript.
fn apply_event(state: &mut AppState, event: ServerEvent) {
    match event {
        ServerEvent::TextDelta { text } => state.push_delta(&text),
        ServerEvent::ToolStarted { name } => state.push_status(format!("running {name}")),
        ServerEvent::ToolFinished { name, is_error } => state.push_status(format!(
            "{name} {}",
            if is_error { "failed" } else { "finished" }
        )),
        ServerEvent::TurnFailed { message } => {
            state.push_error(message);
            state.phase = Phase::Idle;
        }
        ServerEvent::SuspectedInjection { tool, patterns } => state.push_status(format!(
            "warning: {tool} output matched {patterns} instruction-like pattern(s)"
        )),
        ServerEvent::ApprovalRequested { id, tool, preview } => {
            state.request_approval(PendingApproval { id, tool, preview });
        }
        ServerEvent::TurnCancelled => {
            state.finish_streaming();
            state.push_status("cancelled");
        }
        ServerEvent::TurnStarted { .. }
        | ServerEvent::TurnCompleted { .. }
        | ServerEvent::Unknown => {}
    }
}

fn short_id(session_id: &str) -> &str {
    session_id.get(..8).unwrap_or(session_id)
}

fn truncate_preview(preview: &str) -> String {
    let single_line = preview.replace('\n', " ");
    match single_line.char_indices().nth(80) {
        Some((cut, _)) => format!("{}…", &single_line[..cut]),
        None => single_line,
    }
}

fn draw(frame: &mut Frame, state: &AppState) {
    // The prompt box grows with its content. A fixed three-line box hid everything
    // past the third line, wrapped or not.
    let input_width = usize::from(frame.area().width.saturating_sub(2)).max(1);
    let input_lines: usize = state
        .input
        .lines()
        .map(|line| (line.chars().count() / input_width) + 1)
        .sum::<usize>()
        .max(1);
    let input_height = u16::try_from(input_lines.min(10) + 2).unwrap_or(12);

    let areas = Layout::vertical([
        Constraint::Min(3),
        Constraint::Length(input_height),
        Constraint::Length(1),
    ])
    .split(frame.area());

    let text = state.transcript();
    let inner_width = usize::from(areas[0].width.saturating_sub(2)).max(1);
    let inner_height = usize::from(areas[0].height.saturating_sub(2)).max(1);

    // Count wrapped lines so the view can stick to the bottom. Without this the
    // newest output is rendered off-screen and the user cannot see what the agent
    // said.
    let total_lines: usize = text
        .lines
        .iter()
        .map(|line| {
            let width = line.width().max(1);
            (width.div_ceil(inner_width)).max(1)
        })
        .sum();
    let max_offset = total_lines.saturating_sub(inner_height);
    let offset = max_offset.saturating_sub(usize::from(state.scroll));

    let transcript = Paragraph::new(text)
        .block(Block::default().borders(Borders::ALL).title("feilian"))
        .wrap(Wrap { trim: false })
        .scroll((offset.min(u16::MAX as usize) as u16, 0));
    frame.render_widget(transcript, areas[0]);

    let input = Paragraph::new(state.input.as_str())
        .block(Block::default().borders(Borders::ALL).title("prompt"))
        // A long prompt used to run past the edge with no way to read it back.
        .wrap(Wrap { trim: false });
    frame.render_widget(input, areas[1]);

    let hint = if let Some(pending) = &state.pending_approval {
        format!(
            "approve {}?  y / n    ({})",
            pending.tool,
            truncate_preview(&pending.preview)
        )
    } else {
        match state.phase {
            Phase::Idle => format!(
                "enter: send   ctrl-n: new   ctrl-l: switch   pgup/pgdn: scroll   esc: quit   [{}]",
                short_id(&state.session_id)
            ),
            Phase::Running => "working…   ctrl-c: interrupt   esc: quit".to_owned(),
        }
    };
    frame.render_widget(Paragraph::new(hint), areas[2]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_messages_rebuild_a_transcript() {
        let messages = vec![
            StoredMessage {
                seq: 1,
                role: "user".to_owned(),
                content: r#"{"role":"user","content":"hello"}"#.to_owned(),
            },
            StoredMessage {
                seq: 2,
                role: "assistant".to_owned(),
                content: r#"{"role":"assistant","content":"hi there"}"#.to_owned(),
            },
            StoredMessage {
                seq: 3,
                role: "tool".to_owned(),
                content: r#"{"role":"tool","tool_call_id":"x","content":"exit_code: 0"}"#
                    .to_owned(),
            },
        ];

        let entries = entries_from_messages(&messages);
        assert_eq!(entries[0], Entry::User("hello".to_owned()));
        assert_eq!(entries[1], Entry::Assistant("hi there".to_owned()));
        assert!(matches!(entries[2], Entry::Status(ref text) if text.contains("exit_code")));
    }

    #[test]
    fn assistant_messages_without_text_are_skipped() {
        let messages = vec![StoredMessage {
            seq: 1,
            role: "assistant".to_owned(),
            content: r#"{"role":"assistant","tool_calls":[{"id":"a","name":"exec_command","arguments":"{}"}]}"#
                .to_owned(),
        }];
        assert!(entries_from_messages(&messages).is_empty());
    }

    #[test]
    fn streaming_text_moves_into_the_transcript_when_finished() {
        let mut state = AppState::default();
        state.push_user("hi");
        state.push_delta("wor");
        state.push_delta("ld");
        assert_eq!(state.streaming, "world");

        state.finish_streaming();
        assert!(state.streaming.is_empty());
        assert_eq!(state.entries[1], Entry::Assistant("world".to_owned()));
    }

    #[test]
    fn blank_submission_is_ignored() {
        let mut state = AppState {
            input: "   ".to_owned(),
            ..AppState::default()
        };
        assert_eq!(state.take_submission(), None);
        assert_eq!(state.entries.len(), 0);
    }

    #[test]
    fn submission_is_trimmed_and_clears_the_input() {
        let mut state = AppState {
            input: "  run ls  ".to_owned(),
            ..AppState::default()
        };
        assert_eq!(state.take_submission(), Some("run ls".to_owned()));
        assert!(state.input.is_empty());
    }

    #[test]
    fn errors_finish_any_partially_streamed_text() {
        let mut state = AppState::default();
        state.push_delta("partial");
        state.push_error("boom");

        assert!(state.streaming.is_empty());
        assert_eq!(state.entries[0], Entry::Assistant("partial".to_owned()));
        assert_eq!(state.entries[1], Entry::Error("boom".to_owned()));
    }
}
