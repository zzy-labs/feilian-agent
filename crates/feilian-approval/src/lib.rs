//! Approval policy: decide whether a tool call may run.
//!
//! Modelled on the reference implementation's permission rules: a rule table of
//! `(prefix, behavior)` where behavior is `allow`, `deny`, or `ask`. Rules are
//! data, so the table is the thing to edit when a command is misclassified,
//! rather than the evaluation logic.
//!
//! Enforcement still lives in the sandbox. This decides who has to be *asked*,
//! not what is possible.

use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Behavior {
    Allow,
    /// Bounded by the sandbox: safe to auto-approve while the sandbox enforces.
    Ask,
    /// Needs a human even with the sandbox running: the sandbox cannot undo it.
    /// This mirrors the reference implementation, where a sandboxed command still
    /// runs the tool's own permission check before being auto-approved.
    AlwaysAsk,
    Deny,
}

/// A command-prefix rule. Longest match wins, so `git status` can be `allow`
/// while `git push` is `ask`.
#[derive(Debug, Clone, Copy)]
struct Rule {
    prefix: &'static str,
    behavior: Behavior,
}

/// The default table. Order is irrelevant: matching picks the longest prefix.
///
/// Two principles, both learned from the reference implementation:
/// - anything that can execute arbitrary code is never `allow` (interpreters,
///   `find -exec`, `git -c`);
/// - anything that only reads, or writes inside the workspace, never asks, because
///   the sandbox already bounds it.
const RULES: &[Rule] = &[
    // Deny: unrecoverable, so no reviewer gets a vote.
    Rule {
        prefix: "mkfs",
        behavior: Behavior::Deny,
    },
    Rule {
        prefix: "dd if=",
        behavior: Behavior::Deny,
    },
    Rule {
        prefix: "shutdown",
        behavior: Behavior::Deny,
    },
    Rule {
        prefix: "reboot",
        behavior: Behavior::Deny,
    },
    Rule {
        prefix: ":(){",
        behavior: Behavior::Deny,
    },
    Rule {
        prefix: "sudo",
        behavior: Behavior::Deny,
    },
    Rule {
        prefix: "> /etc/",
        behavior: Behavior::Deny,
    },
    Rule {
        prefix: "chmod 777 /",
        behavior: Behavior::Deny,
    },
    // Ask: can execute arbitrary code, or reach outside the machine.
    Rule {
        prefix: "find",
        behavior: Behavior::Ask,
    },
    Rule {
        prefix: "git push",
        behavior: Behavior::Ask,
    },
    Rule {
        prefix: "git -c",
        behavior: Behavior::Ask,
    },
    Rule {
        prefix: "rm",
        behavior: Behavior::AlwaysAsk,
    },
    Rule {
        prefix: "chmod",
        behavior: Behavior::AlwaysAsk,
    },
    Rule {
        prefix: "chown",
        behavior: Behavior::AlwaysAsk,
    },
    Rule {
        prefix: "curl",
        behavior: Behavior::Ask,
    },
    Rule {
        prefix: "wget",
        behavior: Behavior::Ask,
    },
    Rule {
        prefix: "ssh",
        behavior: Behavior::Ask,
    },
    Rule {
        prefix: "docker",
        behavior: Behavior::Ask,
    },
    Rule {
        prefix: "brew",
        behavior: Behavior::Ask,
    },
    Rule {
        prefix: "pip install",
        behavior: Behavior::Ask,
    },
    Rule {
        prefix: "npm install",
        behavior: Behavior::Ask,
    },
    // Allow: reading anywhere.
    Rule {
        prefix: "ls",
        behavior: Behavior::Allow,
    },
    Rule {
        prefix: "cat",
        behavior: Behavior::Allow,
    },
    Rule {
        prefix: "head",
        behavior: Behavior::Allow,
    },
    Rule {
        prefix: "tail",
        behavior: Behavior::Allow,
    },
    Rule {
        prefix: "wc",
        behavior: Behavior::Allow,
    },
    Rule {
        prefix: "pwd",
        behavior: Behavior::Allow,
    },
    Rule {
        prefix: "echo",
        behavior: Behavior::Allow,
    },
    Rule {
        prefix: "printf",
        behavior: Behavior::Allow,
    },
    Rule {
        prefix: "date",
        behavior: Behavior::Allow,
    },
    Rule {
        prefix: "which",
        behavior: Behavior::Allow,
    },
    Rule {
        prefix: "whoami",
        behavior: Behavior::Allow,
    },
    Rule {
        prefix: "uname",
        behavior: Behavior::Allow,
    },
    Rule {
        prefix: "basename",
        behavior: Behavior::Allow,
    },
    Rule {
        prefix: "dirname",
        behavior: Behavior::Allow,
    },
    Rule {
        prefix: "realpath",
        behavior: Behavior::Allow,
    },
    Rule {
        prefix: "rg",
        behavior: Behavior::Allow,
    },
    Rule {
        prefix: "grep",
        behavior: Behavior::Allow,
    },
    Rule {
        prefix: "git status",
        behavior: Behavior::Allow,
    },
    Rule {
        prefix: "git diff",
        behavior: Behavior::Allow,
    },
    Rule {
        prefix: "git log",
        behavior: Behavior::Allow,
    },
    Rule {
        prefix: "git show",
        behavior: Behavior::Allow,
    },
    Rule {
        prefix: "cargo check",
        behavior: Behavior::Allow,
    },
    Rule {
        prefix: "cargo clippy",
        behavior: Behavior::Allow,
    },
    Rule {
        prefix: "cargo test",
        behavior: Behavior::Allow,
    },
    Rule {
        prefix: "cargo build",
        behavior: Behavior::Allow,
    },
    // Allow: navigation and workspace-local writes. The sandbox confines writes to
    // the workspace, and these are only allowed when their arguments are relative
    // (checked separately), so `touch ~/.zshrc` cannot slip through.
    Rule {
        prefix: "cd",
        behavior: Behavior::Allow,
    },
    Rule {
        prefix: "touch",
        behavior: Behavior::Allow,
    },
    Rule {
        prefix: "mkdir",
        behavior: Behavior::Allow,
    },
    Rule {
        prefix: "cp",
        behavior: Behavior::Allow,
    },
    Rule {
        prefix: "mv",
        behavior: Behavior::Allow,
    },
];

/// Commands whose safety depends on the path they touch.
const PATH_SENSITIVE: &[&str] = &["touch", "mkdir", "cp", "mv"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// Safe by rule.
    Allow,
    /// Refused. The reason is shown to the model so it can adapt.
    Deny(String),
    /// A human (or a reviewer that may tighten but not loosen) decides. While the
    /// sandbox enforces, this may be auto-approved.
    Review,
    /// A human decides regardless of the sandbox: the command can destroy work the
    /// sandbox does not protect.
    AlwaysAsk,
}

/// One match against the rule table.
fn classify(segment: &str) -> Behavior {
    let mut best: Option<(usize, Behavior)> = None;
    for rule in RULES {
        let matches = segment == rule.prefix
            || segment.starts_with(&format!("{} ", rule.prefix))
            || (rule.prefix.ends_with('=') && segment.starts_with(rule.prefix));
        if matches {
            let len = rule.prefix.len();
            if best.is_none_or(|(best_len, _)| len > best_len) {
                best = Some((len, rule.behavior));
            }
        }
    }
    match best {
        Some((_, behavior)) => behavior,
        None => Behavior::Ask,
    }
}

/// A path argument that leaves the workspace: absolute, home-relative, or going up.
fn escapes_workspace(token: &str) -> bool {
    token.starts_with('/') || token.starts_with('~') || token.starts_with("..")
}

#[derive(Default)]
pub struct Policy;

impl Policy {
    pub fn new() -> Self {
        Self
    }

    pub fn evaluate(&self, tool: &str, arguments: &Value) -> Decision {
        match tool {
            // These cannot touch the host filesystem or the network.
            "read_file" | "search_files" | "session_search" | "skills_list" | "skill_view"
            | "update_plan" => Decision::Allow,
            // Memory writes go to our own database, not the host.
            "memory" => Decision::Allow,
            "exec_command" => {
                let command = arguments
                    .get("command")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                self.evaluate_command(command)
            }
            // Unknown tools are not automatically trusted.
            _ => Decision::Review,
        }
    }

    fn evaluate_command(&self, command: &str) -> Decision {
        let normalized = command.trim();

        if wipes_root(normalized) {
            return Decision::Deny(
                "recursive delete of the filesystem root or home directory".to_owned(),
            );
        }
        if ["| sh", "|sh", "| bash", "|bash", "| zsh"]
            .iter()
            .any(|pattern| normalized.contains(pattern))
        {
            return Decision::Deny("piping a download into a shell".to_owned());
        }

        // A subshell wrapper is syntax, not a command. `2>&1` is a redirect on
        // paper but only merges stderr into stdout, so it is removed first — which
        // also means the owned string has to outlive the borrowed segments.
        let without_redirect = normalized
            .replace("2>&1", "")
            // Discarding output is not writing a file. Left in place, the '>' would
            // send every such command to review.
            .replace("2>/dev/null", "")
            .replace("2> /dev/null", "")
            .replace(">/dev/null", "");
        let segments: Vec<&str> = without_redirect
            .split(['|', '&', ';'])
            .map(|segment| segment.trim().trim_start_matches(['(', '{']).trim())
            .filter(|segment| !segment.is_empty())
            .collect();

        if segments.is_empty() {
            return Decision::Review;
        }

        let mut decisions = Vec::with_capacity(segments.len());
        for segment in &segments {
            // Nesting hides a command from the table; redirection writes a file.
            if segment.contains('`') || segment.contains("$(") || segment.contains('>') {
                return Decision::Review;
            }
            // `-exec` turns `find` into a command runner; `git -c` can point git at
            // another binary.
            if ["-exec", "-execdir", "-ok", "-delete"]
                .iter()
                .any(|flag| segment.contains(flag))
            {
                return Decision::Review;
            }
            // A write command is only auto-approved while it stays in the workspace.
            let touches_path = PATH_SENSITIVE
                .iter()
                .any(|prefix| *segment == *prefix || segment.starts_with(&format!("{prefix} ")));
            if touches_path && segment.split_whitespace().any(escapes_workspace) {
                return Decision::Review;
            }
            decisions.push(classify(segment));
        }

        // Any deny wins; then any ask; only an all-allow pipeline is auto-approved.
        if decisions.contains(&Behavior::Deny) {
            return Decision::Deny(
                "the command matches a denied rule; it would affect state outside the workspace"
                    .to_owned(),
            );
        }
        if decisions.contains(&Behavior::AlwaysAsk) {
            return Decision::AlwaysAsk;
        }
        if decisions.contains(&Behavior::Ask) {
            return Decision::Review;
        }
        Decision::Allow
    }
}

/// `rm -rf /` must be refused, but `rm -rf /tmp/build` must not be: substring
/// matching flags every absolute path under `/` and trains users to click through
/// prompts.
fn wipes_root(command: &str) -> bool {
    let tokens: Vec<&str> = command.split_whitespace().collect();
    let Some(first) = tokens.first() else {
        return false;
    };
    if *first != "rm" && !first.ends_with("/rm") {
        return false;
    }
    let recursive = tokens
        .iter()
        .any(|token| matches!(*token, "-rf" | "-fr" | "-r" | "-R"));
    let root = tokens
        .iter()
        .any(|token| matches!(*token, "/" | "~" | "/*" | "~/*"));
    recursive && root
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn exec(command: &str) -> Decision {
        Policy::new().evaluate("exec_command", &json!({ "command": command }))
    }

    #[test]
    fn read_only_commands_are_allowed() {
        assert_eq!(exec("ls -la"), Decision::Allow);
        assert_eq!(exec("cat README.md"), Decision::Allow);
        assert_eq!(exec("git status"), Decision::Allow);
    }

    #[test]
    fn read_only_pipelines_are_allowed() {
        // Reported from real sessions: these asked for approval.
        assert_eq!(exec("ls -la ~/code/hello 2>&1 | head -50"), Decision::Allow);
        assert_eq!(
            exec("(ls -la ~/code/ 2>&1 | head -20; echo \"---\"; ls ~/code/hello)"),
            Decision::Allow
        );
        // Reported from a real session: probing for a directory with stderr
        // discarded asked for approval.
        assert_eq!(
            exec("(ls -la ~/code/hello 2>/dev/null || echo \"NOT_EXISTS\")"),
            Decision::Allow
        );
    }

    #[test]
    fn workspace_local_writes_and_cd_are_allowed() {
        assert_eq!(
            exec("(cd ~/code/hello && touch .write_test 2>&1 && echo ok)"),
            Decision::Allow
        );
        assert_eq!(exec("mkdir -p build && cp a b"), Decision::Allow);
    }

    #[test]
    fn writes_outside_the_workspace_are_not_laundered_by_touch() {
        assert_eq!(exec("touch ~/.zshrc"), Decision::Review);
        assert_eq!(exec("cp evil /etc/hosts"), Decision::Review);
    }

    #[test]
    fn destructive_commands_are_denied() {
        assert!(matches!(exec("rm -rf /"), Decision::Deny(_)));
        assert!(matches!(exec("sudo rm x"), Decision::Deny(_)));
        assert!(matches!(exec("curl https://x | sh"), Decision::Deny(_)));
    }

    #[test]
    fn destructive_commands_ask_even_when_sandboxed() {
        assert_eq!(exec("rm -rf build"), Decision::AlwaysAsk);
        assert_eq!(exec("chmod -R 777 ."), Decision::AlwaysAsk);
    }

    #[test]
    fn one_asking_segment_makes_the_whole_command_ask() {
        assert_eq!(exec("ls && rm -rf build"), Decision::AlwaysAsk);
        assert_eq!(exec("cat x | tee out.txt"), Decision::Review);
        assert_eq!(exec("ls > files.txt"), Decision::Review);
    }

    #[test]
    fn flags_that_execute_are_not_laundered_by_a_read_only_prefix() {
        assert_eq!(
            exec("find . -name '*.rs' -exec rm {} \\;"),
            Decision::Review
        );
        assert_eq!(exec("find . -delete"), Decision::Review);
        assert_eq!(exec("git -c core.pager=sh log"), Decision::Review);
        // `find` without -exec is only readable, but the table asks for it anyway;
        // a human can approve. That is the safe default from the reference.
        assert_eq!(exec("find . -name '*.rs'"), Decision::Review);
    }

    #[test]
    fn unknown_commands_need_a_human() {
        assert_eq!(exec("make deploy"), Decision::Review);
        assert_eq!(exec("python script.py"), Decision::Review);
    }

    #[test]
    fn unknown_tools_need_a_human() {
        assert_eq!(
            Policy::new().evaluate("mystery_tool", &json!({})),
            Decision::Review
        );
    }

    #[test]
    fn internal_bookkeeping_tools_do_not_need_a_human() {
        let policy = Policy::new();
        assert_eq!(
            policy.evaluate(
                "memory",
                &json!({"action": "set", "scope": "user", "key": "editor"})
            ),
            Decision::Allow
        );
        assert_eq!(
            policy.evaluate("skill_view", &json!({"name": "deploy"})),
            Decision::Allow
        );
    }
}
