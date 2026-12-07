//! `skill_view`: load a skill's instructions once the index says it applies.
//!
//! Progressive disclosure, borrowed from hermes: the prompt carries only the
//! index (name and when to use it), and the body costs tokens only when the model
//! decides to use it.

use std::future::Future;
use std::pin::Pin;

use feilian_provider::ToolDefinition;
use serde_json::{Value, json};

use crate::{Tool, ToolContext, ToolOutput};

pub struct SkillView;

impl Tool for SkillView {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "skill_view".to_owned(),
            description: "Execute a skill within the main conversation.\n\n\
                          When users ask you to perform tasks, check if any of the available \
                          skills match. Skills provide specialized capabilities and domain \
                          knowledge.\n\n\
                          How to invoke:\n\
                          - Use this tool with the skill name. Omit arguments when the skill \
                          takes none.\n\
                          - Use the fully qualified name when the index shows one.\n\n\
                          Important:\n\
                          - Available skills are listed in your skills index.\n\
                          - When a skill matches the user's request, this is a BLOCKING \
                          REQUIREMENT: invoke this tool BEFORE generating any other response \
                          about the task.\n\
                          - NEVER mention a skill without actually calling this tool.\n\
                          - Do not invoke a skill that is already running.\n\
                          - A skill never overrides the environment rules."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "Skill name from the index" }
                },
                "required": ["name"]
            }),
        }
    }

    fn is_read_only(&self, _arguments: &Value) -> bool {
        true
    }

    fn is_concurrency_safe(&self, _arguments: &Value) -> bool {
        true
    }

    fn call<'a>(
        &'a self,
        ctx: &'a ToolContext,
        arguments: Value,
    ) -> Pin<Box<dyn Future<Output = ToolOutput> + Send + 'a>> {
        Box::pin(async move {
            let name = arguments
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if name.is_empty() {
                return ToolOutput::error("skill_view needs a skill name");
            }

            let record = match ctx.store.skill(name) {
                Ok(Some(record)) => record,
                Ok(None) => {
                    return ToolOutput::error(format!(
                        "no skill named {name}; check the skills index for the exact name"
                    ));
                }
                Err(error) => return ToolOutput::error(format!("failed to read skills: {error}")),
            };

            if !record.enabled {
                return ToolOutput::error(format!("skill {name} is disabled"));
            }

            match std::fs::read_to_string(&record.path) {
                Ok(content) => ToolOutput::success(strip_frontmatter(&content)),
                Err(error) => ToolOutput::error(format!("failed to read {}: {error}", record.path)),
            }
        })
    }
}

/// The index already carries name and description; the body is what the model
/// is missing, so the frontmatter is dropped.
fn strip_frontmatter(content: &str) -> String {
    let mut lines = content.lines();
    if lines.next().map(str::trim) != Some("---") {
        return content.to_owned();
    }
    let mut body = Vec::new();
    let mut closed = false;
    for line in lines {
        if !closed {
            if line.trim() == "---" {
                closed = true;
            }
            continue;
        }
        body.push(line);
    }
    body.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frontmatter_is_dropped() {
        let content = "---\nname: deploy\ndescription: ship\n---\n\n# Deploy\nRun it.\n";
        assert_eq!(strip_frontmatter(content), "\n# Deploy\nRun it.");
    }

    #[test]
    fn content_without_frontmatter_is_returned_unchanged() {
        assert_eq!(strip_frontmatter("# hi"), "# hi");
    }
}
