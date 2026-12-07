//! `edit_file`: exact string replacement in an existing workspace file.

use std::future::Future;
use std::pin::Pin;

use feilian_provider::ToolDefinition;
use serde_json::{Value, json};

use crate::fs_common::{ensure_read_and_fresh, record_file_read, resolve_writable_path};
use crate::{Tool, ToolContext, ToolOutput, required_str};

pub struct EditFile;

impl Tool for EditFile {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "edit_file".to_owned(),
            description: "Performs exact string replacements in workspace files.\n\n\
                          Usage:\n\
                          - You must use read_file at least once in the conversation before editing. \
                          This tool will error if you attempt an edit without reading the file.\n\
                          - When editing text from read_file output, preserve exact indentation (tabs/spaces) \
                          as it appears AFTER the line number + tab prefix. Never include the line number prefix in old_string or new_string.\n\
                          - ALWAYS prefer editing existing files over creating new files.\n\
                          - The edit will FAIL if old_string is not unique in the file. Provide more surrounding context \
                          to make it unique, or set replace_all: true to replace every occurrence.\n\
                          - The file_path must point to an existing file inside the workspace, not a directory."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "file_path": {
                        "type": "string",
                        "description": "Path to the file to edit inside the workspace"
                    },
                    "old_string": {
                        "type": "string",
                        "description": "Exact text to replace"
                    },
                    "new_string": {
                        "type": "string",
                        "description": "Replacement text"
                    },
                    "replace_all": {
                        "type": "boolean",
                        "description": "Replace all occurrences of old_string (default false)"
                    }
                },
                "required": ["file_path", "old_string", "new_string"]
            }),
        }
    }

    fn call<'a>(
        &'a self,
        ctx: &'a ToolContext,
        arguments: Value,
    ) -> Pin<Box<dyn Future<Output = ToolOutput> + Send + 'a>> {
        Box::pin(async move {
            let raw_path = match required_str("edit_file", &arguments, "file_path") {
                Ok(path) => path,
                Err(error) => return ToolOutput::error(error.to_string()),
            };
            let old_string = match required_str("edit_file", &arguments, "old_string") {
                Ok(text) => text,
                Err(error) => return ToolOutput::error(error.to_string()),
            };
            let new_string = match required_str("edit_file", &arguments, "new_string") {
                Ok(text) => text,
                Err(error) => return ToolOutput::error(error.to_string()),
            };
            let replace_all = arguments
                .get("replace_all")
                .and_then(Value::as_bool)
                .unwrap_or(false);

            if old_string.is_empty() {
                return ToolOutput::error("old_string must not be empty");
            }
            if old_string == new_string {
                return ToolOutput::error(
                    "new_string and old_string are identical; no changes to make",
                );
            }

            let target = match resolve_writable_path(&ctx.workspace, raw_path) {
                Ok(path) => path,
                Err(reason) => return ToolOutput::error(reason),
            };
            if target.is_dir() {
                return ToolOutput::error(format!("{} is a directory", target.display()));
            }
            if !target.exists() {
                return ToolOutput::error(format!(
                    "file does not exist: {}; use write_file to create new files",
                    target.display()
                ));
            }
            if let Err(reason) = ensure_read_and_fresh(ctx, &target) {
                return ToolOutput::error(reason);
            }

            let existing = match std::fs::read_to_string(&target) {
                Ok(text) => text,
                Err(error) => {
                    return ToolOutput::error(format!(
                        "failed to read {}: {error}",
                        target.display()
                    ));
                }
            };

            let count = existing.matches(old_string).count();
            if count == 0 {
                return ToolOutput::error(format!(
                    "old_string not found in {}; verify exact whitespace and indentation",
                    target.display()
                ));
            }
            if count > 1 && !replace_all {
                return ToolOutput::error(format!(
                    "found {count} matches for old_string in {}; provide more context or pass replace_all: true",
                    target.display()
                ));
            }

            let updated = if replace_all {
                existing.replace(old_string, new_string)
            } else {
                existing.replacen(old_string, new_string, 1)
            };

            if let Err(error) = std::fs::write(&target, &updated) {
                return ToolOutput::error(format!("failed to write {}: {error}", target.display()));
            }
            record_file_read(ctx, &target);

            let old_lines = old_string.lines().count();
            let new_lines = new_string.lines().count();
            ToolOutput::success(format!(
                "edited {} ({count} replacement(s); -{old_lines}/+{new_lines} lines)",
                target.display()
            ))
        })
    }
}
