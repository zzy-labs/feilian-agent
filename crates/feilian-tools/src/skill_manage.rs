//! `skill_manage`: create, edit, patch, toggle, or remove user skills.

use std::future::Future;
use std::path::Path;
use std::pin::Pin;

use feilian_provider::ToolDefinition;
use feilian_skills::manage::{
    create_skill, delete_skill, edit_skill, patch_skill, remove_supporting_file,
    write_supporting_file,
};
use serde_json::{Value, json};

use crate::{Tool, ToolContext, ToolOutput, required_str};

pub struct SkillManage;

impl Tool for SkillManage {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "skill_manage".to_owned(),
            description: "Create, update, enable/disable, or delete reusable skills under your \
                          Feilian skills directory. Capture non-obvious workflows you discovered so \
                          future sessions can reuse them with `skill_view`.\n\n\
                          Every write is scanned for unsafe instructions or leaked secrets before \
                          being saved or indexed."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": [
                            "create",
                            "edit",
                            "patch",
                            "enable",
                            "disable",
                            "write_file",
                            "remove_file",
                            "delete"
                        ]
                    },
                    "name": {
                        "type": "string",
                        "description": "Skill slug (lowercase ASCII, digits, `-`, `_`)"
                    },
                    "description": {
                        "type": "string",
                        "description": "One-line trigger description (required for create)"
                    },
                    "content": {
                        "type": "string",
                        "description": "Markdown skill instructions or supporting file content"
                    },
                    "file": {
                        "type": "string",
                        "description": "Supporting path (references/, scripts/, templates/, or assets/)"
                    },
                    "old_string": { "type": "string", "description": "Text to replace in patch" },
                    "new_string": { "type": "string", "description": "Replacement text in patch" },
                    "replace_all": { "type": "boolean", "description": "Replace every match in patch" }
                },
                "required": ["action", "name"]
            }),
        }
    }

    fn call<'a>(
        &'a self,
        ctx: &'a ToolContext,
        arguments: Value,
    ) -> Pin<Box<dyn Future<Output = ToolOutput> + Send + 'a>> {
        Box::pin(async move {
            let action = match req(&arguments, "action") {
                Ok(v) => v,
                Err(err) => return err,
            };
            let name = match req(&arguments, "name") {
                Ok(v) => v,
                Err(err) => return err,
            };

            match action {
                "enable" => return set_enabled(ctx, name, true),
                "disable" => return set_enabled(ctx, name, false),
                _ => {}
            }

            let Some(skills_dir) = ctx.skills_dir.as_deref() else {
                return ToolOutput::error("skills directory is not configured for this session");
            };

            match action {
                "create" => handle_create(ctx, skills_dir, name, &arguments),
                "edit" => handle_edit(ctx, skills_dir, name, &arguments),
                "patch" => handle_patch(ctx, skills_dir, name, &arguments),
                "write_file" => handle_write_file(ctx, skills_dir, name, &arguments),
                "remove_file" => handle_remove_file(ctx, skills_dir, name, &arguments),
                "delete" => match delete_skill(&ctx.store, skills_dir, name) {
                    Ok(()) => ToolOutput::success(format!("deleted skill `{name}`")),
                    Err(error) => ToolOutput::error(error.to_string()),
                },
                other => ToolOutput::error(format!("unknown skill_manage action: {other}")),
            }
        })
    }
}

fn req<'a>(arguments: &'a Value, field: &str) -> Result<&'a str, ToolOutput> {
    required_str("skill_manage", arguments, field).map_err(|err| ToolOutput::error(err.to_string()))
}

fn set_enabled(ctx: &ToolContext, name: &str, enabled: bool) -> ToolOutput {
    match ctx.store.skill(name) {
        Ok(Some(_)) => match ctx.store.set_skill_enabled(name, enabled) {
            Ok(()) => ToolOutput::success(format!(
                "{} skill `{name}`",
                if enabled { "enabled" } else { "disabled" }
            )),
            Err(error) => ToolOutput::error(format!("failed to update skill: {error}")),
        },
        Ok(None) => ToolOutput::error(format!("no skill named `{name}`")),
        Err(error) => ToolOutput::error(format!("failed to query skill: {error}")),
    }
}

fn handle_create(
    ctx: &ToolContext,
    skills_dir: &Path,
    name: &str,
    arguments: &Value,
) -> ToolOutput {
    let description = match req(arguments, "description") {
        Ok(v) => v,
        Err(err) => return err,
    };
    let content = match req(arguments, "content") {
        Ok(v) => v,
        Err(err) => return err,
    };
    match create_skill(&ctx.store, skills_dir, name, description, content) {
        Ok(path) => ToolOutput::success(format!("created skill `{name}` at {}", path.display())),
        Err(error) => ToolOutput::error(error.to_string()),
    }
}

fn handle_edit(ctx: &ToolContext, skills_dir: &Path, name: &str, arguments: &Value) -> ToolOutput {
    let description = arguments.get("description").and_then(Value::as_str);
    let content = match req(arguments, "content") {
        Ok(v) => v,
        Err(err) => return err,
    };
    match edit_skill(&ctx.store, skills_dir, name, description, content) {
        Ok(path) => ToolOutput::success(format!("updated skill `{name}` at {}", path.display())),
        Err(error) => ToolOutput::error(error.to_string()),
    }
}

fn handle_patch(ctx: &ToolContext, skills_dir: &Path, name: &str, arguments: &Value) -> ToolOutput {
    let file = arguments
        .get("file")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let old_string = match req(arguments, "old_string") {
        Ok(v) => v,
        Err(err) => return err,
    };
    let new_string = arguments
        .get("new_string")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let replace_all = arguments
        .get("replace_all")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    match patch_skill(
        &ctx.store,
        skills_dir,
        name,
        file,
        old_string,
        new_string,
        replace_all,
    ) {
        Ok(path) => ToolOutput::success(format!("patched `{name}` ({})", path.display())),
        Err(error) => ToolOutput::error(error.to_string()),
    }
}

fn handle_write_file(
    ctx: &ToolContext,
    skills_dir: &Path,
    name: &str,
    arguments: &Value,
) -> ToolOutput {
    let file = match req(arguments, "file") {
        Ok(v) => v,
        Err(err) => return err,
    };
    let content = match req(arguments, "content") {
        Ok(v) => v,
        Err(err) => return err,
    };
    match write_supporting_file(&ctx.store, skills_dir, name, file, content) {
        Ok(path) => ToolOutput::success(format!("wrote {}", path.display())),
        Err(error) => ToolOutput::error(error.to_string()),
    }
}

fn handle_remove_file(
    ctx: &ToolContext,
    skills_dir: &Path,
    name: &str,
    arguments: &Value,
) -> ToolOutput {
    let file = match req(arguments, "file") {
        Ok(v) => v,
        Err(err) => return err,
    };
    match remove_supporting_file(&ctx.store, skills_dir, name, file) {
        Ok(()) => ToolOutput::success(format!("removed supporting file `{file}` from `{name}`")),
        Err(error) => ToolOutput::error(error.to_string()),
    }
}
