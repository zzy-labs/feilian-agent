//! Management RPC handlers for Settings, Skills, and Memory surfaces.
//!
//! Shared across CLI and Web so configuration, secret storage, skill indexing,
//! and bounded memory edits pass through one authority (`AGENTS.md` invariant 5).

use std::path::{Path, PathBuf};

use feilian_config::secrets::{may_use_keychain, store_secret};
use feilian_config::web::{inspect_editable_settings, secret_last4};
use feilian_config::{
    ApprovalMode, ConfigError, FileConfig, ProfileConfig, builtin_provider, feilian_home,
    load_file_config, read_persona, save_file_config, write_persona_in,
};
use feilian_memory::{MemoryBudgets, remove_memory, save_memory};
use feilian_protocol::{
    MemoryEntryInfo, MemorySnapshot, Request, Response, SkillDetail, SkillSummary,
    WebSettingsUpdate, WebSettingsView,
};
use tokio::sync::mpsc;

use crate::{Gateway, ModelConfig, Result, approver, write_json};

impl Gateway {
    pub(crate) fn dispatch_manage_rpc(
        &self,
        request: Request,
        writer: &mpsc::UnboundedSender<String>,
    ) -> Result<()> {
        match request {
            Request::SettingsGet => self.handle_settings_get(writer),
            Request::SettingsUpdate { update } => self.handle_settings_update(update, writer),
            Request::SkillsList => self.handle_skills_list(writer),
            Request::SkillGet { name } => self.handle_skill_get(&name, writer),
            Request::SkillSetEnabled { name, enabled } => {
                self.handle_skill_set_enabled(&name, enabled, writer)
            }
            Request::MemoryList => self.handle_memory_list(writer),
            Request::MemorySet {
                scope,
                key,
                content,
            } => self.handle_memory_set(&scope, &key, &content, writer),
            Request::MemoryRemove { scope, key } => self.handle_memory_remove(&scope, &key, writer),
            _ => {}
        }
        Ok(())
    }

    fn effective_home(&self) -> PathBuf {
        self.current_model().home.unwrap_or_else(feilian_home)
    }

    fn build_settings_view(&self, home: &Path) -> WebSettingsView {
        if let Ok(snap) = inspect_editable_settings(home) {
            let live = self.current_model();
            let (present, last4) = if snap.api_key_present {
                (true, snap.api_key_last4)
            } else {
                mask_live_key(&live.api_key)
            };
            return WebSettingsView {
                profile_name: snap.profile_name,
                provider: snap.provider,
                wire: wire_name(snap.wire).to_owned(),
                base_url: snap.base_url,
                model: snap.model,
                api_key_env: snap.api_key_env,
                api_key_present: present,
                api_key_last4: last4,
                approval_mode: snap.approval_mode,
                review_enabled: snap.review_enabled,
                review_model: snap.review_model,
                compact_trigger_messages: snap.compact_trigger_messages,
                compact_trigger_percent: snap.compact_trigger_percent,
                max_steps: snap.max_steps,
                persona: read_persona_at(home),
            };
        }

        let live = self.current_model();
        let (present, last4) = mask_live_key(&live.api_key);
        WebSettingsView {
            profile_name: "default".to_owned(),
            provider: live.provider.clone(),
            wire: wire_name(live.wire).to_owned(),
            base_url: live.base_url.clone(),
            model: live.model.clone(),
            api_key_env: "FEILIAN_API_KEY".to_owned(),
            api_key_present: present,
            api_key_last4: last4,
            approval_mode: approval_name(live.approval_mode).to_owned(),
            review_enabled: live.auto_review,
            review_model: live.review_model.clone(),
            compact_trigger_messages: live.compact_trigger_messages,
            compact_trigger_percent: live.compact_trigger_percent,
            max_steps: live.max_steps,
            persona: read_persona_at(home),
        }
    }

    fn handle_settings_get(&self, writer: &mpsc::UnboundedSender<String>) {
        let home = self.effective_home();
        let settings = self.build_settings_view(&home);
        write_json(writer, &Response::Settings { settings });
    }

    fn handle_settings_update(
        &self,
        update: WebSettingsUpdate,
        writer: &mpsc::UnboundedSender<String>,
    ) {
        let home = self.effective_home();
        match self.apply_settings_update(&home, update) {
            Ok(settings) => write_json(writer, &Response::Settings { settings }),
            Err(message) => write_json(writer, &Response::Error { message }),
        }
    }

    fn apply_settings_update(
        &self,
        home: &Path,
        update: WebSettingsUpdate,
    ) -> std::result::Result<WebSettingsView, String> {
        let mut cfg = load_file_config(home).map_err(|e| e.to_string())?;
        let profile_key = active_profile_key(&cfg);
        let mut next_live = self.current_model();

        apply_profile_patch(&mut cfg, &profile_key, &update, &mut next_live)?;
        apply_runtime_patch(&mut cfg, &update, &mut next_live)?;

        if let Some(raw_key) = update
            .api_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let env_var = resolve_api_key_env(&cfg, &profile_key, &next_live.provider);
            store_secret(home, &env_var, raw_key, may_use_keychain(home))
                .map_err(|e| e.to_string())?;
            next_live.api_key = raw_key.to_owned();
        }

        if let Some(persona_raw) = update.persona.as_deref() {
            let trimmed = persona_raw.trim();
            if trimmed.is_empty() {
                let path = home.join("persona.md");
                if path.exists() {
                    std::fs::remove_file(&path).map_err(|e| e.to_string())?;
                }
            } else {
                write_persona_in(home, trimmed, feilian_config::PersonaMode::Replace)
                    .map_err(|e| e.to_string())?;
            }
        }

        save_file_config(home, &cfg).map_err(|e| e.to_string())?;
        let refreshed = ModelConfig::load(home).unwrap_or(next_live);
        self.replace_model(refreshed);
        Ok(self.build_settings_view(home))
    }

    fn handle_skills_list(&self, writer: &mpsc::UnboundedSender<String>) {
        let home = self.effective_home();
        let _ = feilian_skills::sync(&self.store, &home.join("skills"));
        match self.store.list_skills(false) {
            Ok(records) => {
                let skills = records
                    .into_iter()
                    .map(|r| SkillSummary {
                        name: r.name,
                        description: r.description,
                        enabled: r.enabled,
                        updated_at: r.updated_at,
                    })
                    .collect();
                write_json(writer, &Response::Skills { skills });
            }
            Err(err) => write_json(
                writer,
                &Response::Error {
                    message: err.to_string(),
                },
            ),
        }
    }

    fn handle_skill_get(&self, name: &str, writer: &mpsc::UnboundedSender<String>) {
        let Ok(maybe) = self.store.skill(name) else {
            write_json(
                writer,
                &Response::Error {
                    message: format!("failed to load skill `{name}`"),
                },
            );
            return;
        };
        let Some(record) = maybe else {
            write_json(
                writer,
                &Response::Error {
                    message: format!("unknown skill `{name}`"),
                },
            );
            return;
        };

        let raw = std::fs::read_to_string(&record.path).unwrap_or_default();
        let body = feilian_skills::parse(Path::new(&record.path), &raw)
            .map(|parsed| parsed.body)
            .unwrap_or(raw);
        let supporting_files =
            feilian_skills::manage::list_supporting_files(Path::new(&record.path))
                .unwrap_or_default();

        write_json(
            writer,
            &Response::Skill {
                skill: SkillDetail {
                    name: record.name,
                    description: record.description,
                    enabled: record.enabled,
                    frontmatter: record.frontmatter,
                    body,
                    supporting_files,
                    updated_at: record.updated_at,
                },
            },
        );
    }

    fn handle_skill_set_enabled(
        &self,
        name: &str,
        enabled: bool,
        writer: &mpsc::UnboundedSender<String>,
    ) {
        match self.store.skill(name) {
            Ok(Some(_)) => {}
            Ok(None) => {
                write_json(
                    writer,
                    &Response::Error {
                        message: format!("unknown skill `{name}`"),
                    },
                );
                return;
            }
            Err(err) => {
                write_json(
                    writer,
                    &Response::Error {
                        message: err.to_string(),
                    },
                );
                return;
            }
        }
        if let Err(err) = self.store.set_skill_enabled(name, enabled) {
            write_json(
                writer,
                &Response::Error {
                    message: err.to_string(),
                },
            );
            return;
        }
        write_json(
            writer,
            &Response::SkillUpdated {
                name: name.to_owned(),
                enabled,
            },
        );
    }

    fn handle_memory_list(&self, writer: &mpsc::UnboundedSender<String>) {
        let budgets = self.current_model().memory_budgets;
        match collect_memory_snapshot(&self.store, &budgets) {
            Ok(snapshot) => write_json(writer, &Response::Memory { snapshot }),
            Err(err) => write_json(
                writer,
                &Response::Error {
                    message: err.to_string(),
                },
            ),
        }
    }

    fn handle_memory_set(
        &self,
        scope: &str,
        key: &str,
        content: &str,
        writer: &mpsc::UnboundedSender<String>,
    ) {
        let home = self.effective_home();
        let budgets = self.current_model().memory_budgets;
        if let Err(err) = save_memory(&self.store, Some(&home), scope, key, content, &budgets) {
            write_json(
                writer,
                &Response::Error {
                    message: err.to_string(),
                },
            );
            return;
        }
        self.handle_memory_list(writer);
    }

    fn handle_memory_remove(&self, scope: &str, key: &str, writer: &mpsc::UnboundedSender<String>) {
        let home = self.effective_home();
        if let Err(err) = remove_memory(&self.store, Some(&home), scope, key) {
            write_json(
                writer,
                &Response::Error {
                    message: err.to_string(),
                },
            );
            return;
        }
        self.handle_memory_list(writer);
    }

    pub(crate) fn replace_model(&self, next: ModelConfig) {
        let next_judge = approver::auto_review_judge(&next);
        if let Ok(mut model_guard) = self.model.write() {
            *model_guard = next;
        }
        if let Ok(mut judge_guard) = self.judge.write() {
            *judge_guard = next_judge;
        }
    }
}

fn active_profile_key(cfg: &FileConfig) -> String {
    cfg.profile
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "default".to_owned())
}

fn resolve_api_key_env(cfg: &FileConfig, profile_key: &str, provider: &str) -> String {
    cfg.profiles
        .get(profile_key)
        .and_then(|p| p.api_key_env.clone())
        .or_else(|| builtin_provider(provider).map(|d| d.key_env.to_owned()))
        .unwrap_or_else(|| "FEILIAN_API_KEY".to_owned())
}

fn apply_profile_patch(
    cfg: &mut FileConfig,
    profile_key: &str,
    update: &WebSettingsUpdate,
    live: &mut ModelConfig,
) -> std::result::Result<(), String> {
    let profile = cfg
        .profiles
        .entry(profile_key.to_owned())
        .or_insert_with(|| ProfileConfig {
            provider: live.provider.clone(),
            wire: None,
            base_url: None,
            model: None,
            api_key_env: None,
            context_window: None,
        });
    if cfg.profile.is_none() {
        cfg.profile = Some(profile_key.to_owned());
    }

    if let Some(provider) = update.provider.as_deref().map(str::trim) {
        if provider.is_empty() {
            return Err("provider cannot be empty".to_owned());
        }
        let known = builtin_provider(provider);
        profile.provider = provider.to_owned();
        live.provider = provider.to_owned();
        if let Some(def) = &known {
            profile.wire = Some(def.wire);
            live.wire = def.wire;
            live.context_window = def.context_window;
            if update.base_url.is_none() {
                profile.base_url = Some(def.base_url.to_owned());
                live.base_url = def.base_url.to_owned();
            }
        } else if update.base_url.is_none() && profile.base_url.is_none() {
            return Err(ConfigError::UnknownProfile(provider.to_owned()).to_string());
        }
    }

    if let Some(base_url) = update.base_url.as_deref().map(str::trim)
        && !base_url.is_empty()
    {
        profile.base_url = Some(base_url.to_owned());
        live.base_url = base_url.to_owned();
    }

    if let Some(model) = update.model.as_deref().map(str::trim) {
        if model.is_empty() {
            return Err("model cannot be empty".to_owned());
        }
        profile.model = Some(model.to_owned());
        live.model = model.to_owned();
    }
    Ok(())
}

fn apply_runtime_patch(
    cfg: &mut FileConfig,
    update: &WebSettingsUpdate,
    live: &mut ModelConfig,
) -> std::result::Result<(), String> {
    if let Some(raw_mode) = update.approval_mode.as_deref() {
        let mode = ApprovalMode::parse(raw_mode).ok_or_else(|| {
            format!(
                "unknown approval mode `{raw_mode}`; expected default, auto, dont_ask, or bypass"
            )
        })?;
        cfg.approval.mode = Some(mode);
        live.approval_mode = mode;
    }
    if let Some(enabled) = update.review_enabled {
        cfg.review.enabled = Some(enabled);
        live.auto_review = enabled;
    }
    if let Some(review_model) = update.review_model.as_deref().map(str::trim) {
        cfg.review.model = if review_model.is_empty() {
            None
        } else {
            Some(review_model.to_owned())
        };
        if !review_model.is_empty() {
            live.review_model = review_model.to_owned();
        }
    }
    if let Some(after) = update.compact_trigger_messages {
        let clamped = after.max(4);
        cfg.compaction.trigger_messages = Some(clamped);
        live.compact_trigger_messages = clamped;
    }
    if let Some(pct) = update.compact_trigger_percent {
        let clamped = pct.clamp(10, 95);
        cfg.compaction.trigger_percent = Some(clamped);
        live.compact_trigger_percent = clamped;
    }
    if let Some(steps) = update.max_steps {
        let clamped = steps.clamp(1, 200);
        cfg.turn.max_steps = Some(clamped);
        live.max_steps = clamped;
    }
    Ok(())
}

fn collect_memory_snapshot(
    store: &feilian_store::Store,
    budgets: &MemoryBudgets,
) -> feilian_store::Result<MemorySnapshot> {
    let user_rows = store.memories("user")?;
    let mem_rows = store.memories("memory")?;
    let user_used_chars = feilian_memory::projected_chars(&user_rows, None);
    let memory_used_chars = feilian_memory::projected_chars(&mem_rows, None);

    let mut entries = Vec::with_capacity(user_rows.len() + mem_rows.len());
    for (key, content) in user_rows {
        entries.push(MemoryEntryInfo {
            scope: "user".to_owned(),
            key,
            content,
        });
    }
    for (key, content) in mem_rows {
        entries.push(MemoryEntryInfo {
            scope: "memory".to_owned(),
            key,
            content,
        });
    }

    Ok(MemorySnapshot {
        entries,
        memory_used_chars,
        memory_limit_chars: budgets.memory_chars,
        user_used_chars,
        user_limit_chars: budgets.user_chars,
        curation_supported: false,
        curation_note:
            "Automatic idle curation and archive-and-restore history land in M8 (docs/architecture.md §17)."
                .to_owned(),
    })
}

fn mask_live_key(val: &str) -> (bool, Option<String>) {
    if val.is_empty() {
        return (false, None);
    }
    let count = val.chars().count();
    let tail = if count >= 6 {
        val.chars().skip(count.saturating_sub(4)).collect()
    } else {
        "••••".to_owned()
    };
    (true, Some(tail))
}

fn read_persona_at(home: &Path) -> Option<String> {
    std::fs::read_to_string(home.join("persona.md"))
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(read_persona)
}

fn wire_name(wire: feilian_config::WireKind) -> &'static str {
    match wire {
        feilian_config::WireKind::ChatCompletions => "chat_completions",
        feilian_config::WireKind::Responses => "responses",
        feilian_config::WireKind::AnthropicMessages => "anthropic_messages",
    }
}

fn approval_name(mode: ApprovalMode) -> &'static str {
    match mode {
        ApprovalMode::Default => "default",
        ApprovalMode::Auto => "auto",
        ApprovalMode::DontAsk => "dont_ask",
        ApprovalMode::Bypass => "bypass",
    }
}

#[allow(dead_code)]
fn _keep_secret_helper_used(home: &Path, key: &str) -> (bool, Option<String>) {
    secret_last4(home, key)
}
