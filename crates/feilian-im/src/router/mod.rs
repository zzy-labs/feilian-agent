//! Routes normalized IM events to the Feilian daemon over UDS RPC.

mod actions;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use feilian_client::Client;
use feilian_protocol::{Attachment, AttachmentKind, ServerEvent};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinSet;

use crate::adapter::{
    AdapterMap, ChatKind, ConversationRef, ImAdapter, InboundEvent, PendingApprovalCard,
    PlatformId, ReplyAnchor, ToolTimelineStatus,
};
use crate::error::Result;
use crate::pairing::PairingStore;

const EVENT_DEDUPE_TTL_SECS: i64 = 900;

#[derive(Debug, Clone)]
pub(super) struct PendingApprovalEntry {
    pub(super) platform: PlatformId,
    pub(super) chat_id: String,
    pub(super) tool: String,
    pub(super) preview: String,
    pub(super) trigger_aliases: Vec<String>,
    pub(super) card: Option<PendingApprovalCard>,
}

/// Shared router orchestrating all enabled IM adapters.
pub struct ImRouter {
    inner: Arc<RouterInner>,
}

pub(super) struct RouterInner {
    pub(super) socket: PathBuf,
    /// Fallback workspace when a platform has none configured.
    pub(super) default_cwd: PathBuf,
    /// Per-platform workspace: `[im.<platform>] default_cwd`.
    ///
    /// One global directory meant a Telegram conversation always worked in the
    /// daemon's own tree, so "create a project in ~/code" failed inside the sandbox
    /// no matter what the configuration said.
    pub(super) platform_cwds: HashMap<PlatformId, PathBuf>,
    pub(super) pairing: PairingStore,
    pub(super) adapters: AdapterMap,
    pub(super) interactive_cards: HashMap<PlatformId, bool>,
    pub(super) approval_timeouts: HashMap<PlatformId, u64>,
    pub(super) active_turns: Mutex<HashMap<ConversationRef, String>>,
    pub(super) pending_approvals: Mutex<HashMap<u64, PendingApprovalEntry>>,
}

impl ImRouter {
    pub fn new(home: PathBuf, socket: PathBuf, default_cwd: PathBuf, adapters: AdapterMap) -> Self {
        let interactive_cards = adapters
            .keys()
            .map(|&platform| {
                let interactive = match platform {
                    PlatformId::Feishu => feilian_config::resolve_feishu(&home)
                        .ok()
                        .flatten()
                        .map(|cfg| cfg.interactive_cards)
                        .unwrap_or(true),
                    PlatformId::Telegram => feilian_config::resolve_telegram(&home)
                        .ok()
                        .flatten()
                        .map(|cfg| cfg.interactive_keyboards)
                        .unwrap_or(true),
                };
                (platform, interactive)
            })
            .collect();
        let approval_timeouts = adapters
            .keys()
            .map(|&platform| {
                let secs = match platform {
                    PlatformId::Feishu => feilian_config::resolve_feishu(&home)
                        .ok()
                        .flatten()
                        .map(|cfg| cfg.approval_timeout_secs)
                        .unwrap_or(120),
                    PlatformId::Telegram => feilian_config::resolve_telegram(&home)
                        .ok()
                        .flatten()
                        .map(|cfg| cfg.approval_timeout_secs)
                        .unwrap_or(120),
                };
                (platform, secs)
            })
            .collect();

        let platform_cwds = adapters
            .keys()
            .filter_map(|&platform| {
                let configured = match platform {
                    PlatformId::Feishu => feilian_config::resolve_feishu(&home)
                        .ok()
                        .flatten()
                        .and_then(|cfg| cfg.default_cwd),
                    PlatformId::Telegram => feilian_config::resolve_telegram(&home)
                        .ok()
                        .flatten()
                        .and_then(|cfg| cfg.default_cwd),
                }?;
                // `~` is expanded here: the router hands this to the daemon, which
                // resolves relative paths against [agent] workspace, so a literal `~`
                // would resolve to <workspace>/~/...
                Some((platform, configured))
            })
            .collect();

        Self {
            inner: Arc::new(RouterInner {
                socket,
                default_cwd,
                platform_cwds,
                pairing: PairingStore::for_home(&home),
                adapters,
                interactive_cards,
                approval_timeouts,
                active_turns: Mutex::new(HashMap::new()),
                pending_approvals: Mutex::new(HashMap::new()),
            }),
        }
    }

    /// Run all registered adapters and dispatch events until `shutdown` signals `true`.
    pub async fn run(self, mut shutdown: watch::Receiver<bool>) -> Result<()> {
        let (ingress_tx, mut ingress_rx) = mpsc::channel::<InboundEvent>(128);
        let mut adapter_tasks = JoinSet::new();

        for adapter in self.inner.adapters.values() {
            let adapter = Arc::clone(adapter);
            let tx = ingress_tx.clone();
            let rx = shutdown.clone();
            adapter_tasks.spawn(async move {
                if let Err(err) = adapter.run(tx, rx).await {
                    tracing::error!(
                        platform = adapter.platform().as_str(),
                        error = %err,
                        "IM adapter exited with error"
                    );
                }
            });
        }
        drop(ingress_tx);

        let mut work_tasks = JoinSet::new();
        loop {
            if *shutdown.borrow() {
                break;
            }
            tokio::select! {
                changed = shutdown.changed() => {
                    if changed.is_err() || *shutdown.borrow() {
                        break;
                    }
                }
                maybe_event = ingress_rx.recv() => {
                    let Some(event) = maybe_event else {
                        break;
                    };
                    let inner = Arc::clone(&self.inner);
                    work_tasks.spawn(async move {
                        if let Err(err) = inner.handle_event(event).await {
                            tracing::warn!(error = %err, "IM router event error");
                        }
                    });
                }
            }
        }

        while let Some(res) = work_tasks.join_next().await {
            if let Err(err) = res {
                tracing::error!(error = %err, "IM worker task panicked");
            }
        }
        while let Some(res) = adapter_tasks.join_next().await {
            if let Err(err) = res {
                tracing::error!(error = %err, "IM adapter task panicked");
            }
        }
        Ok(())
    }
}

impl RouterInner {
    async fn handle_event(self: &Arc<Self>, event: InboundEvent) -> Result<()> {
        match event {
            InboundEvent::CardAction {
                event_id,
                target,
                chat_kind: _,
                message_id: _,
                operator_id,
                operator_aliases,
                operator_name,
                action,
                sync_reply,
            } => {
                self.handle_card_action(
                    event_id,
                    target,
                    operator_id,
                    operator_aliases,
                    operator_name,
                    action,
                    sync_reply,
                )
                .await
            }
            InboundEvent::Message {
                event_id,
                target,
                anchor,
                chat_kind,
                sender_id,
                sender_aliases,
                sender_name,
                text,
                attachments,
                bot_mentioned,
                new_topic_requested,
            } => {
                self.handle_message(
                    event_id,
                    target,
                    anchor,
                    chat_kind,
                    sender_id,
                    sender_aliases,
                    sender_name,
                    text,
                    attachments,
                    bot_mentioned,
                    new_topic_requested,
                )
                .await
            }
        }
    }

    pub(super) async fn is_sender_authorized(
        &self,
        adapter: &Arc<dyn ImAdapter>,
        aliases: &[String],
        chat_id: &str,
    ) -> bool {
        if let Some(allowed) = adapter.allows_static(aliases, chat_id) {
            return allowed;
        }
        self.pairing
            .is_approved(adapter.platform().as_str(), aliases)
            .unwrap_or(false)
    }

    #[allow(clippy::too_many_arguments)]
    async fn handle_message(
        self: &Arc<Self>,
        event_id: String,
        target: ConversationRef,
        anchor: ReplyAnchor,
        chat_kind: ChatKind,
        sender_id: String,
        sender_aliases: Vec<String>,
        sender_name: String,
        text: String,
        attachments: Vec<Attachment>,
        _bot_mentioned: bool,
        new_topic_requested: bool,
    ) -> Result<()> {
        let Some(adapter) = self.adapters.get(&target.platform).cloned() else {
            return Ok(());
        };
        if !self.claim_event(target.platform, &event_id).await {
            return Ok(());
        }

        if !self
            .is_sender_authorized(&adapter, &sender_aliases, &target.chat_id)
            .await
        {
            if chat_kind == ChatKind::Dm {
                self.issue_pairing_notice(
                    &adapter,
                    &anchor,
                    &sender_id,
                    &sender_aliases,
                    &sender_name,
                )
                .await;
            }
            return Ok(());
        }

        let trimmed = text.trim();
        if trimmed.is_empty() && attachments.is_empty() {
            return Ok(());
        }

        // Attach the platform Typing badge immediately on accepting user content.
        adapter.on_processing_start(&anchor).await;
        let outcome = self
            .dispatch_authorized_message(
                Arc::clone(&adapter),
                target,
                anchor.clone(),
                sender_aliases,
                trimmed,
                attachments,
                new_topic_requested,
            )
            .await;
        adapter
            .on_processing_complete(&anchor, outcome.is_err())
            .await;
        outcome
    }

    #[allow(clippy::too_many_arguments)]
    async fn dispatch_authorized_message(
        self: &Arc<Self>,
        adapter: Arc<dyn ImAdapter>,
        target: ConversationRef,
        anchor: ReplyAnchor,
        sender_aliases: Vec<String>,
        trimmed: &str,
        attachments: Vec<Attachment>,
        new_topic_requested: bool,
    ) -> Result<()> {
        if !trimmed.is_empty()
            && self
                .try_handle_command(
                    &adapter,
                    &target,
                    &anchor,
                    &sender_aliases,
                    trimmed,
                    new_topic_requested,
                )
                .await?
        {
            return Ok(());
        }

        if let Some(active_session_id) = self.active_session_for(&target) {
            let mut client = Client::connect(&self.socket).await?;
            let steer_text = format_steer_with_attachments(trimmed, &attachments);
            client.steer(&active_session_id, &steer_text).await?;
            return Ok(());
        }

        self.run_conversation_turn(
            adapter,
            target,
            anchor,
            sender_aliases,
            trimmed,
            attachments,
            new_topic_requested,
        )
        .await
    }

    pub(super) async fn claim_event(&self, platform: PlatformId, event_id: &str) -> bool {
        let Ok(mut client) = Client::connect(&self.socket).await else {
            return false;
        };
        client
            .im_event_claim(platform.as_str(), event_id, EVENT_DEDUPE_TTL_SECS)
            .await
            .unwrap_or(true)
    }

    pub(super) async fn resolve_or_create_session(
        &self,
        client: &mut Client,
        target: &ConversationRef,
        force_new: bool,
    ) -> Result<String> {
        let interactive = self.is_interactive(target.platform);
        if !force_new
            && let Some(binding) = client
                .im_binding_get(
                    target.platform.as_str(),
                    &target.account_id,
                    &target.chat_id,
                    &target.thread_id,
                )
                .await?
            && client
                .resume_session(&binding.session_id, Some(interactive))
                .await
                .is_ok()
        {
            return Ok(binding.session_id);
        }

        let title = format!("{} {}", target.platform.as_str(), target.chat_id);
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
        if let Some(adapter) = self.adapters.get(&target.platform) {
            let mode = match adapter.approval_mode() {
                feilian_config::ApprovalMode::Default => "default",
                feilian_config::ApprovalMode::Auto => "auto",
                feilian_config::ApprovalMode::DontAsk => "dont_ask",
                feilian_config::ApprovalMode::Bypass => "bypass",
            };
            let _ = client.set_mode(&session.id, mode).await;
        }
        Ok(session.id)
    }

    /// The workspace a new session on this platform gets.
    pub(super) fn cwd_for(&self, platform: PlatformId) -> PathBuf {
        self.platform_cwds
            .get(&platform)
            .cloned()
            .unwrap_or_else(|| self.default_cwd.clone())
    }

    pub(super) fn is_interactive(&self, platform: PlatformId) -> bool {
        self.interactive_cards
            .get(&platform)
            .copied()
            .unwrap_or(false)
    }

    pub(super) fn active_session_for(&self, target: &ConversationRef) -> Option<String> {
        self.active_turns
            .lock()
            .ok()
            .and_then(|turns| turns.get(target).cloned())
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn run_conversation_turn(
        self: &Arc<Self>,
        adapter: Arc<dyn ImAdapter>,
        target: ConversationRef,
        anchor: ReplyAnchor,
        trigger_aliases: Vec<String>,
        prompt: &str,
        attachments: Vec<Attachment>,
        force_new_session: bool,
    ) -> Result<()> {
        let mut client = Client::connect(&self.socket).await?;
        let session_id = self
            .resolve_or_create_session(&mut client, &target, force_new_session)
            .await?;

        if let Ok(mut turns) = self.active_turns.lock() {
            turns.insert(target.clone(), session_id.clone());
        }

        let outcome = self
            .drive_turn_with_stream(
                &mut client,
                adapter,
                &anchor,
                &session_id,
                &trigger_aliases,
                prompt,
                attachments,
            )
            .await;

        if let Ok(mut turns) = self.active_turns.lock() {
            turns.remove(&target);
        }
        self.retire_chat_approvals(target.platform, &anchor.chat_id)
            .await;
        outcome
    }

    #[allow(clippy::too_many_arguments)]
    async fn drive_turn_with_stream(
        self: &Arc<Self>,
        client: &mut Client,
        adapter: Arc<dyn ImAdapter>,
        anchor: &ReplyAnchor,
        session_id: &str,
        trigger_aliases: &[String],
        prompt: &str,
        attachments: Vec<Attachment>,
    ) -> Result<()> {
        let mut stream = adapter.begin_reply_stream(anchor, session_id).await;
        let (tx, mut rx) = mpsc::unbounded_channel::<ServerEvent>();
        let turn_fut = client.run_turn_with_attachments(session_id, prompt, attachments, tx);
        tokio::pin!(turn_fut);

        let mut approval_tasks = JoinSet::new();
        let mut acc_text = String::new();
        let mut saw_turn_failed = false;
        let mut turn_result = None;
        let timeout_secs = self
            .approval_timeouts
            .get(&adapter.platform())
            .copied()
            .unwrap_or(120);

        loop {
            tokio::select! {
                res = &mut turn_fut, if turn_result.is_none() => {
                    turn_result = Some(res);
                    break;
                }
                maybe_ev = rx.recv() => {
                    let Some(ev) = maybe_ev else {
                        break;
                    };
                    self.handle_turn_event(
                        ev,
                        &mut acc_text,
                        &mut saw_turn_failed,
                        &mut *stream,
                        &adapter,
                        anchor,
                        session_id,
                        trigger_aliases,
                        timeout_secs,
                        &mut approval_tasks,
                    )
                    .await;
                }
            }
        }

        while let Ok(ev) = rx.try_recv() {
            self.handle_turn_event(
                ev,
                &mut acc_text,
                &mut saw_turn_failed,
                &mut *stream,
                &adapter,
                anchor,
                session_id,
                trigger_aliases,
                timeout_secs,
                &mut approval_tasks,
            )
            .await;
        }
        approval_tasks.abort_all();

        let res = match turn_result {
            Some(r) => r,
            None => turn_fut.await,
        };
        match res {
            Ok(summary) => {
                let final_text = if summary.text.is_empty() {
                    acc_text.as_str()
                } else {
                    summary.text.as_str()
                };
                stream.finish(final_text, saw_turn_failed, false).await?;
            }
            Err(feilian_client::ClientError::Interrupted) => {
                stream.finish(&acc_text, false, true).await?;
            }
            Err(err) => {
                let msg = format!("{acc_text}\n\nError: {err}").trim().to_owned();
                stream.finish(&msg, true, false).await?;
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn handle_turn_event(
        self: &Arc<Self>,
        event: ServerEvent,
        acc_text: &mut String,
        saw_turn_failed: &mut bool,
        stream: &mut dyn crate::adapter::ReplyStream,
        adapter: &Arc<dyn ImAdapter>,
        anchor: &ReplyAnchor,
        session_id: &str,
        trigger_aliases: &[String],
        timeout_secs: u64,
        approval_tasks: &mut JoinSet<()>,
    ) {
        match event {
            ServerEvent::TextDelta { text, .. } => {
                acc_text.push_str(&text);
                stream.on_text_delta(&text).await;
            }
            ServerEvent::ToolStarted { name, .. } => {
                stream
                    .on_tool_event(&name, ToolTimelineStatus::Running)
                    .await;
            }
            ServerEvent::ToolFinished { name, is_error, .. } => {
                let status = if is_error {
                    ToolTimelineStatus::Failed
                } else {
                    ToolTimelineStatus::Done
                };
                stream.on_tool_event(&name, status).await;
            }
            ServerEvent::ApprovalRequested {
                id, tool, preview, ..
            } => {
                let card = adapter
                    .send_approval_prompt(anchor, id, session_id, &tool, &preview, timeout_secs)
                    .await
                    .ok()
                    .flatten();
                let entry = PendingApprovalEntry {
                    platform: adapter.platform(),
                    chat_id: anchor.chat_id.clone(),
                    tool,
                    preview,
                    trigger_aliases: trigger_aliases.to_vec(),
                    card: card.clone(),
                };
                if let Ok(mut pending) = self.pending_approvals.lock() {
                    pending.insert(id, entry);
                }
                if let Some(card) = card {
                    let inner = Arc::clone(self);
                    let adapter = Arc::clone(adapter);
                    approval_tasks.spawn(async move {
                        tokio::time::sleep(Duration::from_secs(timeout_secs.saturating_add(1)))
                            .await;
                        let stale = inner
                            .pending_approvals
                            .lock()
                            .ok()
                            .and_then(|mut map| map.remove(&id));
                        if stale.is_some() {
                            let label = if adapter.language() == "zh" {
                                "⌛ 已超时 — 默认已拒绝"
                            } else {
                                "⌛ Timed out — denied by default"
                            };
                            adapter.settle_approval_prompt(&card, label, "grey").await;
                        }
                    });
                }
            }
            ServerEvent::TurnFailed { message, .. } => {
                *saw_turn_failed = true;
                if !acc_text.contains(&message) {
                    if !acc_text.is_empty() {
                        acc_text.push_str("\n\n");
                    }
                    acc_text.push_str(&format!("❌ Error: {message}"));
                }
            }
            _ => {}
        }
    }

    async fn retire_chat_approvals(&self, platform: PlatformId, chat_id: &str) {
        let mut entries = Vec::new();
        if let Ok(mut map) = self.pending_approvals.lock() {
            map.retain(|_, v| {
                if v.platform == platform && v.chat_id == chat_id {
                    entries.push(v.clone());
                    false
                } else {
                    true
                }
            });
        }
        if let Some(adapter) = self.adapters.get(&platform) {
            let label = if adapter.language() == "zh" {
                "🛑 回合已结束 — 审批已关闭"
            } else {
                "🛑 Turn ended — closed"
            };
            for entry in entries {
                if let Some(card) = entry.card {
                    adapter.settle_approval_prompt(&card, label, "grey").await;
                }
            }
        }
    }
}

fn format_steer_with_attachments(trimmed: &str, attachments: &[Attachment]) -> String {
    if attachments.is_empty() {
        return trimmed.to_owned();
    }
    let mut lines = Vec::new();
    if !trimmed.is_empty() {
        lines.push(trimmed.to_owned());
    }
    for att in attachments {
        let kind = match att.kind {
            AttachmentKind::Image => "image",
            AttachmentKind::Audio => "audio",
            AttachmentKind::File => "file",
            AttachmentKind::Video => "video",
        };
        let label = att
            .file_name
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&att.path);
        lines.push(format!(
            "[Attached {kind}: {label} ({}, path: {})]",
            att.mime_type, att.path
        ));
    }
    lines.join("\n")
}
