//! Persistence for IM channel bindings, event deduplication, and polling cursors.

use rusqlite::{OptionalExtension, params};

use crate::{Result, Store, StoreError, now_ms};

/// Active session binding for one IM conversation or thread scope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImBinding {
    pub platform: String,
    pub account_id: String,
    pub chat_id: String,
    pub thread_id: String,
    pub session_id: String,
    pub updated_at: i64,
}

impl Store {
    /// Look up the active Feilian session for an IM conversation/thread key.
    pub fn get_im_binding(
        &self,
        platform: &str,
        account_id: &str,
        chat_id: &str,
        thread_id: &str,
    ) -> Result<Option<ImBinding>> {
        let conn = self.conn()?;
        let row = conn
            .query_row(
                "SELECT platform, account_id, chat_id, thread_id, session_id, updated_at
                 FROM im_bindings
                 WHERE platform = ?1 AND account_id = ?2 AND chat_id = ?3 AND thread_id = ?4",
                params![platform, account_id, chat_id, thread_id],
                |row| {
                    Ok(ImBinding {
                        platform: row.get(0)?,
                        account_id: row.get(1)?,
                        chat_id: row.get(2)?,
                        thread_id: row.get(3)?,
                        session_id: row.get(4)?,
                        updated_at: row.get(5)?,
                    })
                },
            )
            .optional()?;
        Ok(row)
    }

    /// Bind or rebind an IM conversation/thread key to an existing session.
    pub fn upsert_im_binding(
        &self,
        platform: &str,
        account_id: &str,
        chat_id: &str,
        thread_id: &str,
        session_id: &str,
    ) -> Result<ImBinding> {
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;
        let exists: Option<String> = tx
            .query_row(
                "SELECT id FROM sessions WHERE id = ?1",
                [session_id],
                |row| row.get(0),
            )
            .optional()?;
        if exists.is_none() {
            return Err(StoreError::SessionNotFound(session_id.to_owned()));
        }

        let updated_at = now_ms();
        tx.execute(
            "INSERT INTO im_bindings (platform, account_id, chat_id, thread_id, session_id, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(platform, account_id, chat_id, thread_id) DO UPDATE SET
                 session_id = excluded.session_id,
                 updated_at = excluded.updated_at",
            params![platform, account_id, chat_id, thread_id, session_id, updated_at],
        )?;
        tx.commit()?;
        Ok(ImBinding {
            platform: platform.to_owned(),
            account_id: account_id.to_owned(),
            chat_id: chat_id.to_owned(),
            thread_id: thread_id.to_owned(),
            session_id: session_id.to_owned(),
            updated_at,
        })
    }

    /// Atomically claim an event id if not already seen within `ttl_secs`.
    ///
    /// Returns `true` when the caller should process the event, `false` when it
    /// is a duplicate within its TTL window.
    pub fn claim_im_event(&self, platform: &str, event_id: &str, ttl_secs: i64) -> Result<bool> {
        if event_id.trim().is_empty() {
            return Ok(true);
        }
        let now = now_ms();
        let expires_at = now.saturating_add(ttl_secs.max(1).saturating_mul(1000));
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;
        tx.execute(
            "DELETE FROM im_seen_events WHERE expires_at <= ?1",
            params![now],
        )?;
        let inserted = tx.execute(
            "INSERT OR IGNORE INTO im_seen_events (platform, event_id, expires_at)
             VALUES (?1, ?2, ?3)",
            params![platform, event_id, expires_at],
        )?;
        tx.commit()?;
        Ok(inserted == 1)
    }

    /// Fetch the last persisted polling cursor for a platform account.
    pub fn get_im_cursor(&self, platform: &str, account_id: &str) -> Result<Option<String>> {
        let conn = self.conn()?;
        let row = conn
            .query_row(
                "SELECT cursor FROM im_cursors WHERE platform = ?1 AND account_id = ?2",
                params![platform, account_id],
                |row| row.get(0),
            )
            .optional()?;
        Ok(row)
    }

    /// Persist a platform polling cursor (for example Telegram `update_id`).
    pub fn set_im_cursor(&self, platform: &str, account_id: &str, cursor: &str) -> Result<()> {
        let conn = self.conn()?;
        conn.execute(
            "INSERT INTO im_cursors (platform, account_id, cursor, updated_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(platform, account_id) DO UPDATE SET
                 cursor = excluded.cursor,
                 updated_at = excluded.updated_at",
            params![platform, account_id, cursor, now_ms()],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::{NewSession, Store, StoreError, tempdir::TempDir};

    #[test]
    fn bindings_events_and_cursors_survive_restart() {
        let dir = TempDir::new("feilian-store-im");
        let path = dir.path().join("state.db");

        let session_id = {
            let store = Store::open(&path).expect("open");
            let session = store
                .create_session(NewSession {
                    title: "feishu-dm".to_owned(),
                    cwd: "/tmp/ws".to_owned(),
                    provider: None,
                    model: None,
                    parent_id: None,
                })
                .expect("session");
            let binding = store
                .upsert_im_binding("feishu", "cli_app1", "oc_1", "", &session.id)
                .expect("bind");
            assert_eq!(binding.session_id, session.id);

            assert!(
                store
                    .claim_im_event("feishu", "evt_1", 900)
                    .expect("first claim")
            );
            assert!(
                !store
                    .claim_im_event("feishu", "evt_1", 900)
                    .expect("dup claim")
            );
            assert!(
                store
                    .claim_im_event("telegram", "evt_1", 900)
                    .expect("scoped by platform")
            );

            store
                .set_im_cursor("feishu", "cli_app1", "cursor_42")
                .expect("cursor");
            session.id
        };

        let store = Store::open(&path).expect("reopen");
        let loaded = store
            .get_im_binding("feishu", "cli_app1", "oc_1", "")
            .expect("get binding")
            .expect("present");
        assert_eq!(loaded.session_id, session_id);
        assert!(
            !store
                .claim_im_event("feishu", "evt_1", 900)
                .expect("dup after restart"),
            "event deduplication should persist across reopen"
        );
        assert_eq!(
            store
                .get_im_cursor("feishu", "cli_app1")
                .expect("get cursor")
                .as_deref(),
            Some("cursor_42")
        );
    }

    #[test]
    fn binding_requires_existing_session() {
        let store = Store::open_in_memory().expect("store");
        let err = store
            .upsert_im_binding("feishu", "cli_app1", "oc_1", "", "missing")
            .expect_err("must reject missing session");
        assert!(matches!(err, StoreError::SessionNotFound(_)));
    }
}
