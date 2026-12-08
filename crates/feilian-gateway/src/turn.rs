//! Turn execution, event publishing, and dynamic prompt section assembly.

use std::borrow::Cow;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use feilian_approval::Policy;
use feilian_core::{Agent, TurnControl, TurnError, TurnEvent, TurnOutcome};
use feilian_protocol::{Response, ServerEvent, TurnSummary};
use feilian_provider::ModelClient;
use feilian_store::StoreError;
use feilian_tools::{SubagentRunner, ToolRegistry};
use tokio::sync::mpsc;
use tracing::Instrument;

use crate::approver::ClientApprover;
use crate::subagent::GatewaySubagentRunner;
use crate::{Gateway, ModelConfig, Result, write_json};

static NEXT_TURN_ID: AtomicU64 = AtomicU64::new(1);

impl Gateway {
    pub(crate) async fn run_turn(
        self: &Arc<Self>,
        conn_id: Option<u64>,
        session_id: &str,
        prompt: &str,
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
            .run_turn_inner(conn_id, session_id, prompt, writer, control)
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
        writer: &mpsc::UnboundedSender<String>,
        control: Arc<TurnControl>,
    ) -> Result<()> {
        let origin = conn_id.map(|id| (id, writer));
        let (workspace, is_top_level) = self.session_turn_context(session_id)?;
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

        let model = self.current_model();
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
                "{}\n\n{prompt}",
                feilian_config::diagnostics::crash_issue_system_reminder(&crash)
            ))
        } else {
            Cow::Borrowed(prompt)
        };

        let started = ServerEvent::TurnStarted {
            session_id: session_id.to_owned(),
        };
        self.publish(session_id, &started, origin);

        let outcome = self
            .drive_turn(&agent, session_id, &effective_prompt, control, origin)
            .await;
        self.finalize_turn_outcome(session_id, outcome, writer, origin);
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
            ModelClient::new(model.wire, &model.base_url, &model.api_key),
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
        control: Arc<TurnControl>,
        origin: Option<(u64, &mpsc::UnboundedSender<String>)>,
    ) -> Option<feilian_core::Result<TurnOutcome>> {
        let (tx, mut rx) = mpsc::unbounded_channel::<ServerEvent>();
        let sid = session_id.to_owned();
        let sink = move |event: TurnEvent<'_>| {
            let wire = map_turn_event(&sid, event);
            let _ = tx.send(wire);
        };

        let turn = agent.run_turn_with_events(session_id, prompt, sink);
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
        let Ok(skills) = self.store.list_skills(true) else {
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
