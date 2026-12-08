use super::*;

impl Store {
    /// Walk `parent_id` links to compute nesting depth (`0` for root sessions).
    pub fn session_depth(&self, session_id: &str) -> Result<u8> {
        let conn = self.conn()?;
        let mut current = Some(session_id.to_owned());
        let mut depth = 0_u8;
        while let Some(id) = current {
            let parent: Option<Option<String>> = conn
                .query_row(
                    "SELECT parent_id FROM sessions WHERE id = ?1",
                    [id],
                    |row| row.get(0),
                )
                .optional()?;
            let Some(Some(parent_id)) = parent else {
                break;
            };
            depth = depth.saturating_add(1);
            if depth >= 16 {
                break;
            }
            current = Some(parent_id);
        }
        Ok(depth)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_depth_survives_reopen_and_tracks_lineage() {
        let dir = tempdir::TempDir::new("feilian-store-depth");
        let db = dir.path().join("feilian.db");
        let child_id = {
            let store = Store::open(&db).expect("open");
            let root = store
                .create_session(NewSession {
                    title: "root".to_owned(),
                    cwd: ".".to_owned(),
                    provider: None,
                    model: None,
                    parent_id: None,
                })
                .expect("root");
            let c1 = store
                .create_session(NewSession {
                    title: "child-1".to_owned(),
                    cwd: ".".to_owned(),
                    provider: None,
                    model: None,
                    parent_id: Some(root.id),
                })
                .expect("c1");
            let c2 = store
                .create_session(NewSession {
                    title: "child-2".to_owned(),
                    cwd: ".".to_owned(),
                    provider: None,
                    model: None,
                    parent_id: Some(c1.id),
                })
                .expect("c2");
            assert_eq!(store.list_sessions(10, false).expect("roots").len(), 1);
            c2.id
        };
        let store = Store::open(&db).expect("reopen");
        assert_eq!(store.session_depth(&child_id).expect("depth"), 2);
    }
}
