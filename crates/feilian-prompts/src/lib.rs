//! Prompt management.
//!
//! Prompts are files, not string literals: they are diffable, reviewable, and
//! snapshot-tested. Two ideas are borrowed from Claude Code's implementation and
//! are worth stating because they shape this crate:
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

    Ok(Rendered {
        sections: vec![
            Section {
                name: "identity",
                text: render(&load("system", variant)?, &variables)?,
                cacheable: true,
            },
            Section {
                name: "environment",
                text: render(&load("environment", Variant::Default)?, &variables)?,
                cacheable: false,
            },
        ],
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

/// Render the skill index: one line per enabled skill.
pub fn skills(index: &[(String, String)], variant: Variant) -> Result<Rendered> {
    let mut variables = HashMap::new();
    let rendered_entries = index
        .iter()
        .map(|(name, description)| {
            if description.is_empty() {
                format!("- {name}")
            } else {
                format!("- {name}: {description}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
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
        }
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
        assert!(
            anthropic.sections[0]
                .text
                .contains("Never describe a tool call")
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
}
