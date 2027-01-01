//! Feishu Card JSON 2.0 & CardKit v1 builders.

use serde_json::{Value, json};

use crate::adapter::ToolTimelineStatus;
use crate::chunking::fenced_block;
use crate::feishu::card_budget::{prepare_card_markdown, sanitize_card_schema2};

pub const EL_STATUS_PLACEHOLDER: &str = "status_placeholder";
pub const EL_THINKING_PANEL: &str = "thinking_panel";
pub const EL_TOOLS_MD: &str = "tools_md";
pub const EL_MD_BODY: &str = "md_body";
pub const EL_ACTION_BAR: &str = "action_bar";

/// Initial CardKit v1 streaming card with live status line, body element, and Stop button.
pub fn build_streaming_card(
    session_id: &str,
    chat_id: &str,
    thread_id: &str,
    lang: &str,
    show_thinking: bool,
) -> Value {
    let status = match (lang, show_thinking) {
        ("zh", true) => "🤔 正在思考...",
        ("zh", false) => "⏳ 处理中...",
        (_, true) => "🤔 Thinking...",
        (_, false) => "⏳ Working...",
    };
    let summary = if lang == "zh" {
        "⏳ 正在生成..."
    } else {
        "⏳ Generating..."
    };
    sanitize_card_schema2(json!({
        "schema": "2.0",
        "config": {
            "width_mode": "fill",
            "update_multi": true,
            "streaming_mode": true,
            "streaming_config": {
                "print_frequency_ms": { "default": 50 },
                "print_step": { "default": 2 },
                "print_strategy": "fast"
            },
            "summary": { "content": summary }
        },
        "body": {
            "elements": [
                {
                    "tag": "markdown",
                    "element_id": EL_STATUS_PLACEHOLDER,
                    "content": format!("<font color='grey'>{status}</font>")
                },
                {
                    "tag": "markdown",
                    "element_id": EL_MD_BODY,
                    "content": " "
                },
                stop_action_bar(session_id, chat_id, thread_id, lang)
            ]
        }
    }))
}

/// On-demand collapsible panel inserted only when tool calls actually fire.
pub fn build_tool_panel(tools_markdown: &str, expanded: bool, lang: &str) -> Value {
    let title = if lang == "zh" {
        "🛠️ 工具执行轨迹"
    } else {
        "🛠️ Tool timeline"
    };
    json!({
        "tag": "collapsible_panel",
        "element_id": EL_THINKING_PANEL,
        "expanded": expanded,
        "header": {
            "title": { "tag": "plain_text", "content": title },
            "vertical_align": "center",
            "icon": {
                "tag": "standard_icon",
                "token": "down-small-ccm_outlined",
                "size": "16px 16px"
            },
            "icon_position": "right",
            "icon_expanded_angle": -180
        },
        "border": { "color": "grey", "corner_radius": "5px" },
        "padding": "8px",
        "elements": [
            {
                "tag": "markdown",
                "element_id": EL_TOOLS_MD,
                "content": if tools_markdown.trim().is_empty() { " " } else { tools_markdown }
            }
        ]
    })
}

pub fn format_tool_timeline(entries: &[(String, ToolTimelineStatus)]) -> String {
    entries
        .iter()
        .map(|(name, status)| {
            let icon = match status {
                ToolTimelineStatus::Running => ":OnIt:",
                ToolTimelineStatus::Done => ":DONE:",
                ToolTimelineStatus::Failed => ":CrossMark:",
            };
            format!("- {icon} `{name}`")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Serialized settings payload for `PATCH /open-apis/cardkit/v1/cards/:id/settings`.
pub fn build_close_streaming_settings(summary_source: &str, lang: &str) -> String {
    let fallback = if lang == "zh" {
        "回复完成"
    } else {
        "Response ready"
    };
    let summary = clean_summary_text(summary_source, fallback);
    json!({
        "config": {
            "width_mode": "fill",
            "streaming_mode": false,
            "summary": { "content": summary }
        }
    })
    .to_string()
}

pub fn build_static_card(
    body_markdown: &str,
    title: Option<&str>,
    template: &str,
    footer: Option<&str>,
    stop_target: Option<(&str, &str, &str, &str)>,
) -> Value {
    let mut elements = vec![json!({
        "tag": "markdown",
        "element_id": EL_MD_BODY,
        "content": prepare_card_markdown(body_markdown)
    })];
    if let Some(note) = footer
        && !note.trim().is_empty()
    {
        elements.push(json!({
            "tag": "markdown",
            "element_id": "footer_note",
            "content": format!("<font color='grey'>{note}</font>")
        }));
    }
    if let Some((session_id, chat_id, thread_id, lang)) = stop_target {
        elements.push(stop_action_bar(session_id, chat_id, thread_id, lang));
    }

    let mut card = json!({
        "schema": "2.0",
        "config": {
            "width_mode": "fill",
            "update_multi": true,
            "summary": { "content": clean_summary_text(body_markdown, "Feilian") }
        },
        "body": { "elements": elements }
    });
    if let Some(title) = title {
        card["header"] = json!({
            "title": { "tag": "plain_text", "content": truncate_chars(title, 96) },
            "template": template
        });
    }
    sanitize_card_schema2(card)
}

pub struct ApprovalCardParams<'a> {
    pub request_id: u64,
    pub session_id: &'a str,
    pub chat_id: &'a str,
    pub thread_id: &'a str,
    pub tool: &'a str,
    pub preview: &'a str,
    pub timeout_secs: u64,
    pub lang: &'a str,
}

pub fn build_approval_card(params: ApprovalCardParams<'_>) -> Value {
    let ApprovalCardParams {
        request_id,
        session_id,
        chat_id,
        thread_id,
        tool,
        preview,
        timeout_secs,
        lang,
    } = params;
    let (title, allow_label, deny_label, deadline_line) = if lang == "zh" {
        (
            "🔐 需要人工审批确认",
            "✅ 允许执行",
            "❌ 拒绝",
            format!("⌛ 超过 {timeout_secs} 秒未响应将自动拒绝。"),
        )
    } else {
        (
            "🔐 Approval Required",
            "✅ Allow",
            "❌ Deny",
            format!("⌛ Auto-denies if unanswered within {timeout_secs}s."),
        )
    };
    let preview_block = fenced_block(preview, "bash");
    let md = format!(
        ":OnIt: **Tool:** `{tool}`\n\n{preview_block}\n\n:OneSecond: <font color='grey'>{deadline_line}</font>"
    );

    sanitize_card_schema2(json!({
        "schema": "2.0",
        "config": {
            "width_mode": "fill",
            "update_multi": true,
            "summary": { "content": format!("{title}: {tool}") }
        },
        "header": {
            "title": { "tag": "plain_text", "content": title },
            "icon": { "tag": "standard_icon", "token": "approval_colorful" },
            "template": "orange"
        },
        "body": {
            "elements": [
                {
                    "tag": "markdown",
                    "element_id": "apr_body",
                    "content": md
                },
                {
                    "tag": "column_set",
                    "element_id": "apr_actions",
                    "flex_mode": "none",
                    "horizontal_spacing": "small",
                    "columns": [
                        approval_button_column(
                            "apr_btn_allow",
                            allow_label,
                            "primary_filled",
                            request_id,
                            true,
                            session_id,
                            chat_id,
                            thread_id,
                        ),
                        approval_button_column(
                            "apr_btn_deny",
                            deny_label,
                            "danger",
                            request_id,
                            false,
                            session_id,
                            chat_id,
                            thread_id,
                        ),
                    ]
                }
            ]
        }
    }))
}

#[allow(clippy::too_many_arguments)]
fn approval_button_column(
    element_id: &str,
    label: &str,
    button_type: &str,
    request_id: u64,
    approved: bool,
    session_id: &str,
    chat_id: &str,
    thread_id: &str,
) -> Value {
    json!({
        "tag": "column",
        "width": "auto",
        "elements": [{
            "tag": "button",
            "element_id": element_id,
            "text": { "tag": "plain_text", "content": label },
            "type": button_type,
            "behaviors": [{
                "type": "callback",
                "value": {
                    "feilian_action": "approval",
                    "request_id": request_id,
                    "approved": approved,
                    "session_id": session_id,
                    "chat_id": chat_id,
                    "thread_id": thread_id
                }
            }]
        }]
    })
}

pub fn build_settled_approval_card(
    tool: &str,
    preview: &str,
    status_label: &str,
    template: &str,
) -> Value {
    let preview_block = fenced_block(preview, "bash");
    let (icon_token, icon_color, badge) = match template {
        "green" => ("done_outlined", "green", ":CheckMark:"),
        "red" => ("close_outlined", "red", ":CrossMark:"),
        _ => ("warning_outlined", "grey", ":OneSecond:"),
    };
    let md = format!("**Tool:** `{tool}`\n\n{preview_block}\n\n{badge} **{status_label}**");
    sanitize_card_schema2(json!({
        "schema": "2.0",
        "config": {
            "width_mode": "fill",
            "update_multi": true,
            "summary": { "content": format!("{tool}: {status_label}") }
        },
        "header": {
            "title": { "tag": "plain_text", "content": status_label },
            "icon": { "tag": "standard_icon", "token": icon_token, "color": icon_color },
            "template": template
        },
        "body": {
            "elements": [
                {
                    "tag": "markdown",
                    "element_id": "apr_body",
                    "content": md
                }
            ]
        }
    }))
}

pub fn build_sessions_card(
    chat_id: &str,
    thread_id: &str,
    active_session_id: Option<&str>,
    sessions: &[feilian_protocol::SessionInfo],
    lang: &str,
) -> Value {
    let title = if lang == "zh" {
        "💬 最近会话"
    } else {
        "💬 Recent Sessions"
    };
    let mut elements = Vec::new();
    for (idx, session) in sessions.iter().take(6).enumerate() {
        let is_active = active_session_id == Some(session.id.as_str());
        let marker = if is_active { "✓ " } else { "" };
        let label = format!("{marker}{}", truncate_chars(&session.title, 36));
        elements.push(json!({
            "tag": "button",
            "element_id": format!("sess_btn_{idx}"),
            "text": { "tag": "plain_text", "content": label },
            "type": if is_active { "primary" } else { "default" },
            "width": "fill",
            "behaviors": [{
                "type": "callback",
                "value": {
                    "feilian_action": "select_session",
                    "session_id": session.id,
                    "chat_id": chat_id,
                    "thread_id": thread_id
                }
            }]
        }));
    }
    if elements.is_empty() {
        elements.push(json!({
            "tag": "markdown",
            "element_id": "sess_empty",
            "content": "No sessions recorded yet."
        }));
    }
    sanitize_card_schema2(json!({
        "schema": "2.0",
        "config": { "width_mode": "fill", "update_multi": true },
        "header": {
            "title": { "tag": "plain_text", "content": title },
            "icon": { "tag": "standard_icon", "token": "chat_outlined", "color": "blue" },
            "template": "blue"
        },
        "body": { "elements": elements }
    }))
}

pub fn build_mode_picker_card(
    session_id: &str,
    chat_id: &str,
    thread_id: &str,
    current_mode: Option<&str>,
    lang: &str,
) -> Value {
    let title = if lang == "zh" {
        "⚙️ 切换审批模式"
    } else {
        "⚙️ Approval Mode"
    };
    let columns: Vec<Value> = ["default", "auto", "dont_ask", "bypass"]
        .into_iter()
        .enumerate()
        .map(|(idx, mode)| {
            let active = current_mode == Some(mode);
            json!({
                "tag": "column",
                "width": "auto",
                "elements": [{
                    "tag": "button",
                    "element_id": format!("mode_btn_{idx}"),
                    "text": { "tag": "plain_text", "content": mode },
                    "type": if active { "primary_filled" } else { "default" },
                    "behaviors": [{
                        "type": "callback",
                        "value": {
                            "feilian_action": "set_mode",
                            "mode": mode,
                            "session_id": session_id,
                            "chat_id": chat_id,
                            "thread_id": thread_id
                        }
                    }]
                }]
            })
        })
        .collect();

    sanitize_card_schema2(json!({
        "schema": "2.0",
        "config": { "width_mode": "fill", "update_multi": true },
        "header": {
            "title": { "tag": "plain_text", "content": title },
            "icon": { "tag": "standard_icon", "token": "setting_outlined", "color": "blue" },
            "template": "blue"
        },
        "body": {
            "elements": [{
                "tag": "column_set",
                "element_id": "mode_cols",
                "flex_mode": "none",
                "horizontal_spacing": "small",
                "columns": columns
            }]
        }
    }))
}

fn stop_action_bar(session_id: &str, chat_id: &str, thread_id: &str, lang: &str) -> Value {
    let label = if lang == "zh" {
        "⏹️ 停止"
    } else {
        "⏹️ Stop"
    };
    json!({
        "tag": "column_set",
        "element_id": EL_ACTION_BAR,
        "flex_mode": "none",
        "columns": [{
            "tag": "column",
            "width": "auto",
            "elements": [{
                "tag": "button",
                "element_id": "turn_stop_btn",
                "text": { "tag": "plain_text", "content": label },
                "type": "danger",
                "size": "small",
                "behaviors": [{
                    "type": "callback",
                    "value": {
                        "feilian_action": "stop_turn",
                        "session_id": session_id,
                        "chat_id": chat_id,
                        "thread_id": thread_id
                    }
                }]
            }]
        }]
    })
}

fn clean_summary_text(raw: &str, fallback: &str) -> String {
    let cleaned = raw
        .replace("```", " ")
        .replace('`', "")
        .replace("**", "")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if cleaned.is_empty() {
        fallback.to_owned()
    } else {
        truncate_chars(&cleaned, 60)
    }
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        text.to_owned()
    } else {
        let mut s: String = text.chars().take(max_chars.saturating_sub(1)).collect();
        s.push('…');
        s
    }
}
