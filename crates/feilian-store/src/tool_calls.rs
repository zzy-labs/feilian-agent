//! Tool call audit records linked to their parent assistant message.

use rusqlite::params;

use crate::{Result, Store, new_id, now_ms};

/// One persisted tool invocation and its outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolCallRecord {
    pub id: String,
    pub message_id: String,
    pub name: String,
    pub arguments: String,
    pub result: Option<String>,
    pub status: String,
    pub started_at: i64,
    pub ended_at: Option<i64>,
}

impl Store {
    /// Record the start of a tool call against `message_id`, returning its row id.
    pub fn begin_tool_call(&self, message_id: &str, name: &str, arguments: &str) -> Result<String> {
        let id = new_id();
        let conn = self.conn()?;
        conn.execute(
            "INSERT INTO tool_calls (id, message_id, name, arguments, status, started_at)
             VALUES (?1, ?2, ?3, ?4, 'running', ?5)",
            params![id, message_id, name, arguments, now_ms()],
        )?;
        Ok(id)
    }

    /// Record the completion status and output of a tool call.
    pub fn finish_tool_call(&self, id: &str, result: &str, status: &str) -> Result<()> {
        let conn = self.conn()?;
        conn.execute(
            "UPDATE tool_calls SET result = ?1, status = ?2, ended_at = ?3 WHERE id = ?4",
            params![result, status, now_ms(), id],
        )?;
        Ok(())
    }

    /// All tool calls for `session_id`, ordered by message sequence and start time.
    pub fn tool_calls(&self, session_id: &str) -> Result<Vec<ToolCallRecord>> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT tc.id, tc.message_id, tc.name, tc.arguments, tc.result,
                    tc.status, tc.started_at, tc.ended_at
             FROM tool_calls tc
             JOIN messages m ON m.id = tc.message_id
             WHERE m.session_id = ?1
             ORDER BY m.seq ASC, tc.started_at ASC",
        )?;
        let rows = stmt.query_map([session_id], |row| {
            Ok(ToolCallRecord {
                id: row.get(0)?,
                message_id: row.get(1)?,
                name: row.get(2)?,
                arguments: row.get(3)?,
                result: row.get(4)?,
                status: row.get(5)?,
                started_at: row.get(6)?,
                ended_at: row.get(7)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }
}

#[cfg(test)]
mod tests {
    use crate::{NewSession, Store, tempdir::TempDir};

    #[test]
    fn tool_calls_survive_reopening_the_database() {
        let dir = TempDir::new("feilian-store-tc");
        let path = dir.path().join("state.db");

        let session_id = {
            let store = Store::open(&path).expect("open");
            let session = store
                .create_session(NewSession {
                    title: "tc".to_owned(),
                    cwd: "/tmp/ws".to_owned(),
                    provider: None,
                    model: None,
                    parent_id: None,
                })
                .expect("session");
            let (_seq, msg_id) = store
                .append_message_with_id(&session.id, "assistant", "{}")
                .expect("msg");
            let tc_id = store
                .begin_tool_call(&msg_id, "exec_command", r#"{"command":"ls"}"#)
                .expect("begin");
            store
                .finish_tool_call(&tc_id, "exit_code: 0", "ok")
                .expect("finish");
            session.id
        };

        let store = Store::open(&path).expect("reopen");
        let calls = store.tool_calls(&session_id).expect("list");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "exec_command");
        assert_eq!(calls[0].status, "ok");
        assert_eq!(calls[0].result.as_deref(), Some("exit_code: 0"));
        assert!(calls[0].ended_at.is_some());
    }
}
