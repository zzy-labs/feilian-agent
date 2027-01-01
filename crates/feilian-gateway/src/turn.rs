//! Turn execution, event publishing, and dynamic prompt section assembly.

use std::borrow::Cow;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use feilian_approval::Policy;
use feilian_core::{Agent, TurnControl, TurnError, TurnEvent, TurnOutcome};
use feilian_protocol::{Attachment, Response, ServerEvent, TurnSummary};
use feilian_provider::{
    GeminiOptions, LlmRequest, MediaAttachment, Message, ModelClient, Provider, ProviderEvent,
};
use feilian_store::StoreError;
use feilian_tools::{SubagentRunner, ToolRegistry};
use tokio::sync::mpsc;
use tracing::Instrument;

use crate::approver::ClientApprover;
use crate::subagent::GatewaySubagentRunner;
use crate::{Gateway, ModelConfig, Result, write_json};

static NEXT_TURN_ID: AtomicU64 = AtomicU64::new(1);

impl Gateway {
    #[allow(dead_code)]
    pub(crate) async fn run_turn(
        self: &Arc<Self>,
        conn_id: Option<u64>,
        session_id: &str,
        prompt: &str,
        writer: &mpsc::UnboundedSender<String>,
    ) -> Result<()> {
        self.run_turn_with_attachments(conn_id, session_id, prompt, &[], writer)
            .await
    }

    pub(crate) async fn run_turn_with_attachments(
        self: &Arc<Self>,
        conn_id: Option<u64>,
        session_id: &str,
        prompt: &str,
        attachments: &[Attachment],
        writer: &mpsc::UnboundedSender<String>,
    ) -> Result<()> {
        let Some(control) = self.mark_running(session_id) else {
            write_json(
                writer,
                &Response::Error {
                    message: format!("session {session_id} already has a turn in flight"),
                },
            );
            return Ok(());
        };

        let turn_id = NEXT_TURN_ID.fetch_add(1, Ordering::Relaxed);
        let span = tracing::info_span!("turn", session_id = %session_id, turn_id);
        let result = self
            .run_turn_inner(conn_id, session_id, prompt, attachments, writer, control)
            .instrument(span)
            .await;

        self.mark_finished(session_id);
        result
    }

    async fn run_turn_inner(
        self: &Arc<Self>,
        conn_id: Option<u64>,
        session_id: &str,
        prompt: &str,
        raw_attachments: &[Attachment],
        writer: &mpsc::UnboundedSender<String>,
        control: Arc<TurnControl>,
    ) -> Result<()> {
        let origin = conn_id.map(|id| (id, writer));
        let (workspace, is_top_level) = self.session_turn_context(session_id)?;
        let model = self.current_model();
        let mut attachments = match crate::audio::validate_attachments(
            model.home.as_deref(),
            &workspace,
            raw_attachments,
        ) {
            Ok(list) => list,
            Err(reason) => {
                tracing::warn!(session_id = %session_id, reason = %reason, "rejected invalid attachment");
                write_json(writer, &Response::Error { message: reason });
                return Ok(());
            }
        };
        let agent = self.build_session_agent(
            session_id,
            &workspace,
            writer,
            Arc::clone(&control),
            conn_id.map(|id| (id, writer.clone())),
        );

        let observed_tokens = self
            .session_tokens
            .lock()
            .ok()
            .and_then(|tokens| tokens.get(session_id).copied());
        // Compaction runs between turns, before the new input is appended: it is
        // the only operation allowed to break the prompt-cache prefix.
        if let Err(error) = agent.compact_with_usage(session_id, observed_tokens).await {
            tracing::warn!(session_id = %session_id, error = %error, "compaction failed");
        }

        let prompt_with_media =
            crate::audio::prepare_prompt_and_attachments(&model, prompt, &mut attachments).await;
        let effective_prompt: Cow<'_, str> = if is_top_level
            && let Some(home) = &model.home
            && let Some(crash) = feilian_config::diagnostics::take_pending_crash_notice(home)
        {
            tracing::info!(
                component = %crash.component,
                location = %crash.location,
                "injecting post-crash issue prompt into turn"
            );
            Cow::Owned(format!(
                "{}\n\n{prompt_with_media}",
                feilian_config::diagnostics::crash_issue_system_reminder(&crash)
            ))
        } else {
            Cow::Owned(prompt_with_media)
        };

        let started = ServerEvent::TurnStarted {
            session_id: session_id.to_owned(),
        };
        self.publish(session_id, &started, origin);

        let outcome = self
            .drive_turn(
                &agent,
                session_id,
                &effective_prompt,
                &attachments,
                control,
                origin,
            )
            .await;
        self.finalize_turn_outcome(session_id, outcome, writer, origin);

        // Naming runs after the answer is delivered, on its own task: it is cosmetic, it
        // must never delay or fail a turn, and it happens once per session.
        let gateway = Arc::clone(self);
        let session = session_id.to_owned();
        let origin = origin.map(|(id, tx)| (id, tx.clone()));
        tokio::spawn(async move {
            gateway.maybe_title_session(&session, origin).await;
        });

        Ok(())
    }

    fn session_turn_context(&self, session_id: &str) -> Result<(PathBuf, bool)> {
        let session = self
            .store
            .session(session_id)?
            .ok_or_else(|| StoreError::SessionNotFound(session_id.to_owned()))?;
        let workspace = if session.cwd.is_empty() {
            self.workspace.clone()
        } else {
            PathBuf::from(&session.cwd)
        };
        Ok((workspace, session.parent_id.is_none()))
    }

    pub(crate) fn session_workspace(&self, session_id: &str) -> Result<PathBuf> {
        self.session_turn_context(session_id).map(|(ws, _)| ws)
    }

    pub(crate) fn build_session_agent(
        self: &Arc<Self>,
        session_id: &str,
        workspace: &Path,
        writer: &mpsc::UnboundedSender<String>,
        control: Arc<TurnControl>,
        subagent_origin: Option<(u64, mpsc::UnboundedSender<String>)>,
    ) -> Agent<ModelClient> {
        let model = self.current_model();
        let variant = feilian_prompts::Variant::for_provider(&model.provider);
        let prompt_context = feilian_prompts::PromptContext {
            os: std::env::consts::OS.to_owned(),
            shell: std::env::var("SHELL")
                .ok()
                .and_then(|shell| {
                    std::path::Path::new(&shell)
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                })
                .unwrap_or_else(|| "sh".to_owned()),
            workspace: workspace.display().to_string(),
            model: model.model.clone(),
            network: self.network_summary(),
            approval: mode_name(self.current_model().approval_mode).to_owned(),
            approval_effect: approval_effect(self.current_model().approval_mode).to_owned(),
            persona: feilian_config::read_persona(),
        };

        let system_blocks = match feilian_prompts::system(&prompt_context, variant) {
            Ok(mut rendered) => {
                self.append_skills(&mut rendered, variant, &model);
                self.append_memory(&mut rendered, variant, &model);
                rendered
                    .sections
                    .into_iter()
                    .map(|section| feilian_provider::SystemBlock {
                        text: section.text,
                        cacheable: section.cacheable,
                    })
                    .collect()
            }
            Err(error) => {
                tracing::warn!(error = %error, "failed to build the system prompt");
                Vec::new()
            }
        };

        let read_files = self
            .session_reads
            .lock()
            .ok()
            .map(|mut map| {
                Arc::clone(
                    map.entry(session_id.to_owned())
                        .or_insert_with(|| Arc::new(std::sync::Mutex::new(HashMap::new()))),
                )
            })
            .unwrap_or_default();

        let subagent_runner: Arc<dyn SubagentRunner> = Arc::new(GatewaySubagentRunner {
            gateway: Arc::clone(self),
            parent_session_id: session_id.to_owned(),
            parent_workspace: workspace.to_path_buf(),
            parent_control: Arc::clone(&control),
            origin: subagent_origin,
        });

        let mut agent = Agent::new(
            ModelClient::new(model.wire, &model.base_url, &model.api_key)
                .with_gemini_options(crate::gemini_options(&model.gemini)),
            ToolRegistry::with_builtins(),
            Arc::clone(&self.store),
            workspace,
            model.model.clone(),
        )
        .with_network(feilian_config::sandbox_network(
            model
                .home
                .as_deref()
                .unwrap_or(&feilian_config::feilian_home()),
        ))
        .with_egress(self.egress.clone())
        .with_max_steps(model.max_steps)
        .with_compact_threshold(model.compact_trigger_messages)
        .with_compaction_budget(
            model.context_window,
            model.compact_trigger_percent,
            model.microcompact_keep_recent,
        )
        .with_read_files(read_files)
        .with_web_search(model.search_endpoint.clone(), model.search_api_key.clone())
        .with_memory_budgets(model.memory_budgets)
        .with_hooks(model.hooks.clone())
        .with_turn_control(control)
        .with_subagent(0, Some(subagent_runner))
        .with_system_blocks(system_blocks)
        .with_prompt_cache_key(session_id)
        .with_approver(Arc::new(ClientApprover {
            policy: Policy::with_rules(model.allow_rules.clone(), model.deny_rules.clone()),
            approvals: Arc::clone(&self.approvals),
            writer: writer.clone(),
            judge: self.current_judge(),
            mode: self
                .session_modes
                .lock()
                .ok()
                .and_then(|modes| modes.get(session_id).copied())
                .unwrap_or(model.approval_mode),
            sandboxed: feilian_exec::sandbox_available(),
            interactive: self
                .interactive_sessions
                .lock()
                .map(|sessions| sessions.contains(session_id))
                .unwrap_or(false),
            timeout: std::time::Duration::from_secs(model.approval_timeout_secs),
        }));
        if let Some(home) = &model.home {
            agent = agent.with_homes(home.clone(), home.join("skills"));
        }
        agent
    }

    async fn drive_turn(
        &self,
        agent: &Agent<ModelClient>,
        session_id: &str,
        prompt: &str,
        attachments: &[MediaAttachment],
        control: Arc<TurnControl>,
        origin: Option<(u64, &mpsc::UnboundedSender<String>)>,
    ) -> Option<feilian_core::Result<TurnOutcome>> {
        let (tx, mut rx) = mpsc::unbounded_channel::<ServerEvent>();
        let sid = session_id.to_owned();
        let sink = move |event: TurnEvent<'_>| {
            let wire = map_turn_event(&sid, event);
            let _ = tx.send(wire);
        };

        let turn = agent.run_turn_with_attachments(session_id, prompt, attachments, sink);
        tokio::pin!(turn);
        let cancelled = control.interrupted();
        tokio::pin!(cancelled);

        let outcome = loop {
            tokio::select! {
                maybe_event = rx.recv() => {
                    if let Some(event) = maybe_event {
                        self.publish(session_id, &event, origin);
                    }
                }
                result = &mut turn => break Some(result),
                _ = &mut cancelled => break None,
            }
        };

        while let Ok(event) = rx.try_recv() {
            self.publish(session_id, &event, origin);
        }
        outcome
    }

    fn finalize_turn_outcome(
        &self,
        session_id: &str,
        outcome: Option<feilian_core::Result<TurnOutcome>>,
        writer: &mpsc::UnboundedSender<String>,
        origin: Option<(u64, &mpsc::UnboundedSender<String>)>,
    ) {
        match outcome {
            None | Some(Err(TurnError::Cancelled)) => {
                tracing::info!(session_id = %session_id, "turn cancelled");
                self.publish(
                    session_id,
                    &ServerEvent::TurnCancelled {
                        session_id: Some(session_id.to_owned()),
                    },
                    origin,
                );
                write_json(writer, &Response::Interrupted);
            }
            Some(Ok(outcome)) => {
                tracing::info!(
                    session_id = %session_id,
                    steps = outcome.steps,
                    tools_run = outcome.tools_run,
                    input_tokens = outcome.input_tokens,
                    output_tokens = outcome.output_tokens,
                    "turn completed"
                );
                if outcome.input_tokens > 0
                    && let Ok(mut tokens) = self.session_tokens.lock()
                {
                    tokens.insert(session_id.to_owned(), outcome.input_tokens);
                }
                let completed = ServerEvent::TurnCompleted {
                    session_id: Some(session_id.to_owned()),
                    text: outcome.text.clone(),
                    steps: outcome.steps,
                    tools_run: outcome.tools_run,
                    input_tokens: Some(outcome.input_tokens),
                    output_tokens: Some(outcome.output_tokens),
                    cache_read_tokens: Some(outcome.cache_read_tokens),
                };
                self.publish(session_id, &completed, origin);
                write_json(
                    writer,
                    &Response::TurnCompleted {
                        outcome: TurnSummary {
                            text: outcome.text,
                            steps: outcome.steps,
                            tools_run: outcome.tools_run,
                            input_tokens: Some(outcome.input_tokens),
                            output_tokens: Some(outcome.output_tokens),
                            cache_read_tokens: Some(outcome.cache_read_tokens),
                        },
                    },
                );
            }
            Some(Err(error)) => {
                tracing::warn!(session_id = %session_id, error = %error, "turn failed");
                let failed = ServerEvent::TurnFailed {
                    session_id: Some(session_id.to_owned()),
                    message: error.to_string(),
                };
                self.publish(session_id, &failed, origin);
                write_json(
                    writer,
                    &Response::Error {
                        message: error.to_string(),
                    },
                );
            }
        }
    }

    fn append_skills(
        &self,
        rendered: &mut feilian_prompts::Rendered,
        variant: feilian_prompts::Variant,
        model: &ModelConfig,
    ) {
        let Ok(skills) = self.active_skills() else {
            return;
        };
        if skills.is_empty() {
            return;
        }
        let index: Vec<(String, String)> = skills
            .iter()
            .map(|skill| (skill.name.clone(), skill.description.clone()))
            .collect();
        if let Ok(section) =
            feilian_prompts::skills_with_budget(&index, Some(model.context_window), variant)
        {
            rendered.push_section("skills", section.text(), false);
        }
    }

    fn append_memory(
        &self,
        rendered: &mut feilian_prompts::Rendered,
        variant: feilian_prompts::Variant,
        model: &ModelConfig,
    ) {
        let entries =
            feilian_memory::prompt_entries(&self.store, &model.memory_budgets).unwrap_or_default();
        if entries.is_empty() {
            return;
        }
        if let Ok(section) = feilian_prompts::memory(&entries, variant) {
            rendered.push_section("memory", section.text(), false);
        }
    }
}

impl Gateway {
    /// Name the session from its opening exchange, once.
    ///
    /// Rules taken from the reference implementation: generate from the first exchange
    /// only, use a small/fast model, ask for JSON with one field, and never touch a title
    /// a human chose. Failure is silent — a session without an automatic title is a
    /// cosmetic gap, not an error worth surfacing.
    async fn maybe_title_session(
        self: &Arc<Self>,
        session_id: &str,
        origin: Option<(u64, mpsc::UnboundedSender<String>)>,
    ) {
        if !self.should_generate_title(session_id) {
            return;
        }
        let Ok(messages) = self.store.messages(session_id) else {
            tracing::debug!(session_id, "title generation: no messages readable");
            return;
        };
        // The reference implementation feeds text blocks only, tail-sliced to 1,000
        // characters. Tool traffic carries no topic, so it is skipped rather than
        // truncated into the prompt.
        let mut conversation = String::new();
        let mut user_text = String::new();
        for message in messages.iter().filter(|m| m.role == "user").take(1) {
            user_text.push_str(&message.content);
            let text: String = serde_json::from_str::<serde_json::Value>(&message.content)
                .ok()
                .and_then(|value| {
                    value
                        .get("content")
                        .and_then(|c| c.as_str())
                        .map(str::to_owned)
                })
                .unwrap_or_else(|| message.content.clone());
            let text = text.trim();
            if text.is_empty() {
                continue;
            }
            conversation.push_str(&format!("{}: {}\n\n", message.role, text));
        }
        if conversation.len() > 1_000 {
            let start = conversation
                .char_indices()
                .map(|(index, _)| index)
                .find(|index| conversation.len() - index <= 1_000)
                .unwrap_or(0);
            conversation = conversation[start..].to_owned();
        }

        let Ok(model) = self.model.read().map(|model| model.clone()) else {
            tracing::warn!(session_id, "title generation: model config is locked");
            return;
        };
        let variant = feilian_prompts::Variant::for_provider(&model.provider);
        let language = feilian_prompts::detect_language(&user_text);
        let Ok(prompt) = feilian_prompts::session_title(&conversation, language, variant) else {
            tracing::warn!(session_id, "title generation: prompt failed to render");
            return;
        };
        let client = ModelClient::new(model.wire, &model.base_url, &model.api_key)
            .with_gemini_options(GeminiOptions::minimal_text());
        let request = LlmRequest {
            model: model.model.clone(),
            messages: vec![Message::User {
                content: prompt.text(),
                attachments: Vec::new(),
            }],
            temperature: Some(0.0),
            // Reasoning models think before they answer, and the budget covers both:
            // with 128 tokens `ling-3.0-flash` spent all of it thinking and returned an
            // empty string, which looked exactly like a model that cannot name things.
            max_tokens: Some(512),
            ..LlmRequest::default()
        };
        let (tx, mut rx) = mpsc::unbounded_channel();
        if let Err(error) = client.stream(request, tx).await {
            tracing::debug!(session_id, error = %error, "title generation: provider call failed");
            return;
        }
        let mut reply = String::new();
        while let Some(event) = rx.recv().await {
            if let ProviderEvent::TextDelta(text) = event {
                reply.push_str(&text);
            }
        }

        let Some(title) = parse_title(&reply) else {
            tracing::debug!(session_id, "title generation produced no usable title");
            return;
        };
        if self
            .store
            .rename_session(session_id, &title, "auto")
            .is_err()
        {
            return;
        }
        tracing::info!(session_id, title = %title, "session titled from its first exchange");
        self.publish(
            session_id,
            &ServerEvent::SessionRenamed {
                session_id: session_id.to_owned(),
                title,
            },
            origin.as_ref().map(|(id, tx)| (*id, tx)),
        );
    }

    /// Only the first exchange of a session that nobody has named yet.
    fn should_generate_title(&self, session_id: &str) -> bool {
        if !self.auto_title {
            return false;
        }
        match self.store.session_title(session_id) {
            Ok(Some((_, source))) if source == "default" => {}
            _ => return false,
        }
        // Any turn may name the session, as long as nobody has named it yet. An earlier
        // version required "exactly one user message", which meant a single failed
        // attempt — a provider hiccup, or a second message arriving before the background
        // task ran — left the session called "New chat" forever. Retrying is what the
        // reference implementation does, and it costs one small request per turn until it
        // succeeds.
        self.store
            .messages(session_id)
            .map(|messages| {
                let user_turns = messages.iter().filter(|m| m.role == "user").count();
                user_turns >= 1 && messages.len() >= 2
            })
            .unwrap_or(false)
    }
}

/// Pull `{"title": "..."}` out of whatever the model said.
///
/// The prompt asks for bare JSON, but models wrap it in prose or fences. A title that
/// fails these checks is dropped rather than guessed at: "Sure!" as a session name is
/// worse than the placeholder it replaced.
fn parse_title(reply: &str) -> Option<String> {
    let start = reply.find('{')?;
    let end = reply.rfind('}')?;
    let slice = reply.get(start..=end)?;
    let value: serde_json::Value = serde_json::from_str(slice).ok()?;
    let title = value
        .get("title")?
        .as_str()?
        .trim()
        .trim_matches('"')
        .trim();
    if title.is_empty() || title.chars().count() > 80 {
        return None;
    }
    Some(title.to_owned())
}

/// The approval mode's wire name, matching what the client sends.
fn mode_name(mode: feilian_config::ApprovalMode) -> &'static str {
    match mode {
        feilian_config::ApprovalMode::Default => "default",
        feilian_config::ApprovalMode::Auto => "auto",
        feilian_config::ApprovalMode::DontAsk => "dont_ask",
        feilian_config::ApprovalMode::Bypass => "bypass",
    }
}

/// What the mode means for the agent, in one sentence.
///
/// Same shape as the reference implementation's approval-policy templates: a mode name is
/// useless to a model, a sentence describing what happens to its commands is not.
fn approval_effect(mode: feilian_config::ApprovalMode) -> &'static str {
    match mode {
        feilian_config::ApprovalMode::Default => {
            "commands that modify state ask the user first; wait for the answer instead of retrying."
        }
        feilian_config::ApprovalMode::Auto => {
            "commands that modify state are classified first and only ambiguous ones reach the user; an approval request is not a failure."
        }
        feilian_config::ApprovalMode::DontAsk => {
            "nothing is ever approved by a human here, so commands needing approval are rejected outright."
        }
        feilian_config::ApprovalMode::Bypass => {
            "everything runs without asking; there is no approval prompt to wait for."
        }
    }
}

fn map_turn_event(session_id: &str, event: TurnEvent<'_>) -> ServerEvent {
    match event {
        TurnEvent::TextDelta(text) => ServerEvent::TextDelta {
            text: text.to_owned(),
            session_id: Some(session_id.to_owned()),
        },
        TurnEvent::ToolStarted {
            call_id,
            name,
            arguments,
        } => ServerEvent::ToolStarted {
            session_id: Some(session_id.to_owned()),
            name: name.to_owned(),
            call_id: (!call_id.is_empty()).then(|| call_id.to_owned()),
            arguments: Some(arguments.to_owned()),
        },
        TurnEvent::ToolFinished {
            call_id,
            name,
            is_error,
            output,
        } => ServerEvent::ToolFinished {
            session_id: Some(session_id.to_owned()),
            name: name.to_owned(),
            is_error,
            call_id: (!call_id.is_empty()).then(|| call_id.to_owned()),
            output: Some(output.to_owned()),
        },
        TurnEvent::SuspectedInjection { tool, patterns } => ServerEvent::SuspectedInjection {
            session_id: Some(session_id.to_owned()),
            tool: tool.to_owned(),
            patterns,
        },
        TurnEvent::Steered(prompt) => ServerEvent::TurnSteered {
            session_id: session_id.to_owned(),
            prompt: prompt.to_owned(),
        },
        TurnEvent::Redirected(prompt) => ServerEvent::TurnRedirected {
            session_id: session_id.to_owned(),
            prompt: prompt.to_owned(),
        },
        TurnEvent::SubagentSpawned {
            child_session_id,
            agent_type,
            description,
        } => ServerEvent::SubagentSpawned {
            session_id: session_id.to_owned(),
            child_session_id: child_session_id.to_owned(),
            agent_type: agent_type.to_owned(),
            description: description.to_owned(),
        },
        TurnEvent::SubagentFinished {
            child_session_id,
            summary,
            is_error,
        } => ServerEvent::SubagentFinished {
            session_id: session_id.to_owned(),
            child_session_id: child_session_id.to_owned(),
            summary: summary.to_owned(),
            is_error,
        },
    }
}
