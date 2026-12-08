export type RouteTab = "chat" | "settings" | "skills" | "memory" | "tasks";

export type ThemeMode = "system" | "light" | "dark";

export type LangMode = "zh" | "en";

export interface BootstrapInfo {
  email: string;
  insecure: boolean;
  protocol_version: number;
  csrf_token: string;
}

export interface SessionInfo {
  id: string;
  title: string;
  cwd: string;
  updated_at: number;
  running?: boolean;
  pinned?: boolean;
  archived?: boolean;
}

export interface StoredMessage {
  seq: number;
  role: string;
  content: string;
}

export interface StoredEvent {
  seq: number;
  payload: ServerEvent;
}

export interface WebSettingsView {
  profile_name: string;
  provider: string;
  wire: string;
  base_url: string;
  model: string;
  api_key_env: string;
  api_key_present: boolean;
  api_key_last4?: string | null;
  approval_mode: string;
  review_enabled: boolean;
  review_model: string;
  compact_trigger_messages: number;
  compact_trigger_percent: number;
  max_steps: number;
  persona?: string | null;
  context_window?: number;
  search_endpoint?: string | null;
  search_api_key_env?: string;
  search_api_key_present?: boolean;
  search_api_key_last4?: string | null;
  approval_timeout_secs?: number;
  allow_rules?: string[];
  deny_rules?: string[];
  sandbox_network?: boolean;
  egress_allow?: string[];
  egress_deny?: string[];
  keep_recent_tool_results?: number;
  memory_chars?: number;
  user_chars?: number;
  memory_max_lines?: number;
  feishu_enabled?: boolean;
  feishu_app_id?: string;
  feishu_app_secret_env?: string;
  feishu_app_secret_present?: boolean;
  feishu_app_secret_last4?: string | null;
  feishu_domain?: string;
  feishu_mention_only?: boolean;
  feishu_streaming?: boolean;
  feishu_typing_reaction?: boolean;
  telegram_enabled?: boolean;
  telegram_bot_token_env?: string;
  telegram_bot_token_present?: boolean;
  telegram_bot_token_last4?: string | null;
  telegram_api_base?: string;
  telegram_mention_only?: boolean;
  telegram_streaming?: boolean;
  telegram_reaction_on_receive?: boolean;
  telegram_processing_reaction?: string;
}

export interface WebSettingsUpdate {
  provider?: string;
  wire?: string;
  base_url?: string;
  model?: string;
  context_window?: number;
  api_key_env?: string;
  api_key?: string;
  approval_mode?: string;
  approval_timeout_secs?: number;
  allow_rules?: string[];
  deny_rules?: string[];
  review_enabled?: boolean;
  review_model?: string;
  compact_trigger_messages?: number;
  compact_trigger_percent?: number;
  keep_recent_tool_results?: number;
  max_steps?: number;
  persona?: string;
  search_endpoint?: string;
  search_api_key_env?: string;
  search_api_key?: string;
  sandbox_network?: boolean;
  egress_allow?: string[];
  egress_deny?: string[];
  memory_chars?: number;
  user_chars?: number;
  memory_max_lines?: number;
  feishu_enabled?: boolean;
  feishu_app_id?: string;
  feishu_app_secret_env?: string;
  feishu_app_secret?: string;
  feishu_domain?: string;
  feishu_mention_only?: boolean;
  feishu_streaming?: boolean;
  feishu_typing_reaction?: boolean;
  telegram_enabled?: boolean;
  telegram_bot_token_env?: string;
  telegram_bot_token?: string;
  telegram_api_base?: string;
  telegram_mention_only?: boolean;
  telegram_streaming?: boolean;
  telegram_reaction_on_receive?: boolean;
  telegram_processing_reaction?: string;
}

export interface SkillSummary {
  name: string;
  description: string;
  enabled: boolean;
  updated_at: number;
}

export interface SkillDetail {
  name: string;
  description: string;
  enabled: boolean;
  frontmatter: string;
  body: string;
  supporting_files: string[];
  updated_at: number;
}

export interface MemoryEntryInfo {
  scope: "user" | "memory" | string;
  key: string;
  content: string;
}

export interface MemorySnapshot {
  entries: MemoryEntryInfo[];
  memory_used_chars: number;
  memory_limit_chars: number;
  user_used_chars: number;
  user_limit_chars: number;
  curation_supported: boolean;
  curation_note: string;
}

export interface ToolCallEntry {
  id: string;
  callId?: string;
  name: string;
  argumentsRaw: string;
  args: Record<string, unknown> | null;
  status: "running" | "ok" | "err";
  output?: string;
  notices?: string[];
}

export type ServerEvent =
  | { event: "turn_started"; session_id: string }
  | { event: "session_renamed"; session_id: string; title: string }
  | { event: "text_delta"; text: string; session_id?: string }
  | { event: "tool_started"; name: string; call_id?: string; arguments?: string; session_id?: string }
  | { event: "tool_finished"; name: string; is_error: boolean; call_id?: string; output?: string; session_id?: string }
  | {
      event: "turn_completed";
      text: string;
      steps: number;
      tools_run: number;
      input_tokens?: number;
      output_tokens?: number;
      cache_read_tokens?: number;
      session_id?: string;
    }
  | { event: "turn_failed"; message: string; session_id?: string }
  | { event: "turn_cancelled"; session_id?: string }
  | { event: "suspected_injection"; tool: string; patterns: number; session_id?: string }
  | { event: "approval_requested"; id: number; tool: string; preview: string; session_id?: string }
  | { event: "turn_steered"; session_id: string; prompt: string }
  | { event: "turn_redirected"; session_id: string; prompt: string }
  | {
      event: "session_compacted";
      session_id: string;
      before_messages: number;
      after_messages: number;
    }
  | {
      event: "subagent_spawned";
      session_id: string;
      child_session_id: string;
      agent_type: string;
      description: string;
    }
  | {
      event: "subagent_finished";
      session_id: string;
      child_session_id: string;
      summary: string;
      is_error: boolean;
    }
  | { event: string; [key: string]: unknown };

export type ProtocolResponse =
  | { type: "initialized"; protocol_version: number }
  | { type: "session"; session: SessionInfo }
  | { type: "sessions"; sessions: SessionInfo[] }
  | { type: "session_deleted"; session_id: string }
  | { type: "turn_completed"; outcome: { text: string; steps: number; tools_run: number } }
  | { type: "events"; events: StoredEvent[] }
  | { type: "interrupted" }
  | { type: "approval_recorded" }
  | { type: "messages"; messages: StoredMessage[] }
  | { type: "subscribed"; session_id: string; last_seq: number }
  | { type: "steered" }
  | { type: "redirected" }
  | { type: "compacted"; before_messages: number; after_messages: number }
  | { type: "mode_updated"; mode: string }
  | { type: "settings"; settings: WebSettingsView }
  | { type: "skills"; skills: SkillSummary[] }
  | { type: "skill"; skill: SkillDetail }
  | { type: "skill_updated"; name: string; enabled: boolean }
  | { type: "memory"; snapshot: MemorySnapshot }
  | { type: "error"; message: string };
