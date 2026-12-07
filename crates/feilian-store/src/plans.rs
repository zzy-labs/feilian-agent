//! Per-session task plan persistence.

use rusqlite::{OptionalExtension, params};

use crate::{Result, Store, now_ms};

impl Store {
    /// Save or replace the active task plan JSON for `session_id`.
    pub fn set_plan(&self, session_id: &str, plan_json: &str) -> Result<()> {
        let conn = self.conn()?;
        conn.execute(
            "INSERT INTO session_plans (session_id, plan_json, updated_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(session_id) DO UPDATE SET
                 plan_json = excluded.plan_json,
                 updated_at = excluded.updated_at",
            params![session_id, plan_json, now_ms()],
        )?;
        Ok(())
    }

    /// Retrieve the saved task plan JSON for `session_id`, if any.
    pub fn plan(&self, session_id: &str) -> Result<Option<String>> {
        let conn = self.conn()?;
        let row = conn
            .query_row(
                "SELECT plan_json FROM session_plans WHERE session_id = ?1",
                [session_id],
                |row| row.get(0),
            )
            .optional()?;
        Ok(row)
    }
}

#[cfg(test)]
mod tests {
    use crate::{NewSession, Store, tempdir::TempDir};

    #[test]
    fn plans_survive_reopening_the_database() {
        let dir = TempDir::new("feilian-store-plan");
        let path = dir.path().join("state.db");

        let session_id = {
            let store = Store::open(&path).expect("open");
            let session = store
                .create_session(NewSession {
                    title: "plan".to_owned(),
                    cwd: "/tmp/ws".to_owned(),
                    provider: None,
                    model: None,
                    parent_id: None,
                })
                .expect("session");
            store
                .set_plan(
                    &session.id,
                    r#"[{"content":"run tests","status":"in_progress"}]"#,
                )
                .expect("set_plan");
            session.id
        };

        let store = Store::open(&path).expect("reopen");
        let loaded = store.plan(&session_id).expect("query").expect("present");
        assert!(loaded.contains("run tests"));
    }
}
