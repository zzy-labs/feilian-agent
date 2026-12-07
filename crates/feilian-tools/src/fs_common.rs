//! Shared filesystem path checks and read-before-write state tracking.

use std::path::{Component, Path, PathBuf};
use std::time::SystemTime;

use crate::ToolContext;

/// Resolve `raw_path` relative to `workspace` when not already absolute.
pub(crate) fn resolve_path(workspace: &Path, raw_path: &str) -> PathBuf {
    let candidate = Path::new(raw_path);
    if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        workspace.join(candidate)
    }
}

/// Resolve a path for writing/editing and ensure it stays inside `workspace`.
///
/// Canonicalizes existing prefixes so symlinks and `..` cannot escape the
/// workspace even when targeting a not-yet-created nested file.
pub(crate) fn resolve_writable_path(workspace: &Path, raw_path: &str) -> Result<PathBuf, String> {
    let root = std::fs::canonicalize(workspace)
        .map_err(|error| format!("cannot resolve workspace {}: {error}", workspace.display()))?;
    let candidate = resolve_path(&root, raw_path);
    let normalized = normalize_lexical(&candidate)?;

    // Walk up until an existing ancestor is found, canonicalize it, and verify
    // it stays within the canonical workspace root.
    let mut existing = normalized.as_path();
    let mut remainder = Vec::new();
    while !existing.exists() {
        let Some(name) = existing.file_name() else {
            return Err(format!("invalid path: {raw_path}"));
        };
        remainder.push(name.to_os_string());
        let Some(parent) = existing.parent() else {
            return Err(format!("path escapes workspace: {raw_path}"));
        };
        existing = parent;
    }

    let mut canonical = std::fs::canonicalize(existing)
        .map_err(|error| format!("cannot resolve path {}: {error}", existing.display()))?;
    for part in remainder.into_iter().rev() {
        canonical.push(part);
    }

    if !canonical.starts_with(&root) {
        return Err(format!(
            "refusing to write outside workspace ({}): {}",
            root.display(),
            canonical.display()
        ));
    }
    Ok(canonical)
}

fn normalize_lexical(path: &Path) -> Result<PathBuf, String> {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Prefix(prefix) => out.push(prefix.as_os_str()),
            Component::RootDir => out.push("/"),
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    return Err(format!("invalid parent traversal in {}", path.display()));
                }
            }
            Component::Normal(part) => out.push(part),
        }
    }
    Ok(out)
}

pub(crate) fn canonical_or_lexical(path: &Path) -> PathBuf {
    std::fs::canonicalize(path)
        .unwrap_or_else(|_| normalize_lexical(path).unwrap_or_else(|_| path.to_path_buf()))
}

/// Record that `path` was read with its current modified timestamp.
pub(crate) fn record_file_read(ctx: &ToolContext, path: &Path) {
    let canonical = canonical_or_lexical(path);
    let modified = std::fs::metadata(&canonical)
        .and_then(|m| m.modified())
        .ok();
    if let Ok(mut guard) = ctx.read_files.lock() {
        guard.insert(canonical, modified);
    }
}

/// Enforce read-before-write/edit and check for external modifications since
/// the last `read_file`.
pub(crate) fn ensure_read_and_fresh(ctx: &ToolContext, path: &Path) -> Result<(), String> {
    let canonical = canonical_or_lexical(path);
    let recorded: Option<Option<SystemTime>> = ctx
        .read_files
        .lock()
        .ok()
        .and_then(|guard| guard.get(&canonical).copied());

    let Some(recorded_mtime) = recorded else {
        return Err(
            "File has not been read yet. Read it first with read_file before editing or overwriting it."
                .to_owned(),
        );
    };

    if let (Some(prev), Ok(meta)) = (recorded_mtime, std::fs::metadata(&canonical))
        && let Ok(current) = meta.modified()
        && current != prev
    {
        return Err(
            "File has been modified on disk since it was read. Re-read it with read_file before editing."
                .to_owned(),
        );
    }
    Ok(())
}
