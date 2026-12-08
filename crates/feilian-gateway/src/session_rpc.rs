//! Session lifecycle, subscription, and compaction RPC handlers.

use std::sync::Arc;

use feilian_core::TurnControl;
use feilian_protocol::{PROTOCOL_VERSION, Request, Response, ServerEvent, SessionInfo};
use feilian_store::NewSession;
use tokio::sync::mpsc;

use crate::{ApprovalMode, Gateway, Result, write_json};

impl Gateway {
    pub(crate) fn dispatch_session(
        &self,
        conn_id: u64,
        request: Request,
        writer: &mpsc::UnboundedSender<String>,
    ) -> Result<()> {
        match request {
            Request::Initialize {
                client: _,
                protocol_version,
            } => Self::initialize_rpc(protocol_version, writer),
            Request::SessionCreate {
                title,
                cwd,
                interactive,
            } => self.create_session_rpc(title, cwd, interactive, writer)?,
            Request::SessionList { include_archived } => {
                let sessions = self
                    .store
                    .list_sessions(50, include_archived)?
                    .iter()
                    .map(|session| to_info(session, self.is_running(&session.id)))
                    .collect();
                write_json(writer, &Response::Sessions { sessions });
            }
            Request::SessionPin { session_id, pinned } => {
                self.store.set_pinned(&session_id, pinned)?;
                self.session_rpc_reply(&session_id, writer)?;
                // A second client should see the pin without reloading the page.
                self.publish(
                    &session_id,
                    &ServerEvent::SessionUpdated {
                        session: self.session_info(&session_id)?,
                    },
                    None,
                );
            }
            Request::SessionArchive {
                session_id,
                archived,
            } => {
                self.store.set_archived(&session_id, archived)?;
                self.session_rpc_reply(&session_id, writer)?;
                self.publish(
                    &session_id,
                    &ServerEvent::SessionUpdated {
                        session: self.session_info(&session_id)?,
                    },
                    None,
                );
            }
            Request::SessionDelete { session_id } => {
                self.delete_session_rpc(&session_id, writer)?;
            }
            Request::SessionRename { session_id, title } => {
                let title = title.trim();
                if title.is_empty() {
                    write_json(
                        writer,
                        &Response::Error {
                            message: "a session title cannot be empty".to_owned(),
                        },
                    );
                } else {
                    self.store.rename_session(&session_id, title, "user")?;
                    self.session_rpc_reply(&session_id, writer)?;
                }
            }
            Request::SessionResume {
                session_id,
                interactive,
            } => self.resume_session_rpc(&session_id, interactive, writer)?,
            Request::SessionMessages { session_id } => {
                self.session_messages_rpc(&session_id, writer)?;
            }
            Request::SessionEvents {
                session_id,
                from_seq,
            } => {
                self.session_events_rpc(&session_id, from_seq, writer)?;
            }
            Request::SessionSubscribe {
                session_id,
                from_seq,
            } => {
                self.subscribe_conn(conn_id, &session_id, from_seq, writer)?;
            }
            Request::SessionModeSet { session_id, mode } => {
                self.set_session_mode(&session_id, &mode, writer)?;
            }
            _ => {}
        }
        Ok(())
    }

    fn initialize_rpc(protocol_version: u32, writer: &mpsc::UnboundedSender<String>) {
        if protocol_version != PROTOCOL_VERSION {
            write_json(
                writer,
                &Response::Error {
                    message: format!(
                        "protocol mismatch: client speaks v{protocol_version}, daemon speaks v{PROTOCOL_VERSION}"
                    ),
                },
            );
            return;
        }
        write_json(
            writer,
            &Response::Initialized {
                protocol_version: PROTOCOL_VERSION,
            },
        );
    }

    /// Turn whatever a client sent into an absolute workspace.
    ///
    /// Clients send `.` when they have no preference. Taking that literally would pin the
    /// session to whatever directory the daemon was started in — a value the user never
    /// chose and that changes depending on how the service was launched. Placeholders
    /// therefore resolve to the configured default workspace, and a relative path is
    /// resolved against it rather than against the process.
    pub(crate) fn resolve_session_cwd(&self, cwd: &str) -> Result<std::path::PathBuf> {
        let trimmed = cwd.trim();
        if feilian_config::CWD_PLACEHOLDERS.contains(&trimmed) {
            return Ok(self.workspace.clone());
        }
        let path = feilian_config::expand_home(trimmed);
        let resolved = if path.is_absolute() {
            path
        } else {
            tracing::info!(
                cwd = %trimmed,
                "relative workspace resolved against the configured default"
            );
            self.workspace.join(path)
        };
        if !resolved.is_dir() {
            return Err(crate::GatewayError::Store(
                feilian_store::StoreError::InvalidWorkspace(resolved.display().to_string()),
            ));
        }
        Ok(resolved)
    }

    fn create_session_rpc(
        &self,
        title: String,
        cwd: String,
        interactive: Option<bool>,
        writer: &mpsc::UnboundedSender<String>,
    ) -> Result<()> {
        let current = self.current_model();
        let mode = current.approval_mode;
        let cwd = self.resolve_session_cwd(&cwd)?.display().to_string();
        let session = self.store.create_session(NewSession {
            title,
            cwd,
            provider: Some(current.base_url),
            model: Some(current.model),
            parent_id: None,
        })?;
        if let Ok(mut modes) = self.session_modes.lock() {
            modes.insert(session.id.clone(), mode);
        }
        self.set_interactive_flag(&session.id, interactive.unwrap_or(true));
        write_json(
            writer,
            &Response::Session {
                session: to_info(&session, self.is_running(&session.id)),
            },
        );
        Ok(())
    }

    /// Reply with the session's current state, after a mutation.
    /// The session row as clients see it, including live turn state.
    pub(crate) fn session_info(&self, session_id: &str) -> Result<SessionInfo> {
        match self.store.session(session_id)? {
            Some(session) => Ok(to_info(&session, self.is_running(&session.id))),
            None => Err(crate::GatewayError::Store(
                feilian_store::StoreError::SessionNotFound(session_id.to_owned()),
            )),
        }
    }

    fn session_rpc_reply(
        &self,
        session_id: &str,
        writer: &mpsc::UnboundedSender<String>,
    ) -> Result<()> {
        match self.store.session(session_id)? {
            Some(session) => write_json(
                writer,
                &Response::Session {
                    session: to_info(&session, self.is_running(&session.id)),
                },
            ),
            None => write_json(
                writer,
                &Response::Error {
                    message: format!("no such session: {session_id}"),
                },
            ),
        }
        Ok(())
    }

    fn resume_session_rpc(
        &self,
        session_id: &str,
        interactive: Option<bool>,
        writer: &mpsc::UnboundedSender<String>,
    ) -> Result<()> {
        match self.store.session(session_id)? {
            Some(session) => {
                if let Some(flag) = interactive {
                    self.set_interactive_flag(&session.id, flag);
                }
                write_json(
                    writer,
                    &Response::Session {
                        session: to_info(&session, self.is_running(&session.id)),
                    },
                );
            }
            None => write_json(
                writer,
                &Response::Error {
                    message: format!("no such session: {session_id}"),
                },
            ),
        }
        Ok(())
    }

    fn set_interactive_flag(&self, session_id: &str, interactive: bool) {
        if let Ok(mut sessions) = self.interactive_sessions.lock() {
            if interactive {
                sessions.insert(session_id.to_owned());
            } else {
                sessions.remove(session_id);
            }
        }
    }

    fn session_messages_rpc(
        &self,
        session_id: &str,
        writer: &mpsc::UnboundedSender<String>,
    ) -> Result<()> {
        let messages = self
            .store
            .messages(session_id)?
            .into_iter()
            .map(|message| feilian_protocol::StoredMessage {
                seq: message.seq,
                role: message.role,
                content: message.content,
            })
            .collect();
        write_json(writer, &Response::Messages { messages });
        Ok(())
    }

    fn session_events_rpc(
        &self,
        session_id: &str,
        from_seq: i64,
        writer: &mpsc::UnboundedSender<String>,
    ) -> Result<()> {
        let events = self
            .store
            .events_since(session_id, from_seq)?
            .into_iter()
            .filter_map(|(seq, payload)| {
                serde_json::from_str(&payload)
                    .ok()
                    .map(|payload| feilian_protocol::StoredEvent { seq, payload })
            })
            .collect();
        write_json(writer, &Response::Events { events });
        Ok(())
    }

    pub(crate) fn subscribe_conn(
        &self,
        conn_id: u64,
        session_id: &str,
        from_seq: Option<i64>,
        writer: &mpsc::UnboundedSender<String>,
    ) -> Result<()> {
        if self.store.session(session_id)?.is_none() {
            write_json(
                writer,
                &Response::Error {
                    message: format!("no such session: {session_id}"),
                },
            );
            return Ok(());
        }
        let Ok(mut hub) = self.hub.lock() else {
            return Ok(());
        };
        for list in hub.watchers.values_mut() {
            list.retain(|(wid, _)| *wid != conn_id);
        }
        let events = self.store.events_since(session_id, from_seq.unwrap_or(1))?;
        let last_seq = if let Some((seq, _)) = events.last() {
            *seq
        } else {
            self.store.latest_event_seq(session_id)?
        };
        write_json(
            writer,
            &Response::Subscribed {
                session_id: session_id.to_owned(),
                last_seq,
            },
        );
        for (_, payload) in events {
            let _ = writer.send(payload);
        }
        hub.watchers
            .entry(session_id.to_owned())
            .or_default()
            .push((conn_id, writer.clone()));
        Ok(())
    }

    pub(crate) fn unsubscribe_conn(&self, conn_id: u64) {
        if let Ok(mut hub) = self.hub.lock() {
            for list in hub.watchers.values_mut() {
                list.retain(|(wid, wtx)| *wid != conn_id && !wtx.is_closed());
            }
        }
    }

    pub(crate) async fn compact_session(
        self: &Arc<Self>,
        conn_id: u64,
        session_id: &str,
        writer: &mpsc::UnboundedSender<String>,
    ) -> Result<()> {
        let busy = self
            .running
            .lock()
            .map(|r| r.contains_key(session_id))
            .unwrap_or(false);
        if busy {
            write_json(
                writer,
                &Response::Error {
                    message: "cannot compact while a turn is running on this session".to_owned(),
                },
            );
            return Ok(());
        }
        let workspace = self.session_workspace(session_id)?;
        let control = Arc::new(TurnControl::new());
        let agent = self.build_session_agent(
            session_id,
            &workspace,
            writer,
            control,
            Some((conn_id, writer.clone())),
        );
        match agent.force_compact(session_id).await {
            Ok((_, before_messages, after_messages)) => {
                if let Ok(mut tokens) = self.session_tokens.lock() {
                    tokens.remove(session_id);
                }
                let evt = ServerEvent::SessionCompacted {
                    session_id: session_id.to_owned(),
                    before_messages,
                    after_messages,
                };
                self.publish(session_id, &evt, Some((conn_id, writer)));
                write_json(
                    writer,
                    &Response::Compacted {
                        before_messages,
                        after_messages,
                    },
                );
            }
            Err(error) => {
                write_json(
                    writer,
                    &Response::Error {
                        message: format!("compaction failed: {error}"),
                    },
                );
            }
        }
        Ok(())
    }

    fn set_session_mode(
        &self,
        session_id: &str,
        mode: &str,
        writer: &mpsc::UnboundedSender<String>,
    ) -> Result<()> {
        let Some(parsed) = ApprovalMode::parse(mode) else {
            write_json(
                writer,
                &Response::Error {
                    message: format!(
                        "unknown approval mode `{mode}`; expected default, auto, dont_ask, or bypass"
                    ),
                },
            );
            return Ok(());
        };
        if self.store.session(session_id)?.is_none() {
            write_json(
                writer,
                &Response::Error {
                    message: format!("no such session: {session_id}"),
                },
            );
            return Ok(());
        }
        if let Ok(mut modes) = self.session_modes.lock() {
            modes.insert(session_id.to_owned(), parsed);
        }
        let normalized = match parsed {
            ApprovalMode::Default => "default",
            ApprovalMode::Auto => "auto",
            ApprovalMode::DontAsk => "dont_ask",
            ApprovalMode::Bypass => "bypass",
        };
        write_json(
            writer,
            &Response::ModeUpdated {
                mode: normalized.to_owned(),
            },
        );
        Ok(())
    }

    fn delete_session_rpc(
        &self,
        session_id: &str,
        writer: &mpsc::UnboundedSender<String>,
    ) -> Result<()> {
        let busy = self
            .running
            .lock()
            .map(|r| r.contains_key(session_id))
            .unwrap_or(false);
        if busy {
            write_json(
                writer,
                &Response::Error {
                    message: format!("cannot delete session {session_id} while a turn is running"),
                },
            );
            return Ok(());
        }
        if let Err(err) = self.store.delete_session(session_id) {
            write_json(
                writer,
                &Response::Error {
                    message: err.to_string(),
                },
            );
            return Ok(());
        }
        if let Ok(mut hub) = self.hub.lock() {
            hub.watchers.remove(session_id);
        }
        if let Ok(mut modes) = self.session_modes.lock() {
            modes.remove(session_id);
        }
        if let Ok(mut reads) = self.session_reads.lock() {
            reads.remove(session_id);
        }
        if let Ok(mut tokens) = self.session_tokens.lock() {
            tokens.remove(session_id);
        }
        if let Ok(mut interactive) = self.interactive_sessions.lock() {
            interactive.remove(session_id);
        }
        write_json(
            writer,
            &Response::SessionDeleted {
                session_id: session_id.to_owned(),
            },
        );
        Ok(())
    }
}

fn to_info(session: &feilian_store::Session, running: bool) -> SessionInfo {
    SessionInfo {
        id: session.id.clone(),
        title: session.title.clone(),
        cwd: session.cwd.clone(),
        updated_at: session.updated_at,
        pinned: session.pinned_at.is_some(),
        archived: session.archived,
        running,
    }
}
