//! Skill discovery and indexing.
//!
//! A skill is a directory containing `SKILL.md`: YAML frontmatter between `---`
//! lines, then markdown instructions. The body stays on disk; this crate indexes
//! the metadata so the daemon can list, filter, and inject without walking the
//! tree on every turn.
//!
//! Frontmatter is parsed by hand instead of with a YAML dependency: we need
//! `name` and `description`, and every other key is preserved verbatim for the
//! author's benefit. Pulling a YAML parser for two fields would be a poor trade.

use std::path::{Path, PathBuf};

use feilian_store::Store;

pub mod bundled;

pub mod manage;

#[derive(Debug, thiserror::Error)]
pub enum SkillError {
    #[error("failed to read or write skills: {0}")]
    Io(#[from] std::io::Error),
    #[error("{path} has no frontmatter block; a skill starts with '---'")]
    MissingFrontmatter { path: PathBuf },
    #[error("{path} has no 'name' in its frontmatter")]
    MissingName { path: PathBuf },
    #[error("invalid skill input: {0}")]
    InvalidInput(String),
    #[error("skill write blocked by security scanner: {0}")]
    Security(String),
    #[error("skill `{0}` already exists")]
    AlreadyExists(String),
    #[error("skill or file not found: {0}")]
    NotFound(String),
    #[error("failed to index skills")]
    Store(#[from] feilian_store::StoreError),
}

pub type Result<T> = std::result::Result<T, SkillError>;

/// A parsed `SKILL.md`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedSkill {
    pub name: String,
    pub description: String,
    /// Frontmatter exactly as written, minus the delimiters.
    pub frontmatter: String,
    /// Markdown after the frontmatter.
    pub body: String,
    /// What the skill needs before it is worth showing the model.
    pub requires: Requires,
}

/// Conditions a skill declares before it is useful.
///
/// A skill whose requirement is unmet is left out of the prompt index: an index line for a
/// tool the user does not have costs tokens every turn and cannot be acted on.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Requires {
    /// Configuration channel, e.g. `feishu`.
    pub channel: Option<String>,
    /// Binary that must be on `PATH`, e.g. `lark-cli`.
    pub bin: Option<String>,
}

/// Read the `requires:` block out of frontmatter.
///
/// Hand-parsed like the rest of the frontmatter: two fixed keys do not justify a YAML
/// dependency, and the parser already refuses malformed files loudly.
fn parse_requires(frontmatter: &str) -> Requires {
    let mut requires = Requires::default();
    let mut inside = false;
    for line in frontmatter.lines() {
        let trimmed = line.trim_end();
        if trimmed.trim() == "requires:" {
            inside = true;
            continue;
        }
        if inside {
            if !line.starts_with(' ') && !line.starts_with('\t') {
                inside = false;
                continue;
            }
            let entry = trimmed.trim();
            if let Some(value) = entry.strip_prefix("channel:") {
                requires.channel = Some(value.trim().trim_matches(['"', '\'']).to_owned());
            } else if let Some(value) = entry.strip_prefix("bin:") {
                requires.bin = Some(value.trim().trim_matches(['"', '\'']).to_owned());
            }
        }
    }
    requires
}

/// Parse a `SKILL.md`. `path` is only used for error messages.
pub fn parse(path: &Path, content: &str) -> Result<ParsedSkill> {
    let mut lines = content.lines();
    if lines.next().map(str::trim) != Some("---") {
        return Err(SkillError::MissingFrontmatter {
            path: path.to_path_buf(),
        });
    }

    let mut frontmatter = String::new();
    let mut closed = false;
    for line in lines.by_ref() {
        if line.trim() == "---" {
            closed = true;
            break;
        }
        frontmatter.push_str(line);
        frontmatter.push('\n');
    }
    if !closed {
        return Err(SkillError::MissingFrontmatter {
            path: path.to_path_buf(),
        });
    }

    let name = frontmatter
        .lines()
        .find_map(|line| line.strip_prefix("name:"))
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToOwned::to_owned)
        .ok_or_else(|| SkillError::MissingName {
            path: path.to_path_buf(),
        })?;

    let description = frontmatter
        .lines()
        .find_map(|line| line.strip_prefix("description:"))
        .map(str::trim)
        .unwrap_or_default()
        .to_owned();

    let requires = parse_requires(&frontmatter);
    Ok(ParsedSkill {
        name,
        description,
        frontmatter,
        body: lines.collect::<Vec<_>>().join("\n"),
        requires,
    })
}

/// Find every `SKILL.md` under `root`, at `root/*/SKILL.md` or
/// `root/*/*/SKILL.md` (the category layout).
pub fn discover(root: &Path) -> Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    if !root.is_dir() {
        return Ok(found);
    }

    for entry in std::fs::read_dir(root)? {
        let entry = entry?;
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let direct = path.join("SKILL.md");
        if direct.is_file() {
            found.push(direct);
            continue;
        }
        for nested in std::fs::read_dir(&path)? {
            let candidate = nested?.path().join("SKILL.md");
            if candidate.is_file() {
                found.push(candidate);
            }
        }
    }

    found.sort();
    Ok(found)
}

/// Parse every skill under `root` and index it. Idempotent: re-running updates
/// rows instead of duplicating them.
pub fn sync(store: &Store, root: &Path) -> Result<usize> {
    let mut indexed = 0;
    for path in discover(root)? {
        let content = std::fs::read_to_string(&path)?;
        let skill = parse(&path, &content)?;
        store.upsert_skill(
            &skill.name,
            &path.display().to_string(),
            &skill.description,
            &skill.frontmatter,
        )?;
        // A bundled row's metadata belongs to the release that wrote it: overwriting it
        // here would make a bundled skill look locally authored and lose its hash.
        if skill.requires != Requires::default()
            && store.skill_source(&skill.name)?.as_deref() != Some("bundled")
        {
            store.set_skill_source(
                &skill.name,
                "local",
                skill.requires.channel.as_deref(),
                skill.requires.bin.as_deref(),
                "",
            )?;
        }
        indexed += 1;
    }
    Ok(indexed)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "---\nname: deploy\ndescription: Ship the service\nversion: 1\n---\n\n# Deploy\nRun the script.\n";

    #[test]
    fn parses_frontmatter_and_body() {
        let skill = parse(Path::new("SKILL.md"), SAMPLE).expect("parse");
        assert_eq!(skill.name, "deploy");
        assert_eq!(skill.description, "Ship the service");
        assert!(skill.frontmatter.contains("version: 1"));
        assert!(skill.body.contains("Run the script."));
    }

    #[test]
    fn a_missing_frontmatter_block_is_an_error() {
        assert!(matches!(
            parse(Path::new("SKILL.md"), "# no frontmatter"),
            Err(SkillError::MissingFrontmatter { .. })
        ));
    }

    #[test]
    fn a_skill_without_a_name_is_an_error() {
        let content = "---\ndescription: nameless\n---\nbody";
        assert!(matches!(
            parse(Path::new("SKILL.md"), content),
            Err(SkillError::MissingName { .. })
        ));
    }

    #[test]
    fn discovers_both_flat_and_category_layouts() {
        let root = std::env::temp_dir().join(format!("skills-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("flat")).expect("dir");
        std::fs::create_dir_all(root.join("cat/nested")).expect("dir");
        std::fs::write(root.join("flat/SKILL.md"), SAMPLE).expect("write");
        std::fs::write(root.join("cat/nested/SKILL.md"), SAMPLE).expect("write");

        let found = discover(&root).expect("discover");
        assert_eq!(found.len(), 2);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn syncing_is_idempotent_and_reaches_the_store() {
        let root = std::env::temp_dir().join(format!("skills-sync-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("deploy")).expect("dir");
        std::fs::write(root.join("deploy/SKILL.md"), SAMPLE).expect("write");

        let store = Store::open_in_memory().expect("store");
        assert_eq!(sync(&store, &root).expect("first"), 1);
        assert_eq!(sync(&store, &root).expect("second"), 1);

        let skills = store.list_skills(true).expect("list");
        assert_eq!(skills.len(), 1, "re-sync must update, not duplicate");
        assert_eq!(skills[0].description, "Ship the service");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_missing_directory_indexes_nothing() {
        let store = Store::open_in_memory().expect("store");
        assert_eq!(
            sync(&store, Path::new("/nonexistent/skills")).expect("sync"),
            0
        );
    }
}
