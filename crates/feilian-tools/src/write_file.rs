//! `write_file`: create a new file or overwrite an existing workspace file.

use std::future::Future;
use std::pin::Pin;

use feilian_provider::ToolDefinition;
use serde_json::{Value, json};

use crate::fs_common::{ensure_read_and_fresh, record_file_read, resolve_writable_path};
use crate::{Tool, ToolContext, ToolOutput, required_str};

pub struct WriteFile;

impl Tool for WriteFile {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "write_file".to_owned(),
            description: "Writes a file to the local filesystem inside the workspace.\n\n\
                          Usage:\n\
                          - This tool will overwrite the existing file if there is one at the provided path.\n\
                          - If this is an existing file, you MUST use read_file first to read the file's contents. \
                          This tool will fail if you did not read the file first.\n\
                          - Prefer edit_file for modifying existing files — it only sends the diff. \
                          Only use this tool to create new files or for complete rewrites.\n\
                          - NEVER create documentation files (*.md) or README files unless explicitly requested.\n\
                          - The file_path must be a distinct file path inside the workspace, not a directory."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "file_path": {
                        "type": "string",
                        "description": "Path to the file to write inside the workspace"
                    },
                    "content": {
                        "type": "string",
                        "description": "Full content to write to the file"
                    }
                },
                "required": ["file_path", "content"]
            }),
        }
    }

    fn call<'a>(
        &'a self,
        ctx: &'a ToolContext,
        arguments: Value,
    ) -> Pin<Box<dyn Future<Output = ToolOutput> + Send + 'a>> {
        Box::pin(async move {
            let raw_path = match required_str("write_file", &arguments, "file_path") {
                Ok(path) => path,
                Err(error) => return ToolOutput::error(error.to_string()),
            };
            let content = match required_str("write_file", &arguments, "content") {
                Ok(content) => content,
                Err(error) => return ToolOutput::error(error.to_string()),
            };

            let target = match resolve_writable_path(&ctx.workspace, raw_path) {
                Ok(path) => path,
                Err(reason) => return ToolOutput::error(reason),
            };

            if target.is_dir() {
                return ToolOutput::error(format!(
                    "{} is a directory; provide a file path",
                    target.display()
                ));
            }
            if target.exists()
                && let Err(reason) = ensure_read_and_fresh(ctx, &target)
            {
                return ToolOutput::error(reason);
            }

            if let Some(parent) = target.parent()
                && let Err(error) = std::fs::create_dir_all(parent)
            {
                return ToolOutput::error(format!(
                    "failed to create parent directory {}: {error}",
                    parent.display()
                ));
            }

            let existed = target.exists();
            if let Err(error) = std::fs::write(&target, content) {
                return ToolOutput::error(format!("failed to write {}: {error}", target.display()));
            }
            record_file_read(ctx, &target);

            let line_count = content.lines().count();
            let verb = if existed { "updated" } else { "created" };
            ToolOutput::success(format!(
                "{verb} {} ({line_count} lines, {} bytes)",
                target.display(),
                content.len()
            ))
        })
    }
}
