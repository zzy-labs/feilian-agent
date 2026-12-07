//! Command prefix rule table and dangerous-prefix guards.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Behavior {
    Allow,
    /// Bounded by the sandbox: safe to auto-approve while the sandbox enforces.
    Ask,
    /// Needs a human even with the sandbox running: the sandbox cannot undo it.
    AlwaysAsk,
    Deny,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Rule {
    pub prefix: &'static str,
    pub behavior: Behavior,
}

/// Arbitrary-code entry points that must never be auto-allowed via user allow
/// prefix rules.
const DANGEROUS_ALLOW_PREFIXES: &[&str] = &[
    "python", "python3", "python2", "node", "deno", "tsx", "ruby", "perl", "php", "lua", "npx",
    "bunx", "npm run", "yarn run", "pnpm run", "bun run", "bash", "sh", "zsh", "fish", "eval",
    "exec", "env", "xargs", "sudo", "ssh", "rm", "chmod", "chown",
];

pub fn is_dangerous_allow_prefix(prefix: &str) -> bool {
    let trimmed = prefix.trim();
    DANGEROUS_ALLOW_PREFIXES
        .iter()
        .any(|bad| trimmed == *bad || trimmed.starts_with(&format!("{bad} ")))
}

/// The default table. Order is irrelevant: matching picks the longest prefix.
pub(crate) const RULES: &[Rule] = &[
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
    // Destructive inside workspace: always ask even under sandbox.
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
    // Ask: arbitrary code execution or external side effects.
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
        prefix: "python",
        behavior: Behavior::Ask,
    },
    Rule {
        prefix: "python3",
        behavior: Behavior::Ask,
    },
    Rule {
        prefix: "node",
        behavior: Behavior::Ask,
    },
    Rule {
        prefix: "bash",
        behavior: Behavior::Ask,
    },
    Rule {
        prefix: "sh",
        behavior: Behavior::Ask,
    },
    Rule {
        prefix: "zsh",
        behavior: Behavior::Ask,
    },
    Rule {
        prefix: "eval",
        behavior: Behavior::Ask,
    },
    Rule {
        prefix: "env",
        behavior: Behavior::Ask,
    },
    Rule {
        prefix: "xargs",
        behavior: Behavior::Ask,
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
    // Allow: navigation and workspace-local writes (checked separately).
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

pub(crate) fn matches_prefix(segment: &str, prefix: &str) -> bool {
    segment == prefix
        || segment.starts_with(&format!("{prefix} "))
        || (prefix.ends_with('=') && segment.starts_with(prefix))
}
