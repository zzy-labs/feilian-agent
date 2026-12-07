//! Slash commands and interactive picker helpers for the TUI.

/// Parsed slash command typed in the TUI prompt input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SlashAction {
    Help,
    New { title: Option<String> },
    Clear,
    Sessions,
    Compact,
    Mode { mode: Option<String> },
    Skills,
    Steer(String),
    Redirect(String),
    Unknown(String),
}

pub fn parse_slash_command(input: &str) -> Option<SlashAction> {
    let trimmed = input.trim();
    if !trimmed.starts_with('/') {
        return None;
    }
    let mut parts = trimmed[1..].splitn(2, char::is_whitespace);
    let cmd = parts.next().unwrap_or_default().to_ascii_lowercase();
    let arg = parts.next().map(str::trim).unwrap_or_default();

    Some(match cmd.as_str() {
        "help" | "?" => SlashAction::Help,
        "new" => SlashAction::New {
            title: (!arg.is_empty()).then(|| arg.to_owned()),
        },
        "clear" => SlashAction::Clear,
        "sessions" | "resume" => SlashAction::Sessions,
        "compact" => SlashAction::Compact,
        "mode" => SlashAction::Mode {
            mode: (!arg.is_empty()).then(|| arg.to_owned()),
        },
        "skills" => SlashAction::Skills,
        "steer" => SlashAction::Steer(arg.to_owned()),
        "redirect" => SlashAction::Redirect(arg.to_owned()),
        _ => SlashAction::Unknown(cmd),
    })
}

pub fn help_text() -> &'static str {
    "commands: /help  /new [title]  /clear  /sessions  /compact  /mode [default|auto|dont_ask|bypass]  /skills  /steer <msg>  /redirect <msg>"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_builtin_slash_commands() {
        assert_eq!(parse_slash_command("hello world"), None);
        assert_eq!(parse_slash_command("/help"), Some(SlashAction::Help));
        assert_eq!(
            parse_slash_command("/new bugfix"),
            Some(SlashAction::New {
                title: Some("bugfix".to_owned())
            })
        );
        assert_eq!(
            parse_slash_command("/sessions"),
            Some(SlashAction::Sessions)
        );
        assert_eq!(parse_slash_command("/compact"), Some(SlashAction::Compact));
        assert_eq!(
            parse_slash_command("/mode dont_ask"),
            Some(SlashAction::Mode {
                mode: Some("dont_ask".to_owned())
            })
        );
        assert_eq!(
            parse_slash_command("/redirect switch focus"),
            Some(SlashAction::Redirect("switch focus".to_owned()))
        );
        assert_eq!(
            parse_slash_command("/steer check tests too"),
            Some(SlashAction::Steer("check tests too".to_owned()))
        );
        assert_eq!(
            parse_slash_command("/unknown"),
            Some(SlashAction::Unknown("unknown".to_owned()))
        );
    }
}
