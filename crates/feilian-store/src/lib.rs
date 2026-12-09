//! Persistence for Feilian: SQLite plus FTS5.
//!
//! The daemon is the only writer (AGENTS.md invariant 5), so the store keeps a
//! single connection behind a mutex and exposes synchronous repository methods.
//! Async callers wrap these in `spawn_blocking`; keeping the API synchronous is
//! what stops a `MutexGuard` from being held across an `await`.
//!
//! SQL lives in this crate only. Every other crate calls these methods.

// This crate is the sanctioned place to open SQLite connections; every other
// crate is blocked from doing so by `clippy.toml`.
#![allow(clippy::disallowed_methods)]

use std::path::Path;
use std::sync::{Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OptionalExtension, params};
use uuid::Uuid;

mod im;
mod plans;
mod sessions;
mod tool_calls;

pub use im::ImBinding;
pub use tool_calls::ToolCallRecord;

/// Numbered schema migrations. Append only; never edit one that has shipped.
const MIGRATIONS: &[(i64, &str)] = &[
    (1, include_str!("../migrations/001_init.sql")),
    (2, include_str!("../migrations/002_plans.sql")),
    (3, include_str!("../migrations/003_im_bindings.sql")),
    (4, include_str!("../migrations/004_session_titles.sql")),
    (5, include_str!("../migrations/005_session_pin.sql")),
    (6, include_str!("../migrations/006_skill_sources.sql")),
];

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("sqlite error")]
    Sqlite(#[from] rusqlite::Error),
    #[error("failed to prepare the database directory")]
    Io(#[from] std::io::Error),
    #[error("the store lock was poisoned by a panic")]
    Poisoned,
    #[error("session {0} does not exist")]
    SessionNotFound(String),
    /// A workspace path that is not a directory. Reported before a turn starts rather
    /// than failing inside the sandbox, where it reads like a sandbox bug.
    #[error("workspace is not a directory: {0}")]
    InvalidWorkspace(String),
}

pub type Result<T> = std::result::Result<T, StoreError>;

/// A conversation. Compaction and subagents create child sessions, so `parent_id`
/// is part of the identity rather than an afterthought.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    pub id: String,
    pub title: String,
    pub cwd: String,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub parent_id: Option<String>,
    pub archived: bool,
    /// When this session was pinned, if it is. Newer pins sort first.
    pub pinned_at: Option<i64>,
    pub created_at: i64,
    pub updated_at: i64,
}

/// Fields required to open a new session.
pub struct NewSession {
    pub title: String,
    pub cwd: String,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub parent_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub id: String,
    pub seq: i64,
    pub role: String,
    pub content: String,
    pub created_at: i64,
}

/// A skill as the index sees it. The body lives on disk; this is metadata so the
/// daemon can list, filter, and inject without walking the filesystem.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillRecord {
    pub name: String,
    pub path: String,
    pub description: String,
    /// Raw YAML frontmatter, kept verbatim: unknown keys belong to the author.
    pub frontmatter: String,
    pub enabled: bool,
    pub updated_at: i64,
    /// `bundled` when released from the binary, `local` when the user wrote it.
    pub source: String,
    /// Channel this skill needs configured before it is worth showing the model.
    pub requires_channel: Option<String>,
    /// Binary this skill needs on PATH.
    pub requires_bin: Option<String>,
    /// Hash of the content this row was last written with; a mismatch with the file on
    /// disk means the user edited a bundled skill.
    pub content_hash: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchHit {
    pub session_id: String,
    pub message_id: String,
    pub snippet: String,
}

pub struct Store {
    conn: Mutex<Connection>,
}

impl Store {
    /// Open (or create) the database at `path`, applying migrations.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        Self::prepare(&mut conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    /// In-memory store for tests and throwaway sessions.
    pub fn open_in_memory() -> Result<Self> {
        let mut conn = Connection::open_in_memory()?;
        Self::prepare(&mut conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn prepare(conn: &mut Connection) -> Result<()> {
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        migrate(conn)
    }

    fn conn(&self) -> Result<MutexGuard<'_, Connection>> {
        self.conn.lock().map_err(|_| StoreError::Poisoned)
    }

    /// Open a session. The caller supplies the title; an id is generated here so
    /// no other crate needs to know how ids are shaped.
    pub fn create_session(&self, new: NewSession) -> Result<Session> {
        let now = now_ms();
        let session = Session {
            id: new_id(),
            title: new.title,
            cwd: new.cwd,
            provider: new.provider,
            model: new.model,
            parent_id: new.parent_id,
            archived: false,
            pinned_at: None,
            created_at: now,
            updated_at: now,
        };

        let conn = self.conn()?;
        conn.execute(
            "INSERT INTO sessions (id, title, cwd, provider, model, parent_id, archived, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, ?7, ?8)",
            params![
                session.id,
                session.title,
                session.cwd,
                session.provider,
                session.model,
                session.parent_id,
                session.created_at,
                session.updated_at,
            ],
        )?;
        Ok(session)
    }

    pub fn session(&self, id: &str) -> Result<Option<Session>> {
        let conn = self.conn()?;
        let session = conn
            .query_row(
                "SELECT id, title, cwd, provider, model, parent_id, archived, pinned_at, created_at, updated_at
                 FROM sessions WHERE id = ?1",
                [id],
                row_to_session,
            )
            .optional()?;
        Ok(session)
    }

    /// Most recently updated root sessions first. Archived and child sessions are excluded.
    pub fn list_sessions(&self, limit: u32, include_archived: bool) -> Result<Vec<Session>> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, title, cwd, provider, model, parent_id, archived, pinned_at, created_at, updated_at
             FROM sessions
             WHERE (archived = 0 OR ?2) AND parent_id IS NULL
             ORDER BY (pinned_at IS NOT NULL) DESC, pinned_at DESC, updated_at DESC
             LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit, i64::from(include_archived)], row_to_session)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Rewrite placeholder working directories to an absolute default.
    ///
    /// Sessions created before the daemon understood `.` as "no preference" stored it
    /// verbatim, so their workspace silently followed wherever the daemon was started.
    /// Resolving them once, at startup, makes an old session behave the way it did when
    /// it was created.
    pub fn migrate_placeholder_cwds(&self, placeholders: &[&str], target: &str) -> Result<usize> {
        let conn = self.conn()?;
        let mut updated = 0;
        for placeholder in placeholders {
            updated += conn.execute(
                "UPDATE sessions SET cwd = ?1 WHERE cwd = ?2",
                params![target, placeholder],
            )?;
        }
        Ok(updated)
    }

    /// Pin or unpin. Pinned sessions sort first, newest pin first.
    pub fn set_pinned(&self, id: &str, pinned: bool) -> Result<()> {
        let conn = self.conn()?;
        let value: Option<i64> = pinned.then(now_ms);
        let changed = conn.execute(
            "UPDATE sessions SET pinned_at = ?1 WHERE id = ?2",
            params![value, id],
        )?;
        if changed == 0 {
            return Err(StoreError::SessionNotFound(id.to_owned()));
        }
        Ok(())
    }

    /// Archive or restore. Archiving hides a session without deleting a byte.
    pub fn set_archived(&self, id: &str, archived: bool) -> Result<()> {
        let conn = self.conn()?;
        let changed = conn.execute(
            "UPDATE sessions SET archived = ?1, updated_at = ?2 WHERE id = ?3",
            params![i64::from(archived), now_ms(), id],
        )?;
        if changed == 0 {
            return Err(StoreError::SessionNotFound(id.to_owned()));
        }
        Ok(())
    }

    pub fn archive_session(&self, id: &str) -> Result<()> {
        self.set_archived(id, true)
    }

    /// Permanently delete a session along with its messages, FTS5 search index
    /// rows, tool calls, events, plans, compactions, and IM bindings.
    pub fn delete_session(&self, id: &str) -> Result<()> {
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;
        tx.execute("DELETE FROM messages_fts WHERE session_id = ?1", [id])?;
        let changed = tx.execute("DELETE FROM sessions WHERE id = ?1", [id])?;
        if changed == 0 {
            return Err(StoreError::SessionNotFound(id.to_owned()));
        }
        tx.commit()?;
        Ok(())
    }

    /// Append a message and its search row in one transaction, returning the
    /// sequence number clients use for ordering and replay.
    pub fn append_message(&self, session_id: &str, role: &str, content: &str) -> Result<i64> {
        let (seq, _) = self.append_message_with_id(session_id, role, content)?;
        Ok(seq)
    }

    /// Append a message and its search row in one transaction, returning
    /// `(seq, message_id)` so callers can attach `tool_calls` rows.
    ///
    /// The FTS index is written in the same transaction on purpose: a message
    /// that cannot be searched is a bug, not a later fixup.
    pub fn append_message_with_id(
        &self,
        session_id: &str,
        role: &str,
        content: &str,
    ) -> Result<(i64, String)> {
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;

        let next_seq: i64 = tx.query_row(
            "SELECT COALESCE(MAX(seq), 0) + 1 FROM messages WHERE session_id = ?1",
            [session_id],
            |row| row.get(0),
        )?;

        let id = new_id();
        let now = now_ms();
        tx.execute(
            "INSERT INTO messages (id, session_id, seq, role, content, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![id, session_id, next_seq, role, content, now],
        )?;
        tx.execute(
            "INSERT INTO messages_fts (content, session_id, message_id) VALUES (?1, ?2, ?3)",
            params![content, session_id, id],
        )?;
        tx.execute(
            "UPDATE sessions SET updated_at = ?1 WHERE id = ?2",
            params![now, session_id],
        )?;
        tx.commit()?;

        Ok((next_seq, id))
    }

    /// Rename a session and record that a human chose the name.
    ///
    /// `title_source` exists so automatic titling can tell "nobody has named this yet"
    /// from "someone named it on purpose": regenerating over a user's name is the kind
    /// of small rudeness that makes a product feel broken.
    pub fn rename_session(&self, session_id: &str, title: &str, source: &str) -> Result<()> {
        let conn = self.conn()?;
        conn.execute(
            "UPDATE sessions SET title = ?1, title_source = ?2, updated_at = ?3 WHERE id = ?4",
            params![title, source, now_ms(), session_id],
        )?;
        Ok(())
    }

    /// Title plus where it came from (`default`, `auto`, `user`).
    pub fn session_title(&self, session_id: &str) -> Result<Option<(String, String)>> {
        let conn = self.conn()?;
        let row = conn
            .query_row(
                "SELECT title, title_source FROM sessions WHERE id = ?1",
                [session_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        Ok(row)
    }

    pub fn messages(&self, session_id: &str) -> Result<Vec<Message>> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, seq, role, content, created_at
             FROM messages WHERE session_id = ?1 ORDER BY seq",
        )?;
        let rows = stmt.query_map([session_id], |row| {
            Ok(Message {
                id: row.get(0)?,
                seq: row.get(1)?,
                role: row.get(2)?,
                content: row.get(3)?,
                created_at: row.get(4)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Insert or update a skill row. Re-scanning a directory must be idempotent.
    /// Skills whose requirements the daemon can satisfy right now.
    ///
    /// Filtering happens in SQL rather than when the prompt is assembled so a disabled
    /// channel costs nothing anywhere: the rows simply are not returned.
    pub fn active_skills(&self, channels: &[&str], bins: &[&str]) -> Result<Vec<SkillRecord>> {
        let mut skills = self.list_skills(true)?;
        skills.retain(|skill| {
            let channel_ok = match &skill.requires_channel {
                None => true,
                Some(channel) => channels.contains(&channel.as_str()),
            };
            let bin_ok = match &skill.requires_bin {
                None => true,
                Some(bin) => bins.contains(&bin.as_str()),
            };
            channel_ok && bin_ok
        });
        Ok(skills)
    }

    /// Where a skill came from: `bundled`, `local`, or `None` if it is unknown.
    pub fn skill_source(&self, name: &str) -> Result<Option<String>> {
        let conn = self.conn()?;
        let source = conn
            .query_row("SELECT source FROM skills WHERE name = ?1", [name], |row| {
                row.get(0)
            })
            .optional()?;
        Ok(source)
    }

    /// The hash of the content we last released for this skill.
    pub fn skill_hash(&self, name: &str) -> Result<Option<String>> {
        let conn = self.conn()?;
        let hash = conn
            .query_row(
                "SELECT content_hash FROM skills WHERE name = ?1",
                [name],
                |row| row.get(0),
            )
            .optional()?;
        Ok(hash)
    }

    /// Record where a bundled skill's content came from, so a later release can tell an
    /// untouched file from one the user edited.
    pub fn set_skill_source(
        &self,
        name: &str,
        source: &str,
        channel: Option<&str>,
        bin: Option<&str>,
        content_hash: &str,
    ) -> Result<()> {
        let conn = self.conn()?;
        conn.execute(
            "UPDATE skills SET source = ?2, requires_channel = ?3, requires_bin = ?4,
                               content_hash = ?5
             WHERE name = ?1",
            params![name, source, channel, bin, content_hash],
        )?;
        Ok(())
    }

    pub fn upsert_skill(
        &self,
        name: &str,
        path: &str,
        description: &str,
        frontmatter: &str,
    ) -> Result<()> {
        let conn = self.conn()?;
        conn.execute(
            "INSERT INTO skills (name, path, description, frontmatter, enabled, updated_at)
             VALUES (?1, ?2, ?3, ?4, 1, ?5)
             ON CONFLICT(name) DO UPDATE SET
                 path = excluded.path,
                 description = excluded.description,
                 frontmatter = excluded.frontmatter,
                 updated_at = excluded.updated_at",
            params![name, path, description, frontmatter, now_ms()],
        )?;
        Ok(())
    }

    pub fn skill(&self, name: &str) -> Result<Option<SkillRecord>> {
        let conn = self.conn()?;
        let skill = conn
            .query_row(
                "SELECT name, path, description, frontmatter, enabled, updated_at,
                        source, requires_channel, requires_bin, content_hash
                 FROM skills WHERE name = ?1",
                [name],
                row_to_skill,
            )
            .optional()?;
        Ok(skill)
    }

    /// Skills by name. `enabled_only` is the normal path: a disabled skill must
    /// not be offered to the model.
    pub fn list_skills(&self, enabled_only: bool) -> Result<Vec<SkillRecord>> {
        let conn = self.conn()?;
        let sql = if enabled_only {
            "SELECT name, path, description, frontmatter, enabled, updated_at,
                    source, requires_channel, requires_bin, content_hash
             FROM skills WHERE enabled = 1 ORDER BY name"
        } else {
            "SELECT name, path, description, frontmatter, enabled, updated_at,
                    source, requires_channel, requires_bin, content_hash
             FROM skills ORDER BY name"
        };
        let mut stmt = conn.prepare(sql)?;
        let rows = stmt.query_map([], row_to_skill)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn set_skill_enabled(&self, name: &str, enabled: bool) -> Result<()> {
        let conn = self.conn()?;
        conn.execute(
            "UPDATE skills SET enabled = ?1, updated_at = ?2 WHERE name = ?3",
            params![i64::from(enabled), now_ms(), name],
        )?;
        Ok(())
    }

    /// Delete a skill record from the index by name. Returns true if a row existed.
    pub fn delete_skill(&self, name: &str) -> Result<bool> {
        let conn = self.conn()?;
        let affected = conn.execute("DELETE FROM skills WHERE name = ?1", params![name])?;
        Ok(affected > 0)
    }

    /// Write a memory entry. `scope` separates what the model knows about the
    /// user (`user`) from what it learned about the work (`memory`).
    pub fn set_memory(&self, scope: &str, key: &str, content: &str) -> Result<()> {
        let conn = self.conn()?;
        conn.execute(
            "INSERT INTO memories (scope, key, content, updated_at) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(scope, key) DO UPDATE SET
                 content = excluded.content,
                 updated_at = excluded.updated_at",
            params![scope, key, content, now_ms()],
        )?;
        Ok(())
    }

    pub fn memory(&self, scope: &str, key: &str) -> Result<Option<String>> {
        let conn = self.conn()?;
        let content = conn
            .query_row(
                "SELECT content FROM memories WHERE scope = ?1 AND key = ?2",
                params![scope, key],
                |row| row.get(0),
            )
            .optional()?;
        Ok(content)
    }

    /// All entries of a scope, ordered by key so the injected block is stable.
    pub fn memories(&self, scope: &str) -> Result<Vec<(String, String)>> {
        let conn = self.conn()?;
        let mut stmt =
            conn.prepare("SELECT key, content FROM memories WHERE scope = ?1 ORDER BY key")?;
        let rows = stmt.query_map([scope], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn remove_memory(&self, scope: &str, key: &str) -> Result<()> {
        let conn = self.conn()?;
        conn.execute(
            "DELETE FROM memories WHERE scope = ?1 AND key = ?2",
            params![scope, key],
        )?;
        Ok(())
    }

    /// Record that `from_seq..=to_seq` was replaced by `summary`.
    pub fn append_compaction(
        &self,
        session_id: &str,
        from_seq: i64,
        to_seq: i64,
        summary: &str,
    ) -> Result<()> {
        let conn = self.conn()?;
        conn.execute(
            "INSERT INTO compactions (id, session_id, from_seq, to_seq, summary, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![new_id(), session_id, from_seq, to_seq, summary, now_ms()],
        )?;
        Ok(())
    }

    /// The newest compaction for a session, if any.
    pub fn latest_compaction(&self, session_id: &str) -> Result<Option<(i64, String)>> {
        let conn = self.conn()?;
        let row = conn
            .query_row(
                "SELECT to_seq, summary FROM compactions
                 WHERE session_id = ?1 ORDER BY to_seq DESC LIMIT 1",
                [session_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        Ok(row)
    }

    /// Append an event to the replay log and return its sequence number.
    pub fn append_event(&self, session_id: &str, payload: &str) -> Result<i64> {
        let conn = self.conn()?;
        let next: i64 = conn.query_row(
            "SELECT COALESCE(MAX(seq), 0) + 1 FROM events WHERE session_id = ?1",
            [session_id],
            |row| row.get(0),
        )?;
        conn.execute(
            "INSERT INTO events (session_id, seq, payload, created_at) VALUES (?1, ?2, ?3, ?4)",
            params![session_id, next, payload, now_ms()],
        )?;
        Ok(next)
    }

    /// Events with `seq >= from_seq`, oldest first.
    pub fn events_since(&self, session_id: &str, from_seq: i64) -> Result<Vec<(i64, String)>> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT seq, payload FROM events WHERE session_id = ?1 AND seq >= ?2 ORDER BY seq",
        )?;
        let rows = stmt.query_map(params![session_id, from_seq], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Highest event sequence number persisted for `session_id`, or `0` if none.
    pub fn latest_event_seq(&self, session_id: &str) -> Result<i64> {
        let conn = self.conn()?;
        let seq: i64 = conn.query_row(
            "SELECT COALESCE(MAX(seq), 0) FROM events WHERE session_id = ?1",
            [session_id],
            |row| row.get(0),
        )?;
        Ok(seq)
    }

    /// Full-text search across message bodies.
    pub fn search(&self, query: &str, limit: u32) -> Result<Vec<SearchHit>> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT session_id, message_id, snippet(messages_fts, 0, '[', ']', '…', 12)
             FROM messages_fts WHERE messages_fts MATCH ?1 ORDER BY rank LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![query, limit], |row| {
            Ok(SearchHit {
                session_id: row.get(0)?,
                message_id: row.get(1)?,
                snippet: row.get(2)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }
}

fn migrate(conn: &mut Connection) -> Result<()> {
    let current: i64 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    for (version, sql) in MIGRATIONS {
        if *version <= current {
            continue;
        }
        let tx = conn.transaction()?;
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "user_version", version)?;
        tx.commit()?;
    }
    Ok(())
}

fn row_to_session(row: &rusqlite::Row<'_>) -> rusqlite::Result<Session> {
    Ok(Session {
        id: row.get(0)?,
        title: row.get(1)?,
        cwd: row.get(2)?,
        provider: row.get(3)?,
        model: row.get(4)?,
        parent_id: row.get(5)?,
        archived: row.get::<_, i64>(6)? != 0,
        pinned_at: row.get::<_, Option<i64>>(7)?,
        created_at: row.get(8)?,
        updated_at: row.get(9)?,
    })
}

fn row_to_skill(row: &rusqlite::Row<'_>) -> rusqlite::Result<SkillRecord> {
    Ok(SkillRecord {
        name: row.get(0)?,
        path: row.get(1)?,
        description: row.get(2)?,
        frontmatter: row.get(3)?,
        enabled: row.get::<_, i64>(4)? != 0,
        updated_at: row.get(5)?,
        source: row.get(6)?,
        requires_channel: row.get(7)?,
        requires_bin: row.get(8)?,
        content_hash: row.get(9)?,
    })
}

fn new_id() -> String {
    Uuid::new_v4().to_string()
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as i64)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn new_session(store: &Store, title: &str) -> Session {
        store
            .create_session(NewSession {
                title: title.to_owned(),
                cwd: "/tmp/workspace".to_owned(),
                provider: Some("openai".to_owned()),
                model: Some("gpt-5".to_owned()),
                parent_id: None,
            })
            .expect("create session")
    }

    #[test]
    fn sessions_round_trip() {
        let store = Store::open_in_memory().expect("open store");
        let created = new_session(&store, "first");

        let fetched = store.session(&created.id).expect("query").expect("found");
        assert_eq!(fetched.title, "first");
        assert_eq!(fetched.provider.as_deref(), Some("openai"));
        assert!(!fetched.archived);

        assert_eq!(store.list_sessions(10, false).expect("list").len(), 1);
        store.archive_session(&created.id).expect("archive");
        assert!(store.list_sessions(10, false).expect("list").is_empty());
    }

    #[test]
    fn message_seq_increments_and_preserves_order() {
        let store = Store::open_in_memory().expect("open store");
        let session = new_session(&store, "chat");

        assert_eq!(
            store
                .append_message(&session.id, "user", "hello")
                .expect("append"),
            1
        );
        assert_eq!(
            store
                .append_message(&session.id, "assistant", "hi")
                .expect("append"),
            2
        );

        let messages = store.messages(&session.id).expect("messages");
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0].content, "hello");
        assert_eq!(messages[1].seq, 2);
    }

    #[test]
    fn search_finds_a_message_body() {
        let store = Store::open_in_memory().expect("open store");
        let session = new_session(&store, "chat");
        store
            .append_message(&session.id, "user", "the sandbox denies network access")
            .expect("append");

        let hits = store.search("sandbox", 10).expect("search");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].session_id, session.id);
        assert!(hits[0].snippet.contains("sandbox"));
    }

    #[test]
    fn archived_sessions_keep_their_messages() {
        let store = Store::open_in_memory().expect("open store");
        let session = new_session(&store, "chat");
        store
            .append_message(&session.id, "user", "keep me")
            .expect("append");
        store.archive_session(&session.id).expect("archive");

        assert_eq!(store.messages(&session.id).expect("messages").len(), 1);
        assert!(store.session(&session.id).expect("query").is_some());
    }

    #[test]
    fn delete_session_cleans_messages_fts_and_persists() {
        let dir = tempdir::TempDir::new("feilian-store-delete");
        let path = dir.path().join("state.db");
        let session_id = {
            let store = Store::open(&path).expect("open store");
            let session = new_session(&store, "ephemeral");
            store
                .append_message(&session.id, "user", "unique_token_to_remove")
                .expect("append");
            store
                .append_event(&session.id, r#"{"event":"turn_started","session_id":"x"}"#)
                .expect("event");
            assert_eq!(
                store
                    .search("unique_token_to_remove", 10)
                    .expect("search")
                    .len(),
                1
            );
            store.delete_session(&session.id).expect("delete");
            assert!(matches!(
                store.delete_session(&session.id),
                Err(StoreError::SessionNotFound(_))
            ));
            session.id
        };

        let reopened = Store::open(&path).expect("reopen");
        assert!(reopened.session(&session_id).expect("session").is_none());
        assert!(reopened.messages(&session_id).expect("messages").is_empty());
        assert!(
            reopened
                .search("unique_token_to_remove", 10)
                .expect("search")
                .is_empty()
        );
    }

    /// AGENTS.md requires persistence changes to prove state survives a restart.
    #[test]
    fn state_survives_reopening_the_database() {
        let dir = tempdir::TempDir::new("feilian-store");
        let path = dir.path().join("state.db");

        let session_id = {
            let store = Store::open(&path).expect("open store");
            let session = new_session(&store, "persisted");
            store
                .append_message(&session.id, "user", "survive a restart")
                .expect("append");
            session.id
        };

        let store = Store::open(&path).expect("reopen store");
        let messages = store.messages(&session_id).expect("messages");
        assert_eq!(messages.len(), 1);
        assert_eq!(store.search("restart", 10).expect("search").len(), 1);
    }

    #[test]
    fn skills_round_trip_and_rescan_is_idempotent() {
        let store = Store::open_in_memory().expect("store");
        store
            .upsert_skill(
                "deploy",
                "/skills/deploy/SKILL.md",
                "Ship the service",
                "name: deploy",
            )
            .expect("upsert");

        // A second scan of the same directory must update, not duplicate.
        store
            .upsert_skill(
                "deploy",
                "/skills/deploy/SKILL.md",
                "Ship the service faster",
                "name: deploy",
            )
            .expect("upsert again");

        let skills = store.list_skills(true).expect("list");
        assert_eq!(skills.len(), 1);
        assert_eq!(skills[0].description, "Ship the service faster");
    }

    #[test]
    fn disabled_skills_are_hidden_from_the_model() {
        let store = Store::open_in_memory().expect("store");
        store.upsert_skill("a", "/a", "first", "").expect("a");
        store.upsert_skill("b", "/b", "second", "").expect("b");
        store.set_skill_enabled("b", false).expect("disable");

        let enabled = store.list_skills(true).expect("enabled");
        assert_eq!(enabled.len(), 1);
        assert_eq!(enabled[0].name, "a");
        assert_eq!(store.list_skills(false).expect("all").len(), 2);
    }

    #[test]
    fn memories_are_scoped_and_removable() {
        let store = Store::open_in_memory().expect("store");
        store.set_memory("user", "editor", "neovim").expect("set");
        store
            .set_memory("user", "timezone", "Asia/Taipei")
            .expect("set");
        store
            .set_memory("memory", "editor", "not the user")
            .expect("set");

        let user = store.memories("user").expect("list");
        assert_eq!(user.len(), 2);
        assert_eq!(user[0].0, "editor", "entries are ordered by key");
        assert_eq!(
            store.memory("memory", "editor").expect("get").as_deref(),
            Some("not the user"),
            "scopes must not bleed into each other"
        );

        store.remove_memory("user", "editor").expect("remove");
        assert_eq!(store.memory("user", "editor").expect("get"), None);
    }

    #[test]
    fn skills_and_memories_survive_a_restart() {
        let dir = tempdir::TempDir::new("feilian-store");
        let path = dir.path().join("state.db");

        {
            let store = Store::open(&path).expect("open");
            store
                .upsert_skill("deploy", "/s", "Ship it", "")
                .expect("skill");
            store
                .set_memory("user", "editor", "neovim")
                .expect("memory");
        }

        let store = Store::open(&path).expect("reopen");
        assert_eq!(store.list_skills(true).expect("skills").len(), 1);
        assert_eq!(
            store.memory("user", "editor").expect("memory").as_deref(),
            Some("neovim")
        );
    }

    #[test]
    fn opening_twice_does_not_rerun_migrations() {
        let dir = tempdir::TempDir::new("feilian-store");
        let path = dir.path().join("state.db");

        Store::open(&path).expect("first open");
        Store::open(&path).expect("second open");
    }
}

/// Minimal temp-directory helper so the crate needs no dev-dependency.
#[cfg(test)]
mod tempdir {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU32, Ordering};

    static COUNTER: AtomicU32 = AtomicU32::new(0);

    pub struct TempDir(PathBuf);

    impl TempDir {
        pub fn new(prefix: &str) -> Self {
            let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path =
                std::env::temp_dir().join(format!("{prefix}-{}-{unique}", std::process::id()));
            std::fs::create_dir_all(&path).expect("create temp workspace");
            Self(path)
        }

        pub fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

#[cfg(test)]
mod cwd_migration_tests {
    use super::{NewSession, Store};

    #[test]
    fn placeholder_cwds_are_repaired_once() {
        let dir = std::env::temp_dir().join(format!("feilian-cwd-migrate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        let store = Store::open(dir.join("state.db")).expect("store");

        for cwd in [".", "", "auto", "/already/absolute"] {
            store
                .create_session(NewSession {
                    title: "t".to_owned(),
                    cwd: cwd.to_owned(),
                    provider: None,
                    model: None,
                    parent_id: None,
                })
                .expect("create");
        }

        let repaired = store
            .migrate_placeholder_cwds(&[".", "", "auto"], "/home/user/feilian-working")
            .expect("migrate");
        assert_eq!(repaired, 3);

        let kinds: Vec<String> = store
            .list_sessions(10, true)
            .expect("list")
            .into_iter()
            .map(|session| session.cwd)
            .collect();
        let repaired_count = kinds
            .iter()
            .filter(|cwd| cwd.as_str() == "/home/user/feilian-working")
            .count();
        assert_eq!(repaired_count, 3);
        // An absolute path was never a placeholder and is left alone.
        assert!(kinds.iter().any(|cwd| cwd == "/already/absolute"));
        // Running it again changes nothing: the repair is idempotent.
        assert_eq!(
            store
                .migrate_placeholder_cwds(&[".", "", "auto"], "/home/user/feilian-working")
                .expect("migrate"),
            0
        );
    }
}

#[cfg(test)]
mod skill_activation_tests {
    use super::Store;

    fn record(store: &Store, name: &str, channel: Option<&str>, bin: Option<&str>) {
        store
            .upsert_skill(name, "/tmp/SKILL.md", "d", "{}")
            .expect("upsert");
        store
            .set_skill_source(name, "bundled", channel, bin, "h")
            .expect("source");
    }

    #[test]
    fn skills_whose_requirements_are_unmet_are_not_returned() {
        let dir = std::env::temp_dir().join(format!("skill-activate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        let store = Store::open(dir.join("state.db")).expect("store");

        record(&store, "always", None, None);
        record(&store, "needs-feishu", Some("feishu"), Some("lark-cli"));
        record(&store, "needs-cli", None, Some("lark-cli"));

        let names = |store: &Store, channels: &[&str], bins: &[&str]| -> Vec<String> {
            store
                .active_skills(channels, bins)
                .expect("active")
                .into_iter()
                .map(|skill| skill.name)
                .collect()
        };

        assert_eq!(names(&store, &[], &[]), vec!["always"]);
        assert_eq!(names(&store, &["feishu"], &[]), vec!["always"]);
        assert_eq!(
            names(&store, &["feishu"], &["lark-cli"]),
            vec!["always", "needs-cli", "needs-feishu"]
        );
    }
}
