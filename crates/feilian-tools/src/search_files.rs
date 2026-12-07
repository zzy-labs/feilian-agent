//! `search_files`: fast ignore-aware glob and regex search across workspace files.

use std::future::Future;
use std::path::Path;
use std::pin::Pin;

use feilian_provider::ToolDefinition;
use ignore::WalkBuilder;
use ignore::overrides::OverrideBuilder;
use regex::RegexBuilder;
use serde_json::{Value, json};

use crate::fs_common::resolve_path;
use crate::{Tool, ToolContext, ToolOutput};

const DEFAULT_HEAD_LIMIT: usize = 100;
const MAX_MATCH_LINE_CHARS: usize = 400;

pub struct SearchFiles;

impl Tool for SearchFiles {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "search_files".to_owned(),
            description: "Fast file and content search tool that respects .gitignore.\n\n\
                          Usage:\n\
                          - ALWAYS use search_files for file discovery and text search. Do NOT invoke find, grep, or rg via exec_command.\n\
                          - Omit `pattern` to find files matching `glob` (e.g., \"**/*.rs\" or \"src/**/*.ts\").\n\
                          - Pass `pattern` for regex content search (e.g., \"fn\\s+main\", \"TODO|FIXME\").\n\
                          - Filter files with `glob` (e.g., \"*.rs\", \"crates/**/*.toml\").\n\
                          - `output_mode`: \"files_with_matches\" (default, paths only), \"content\" (matching lines with numbers), or \"count\" (match counts)."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "pattern": {
                        "type": "string",
                        "description": "Optional regex pattern to search inside files; omit to list files by glob"
                    },
                    "path": {
                        "type": "string",
                        "description": "Directory or file to search (defaults to workspace)"
                    },
                    "glob": {
                        "type": "string",
                        "description": "Optional glob filter (e.g. \"*.rs\", \"src/**/*.ts\")"
                    },
                    "output_mode": {
                        "type": "string",
                        "enum": ["files_with_matches", "content", "count"],
                        "description": "Format of results when pattern is provided"
                    },
                    "case_insensitive": {
                        "type": "boolean",
                        "description": "Case-insensitive regex search (default false)"
                    },
                    "head_limit": {
                        "type": "integer",
                        "description": "Maximum lines/files returned (default 100)",
                        "minimum": 1,
                        "maximum": 500
                    }
                }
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
            let root = arguments
                .get("path")
                .and_then(Value::as_str)
                .map(|raw| resolve_path(&ctx.workspace, raw))
                .unwrap_or_else(|| ctx.workspace.clone());

            if !root.exists() {
                return ToolOutput::error(format!(
                    "search path does not exist: {}",
                    root.display()
                ));
            }

            let pattern = arguments.get("pattern").and_then(Value::as_str);
            let glob = arguments.get("glob").and_then(Value::as_str);
            let mode = arguments
                .get("output_mode")
                .and_then(Value::as_str)
                .unwrap_or("files_with_matches");
            let case_insensitive = arguments
                .get("case_insensitive")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let limit = arguments
                .get("head_limit")
                .and_then(Value::as_u64)
                .map(|n| {
                    usize::try_from(n)
                        .unwrap_or(DEFAULT_HEAD_LIMIT)
                        .clamp(1, 500)
                })
                .unwrap_or(DEFAULT_HEAD_LIMIT);

            let regex = match pattern {
                Some(raw) if !raw.is_empty() => match RegexBuilder::new(raw)
                    .case_insensitive(case_insensitive)
                    .build()
                {
                    Ok(re) => Some(re),
                    Err(error) => return ToolOutput::error(format!("invalid regex: {error}")),
                },
                _ => None,
            };

            let files = match collect_files(&root, glob) {
                Ok(files) => files,
                Err(error) => return ToolOutput::error(error),
            };

            let Some(re) = regex else {
                let total = files.len();
                let mut lines: Vec<String> = files
                    .into_iter()
                    .take(limit)
                    .map(|p| display_rel(&ctx.workspace, &p))
                    .collect();
                if lines.is_empty() {
                    return ToolOutput::success("no matching files");
                }
                let mut out = ToolOutput::success(lines.join("\n"));
                if total > limit {
                    lines.clear();
                    out = out.with_notice(format!("showing first {limit} of {total} files"));
                }
                return out;
            };

            run_content_search(&ctx.workspace, &files, &re, mode, limit)
        })
    }
}

fn collect_files(root: &Path, glob: Option<&str>) -> Result<Vec<std::path::PathBuf>, String> {
    if root.is_file() {
        return Ok(vec![root.to_path_buf()]);
    }

    let mut builder = WalkBuilder::new(root);
    builder.hidden(false);
    if let Some(glob_pat) = glob
        && !glob_pat.is_empty()
    {
        let mut overrides = OverrideBuilder::new(root);
        overrides
            .add(glob_pat)
            .map_err(|error| format!("invalid glob pattern '{glob_pat}': {error}"))?;
        let built = overrides
            .build()
            .map_err(|error| format!("failed to compile glob '{glob_pat}': {error}"))?;
        builder.overrides(built);
    }

    let mut paths = Vec::new();
    for entry in builder.build().flatten() {
        let path = entry.path();
        if path.is_file() {
            paths.push(path.to_path_buf());
        }
    }
    paths.sort();
    Ok(paths)
}

fn run_content_search(
    workspace: &Path,
    files: &[std::path::PathBuf],
    re: &regex::Regex,
    mode: &str,
    limit: usize,
) -> ToolOutput {
    let mut results = Vec::new();
    let mut truncated = false;

    for path in files {
        let Ok(bytes) = std::fs::read(path) else {
            continue;
        };
        let probe = bytes.len().min(4096);
        if bytes[..probe].contains(&0) {
            continue;
        }
        let text = String::from_utf8_lossy(&bytes);
        let rel = display_rel(workspace, path);

        match mode {
            "count" => {
                let count = text.lines().filter(|line| re.is_match(line)).count();
                if count > 0 {
                    results.push(format!("{rel}: {count}"));
                }
            }
            "content" => {
                for (idx, line) in text.lines().enumerate() {
                    if re.is_match(line) {
                        let snippet = clip_line(line);
                        results.push(format!("{rel}:{}:{snippet}", idx + 1));
                        if results.len() >= limit {
                            truncated = true;
                            break;
                        }
                    }
                }
            }
            _ => {
                if text.lines().any(|line| re.is_match(line)) {
                    results.push(rel);
                }
            }
        }

        if results.len() >= limit {
            truncated = true;
            break;
        }
    }

    if results.is_empty() {
        return ToolOutput::success("no matches found");
    }

    let mut output = ToolOutput::success(results.join("\n"));
    if truncated {
        output = output.with_notice(format!("results capped at {limit} entries"));
    }
    output
}

fn display_rel(workspace: &Path, path: &Path) -> String {
    path.strip_prefix(workspace)
        .unwrap_or(path)
        .display()
        .to_string()
}

fn clip_line(line: &str) -> String {
    if line.chars().count() <= MAX_MATCH_LINE_CHARS {
        return line.to_owned();
    }
    let kept: String = line.chars().take(MAX_MATCH_LINE_CHARS).collect();
    format!("{kept}…")
}
