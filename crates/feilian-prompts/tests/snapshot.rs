//! Prompt surface snapshots.
//!
//! Changing a prompt changes model behaviour, so it must show up in review. The
//! rendered text is committed here; a prompt edit that is not accompanied by a
//! refreshed snapshot fails CI.
//!
//! Refresh after an intentional change:
//! `UPDATE_SNAPSHOTS=1 cargo test -p feilian-prompts`

// `clippy.toml`'s allow-expect-in-tests only covers `#[cfg(test)]` modules.
// Integration tests are separate crates, so the exemption must be declared here.
#![allow(clippy::expect_used)]

use feilian_prompts::{PromptContext, Variant, compaction, dump, reviewer, skill, system};

fn context() -> PromptContext {
    PromptContext {
        persona: None,
        os: "linux".to_owned(),
        shell: "bash".to_owned(),
        workspace: "/home/dev/project".to_owned(),
        model: "feilian-snapshot".to_owned(),
        network: "enabled".to_owned(),
        approval: "auto".to_owned(),
        approval_effect: "commands that need review are classified first".to_owned(),
    }
}

fn check(name: &str, actual: &str) {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/snapshots");
    std::fs::create_dir_all(&dir).expect("create snapshot dir");
    let path = dir.join(name);

    if std::env::var("UPDATE_SNAPSHOTS").is_ok() {
        std::fs::write(&path, actual).expect("write snapshot");
        return;
    }

    let expected = std::fs::read_to_string(&path).unwrap_or_else(|_| {
        panic!("missing snapshot {name}; run UPDATE_SNAPSHOTS=1 cargo test -p feilian-prompts")
    });

    assert_eq!(
        expected, actual,
        "prompt surface changed; run UPDATE_SNAPSHOTS=1 cargo test -p feilian-prompts"
    );
}

#[test]
fn system_prompt_default_variant() {
    let rendered = system(&context(), Variant::Default).expect("render");
    check("system.default.txt", &dump(&rendered));
}

#[test]
fn system_prompt_anthropic_variant() {
    let rendered = system(&context(), Variant::Anthropic).expect("render");
    check("system.anthropic.txt", &dump(&rendered));
}

#[test]
fn compaction_prompt() {
    let rendered = compaction(
        "user: list the files\nassistant: running ls",
        Variant::Default,
    )
    .expect("render");
    check("compaction.default.txt", &dump(&rendered));
}

#[test]
fn skill_prompt() {
    let rendered = skill(
        "deploy",
        "Ship the service to staging",
        "1. Run cargo build --release\n2. Copy the binary",
        Variant::Default,
    )
    .expect("render");
    check("skill.default.txt", &dump(&rendered));
}

#[test]
fn reviewer_prompt() {
    let rendered =
        reviewer("exec_command", r#"{"command":"ls -la"}"#, Variant::Default).expect("render");
    check("reviewer.default.txt", &dump(&rendered));
}
