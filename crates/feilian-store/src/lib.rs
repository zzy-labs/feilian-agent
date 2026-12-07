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

/// Numbered schema migrations. Append only; never edit one that has shipped.
const MIGRATIONS: &[(i64, &str)] = &[(1, include_str!("../migrations/001_init.sql"))];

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
                "SELECT id, title, cwd, provider, model, parent_id, archived, created_at, updated_at
                 FROM sessions WHERE id = ?1",
                [id],
                row_to_session,
            )
            .optional()?;
        Ok(session)
    }

    /// Most recently updated sessions first. Archived sessions are excluded: the
    /// session list is what a client shows on connect.
    pub fn list_sessions(&self, limit: u32) -> Result<Vec<Session>> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, title, cwd, provider, model, parent_id, archived, created_at, updated_at
             FROM sessions WHERE archived = 0 ORDER BY updated_at DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map([limit], row_to_session)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn archive_session(&self, id: &str) -> Result<()> {
        let conn = self.conn()?;
        let changed = conn.execute(
            "UPDATE sessions SET archived = 1, updated_at = ?1 WHERE id = ?2",
            params![now_ms(), id],
        )?;
        if changed == 0 {
            return Err(StoreError::SessionNotFound(id.to_owned()));
        }
        Ok(())
    }

    /// Append a message and its search row in one transaction, returning the
    /// sequence number clients use for ordering and replay.
    ///
    /// The FTS index is written in the same transaction on purpose: a message
    /// that cannot be searched is a bug, not a later fixup.
    pub fn append_message(&self, session_id: &str, role: &str, content: &str) -> Result<i64> {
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

        Ok(next_seq)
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
        created_at: row.get(7)?,
        updated_at: row.get(8)?,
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

        assert_eq!(store.list_sessions(10).expect("list").len(), 1);
        store.archive_session(&created.id).expect("archive");
        assert!(store.list_sessions(10).expect("list").is_empty());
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
