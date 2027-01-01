//! Headless subagent execution for `delegate_task`.
//!
//! Spawns a child `Agent` under a child SQLite session (`parent_id`), restricts
//! tools and permissions by `agent_type` (`Explore`, `Plan`, `general-purpose`),
//! enforces `depth <= MAX_SUBAGENT_DEPTH` (persisted via SQLite lineage), and
//! never blocks waiting for interactive approval (`ApprovalMode::DontAsk`).

use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;

use feilian_approval::{Decision, Policy, is_read_only_command};
use feilian_config::ApprovalMode;
use feilian_core::{Agent, ApprovalDecision, ApprovalRequest, Approver, TurnControl, TurnError};
use feilian_prompts::{PromptContext, Variant};
use feilian_protocol::ServerEvent;
use feilian_store::{NewSession, StoreError};
use feilian_tools::{
    DelegateRequest, DelegateResponse, MAX_SUBAGENT_DEPTH, SubagentRunner, ToolRegistry,
};
use tokio::sync::mpsc;

use crate::Gateway;
use crate::approver::ClientApprover;

pub(crate) struct GatewaySubagentRunner {
    pub gateway: Arc<Gateway>,
    pub parent_session_id: String,
    pub parent_workspace: PathBuf,
    pub parent_control: Arc<TurnControl>,
    pub origin: Option<(u64, mpsc::UnboundedSender<String>)>,
}

impl SubagentRunner for GatewaySubagentRunner {
    fn run<'a>(
        &'a self,
        request: DelegateRequest,
    ) -> Pin<Box<dyn Future<Output = std::result::Result<DelegateResponse, String>> + Send + 'a>>
    {
        Box::pin(async move { self.run_inner(request).await })
    }
}

impl GatewaySubagentRunner {
    async fn run_inner(
        &self,
        request: DelegateRequest,
    ) -> std::result::Result<DelegateResponse, String> {
        let current_depth = self
            .gateway
            .store
            .session_depth(&self.parent_session_id)
            .map_err(|e| e.to_string())?;
        let next_depth = current_depth.saturating_add(1);
        if next_depth > MAX_SUBAGENT_DEPTH {
            return Err(format!(
                "subagent nesting depth limit ({MAX_SUBAGENT_DEPTH}) exceeded"
            ));
        }

        let model = self.gateway.current_model();
        let child = self
            .gateway
            .store
            .create_session(NewSession {
                title: format!("[{}] {}", request.agent_type, request.description),
                cwd: self.parent_workspace.display().to_string(),
                provider: Some(model.provider),
                model: Some(model.model),
                parent_id: Some(self.parent_session_id.clone()),
            })
            .map_err(|e| e.to_string())?;

        self.publish_parent(ServerEvent::SubagentSpawned {
            session_id: self.parent_session_id.clone(),
            child_session_id: child.id.clone(),
            agent_type: request.agent_type.clone(),
            description: request.description.clone(),
        });

        let result = self
            .execute_child(&child.id, next_depth, &request.agent_type, &request.prompt)
            .await;

        match result {
            Ok(summary) => {
                self.publish_parent(ServerEvent::SubagentFinished {
                    session_id: self.parent_session_id.clone(),
                    child_session_id: child.id.clone(),
                    summary: truncate_preview(&summary, 240),
                    is_error: false,
                });
                Ok(DelegateResponse {
                    child_session_id: child.id,
                    summary,
                })
            }
            Err(err) => {
                self.publish_parent(ServerEvent::SubagentFinished {
                    session_id: self.parent_session_id.clone(),
                    child_session_id: child.id.clone(),
                    summary: truncate_preview(&err, 240),
                    is_error: true,
                });
                Err(err)
            }
        }
    }

    async fn execute_child(
        &self,
        child_id: &str,
        depth: u8,
        agent_type: &str,
        prompt: &str,
    ) -> std::result::Result<String, String> {
        let model = self.gateway.current_model();
        let variant = Variant::for_provider(&model.provider);
        let role_prompt =
            feilian_prompts::subagent_system(agent_type, variant).map_err(|e| e.to_string())?;
        let env_prompt = feilian_prompts::environment(
            &PromptContext {
                os: std::env::consts::OS.to_owned(),
                shell: std::env::var("SHELL")
                    .ok()
                    .and_then(|s| {
                        std::path::Path::new(&s)
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                    })
                    .unwrap_or_else(|| "sh".to_owned()),
                workspace: self.parent_workspace.display().to_string(),
                model: model.model.clone(),
                network: self.gateway.network_summary(),
                approval: "auto".to_owned(),
                approval_effect: "commands that modify state are classified first".to_owned(),
                // A subagent inherits nothing about tone: its prompt is role-first,
                // and a persona written for a chat surface would fight the subtask.
                persona: None,
            },
            variant,
        )
        .map_err(|e| e.to_string())?;

        let mut system_blocks = vec![
            feilian_provider::SystemBlock {
                text: role_prompt,
                cacheable: true,
            },
            feilian_provider::SystemBlock {
                text: env_prompt.text(),
                cacheable: false,
            },
        ];
        if !matches!(agent_type, "Explore" | "Plan")
            && let Some(skills_block) = self.skills_prompt_block(variant)
        {
            system_blocks.push(skills_block);
        }

        let can_recurse = depth < MAX_SUBAGENT_DEPTH;
        let registry = ToolRegistry::for_subagent(agent_type, can_recurse);
        let child_runner: Option<Arc<dyn SubagentRunner>> = can_recurse.then(|| {
            Arc::new(GatewaySubagentRunner {
                gateway: Arc::clone(&self.gateway),
                parent_session_id: child_id.to_owned(),
                parent_workspace: self.parent_workspace.clone(),
                parent_control: Arc::clone(&self.parent_control),
                origin: self.origin.clone(),
            }) as Arc<dyn SubagentRunner>
        });

        let approver = self.child_approver(agent_type, &model);
        let max_steps = model.max_steps.clamp(1, 25);

        let mut agent = Agent::new(
            feilian_provider::ModelClient::new(model.wire, &model.base_url, &model.api_key)
                .with_gemini_options(crate::gemini_options(&model.gemini)),
            registry,
            Arc::clone(&self.gateway.store),
            &self.parent_workspace,
            model.model.clone(),
        )
        .with_max_steps(max_steps)
        .with_system_blocks(system_blocks)
        .with_prompt_cache_key(child_id)
        .with_web_search(model.search_endpoint.clone(), model.search_api_key.clone())
        .with_approver(approver)
        .with_subagent(depth, child_runner);

        if let Some(home) = &model.home {
            agent = agent.with_homes(home.clone(), home.join("skills"));
        }

        let child_turn = agent.run_turn(child_id, prompt);
        tokio::pin!(child_turn);

        let outcome = tokio::select! {
            res = &mut child_turn => res,
            _ = self.parent_control.interrupted() => return Err(TurnError::Cancelled.to_string()),
        };

        outcome
            .map(|o| {
                if o.text.trim().is_empty() {
                    format!(
                        "(completed in {} steps, {} tools run)",
                        o.steps, o.tools_run
                    )
                } else {
                    o.text
                }
            })
            .map_err(|e| match e {
                TurnError::Store(StoreError::SessionNotFound(id)) => {
                    format!("child session missing: {id}")
                }
                other => other.to_string(),
            })
    }

    fn child_approver(&self, agent_type: &str, model: &crate::ModelConfig) -> Arc<dyn Approver> {
        let policy = Policy::with_rules(model.allow_rules.clone(), model.deny_rules.clone());
        if matches!(agent_type, "Explore" | "Plan") {
            return Arc::new(ReadOnlySubagentApprover {
                sandboxed: feilian_exec::sandbox_available(),
                policy,
            });
        }
        let (_tx, _rx) = mpsc::unbounded_channel();
        Arc::new(ClientApprover {
            policy,
            approvals: Arc::clone(&self.gateway.approvals),
            writer: _tx,
            judge: None,
            mode: ApprovalMode::DontAsk,
            sandboxed: feilian_exec::sandbox_available(),
            interactive: false,
            timeout: std::time::Duration::from_secs(model.approval_timeout_secs),
        })
    }

    fn skills_prompt_block(&self, variant: Variant) -> Option<feilian_provider::SystemBlock> {
        let skills = self.gateway.store.list_skills(true).ok()?;
        if skills.is_empty() {
            return None;
        }
        let index: Vec<(String, String)> = skills
            .into_iter()
            .map(|s| (s.name, s.description))
            .collect();
        let section = feilian_prompts::skills_with_budget(
            &index,
            Some(self.gateway.current_model().context_window),
            variant,
        )
        .ok()?;
        Some(feilian_provider::SystemBlock {
            text: section.text(),
            cacheable: false,
        })
    }

    fn publish_parent(&self, event: ServerEvent) {
        let origin_ref = self.origin.as_ref().map(|(id, tx)| (*id, tx));
        self.gateway
            .publish(&self.parent_session_id, &event, origin_ref);
    }
}

pub(crate) struct ReadOnlySubagentApprover {
    pub(crate) sandboxed: bool,
    pub(crate) policy: Policy,
}

impl Approver for ReadOnlySubagentApprover {
    fn review<'a>(
        &'a self,
        request: ApprovalRequest<'a>,
    ) -> Pin<Box<dyn Future<Output = ApprovalDecision> + Send + 'a>> {
        Box::pin(async move {
            if !self.sandboxed && matches!(request.tool, "exec_command") {
                return ApprovalDecision::Deny(
                    "platform sandbox unavailable for read-only subagent".to_owned(),
                );
            }
            if request.tool == "exec_command" {
                let cmd = request
                    .arguments
                    .get("command")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default();
                if !is_read_only_command(cmd) {
                    return ApprovalDecision::Deny(
                        "Explore/Plan subagents only allow read-only commands".to_owned(),
                    );
                }
            }
            match self.policy.evaluate(request.tool, request.arguments) {
                Decision::Allow | Decision::Review => ApprovalDecision::Allow,
                Decision::Deny(reason) => ApprovalDecision::Deny(reason),
                Decision::AlwaysAsk => ApprovalDecision::Deny(
                    "mutating or destructive commands are disabled in read-only subagents"
                        .to_owned(),
                ),
            }
        })
    }
}

fn truncate_preview(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_owned();
    }
    let prefix: String = trimmed.chars().take(max_chars.saturating_sub(1)).collect();
    format!("{prefix}…")
}

#[allow(dead_code)]
fn _workspace_unused(_p: &Path) {}
