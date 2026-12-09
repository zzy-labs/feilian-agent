//! Prompt management.
//!
//! Prompts are files, not string literals: they are diffable, reviewable, and
//! snapshot-tested. Two ideas shape this crate:
//!
//! 1. **A system prompt is an ordered list of sections.** Everything that is the
//!    same for every session comes first, so the provider's prefix cache can
//!    reuse it; environment-specific values come last.
//! 2. **Variables are explicit.** `{{name}}` placeholders are substituted from a
//!    fixed map, and an unknown placeholder is an error. Silent leftover
//!    `{{...}}` in a production prompt is the kind of bug nobody notices.
//!
//! Variants let a provider with different tool-calling conventions get its own
//! text without forking the whole prompt: `system.anthropic.md` wins when it
//! exists, otherwise `system.md`.

use std::collections::HashMap;
use std::path::PathBuf;

/// When set, prompts are read from this directory at runtime instead of the
/// compiled-in copies. Intended for prompt iteration; not for production.
pub const PROMPTS_DIR_ENV: &str = "FEILIAN_PROMPTS_DIR";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Variant {
    Default,
    Anthropic,
}

impl Variant {
    pub fn for_provider(provider: &str) -> Self {
        match provider {
            "anthropic" => Self::Anthropic,
            _ => Self::Default,
        }
    }

    fn suffix(self) -> &'static str {
        match self {
            Self::Default => "",
            Self::Anthropic => ".anthropic",
        }
    }
}

/// Values available to prompts. Everything a prompt may interpolate has to be
/// listed here, which is what keeps prompts free of ambient state.
pub struct PromptContext {
    pub os: String,
    pub shell: String,
    pub workspace: String,
    pub model: String,
    /// What the sandbox allows, in prose: `enabled`, `disabled`, or an allowlist.
    ///
    /// The model has no way to observe its own policy, and without this it invents one:
    /// asked to shut down a remote host, it refused repeatedly because it "had no
    /// network", while the sandbox was configured with network enabled and the command
    /// would have worked.
    pub network: String,
    /// The approval mode's name: `default`, `auto`, `dont_ask`, `bypass`.
    pub approval: String,
    /// One sentence on what that mode does to the agent's own actions.
    pub approval_effect: String,
    /// The user's own description of the agent, from `<home>/persona.md`.
    ///
    /// Appended after the identity rather than replacing it: a persona describes
    /// who the agent is, and dropping the rest of the prompt would take the tool,
    /// approval and untrusted-input rules with it.
    pub persona: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    pub name: &'static str,
    pub text: String,
    /// `true` when the text is identical for every session, so the provider can
    /// cache the prefix.
    pub cacheable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rendered {
    pub sections: Vec<Section>,
    pub variant: Variant,
}

impl Rendered {
    pub fn text(&self) -> String {
        self.sections
            .iter()
            .map(|section| section.text.as_str())
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    /// Append a session-specific section. Always after the static ones: moving
    /// it earlier would invalidate the provider's cached prefix.
    pub fn push_section(&mut self, name: &'static str, text: String, cacheable: bool) {
        self.sections.push(Section {
            name,
            text,
            cacheable,
        });
    }

    /// Stable identity of the rendered text, for correlating a turn with the
    /// prompt that produced it. Not a cryptographic hash: this is a fingerprint,
    /// not a signature.
    pub fn hash(&self) -> u64 {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for byte in self.text().as_bytes() {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        hash
    }

    pub fn cacheable_prefix_len(&self) -> usize {
        self.sections
            .iter()
            .take_while(|section| section.cacheable)
            .count()
    }
}

#[derive(Debug, thiserror::Error)]
pub enum PromptError {
    #[error("prompt {0} is missing (expected an embedded copy or one in FEILIAN_PROMPTS_DIR)")]
    Missing(String),
    #[error("failed to read prompt from disk")]
    Io(#[from] std::io::Error),
    #[error("prompt contains an unknown placeholder {0}; add it to PromptContext")]
    UnknownPlaceholder(String),
}

pub type Result<T> = std::result::Result<T, PromptError>;

/// The system prompt: identity and rules first, this session's environment last.
pub fn system(context: &PromptContext, variant: Variant) -> Result<Rendered> {
    let mut variables = HashMap::new();
    variables.insert("os", context.os.as_str());
    variables.insert("shell", context.shell.as_str());
    variables.insert("workspace", context.workspace.as_str());
    variables.insert("model", context.model.as_str());
    variables.insert("network", context.network.as_str());
    variables.insert("approval", context.approval.as_str());
    variables.insert("approval_effect", context.approval_effect.as_str());

    let env_section = environment(context, variant)?
        .sections
        .into_iter()
        .next()
        .ok_or_else(|| PromptError::Missing("environment".to_owned()))?;

    let mut sections = vec![Section {
        name: "identity",
        text: render(&load("system", variant)?, &variables)?,
        cacheable: true,
    }];

    // Persona sits directly after the identity and before skills and memory: it
    // answers "who are you", while those answer "what can you do" and "what do you
    // remember". An empty file is the same as no file, so a cleared editor tab does
    // not leave an empty heading in the prompt.
    if let Some(persona) = context
        .persona
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty())
    {
        let mut persona_variables = HashMap::new();
        persona_variables.insert("persona", persona);
        sections.push(Section {
            name: "persona",
            text: render(&load("persona", Variant::Default)?, &persona_variables)?,
            // Stable within a session, so it belongs in the cached prefix. Editing
            // it mid-session is the one user-driven cache break we accept: an IM user
            // expects the new personality on the next message, not the next session.
            cacheable: true,
        });
    }

    sections.push(env_section);

    Ok(Rendered { sections, variant })
}

/// Environment context section appended after the static system identity.
pub fn environment(context: &PromptContext, variant: Variant) -> Result<Rendered> {
    let mut variables = HashMap::new();
    variables.insert("os", context.os.as_str());
    variables.insert("shell", context.shell.as_str());
    variables.insert("workspace", context.workspace.as_str());
    variables.insert("model", context.model.as_str());
    variables.insert("network", context.network.as_str());
    variables.insert("approval", context.approval.as_str());
    variables.insert("approval_effect", context.approval_effect.as_str());
    let _ = variant;

    Ok(Rendered {
        sections: vec![Section {
            name: "environment",
            text: render(&load("environment", Variant::Default)?, &variables)?,
            cacheable: false,
        }],
        variant,
    })
}

/// The reviewer prompt for one tool call.
pub fn reviewer(tool: &str, arguments: &str, variant: Variant) -> Result<Rendered> {
    let mut variables = HashMap::new();
    variables.insert("tool", tool);
    variables.insert("arguments", arguments);

    Ok(Rendered {
        sections: vec![Section {
            name: "reviewer",
            text: render(&load("reviewer", variant)?, &variables)?,
            cacheable: true,
        }],
        variant,
    })
}

/// The prompt used to compact a long conversation.
///
/// The transcript itself is passed as messages, not interpolated into this
/// template: stuffing a conversation into a string defeats the point of a
/// message-based API and makes the size unpredictable.
/// Name the language a conversation is written in, for the title prompt.
///
/// The title generator otherwise mirrors whatever dominates the transcript, and tool
/// output is English even when the user is not — a Chinese conversation came back with an
/// English title twice. Deciding this in code makes it independent of the model.
pub fn detect_language(text: &str) -> &'static str {
    // Presence of a script, not a ratio. A Chinese user gluing English words into a
    // sentence ("帮我看下 crates 目录") is still writing Chinese, and an English speaker
    // quoting one Chinese word is still writing English; the first case is far more
    // common and a ratio gets it wrong.
    let mut has_cjk = false;
    let mut has_kana = false;
    let mut has_hangul = false;
    let mut has_cyrillic = false;
    let mut has_arabic = false;
    for ch in text.chars() {
        match ch as u32 {
            0x3040..=0x30FF => has_kana = true,
            0x4E00..=0x9FFF | 0x3400..=0x4DBF => has_cjk = true,
            0xAC00..=0xD7AF => has_hangul = true,
            0x0400..=0x04FF => has_cyrillic = true,
            0x0600..=0x06FF => has_arabic = true,
            _ => {}
        }
    }
    // Kana beside kanji is Japanese; kanji alone is Chinese.
    if has_kana {
        "Japanese"
    } else if has_cjk {
        "Chinese"
    } else if has_hangul {
        "Korean"
    } else if has_cyrillic {
        "Russian"
    } else if has_arabic {
        "Arabic"
    } else {
        "English"
    }
}

/// Prompt for naming a session from its opening exchange.
///
/// The wording is the reference implementation's (3-7 words, sentence case, JSON with a
/// single `title` field, good and bad examples): a title generator is a classification
/// problem, and those examples are what pin the expected shape down.
pub fn session_title(conversation: &str, language: &str, variant: Variant) -> Result<Rendered> {
    let mut variables = HashMap::new();
    variables.insert("conversation", conversation);
    variables.insert("language", language);

    Ok(Rendered {
        sections: vec![Section {
            name: "session_title",
            text: render(&load("session_title", variant)?, &variables)?,
            cacheable: false,
        }],
        variant,
    })
}

pub fn compaction(transcript: &str, variant: Variant) -> Result<Rendered> {
    let mut variables = HashMap::new();
    variables.insert("transcript", transcript);

    Ok(Rendered {
        sections: vec![Section {
            name: "compaction",
            text: render(&load("compaction", variant)?, &variables)?,
            cacheable: true,
        }],
        variant,
    })
}

/// Wrap a skill's instructions so the model can tell them from user text.
///
/// Skills are instructions, but they are not above the environment rules: the
/// template says so explicitly, because a skill cannot loosen the sandbox.
pub fn skill(name: &str, description: &str, body: &str, variant: Variant) -> Result<Rendered> {
    let mut variables = HashMap::new();
    variables.insert("name", name);
    variables.insert("description", description);
    variables.insert("body", body);

    Ok(Rendered {
        sections: vec![Section {
            name: "skill",
            text: render(&load("skill", variant)?, &variables)?,
            cacheable: true,
        }],
        variant,
    })
}

/// Render saved memory entries as a prompt section.
///
/// Keys are rendered in the order given (the store sorts them) so the block is
/// byte-stable between turns.
pub fn memory(entries: &[(String, String)], variant: Variant) -> Result<Rendered> {
    let mut variables = HashMap::new();
    let rendered_entries = entries
        .iter()
        .map(|(key, content)| format!("- {key}: {content}"))
        .collect::<Vec<_>>()
        .join("\n");
    variables.insert("entries", rendered_entries.as_str());

    Ok(Rendered {
        sections: vec![Section {
            name: "memory",
            text: render(&load("memory", variant)?, &variables)?,
            cacheable: false,
        }],
        variant,
    })
}

pub const SKILL_BUDGET_CONTEXT_PERCENT: f64 = 0.01;
pub const SKILL_CHARS_PER_TOKEN: usize = 4;
pub const DEFAULT_SKILL_CHAR_BUDGET: usize = 8_000;
pub const MAX_SKILL_LISTING_DESC_CHARS: usize = 1_536;
const MIN_SKILL_DESC_LEN: usize = 20;

/// Compute the skill-index character budget (1% of context window in chars).
pub fn skill_char_budget(context_window_tokens: Option<u32>) -> usize {
    match context_window_tokens {
        Some(tokens) if tokens > 0 => ((f64::from(tokens) * SKILL_CHARS_PER_TOKEN as f64)
            * SKILL_BUDGET_CONTEXT_PERCENT)
            .floor() as usize,
        _ => DEFAULT_SKILL_CHAR_BUDGET,
    }
}

/// Format `(name, description)` entries within `budget` characters.
///
/// Mirrors the two-stage shrink-to-fit policy: try full descriptions (capped at
/// `MAX_SKILL_LISTING_DESC_CHARS`), then truncate uniformly to share remaining
/// budget, or fall back to `- name` only when per-skill budget drops below 20
/// chars.
pub fn format_skills_within_budget(index: &[(String, String)], budget: usize) -> String {
    if index.is_empty() {
        return String::new();
    }
    let full_entries: Vec<String> = index
        .iter()
        .map(|(name, desc)| {
            let capped = truncate_chars(desc.trim(), MAX_SKILL_LISTING_DESC_CHARS);
            if capped.is_empty() {
                format!("- {name}")
            } else {
                format!("- {name}: {capped}")
            }
        })
        .collect();
    let full_total: usize = full_entries
        .iter()
        .map(|s| s.chars().count())
        .sum::<usize>()
        + full_entries.len().saturating_sub(1);
    if full_total <= budget {
        return full_entries.join("\n");
    }

    let name_overhead: usize = index
        .iter()
        .map(|(name, _)| name.chars().count() + 4)
        .sum::<usize>()
        + index.len().saturating_sub(1);
    let available = budget.saturating_sub(name_overhead);
    let max_desc_len = available / index.len();
    if max_desc_len < MIN_SKILL_DESC_LEN {
        return index
            .iter()
            .map(|(name, _)| format!("- {name}"))
            .collect::<Vec<_>>()
            .join("\n");
    }

    index
        .iter()
        .map(|(name, desc)| {
            let trimmed = truncate_chars(desc.trim(), max_desc_len);
            if trimmed.is_empty() {
                format!("- {name}")
            } else {
                format!("- {name}: {trimmed}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    if max_chars <= 1 {
        return String::new();
    }
    let prefix: String = text.chars().take(max_chars - 1).collect();
    format!("{prefix}\u{2026}")
}

/// Render the skill index: one line per enabled skill within default budget.
pub fn skills(index: &[(String, String)], variant: Variant) -> Result<Rendered> {
    skills_with_budget(index, None, variant)
}

/// Render the skill index scaled to `context_window_tokens`.
pub fn skills_with_budget(
    index: &[(String, String)],
    context_window_tokens: Option<u32>,
    variant: Variant,
) -> Result<Rendered> {
    let mut variables = HashMap::new();
    let rendered_entries =
        format_skills_within_budget(index, skill_char_budget(context_window_tokens));
    variables.insert("entries", rendered_entries.as_str());

    Ok(Rendered {
        sections: vec![Section {
            name: "skills",
            text: render(&load("skills", variant)?, &variables)?,
            cacheable: false,
        }],
        variant,
    })
}

/// Built-in role instructions for `Explore`, `Plan`, or `general-purpose` subagents.
pub fn subagent_system(agent_type: &str, variant: Variant) -> Result<String> {
    let key = match agent_type {
        "Explore" => "subagent-explore",
        "Plan" => "subagent-plan",
        _ => "subagent-general",
    };
    load(key, variant)
}

/// Human-readable dump, with section boundaries visible. Used by
/// `feilian prompt dump` so a reviewer can see exactly what the model receives.
pub fn dump(rendered: &Rendered) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "variant: {:?}   fingerprint: {:016x}   cacheable prefix: {} of {} sections\n",
        rendered.variant,
        rendered.hash(),
        rendered.cacheable_prefix_len(),
        rendered.sections.len()
    ));
    for section in &rendered.sections {
        out.push_str(&format!(
            "\n===== section: {} ({}) =====\n{}",
            section.name,
            if section.cacheable {
                "cacheable"
            } else {
                "dynamic"
            },
            section.text
        ));
        out.push('\n');
    }
    out
}

fn render(template: &str, variables: &HashMap<&str, &str>) -> Result<String> {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;

    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else {
            return Err(PromptError::UnknownPlaceholder("{unclosed".to_owned()));
        };
        let name = &after[..end];
        let value = variables
            .get(name)
            .ok_or_else(|| PromptError::UnknownPlaceholder(name.to_owned()))?;
        out.push_str(value);
        rest = &after[end + 2..];
    }
    out.push_str(rest);
    Ok(out)
}

fn load(name: &str, variant: Variant) -> Result<String> {
    if let Some(dir) = std::env::var_os(PROMPTS_DIR_ENV) {
        let dir = PathBuf::from(dir);
        for candidate in [
            format!("{name}{}.md", variant.suffix()),
            format!("{name}.md"),
        ] {
            let path = dir.join(candidate);
            if path.is_file() {
                return Ok(std::fs::read_to_string(path)?);
            }
        }
    }

    embedded(name, variant).ok_or_else(|| PromptError::Missing(name.to_owned()))
}

fn embedded(name: &str, variant: Variant) -> Option<String> {
    let text = match (name, variant) {
        ("system", Variant::Anthropic) => include_str!("../prompts/system.anthropic.md"),
        ("system", Variant::Default) => include_str!("../prompts/system.md"),
        ("environment", _) => include_str!("../prompts/environment.md"),
        ("reviewer", _) => include_str!("../prompts/reviewer.md"),
        ("compaction", _) => include_str!("../prompts/compaction.md"),
        ("skill", _) => include_str!("../prompts/skill.md"),
        ("memory", _) => include_str!("../prompts/memory.md"),
        ("skills", _) => include_str!("../prompts/skills.md"),
        ("persona", _) => include_str!("../prompts/persona.md"),
        ("session_title", _) => include_str!("../prompts/session_title.md"),
        ("subagent-explore", _) => include_str!("../prompts/subagent-explore.md"),
        ("subagent-plan", _) => include_str!("../prompts/subagent-plan.md"),
        ("subagent-general", _) => include_str!("../prompts/subagent-general.md"),
        _ => return None,
    };
    Some(text.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context() -> PromptContext {
        PromptContext {
            os: "macos".to_owned(),
            shell: "zsh".to_owned(),
            workspace: "/tmp/ws".to_owned(),
            model: "test-model".to_owned(),
            network: "enabled".to_owned(),
            approval: "auto".to_owned(),
            approval_effect: "commands that need review are classified first".to_owned(),
            persona: None,
        }
    }

    #[test]
    fn a_persona_is_appended_after_the_identity_and_stays_cacheable() {
        let mut with_persona = context();
        with_persona.persona = Some("Speak like a laconic ship's captain.".to_owned());

        let rendered = system(&with_persona, Variant::Default).expect("render");
        let names: Vec<_> = rendered.sections.iter().map(|s| s.name).collect();
        assert_eq!(names, vec!["identity", "persona", "environment"]);
        assert!(rendered.sections[1].cacheable);
        assert!(rendered.sections[1].text.contains("laconic ship's captain"));
    }

    #[test]
    fn a_blank_persona_adds_nothing() {
        // A cleared editor tab must not leave an empty heading in the prompt.
        let mut blank = context();
        blank.persona = Some("   \n  ".to_owned());
        let rendered = system(&blank, Variant::Default).expect("render");
        assert_eq!(rendered.sections.len(), 2);
    }

    #[test]
    fn braces_in_a_persona_are_text_not_placeholders() {
        // Users write prose, and prose contains things that look like templates.
        let mut odd = context();
        odd.persona = Some("Use {{braces}} freely.".to_owned());
        let rendered = system(&odd, Variant::Default).expect("render");
        assert!(rendered.sections[1].text.contains("{{braces}}"));
    }

    #[test]
    fn system_prompt_has_a_cacheable_prefix_then_environment() {
        let rendered = system(&context(), Variant::Default).expect("render");
        assert_eq!(rendered.sections.len(), 2);
        assert_eq!(rendered.cacheable_prefix_len(), 1);
        assert_eq!(rendered.sections[1].name, "environment");

        let text = rendered.text();
        assert!(text.contains("/tmp/ws"));
        assert!(!text.contains("{{"));
    }

    #[test]
    fn the_static_section_does_not_depend_on_the_session() {
        let a = system(&context(), Variant::Default).expect("a");
        let mut other = context();
        other.workspace = "/elsewhere".to_owned();
        other.model = "other-model".to_owned();
        let b = system(&other, Variant::Default).expect("b");

        assert_eq!(a.sections[0].text, b.sections[0].text);
        assert_ne!(a.sections[1].text, b.sections[1].text);
    }

    /// Two near-identical prompts drift the moment someone edits one of them.
    /// Only the section that is *meant* to differ may differ; the rest must be
    /// byte-identical, whichever order the sections are in.
    #[test]
    fn variants_differ_only_in_the_tool_section() {
        const ALLOWED_TO_DIFFER: &[&str] = &["Using your tools"];

        fn sections(text: &str) -> Vec<(String, String)> {
            let mut out: Vec<(String, String)> = vec![("(preamble)".to_owned(), String::new())];
            for line in text.lines() {
                if let Some(heading) = line.strip_prefix("# ") {
                    out.push((heading.to_owned(), String::new()));
                } else if let Some((_, body)) = out.last_mut() {
                    body.push_str(line);
                    body.push('\n');
                }
            }
            out
        }

        let base = sections(include_str!("../prompts/system.md"));
        let anthropic = sections(include_str!("../prompts/system.anthropic.md"));

        assert!(base.len() > 1, "prompts should use '# ' section headings");

        for (heading, body) in &base {
            let other = anthropic
                .iter()
                .find(|(name, _)| name == heading)
                .unwrap_or_else(|| {
                    panic!("variant is missing section '{heading}'; variants must stay aligned")
                });

            if ALLOWED_TO_DIFFER.contains(&heading.as_str()) {
                continue;
            }
            assert_eq!(
                body, &other.1,
                "section '{heading}' drifted between variants; only \
                 {ALLOWED_TO_DIFFER:?} may differ"
            );
        }
    }

    #[test]
    fn the_anthropic_variant_actually_loads_its_own_file() {
        let default = system(&context(), Variant::Default).expect("default");
        let anthropic = system(&context(), Variant::Anthropic).expect("anthropic");

        assert_ne!(default.sections[0].text, anthropic.sections[0].text);
        // The assertion is that the Anthropic file was used at all, not that a
        // particular sentence survived a rewrite: compare against the default variant
        // and require the tool section to differ.
        let default = system(&context(), Variant::Default).expect("default");
        assert_ne!(
            anthropic.sections[0].text, default.sections[0].text,
            "the anthropic variant rendered the default prompt"
        );
    }

    #[test]
    fn fingerprint_changes_when_the_prompt_changes() {
        let a = system(&context(), Variant::Default).expect("a");
        let mut other = context();
        other.workspace = "/elsewhere".to_owned();
        let b = system(&other, Variant::Default).expect("b");
        assert_ne!(a.hash(), b.hash());
    }

    #[test]
    fn skill_template_wraps_instructions_and_keeps_the_sandbox_authority() {
        let rendered = skill(
            "deploy",
            "Ship to staging",
            "Run the deploy script.",
            Variant::Default,
        )
        .expect("render");
        let text = rendered.text();

        assert!(text.contains("deploy"));
        assert!(text.contains("Run the deploy script."));
        assert!(
            text.contains("do not override"),
            "a skill must not appear to overrule the environment rules"
        );
    }

    #[test]
    fn compaction_prompt_asks_for_paths_and_open_work() {
        let rendered = compaction("user: hello", Variant::Default).expect("render");
        let text = rendered.text();
        assert!(text.contains("user: hello"));
        assert!(text.contains("All user messages"));
    }

    #[test]
    fn memory_entries_are_rendered_as_stable_lines() {
        let entries = vec![
            ("editor".to_owned(), "neovim".to_owned()),
            ("timezone".to_owned(), "Asia/Taipei".to_owned()),
        ];
        let text = memory(&entries, Variant::Default).expect("render").text();

        assert!(text.contains("- editor: neovim"));
        assert!(text.contains("- timezone: Asia/Taipei"));
        // Order matters: the injected block must not shuffle between turns.
        let first = text.find("editor").expect("editor");
        let second = text.find("timezone").expect("timezone");
        assert!(first < second);
    }

    #[test]
    fn the_skill_index_lists_enabled_skills_by_name() {
        let index = vec![
            ("deploy".to_owned(), "Ship the service".to_owned()),
            ("triage".to_owned(), String::new()),
        ];
        let text = skills(&index, Variant::Default).expect("render").text();

        assert!(text.contains("- deploy: Ship the service"));
        assert!(text.contains("- triage"));
        assert!(text.contains("never overrides the environment rules"));
    }

    #[test]
    fn appended_sections_land_after_the_cacheable_prefix() {
        let mut rendered = system(&context(), Variant::Default).expect("render");
        rendered.push_section("memory", "notes".to_owned(), false);

        assert_eq!(rendered.cacheable_prefix_len(), 1);
        assert_eq!(rendered.sections.last().map(|s| s.name), Some("memory"));
    }

    #[test]
    fn unknown_placeholders_are_an_error_not_rendered_text() {
        let mut variables = HashMap::new();
        variables.insert("known", "value");
        assert!(render("{{known}}", &variables).is_ok());
        assert!(matches!(
            render("{{unknown}}", &variables),
            Err(PromptError::UnknownPlaceholder(_))
        ));
        assert!(matches!(
            render("{{unclosed", &variables),
            Err(PromptError::UnknownPlaceholder(_))
        ));
    }

    #[test]
    fn skill_index_shrinks_descriptions_before_falling_back_to_names() {
        let index = vec![
            ("alpha".to_owned(), "A".repeat(80)),
            ("beta".to_owned(), "B".repeat(80)),
        ];
        let trimmed = format_skills_within_budget(&index, 80);
        assert!(trimmed.contains("- alpha:"));
        assert!(trimmed.contains('\u{2026}'));
        assert!(trimmed.chars().count() <= 80);

        let names_only = format_skills_within_budget(&index, 30);
        assert_eq!(names_only, "- alpha\n- beta");
    }

    #[test]
    fn subagent_prompts_load_per_role() {
        let explore = subagent_system("Explore", Variant::Default).expect("explore");
        // Match the structural marker, not a sentence: the role is defined by being a
        // read-only exploration brief, and its wording may be revised.
        assert!(
            explore.to_lowercase().contains("read-only"),
            "explore prompt lost its read-only marker"
        );
        let plan = subagent_system("Plan", Variant::Default).expect("plan");
        assert!(plan.contains("Critical Files for Implementation"));
        let general = subagent_system("general-purpose", Variant::Default).expect("general");
        assert!(general.contains("general-purpose subagent"));
    }
}

#[cfg(test)]
mod language_tests {
    use super::detect_language;

    #[test]
    fn detects_the_language_of_the_users_messages() {
        assert_eq!(
            detect_language("帮我看下这个项目里有多少个 crate"),
            "Chinese"
        );
        assert_eq!(
            detect_language("このプロジェクトについて教えて"),
            "Japanese"
        );
        assert_eq!(detect_language("프로젝트 크레이트 수를 알려줘"), "Korean");
        assert_eq!(
            detect_language("how many crates are in this workspace"),
            "English"
        );
    }

    #[test]
    fn english_words_inside_a_chinese_message_do_not_flip_the_language() {
        // The bug this guards: a Chinese conversation with English tool output produced
        // an English title, twice.
        assert_eq!(
            detect_language("帮我查一下 crates 目录里有多少个 Cargo.toml"),
            "Chinese"
        );
    }
}
