//! Bundled skills: embedded at build time, released to the skills directory at startup.
//!
//! The bytes live in the binary's read-only data and are never copied to the heap; a skill
//! is read from here and written to disk once, then read from disk like any other skill.
//!
//! Three-way release rule, and the third case is the one that matters:
//!
//! - the file does not exist → write it
//! - the file matches what we released last time → update it
//! - the file was edited by the user → leave it alone
//!
//! Silently overwriting someone's fix is worse than shipping a stale skill, so a modified
//! file wins and the report says so.

use std::path::{Path, PathBuf};

use include_dir::{Dir, include_dir};

use crate::parse;

static SKILLS: Dir<'_> = include_dir!("$CARGO_MANIFEST_DIR/../../skills");

/// What a release did, so startup can say it out loud.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct ReleaseReport {
    pub written: Vec<String>,
    pub updated: Vec<String>,
    /// Skills the user edited; their file was left untouched.
    pub kept_user_edited: Vec<String>,
}

impl ReleaseReport {
    pub fn touched_anything(&self) -> bool {
        !self.written.is_empty() || !self.updated.is_empty()
    }
}

/// Stable content hash for change detection.
///
/// FNV-1a rather than `DefaultHasher`: the value is persisted in the database and
/// `DefaultHasher` is explicitly not stable across Rust releases, so an upgrade would
/// make every bundled skill look user-edited. This is change detection, not security, so
/// a small stable hash is the right size.
pub fn content_hash(bytes: &[u8]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// Every embedded skill as `(name, SKILL.md contents)`.
pub fn embedded() -> Vec<(String, String)> {
    let mut found = Vec::new();
    for skill in SKILLS.dirs() {
        collect(skill, &mut found);
    }
    found
}

/// Walk one level of nesting so the flat and the category layout both work.
fn collect(dir: &Dir<'_>, found: &mut Vec<(String, String)>) {
    // `Dir::get_file` resolves against the tree root, not against `dir`, so the file is
    // found by walking this directory's own entries.
    let entry = dir.files().find(|file| file.path().ends_with("SKILL.md"));
    if let Some(file) = entry
        && let Some(content) = file.contents_utf8()
        && let Some(name) = dir.path().file_name().and_then(|name| name.to_str())
    {
        found.push((name.to_owned(), content.to_owned()));
        return;
    }
    for nested in dir.dirs() {
        collect(nested, found);
    }
}

/// Write the embedded skills into `root`, respecting local edits.
///
/// `known_hashes` maps a skill name to the hash we wrote last time; an on-disk file whose
/// hash equals it has not been touched since.
pub fn release(
    root: &Path,
    known_hashes: &dyn Fn(&str) -> Option<String>,
) -> Result<ReleaseReport, std::io::Error> {
    let mut report = ReleaseReport::default();
    for (name, content) in embedded() {
        let directory = root.join(&name);
        let path = directory.join("SKILL.md");
        let incoming = content_hash(content.as_bytes());

        if path.exists() {
            let existing = std::fs::read_to_string(&path).unwrap_or_default();
            let existing_hash = content_hash(existing.as_bytes());
            let untouched_since_release = known_hashes(&name).as_deref() == Some(&existing_hash);
            if !untouched_since_release {
                report.kept_user_edited.push(name);
                continue;
            }
            if existing_hash == incoming {
                continue;
            }
            std::fs::write(&path, &content)?;
            report.updated.push(name);
            continue;
        }

        std::fs::create_dir_all(&directory)?;
        std::fs::write(&path, &content)?;
        report.written.push(name);
    }
    Ok(report)
}

/// Metadata for every embedded skill, ready for the store after a sync.
pub fn metadata() -> Vec<(String, Option<String>, Option<String>, String)> {
    embedded()
        .into_iter()
        .map(|(name, content)| {
            let requires = parse(Path::new("SKILL.md"), &content)
                .map(|skill| skill.requires)
                .unwrap_or_default();
            (
                name,
                requires.channel,
                requires.bin,
                content_hash(content.as_bytes()),
            )
        })
        .collect()
}

/// Where the embedded skills live on disk, for tests and diagnostics.
pub fn target_path(root: &Path, name: &str) -> PathBuf {
    root.join(name).join("SKILL.md")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    fn root() -> PathBuf {
        // Tests run in parallel threads of one process, so the process id alone would make
        // them share a directory and race.
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let slot = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("bundled-skills-{}-{slot}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("dir");
        path
    }

    #[test]
    fn first_release_writes_every_skill() {
        let root = root();
        let report = release(&root, &|_| None).expect("release");
        assert!(!report.written.is_empty());
        assert!(report.kept_user_edited.is_empty());
        for (name, _) in embedded() {
            assert!(target_path(&root, &name).exists(), "{name} not written");
        }
    }

    #[test]
    fn an_untouched_skill_is_left_alone_on_second_release() {
        let root = root();
        release(&root, &|_| None).expect("first");
        let report = release(&root, &|name| {
            // The store remembers what we released, which equals what is on disk.
            let path = target_path(&root, name);
            std::fs::read_to_string(path)
                .ok()
                .map(|c| content_hash(c.as_bytes()))
        })
        .expect("second");
        assert!(report.written.is_empty());
        assert!(report.updated.is_empty());
        assert!(report.kept_user_edited.is_empty());
    }

    #[test]
    fn a_user_edited_skill_is_never_overwritten() {
        let root = root();
        release(&root, &|_| None).expect("first");
        let (name, _) = embedded().first().expect("a skill").clone();
        let path = target_path(&root, &name);
        std::fs::write(&path, "---\nname: x\ndescription: local fix\n---\n").expect("edit");

        // The store still has the hash of what we released, so the file is now edited.
        let released_hash = embedded()
            .iter()
            .find(|(candidate, _)| candidate == &name)
            .map(|(_, content)| content_hash(content.as_bytes()));

        let report = release(&root, &|candidate| {
            (candidate == name).then(|| released_hash.clone()).flatten()
        })
        .expect("second");
        assert!(report.kept_user_edited.contains(&name));
        let kept = std::fs::read_to_string(&path).expect("read");
        assert!(kept.contains("local fix"), "the edit was overwritten");
    }

    #[test]
    fn the_hash_is_stable_and_differs_on_change() {
        assert_eq!(content_hash(b"abc"), content_hash(b"abc"));
        assert_ne!(content_hash(b"abc"), content_hash(b"abd"));
        assert_eq!(content_hash(b"").len(), 16);
    }
}
