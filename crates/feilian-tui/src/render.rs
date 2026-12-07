//! Ratatui rendering for transcript, session picker, prompt box, and footer.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout};
use ratatui::text::Line;
use ratatui::widgets::{Block, Borders, Paragraph, Wrap};

use crate::{AppState, Phase, short_id, truncate_preview};

pub(crate) fn draw(frame: &mut Frame, state: &AppState) {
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

    let title = format_header_title(state);
    if let Some(selected) = state.session_picker {
        draw_session_picker(frame, areas[0], &title, state, selected);
    } else {
        draw_transcript(frame, areas[0], &title, state);
    }

    let prompt_title = match state.phase {
        Phase::Idle => "prompt",
        Phase::Running => "prompt (enter: steer | /redirect | ctrl-c: interrupt)",
    };
    let input = Paragraph::new(state.input.as_str())
        .block(Block::default().borders(Borders::ALL).title(prompt_title))
        .wrap(Wrap { trim: false });
    frame.render_widget(input, areas[1]);

    frame.render_widget(Paragraph::new(footer_hint(state)), areas[2]);
}

fn draw_transcript(frame: &mut Frame, area: ratatui::layout::Rect, title: &str, state: &AppState) {
    let text = state.transcript();
    let inner_width = usize::from(area.width.saturating_sub(2)).max(1);
    let inner_height = usize::from(area.height.saturating_sub(2)).max(1);

    let total_lines: usize = text
        .lines
        .iter()
        .map(|line| line.width().max(1).div_ceil(inner_width).max(1))
        .sum();
    let max_offset = total_lines.saturating_sub(inner_height);
    let offset = max_offset.saturating_sub(usize::from(state.scroll));

    let transcript = Paragraph::new(text)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(title.to_owned()),
        )
        .wrap(Wrap { trim: false })
        .scroll((offset.min(u16::MAX as usize) as u16, 0));
    frame.render_widget(transcript, area);
}

fn draw_session_picker(
    frame: &mut Frame,
    area: ratatui::layout::Rect,
    title: &str,
    state: &AppState,
    selected: usize,
) {
    let mut lines = Vec::new();
    if state.sessions.is_empty() {
        lines.push(Line::from("  No sessions available."));
    } else {
        for (idx, session) in state.sessions.iter().enumerate() {
            let marker = if idx == selected { "▶" } else { " " };
            let active = if session.id == state.session_id {
                " *"
            } else {
                ""
            };
            lines.push(Line::from(format!(
                "{marker} [{}] {}{active}",
                short_id(&session.id),
                truncate_preview(&session.title),
            )));
        }
    }
    let picker = Paragraph::new(lines)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(format!("{title} · sessions")),
        )
        .wrap(Wrap { trim: false });
    frame.render_widget(picker, area);
}

fn format_header_title(state: &AppState) -> String {
    let mode = state.approval_mode.as_deref().unwrap_or("auto");
    let mut title = format!("feilian [{}] [mode:{mode}]", short_id(&state.session_id));
    if let Some((input, output, cache_read)) = state.token_summary {
        title.push_str(&format!(" [tok:{input}/{output} cache:{cache_read}]"));
    }
    title
}

fn footer_hint(state: &AppState) -> String {
    if let Some(pending) = &state.pending_approval {
        return format!(
            "approve {}?  y / n    ({})",
            pending.tool,
            truncate_preview(&pending.preview)
        );
    }
    if state.session_picker.is_some() {
        return "up/down: select   enter: switch   esc: close picker".to_owned();
    }
    match state.phase {
        Phase::Idle => {
            "enter: send   /help   ctrl-n: new   ctrl-l: sessions   pgup/pgdn: scroll   esc: quit"
                .to_owned()
        }
        Phase::Running => {
            "working…   enter: steer   /redirect <msg>   ctrl-c: interrupt".to_owned()
        }
    }
}
