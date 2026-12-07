//! `read_file`: read a file from the local filesystem with line numbers.

use std::future::Future;
use std::pin::Pin;

use feilian_provider::ToolDefinition;
use serde_json::{Value, json};

use crate::fs_common::{record_file_read, resolve_path};
use crate::{Tool, ToolContext, ToolOutput, required_str};

const DEFAULT_LINE_LIMIT: usize = 2000;
const MAX_LINE_CHARS: usize = 2000;
const MAX_TOTAL_CHARS: usize = 40_000;

pub struct ReadFile;

impl Tool for ReadFile {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "read_file".to_owned(),
            description: "Reads a file from the local filesystem. You can access any file directly by using this tool.\n\n\
                          Usage:\n\
                          - The file_path parameter can be an absolute path or relative to the workspace.\n\
                          - By default, it reads up to 2000 lines starting from the beginning of the file.\n\
                          - You can optionally specify a line offset and limit (especially handy for long files), \
                          or read the whole file by omitting these parameters.\n\
                          - When you already know which part of the file you need, only read that part.\n\
                          - Results are returned using cat -n format, with line numbers starting at 1.\n\
                          - This tool can only read files, not directories. To inspect a directory, use search_files or exec_command.\n\
                          - If a file exists but has empty contents you will receive a system reminder notice."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "file_path": {
                        "type": "string",
                        "description": "Path to the file to read"
                    },
                    "offset": {
                        "type": "integer",
                        "description": "1-based line number to start reading from",
                        "minimum": 1
                    },
                    "limit": {
                        "type": "integer",
                        "description": "Maximum number of lines to read (default 2000)",
                        "minimum": 1
                    }
                },
                "required": ["file_path"]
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
            let raw_path = match required_str("read_file", &arguments, "file_path") {
                Ok(path) => path,
                Err(error) => return ToolOutput::error(error.to_string()),
            };
            let offset = arguments
                .get("offset")
                .and_then(Value::as_u64)
                .map(|n| usize::try_from(n).unwrap_or(usize::MAX).max(1))
                .unwrap_or(1);
            let limit = arguments
                .get("limit")
                .and_then(Value::as_u64)
                .map(|n| usize::try_from(n).unwrap_or(DEFAULT_LINE_LIMIT).max(1))
                .unwrap_or(DEFAULT_LINE_LIMIT);

            let path = resolve_path(&ctx.workspace, raw_path);
            let meta = match std::fs::metadata(&path) {
                Ok(meta) => meta,
                Err(error) => {
                    return ToolOutput::error(format!("cannot stat {}: {error}", path.display()));
                }
            };
            if meta.is_dir() {
                return ToolOutput::error(format!(
                    "{} is a directory; use search_files or exec_command instead",
                    path.display()
                ));
            }

            let bytes = match std::fs::read(&path) {
                Ok(bytes) => bytes,
                Err(error) => {
                    return ToolOutput::error(format!(
                        "failed to read {}: {error}",
                        path.display()
                    ));
                }
            };

            let probe_len = bytes.len().min(8192);
            if bytes[..probe_len].contains(&0) {
                return ToolOutput::error(format!(
                    "{} appears to be a binary file",
                    path.display()
                ));
            }

            let text = String::from_utf8_lossy(&bytes);
            record_file_read(ctx, &path);

            if text.is_empty() {
                return ToolOutput::success("")
                    .with_notice("the file exists, but has empty contents");
            }

            let lines: Vec<&str> = text.lines().collect();
            let start_idx = offset.saturating_sub(1);
            if start_idx >= lines.len() {
                return ToolOutput::success("").with_notice(format!(
                    "offset {offset} is beyond end of file ({} lines)",
                    lines.len()
                ));
            }

            let end_idx = (start_idx.saturating_add(limit)).min(lines.len());
            let mut out = String::new();
            let mut truncated = end_idx < lines.len();

            for (idx, line) in lines[start_idx..end_idx].iter().enumerate() {
                let line_num = start_idx + idx + 1;
                let formatted = format_line(line_num, line);
                if out.len() + formatted.len() > MAX_TOTAL_CHARS {
                    truncated = true;
                    break;
                }
                out.push_str(&formatted);
                out.push('\n');
            }

            let mut result = ToolOutput::success(out);
            if truncated {
                result = result.with_notice(format!(
                    "showing lines {offset}.. of {}; pass offset/limit to read further",
                    lines.len()
                ));
            }
            result
        })
    }
}

fn format_line(line_num: usize, line: &str) -> String {
    if line.chars().count() <= MAX_LINE_CHARS {
        return format!("{line_num:>6}\t{line}");
    }
    let kept: String = line.chars().take(MAX_LINE_CHARS).collect();
    format!("{line_num:>6}\t{kept}… [line truncated]")
}
