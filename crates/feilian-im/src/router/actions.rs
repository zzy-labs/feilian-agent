//! Slash command handling, pairing notices, and interactive card action dispatch.

use std::sync::Arc;

use feilian_client::Client;
use tokio::sync::oneshot;

use crate::adapter::{CardActionKind, ConversationRef, ImAdapter, ReplyAnchor, SyncCardAnswer};
use crate::error::Result;
use crate::pairing::PairingIssue;
use crate::router::RouterInner;

impl RouterInner {
    pub(super) async fn issue_pairing_notice(
        &self,
        adapter: &Arc<dyn ImAdapter>,
        anchor: &ReplyAnchor,
        sender_id: &str,
        aliases: &[String],
        sender_name: &str,
    ) {
        let platform = adapter.platform().as_str();
        let Ok(issue) = self
            .pairing
            .request_pairing(platform, sender_id, aliases, sender_name)
        else {
            return;
        };
        let msg = match issue {
            PairingIssue::Issued(code) => {
                if adapter.language() == "zh" {
                    format!(
                        "🔑 尚未授权访问。请在主机运行以下命令完成配对：\n`feilian im approve {platform} {code}`\n（配对码 1 小时内有效）"
                    )
                } else {
                    format!(
                        "🔑 Unauthorized sender. Ask the host operator to run:\n`feilian im approve {platform} {code}`\n(code expires in 1 hour)"
                    )
                }
            }
            PairingIssue::RateLimited => {
                "⏳ Pairing code already issued recently. Ask the host operator to approve it."
                    .to_owned()
            }
            PairingIssue::PendingCapReached => {
                "⚠️ Too many pending pairing requests on this platform. Ask the host operator to review pending codes."
                    .to_owned()
            }
            PairingIssue::AlreadyNotifiedRecently => return,
        };
        let _ = adapter.send_text(anchor, &msg).await;
    }

    pub(super) async fn try_handle_command(
        self: &Arc<Self>,
        adapter: &Arc<dyn ImAdapter>,
        target: &ConversationRef,
        anchor: &ReplyAnchor,
        sender_aliases: &[String],
        text: &str,
        new_topic_requested: bool,
    ) -> Result<bool> {
        if !text.starts_with('/') {
            return Ok(false);
        }
        let mut parts = text[1..].splitn(2, char::is_whitespace);
        let cmd = parts.next().unwrap_or_default().to_ascii_lowercase();
        let arg = parts.next().map(str::trim).unwrap_or_default();

        match cmd.as_str() {
            "stop" | "cancel" => {
                if let Some(session_id) = self.active_session_for(target) {
                    let mut client = Client::connect(&self.socket).await?;
                    let _ = client.interrupt(&session_id).await;
                } else {
                    let _ = adapter.send_text(anchor, "No active turn running.").await;
                }
                Ok(true)
            }
            "redirect" if !arg.is_empty() => {
                self.handle_redirect_command(
                    adapter,
                    target,
                    anchor,
                    sender_aliases,
                    arg,
                    new_topic_requested,
                )
                .await
            }
            "new" => self.handle_new_command(adapter, target, anchor, arg).await,
            "compact" => self.handle_compact_command(adapter, target, anchor).await,
            "sessions" => self.handle_sessions_command(adapter, target, anchor).await,
            "mode" => self.handle_mode_command(adapter, target, anchor, arg).await,
            _ => Ok(false),
        }
    }

    async fn handle_redirect_command(
        self: &Arc<Self>,
        adapter: &Arc<dyn ImAdapter>,
        target: &ConversationRef,
        anchor: &ReplyAnchor,
        sender_aliases: &[String],
        arg: &str,
        new_topic_requested: bool,
    ) -> Result<bool> {
        if let Some(session_id) = self.active_session_for(target) {
            let mut client = Client::connect(&self.socket).await?;
            client.redirect(&session_id, arg).await?;
            return Ok(true);
        }
        if new_topic_requested {
            return Ok(false);
        }
        self.run_conversation_turn(
            Arc::clone(adapter),
            target.clone(),
            anchor.clone(),
            sender_aliases.to_vec(),
            arg,
            Vec::new(),
            false,
        )
        .await?;
        Ok(true)
    }

    async fn handle_new_command(
        &self,
        adapter: &Arc<dyn ImAdapter>,
        target: &ConversationRef,
        anchor: &ReplyAnchor,
        arg: &str,
    ) -> Result<bool> {
        let mut client = Client::connect(&self.socket).await?;
        let title = if arg.is_empty() {
            format!("{} {}", adapter.platform().as_str(), target.chat_id)
        } else {
            arg.to_owned()
        };
        let interactive = self.is_interactive(target.platform);
        let session = client
            .create_session(
                title,
                self.cwd_for(target.platform).display().to_string(),
                interactive,
            )
            .await?;
        client
            .im_binding_set(
                target.platform.as_str(),
                &target.account_id,
                &target.chat_id,
                &target.thread_id,
                &session.id,
            )
            .await?;
        let _ = adapter
            .send_text(anchor, &format!("✨ Started new session `{}`.", session.id))
            .await;
        Ok(true)
    }

    async fn handle_compact_command(
        &self,
        adapter: &Arc<dyn ImAdapter>,
        target: &ConversationRef,
        anchor: &ReplyAnchor,
    ) -> Result<bool> {
        if self.active_session_for(target).is_some() {
            let _ = adapter
                .send_text(anchor, "Cannot compact while a turn is running.")
                .await;
            return Ok(true);
        }
        let mut client = Client::connect(&self.socket).await?;
        let session_id = self
            .resolve_or_create_session(&mut client, target, false)
            .await?;
        let (before, after) = client.compact(&session_id).await?;
        let _ = adapter
            .send_text(
                anchor,
                &format!("🧹 Compacted session history: {before} -> {after} messages."),
            )
            .await;
        Ok(true)
    }

    async fn handle_sessions_command(
        &self,
        adapter: &Arc<dyn ImAdapter>,
        target: &ConversationRef,
        anchor: &ReplyAnchor,
    ) -> Result<bool> {
        let mut client = Client::connect(&self.socket).await?;
        let binding = client
            .im_binding_get(
                target.platform.as_str(),
                &target.account_id,
                &target.chat_id,
                &target.thread_id,
            )
            .await?;
        let sessions = client.list_sessions().await?;
        adapter
            .send_sessions_card(
                anchor,
                binding.as_ref().map(|b| b.session_id.as_str()),
                &sessions,
            )
            .await?;
        Ok(true)
    }

    async fn handle_mode_command(
        &self,
        adapter: &Arc<dyn ImAdapter>,
        target: &ConversationRef,
        anchor: &ReplyAnchor,
        arg: &str,
    ) -> Result<bool> {
        let mut client = Client::connect(&self.socket).await?;
        let session_id = self
            .resolve_or_create_session(&mut client, target, false)
            .await?;
        if arg.is_empty() {
            adapter
                .send_mode_picker_card(anchor, &session_id, None)
                .await?;
        } else {
            let mode = client.set_mode(&session_id, arg).await?;
            let _ = adapter
                .send_text(anchor, &format!("⚙️ Approval mode set to `{mode}`."))
                .await;
        }
        Ok(true)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn handle_card_action(
        &self,
        event_id: String,
        target: ConversationRef,
        _operator_id: String,
        operator_aliases: Vec<String>,
        operator_name: String,
        action: CardActionKind,
        sync_reply: Option<oneshot::Sender<SyncCardAnswer>>,
    ) -> Result<()> {
        let Some(adapter) = self.adapters.get(&target.platform).cloned() else {
            return Ok(());
        };
        if !self.claim_event(target.platform, &event_id).await {
            if let Some(tx) = sync_reply {
                let _ = tx.send(SyncCardAnswer::toast("info", "Duplicate action ignored"));
            }
            return Ok(());
        }
        if !self
            .is_sender_authorized(&adapter, &operator_aliases, &target.chat_id)
            .await
        {
            if let Some(tx) = sync_reply {
                let _ = tx.send(SyncCardAnswer::toast(
                    "error",
                    "🚫 Not authorized for this bot",
                ));
            }
            return Ok(());
        }

        let answer = self
            .dispatch_card_action(&adapter, &target, &operator_aliases, &operator_name, action)
            .await;
        if let Some(tx) = sync_reply {
            let _ = tx.send(answer);
        }
        Ok(())
    }

    async fn dispatch_card_action(
        &self,
        adapter: &Arc<dyn ImAdapter>,
        target: &ConversationRef,
        operator_aliases: &[String],
        operator_name: &str,
        action: CardActionKind,
    ) -> SyncCardAnswer {
        match action {
            CardActionKind::ApprovalDecision {
                request_id,
                approved,
                preview: _,
            } => {
                self.handle_approval_decision(
                    adapter,
                    target,
                    operator_aliases,
                    operator_name,
                    request_id,
                    approved,
                )
                .await
            }
            CardActionKind::StopTurn { session_id } => match Client::connect(&self.socket).await {
                Ok(mut client) => match client.interrupt(&session_id).await {
                    Ok(()) => SyncCardAnswer::toast("info", "Stopping turn..."),
                    Err(_) => SyncCardAnswer::toast("warning", "Turn already finished"),
                },
                Err(err) => SyncCardAnswer::toast("error", format!("Daemon error: {err}")),
            },
            CardActionKind::SelectSession { session_id } => {
                match Client::connect(&self.socket).await {
                    Ok(mut client) => {
                        match client
                            .im_binding_set(
                                target.platform.as_str(),
                                &target.account_id,
                                &target.chat_id,
                                &target.thread_id,
                                &session_id,
                            )
                            .await
                        {
                            Ok(_) => SyncCardAnswer::toast(
                                "success",
                                format!("Switched to session {session_id}"),
                            ),
                            Err(err) => SyncCardAnswer::toast("error", format!("Failed: {err}")),
                        }
                    }
                    Err(err) => SyncCardAnswer::toast("error", format!("Daemon error: {err}")),
                }
            }
            CardActionKind::SetMode { session_id, mode } => {
                match Client::connect(&self.socket).await {
                    Ok(mut client) => match client.set_mode(&session_id, &mode).await {
                        Ok(updated) => {
                            SyncCardAnswer::toast("success", format!("Mode set to {updated}"))
                        }
                        Err(err) => SyncCardAnswer::toast("error", format!("Failed: {err}")),
                    },
                    Err(err) => SyncCardAnswer::toast("error", format!("Daemon error: {err}")),
                }
            }
        }
    }

    async fn handle_approval_decision(
        &self,
        adapter: &Arc<dyn ImAdapter>,
        target: &ConversationRef,
        operator_aliases: &[String],
        operator_name: &str,
        request_id: u64,
        approved: bool,
    ) -> SyncCardAnswer {
        // In open `allow_all_users` mode, restrict approval taps to the requester.
        let open_mode = adapter.allows_static(&[], "") == Some(true);
        let mut unauthorized = false;
        let entry = self.pending_approvals.lock().ok().and_then(|mut map| {
            let existing = map.get(&request_id)?;
            if existing.chat_id != target.chat_id {
                return None;
            }
            if open_mode
                && !existing.trigger_aliases.is_empty()
                && !operator_aliases
                    .iter()
                    .any(|a| existing.trigger_aliases.iter().any(|t| t == a))
            {
                unauthorized = true;
                return None;
            }
            map.remove(&request_id)
        });
        if unauthorized {
            return SyncCardAnswer::toast("error", "🚫 Only the requester can approve this action");
        }
        let Some(entry) = entry else {
            return SyncCardAnswer::toast("warning", "⌛ Approval already settled or expired");
        };
        match Client::connect(&self.socket).await {
            Ok(mut client) => match client.respond_approval(request_id, approved).await {
                Ok(()) => {
                    let label = if approved {
                        "✅ Approved"
                    } else {
                        "❌ Denied"
                    };
                    let mut answer =
                        SyncCardAnswer::toast(if approved { "success" } else { "info" }, label);
                    if let Some(card) = adapter.settled_approval_card_json(
                        &entry.tool,
                        &entry.preview,
                        operator_name,
                        approved,
                    ) {
                        answer = answer.with_card(card);
                    } else if let Some(pending_card) = entry.card {
                        let settled_label = match (adapter.language(), approved) {
                            ("zh", true) => format!("✅ 已允许 ({operator_name})"),
                            ("zh", false) => format!("❌ 已拒绝 ({operator_name})"),
                            (_, true) => format!("✅ Allowed by {operator_name}"),
                            (_, false) => format!("❌ Denied by {operator_name}"),
                        };
                        let template = if approved { "green" } else { "red" };
                        adapter
                            .settle_approval_prompt(&pending_card, &settled_label, template)
                            .await;
                    }
                    answer
                }
                Err(err) => SyncCardAnswer::toast("error", format!("Failed: {err}")),
            },
            Err(err) => SyncCardAnswer::toast("error", format!("Daemon error: {err}")),
        }
    }
}
