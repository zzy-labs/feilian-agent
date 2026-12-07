//! Turn execution, event publishing, and dynamic prompt section assembly.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use feilian_approval::Policy;
use feilian_core::{Agent, TurnEvent};
use feilian_protocol::{Response, ServerEvent, TurnSummary};
use feilian_store::StoreError;
use feilian_tools::ToolRegistry;
use tokio::sync::{Notify, mpsc};

use crate::approver::ClientApprover;
use crate::{Gateway, Result, write_json};

impl Gateway {
    pub(crate) async fn run_turn(
        &self,
        session_id: &str,
        prompt: &str,
        writer: &mpsc::UnboundedSender<String>,
    ) -> Result<()> {
        let Some(cancel) = self.mark_running(session_id) else {
            write_json(
                writer,
                &Response::Error {
                    message: format!("session {session_id} already has a turn in flight"),
                },
            );
            return Ok(());
        };

        let result = self
            .run_turn_inner(session_id, prompt, writer, cancel)
            .await;

        self.mark_finished(session_id);
        result
    }

    async fn run_turn_inner(
        &self,
        session_id: &str,
        prompt: &str,
        writer: &mpsc::UnboundedSender<String>,
        cancel: Arc<Notify>,
    ) -> Result<()> {
        let session = self
            .store
            .session(session_id)?
            .ok_or_else(|| StoreError::SessionNotFound(session_id.to_owned()))?;
        let workspace = if session.cwd.is_empty() {
            self.workspace.clone()
        } else {
            PathBuf::from(&session.cwd)
        };

        let variant = feilian_prompts::Variant::for_provider(&self.model.provider);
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
            model: self.model.model.clone(),
        };

        // Session-specific sections are appended after the static ones so wires
        // that support cache breakpoints keep the prefix intact.
        let system_blocks: Vec<feilian_provider::SystemBlock> =
            match feilian_prompts::system(&prompt_context, variant) {
                Ok(mut rendered) => {
                    self.append_skills(&mut rendered, variant);
                    self.append_memory(&mut rendered, variant);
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
                    eprintln!("failed to build the system prompt: {error}");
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
            .unwrap_or_else(|| Arc::new(std::sync::Mutex::new(HashMap::new())));

        let agent = Agent::new(
            feilian_provider::ModelClient::new(
                self.model.wire,
                &self.model.base_url,
                &self.model.api_key,
            ),
            ToolRegistry::with_builtins(),
            Arc::clone(&self.store),
            workspace,
            self.model.model.clone(),
        )
        .with_max_steps(self.model.max_steps)
        .with_compact_threshold(self.model.compact_trigger_messages)
        .with_compaction_budget(
            self.model.context_window,
            self.model.compact_trigger_percent,
            self.model.microcompact_keep_recent,
        )
        .with_read_files(read_files)
        .with_web_search(
            self.model.search_endpoint.clone(),
            self.model.search_api_key.clone(),
        )
        .with_system_blocks(system_blocks)
        .with_prompt_cache_key(session_id)
        .with_approver(Arc::new(ClientApprover {
            policy: Policy::with_rules(
                self.model.allow_rules.clone(),
                self.model.deny_rules.clone(),
            ),
            approvals: Arc::clone(&self.approvals),
            writer: writer.clone(),
            judge: self.judge.clone(),
            mode: self
                .session_modes
                .lock()
                .ok()
                .and_then(|modes| modes.get(session_id).copied())
                .unwrap_or(self.model.approval_mode),
            sandboxed: feilian_exec::sandbox_available(),
            interactive: self
                .interactive_sessions
                .lock()
                .map(|sessions| sessions.contains(session_id))
                .unwrap_or(false),
        }));

        let observed_tokens = self
            .session_tokens
            .lock()
            .ok()
            .and_then(|tokens| tokens.get(session_id).copied());
        // Compaction runs between turns, before the new input is appended: it is
        // the only operation allowed to break the prompt-cache prefix.
        if let Err(error) = agent.compact_with_usage(session_id, observed_tokens).await {
            eprintln!("compaction failed for {session_id}: {error}");
        }

        let (tx, mut rx) = mpsc::unbounded_channel::<ServerEvent>();
        let sink = move |event: TurnEvent<'_>| {
            let wire = match event {
                TurnEvent::TextDelta(text) => ServerEvent::TextDelta {
                    text: text.to_owned(),
                },
                TurnEvent::ToolStarted(name) => ServerEvent::ToolStarted {
                    name: name.to_owned(),
                },
                TurnEvent::ToolFinished { name, is_error } => ServerEvent::ToolFinished {
                    name: name.to_owned(),
                    is_error,
                },
                TurnEvent::SuspectedInjection { tool, patterns } => {
                    ServerEvent::SuspectedInjection {
                        tool: tool.to_owned(),
                        patterns,
                    }
                }
            };
            // Unbounded: the model can emit faster than the socket drains, and
            // dropping deltas would corrupt what the user sees.
            let _ = tx.send(wire);
        };

        let turn = agent.run_turn_with_events(session_id, prompt, sink);
        tokio::pin!(turn);

        // Cancelling drops the turn future, which aborts the in-flight model
        // request and any running tool.
        let cancelled = cancel.notified();
        tokio::pin!(cancelled);

        let outcome = loop {
            tokio::select! {
                maybe_event = rx.recv() => {
                    if let Some(event) = maybe_event {
                        self.publish(session_id, &event, writer);
                    }
                }
                result = &mut turn => break Some(result),
                _ = &mut cancelled => break None,
            }
        };

        // Drain anything the sink produced after the loop's last poll.
        while let Ok(event) = rx.try_recv() {
            self.publish(session_id, &event, writer);
        }

        let Some(outcome) = outcome else {
            let stopped = ServerEvent::TurnCancelled;
            self.publish(session_id, &stopped, writer);
            write_json(writer, &Response::Interrupted);
            return Ok(());
        };

        match outcome {
            Ok(outcome) => {
                if outcome.input_tokens > 0
                    && let Ok(mut tokens) = self.session_tokens.lock()
                {
                    tokens.insert(session_id.to_owned(), outcome.input_tokens);
                }
                let completed = ServerEvent::TurnCompleted {
                    text: outcome.text.clone(),
                    steps: outcome.steps,
                    tools_run: outcome.tools_run,
                    input_tokens: Some(outcome.input_tokens),
                    output_tokens: Some(outcome.output_tokens),
                    cache_read_tokens: Some(outcome.cache_read_tokens),
                };
                self.publish(session_id, &completed, writer);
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
            Err(error) => {
                let failed = ServerEvent::TurnFailed {
                    message: error.to_string(),
                };
                self.publish(session_id, &failed, writer);
                write_json(
                    writer,
                    &Response::Error {
                        message: error.to_string(),
                    },
                );
            }
        }
        Ok(())
    }

    /// Persist then push, in that order: a client that reconnects must be able
    /// to replay anything it already saw live.
    fn publish(
        &self,
        session_id: &str,
        event: &ServerEvent,
        writer: &mpsc::UnboundedSender<String>,
    ) {
        let payload = serde_json::to_string(event).unwrap_or_else(|_| "{}".to_owned());
        if let Err(error) = self.store.append_event(session_id, &payload) {
            // Losing the replay row must not kill the live stream, but it does
            // mean a reconnecting client will see a gap.
            eprintln!("failed to persist event for {session_id}: {error}");
        }

        write_json(writer, event);
    }

    fn append_skills(
        &self,
        rendered: &mut feilian_prompts::Rendered,
        variant: feilian_prompts::Variant,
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
        if let Ok(section) = feilian_prompts::skills(&index, variant) {
            rendered.push_section("skills", section.text(), false);
        }
    }

    fn append_memory(
        &self,
        rendered: &mut feilian_prompts::Rendered,
        variant: feilian_prompts::Variant,
    ) {
        // `user` is who they are; `memory` is what was learned about the work.
        let mut entries = self.store.memories("user").unwrap_or_default();
        entries.extend(self.store.memories("memory").unwrap_or_default());
        if entries.is_empty() {
            return;
        }
        if let Ok(section) = feilian_prompts::memory(&entries, variant) {
            rendered.push_section("memory", section.text(), false);
        }
    }
}
