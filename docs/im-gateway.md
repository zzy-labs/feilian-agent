# Feilian IM Gateway — Feishu / Lark & Telegram Architecture

Design specification for `feilian-im` (`M4` Feishu long connection → `M5` Telegram per `docs/architecture.md` Decision `D5` & `§17`): connecting Feilian's daemon (`feilian serve`) to mobile and desktop chat platforms while preserving daemon session authority, unattended safety, multimodal attachment handling, and single-binary deployment.

## 1. Design Principles

1. **Daemon is the single session authority (`AGENTS.md` invariant 5).**
   IM adapters never touch SQLite directly and never instantiate `Agent` in-process outside the gateway contract. Every adapter translates platform frames into `feilian-protocol` operations (`SessionCreate`, `SessionResume`, `TurnStart`, `TurnSteer`, `TurnRedirect`, `TurnInterrupt`, `SessionCompact`, `SessionModeSet`) and subscribes to `ServerEvent` streams.
2. **Unattended and bounded-TTL safety (`AGENTS.md` invariant 3).**
   Scheduled/background sessions always run with `interactive = false` and `ApprovalMode::DontAsk`. By default, IM sessions also start conservative (`DontAsk`); when `AlwaysAsk` interactive card/keyboard confirmation is explicitly enabled for Feishu/Telegram (`§17` M4), prompts require bound `sender_id` allowlist verification and a short TTL that **fails closed to `Deny` on timeout** (never proceeds unattended). Missing sandbox always fails the turn.
3. **Outbound-only transport.**
   Both **Feishu / Lark** and **Telegram** connect exclusively via outbound WebSocket streams or outbound HTTPS long polling — a user can deploy `feilian` behind NAT on a home Mac/Linux box or a VPS with zero inbound ports, no public domain, and no TLS certificate. There are no inbound webhook exceptions.
4. **No personal WeChat protocol hooking.**
   Unofficial reverse-engineered personal WeChat protocols (`itchat`, desktop hook DLLs, web-protocol emulators) are explicitly out of scope due to account-ban risk and protocol churn.

## 2. Crate Layout (`crates/feilian-im`)

Boundary position: **Layer 3** (enforced by `.github/scripts/verify_boundaries.py`), allowed to depend on `feilian-protocol`, `feilian-config`, `feilian-client`, `tokio`, `reqwest`, `serde`, `serde_json`, `thiserror`. Consistent with `AGENTS.md` invariant 5, `feilian-im` never touches SQLite directly — `im_bindings`, `im_cursors`, and deduplication state go through daemon RPCs (`feilian-client` / gateway authority).

```
crates/feilian-im/src/
  lib.rs              IM gateway runner, adapter wiring (Feishu & Telegram)
  adapter.rs          ImAdapter trait, InboundEvent, ReplyAnchor, ReplyStream
  chunking.rs         Markdown code-fence-aware splitter and safe fence formatter
  pairing.rs          8-char unambiguous DM pairing store + brute-force lockout
  router/
    mod.rs            Daemon RPC routing, session binding, turn streaming, reaction/typing hooks
    actions.rs        Slash commands (/new, /compact, /sessions, /mode, /stop, /redirect), interactive prompt callbacks
  feishu/
    mod.rs            Outbound protobuf WebSocket loop & ImAdapter implementation
    inbound.rs        Mention stripping, text/image/audio/file/media/sticker/mixed-post parsing, card trigger parsing
    media.rs          Safe resource identifiers, magic-byte/MIME sniffing, atomic 0600 staging (<= 20 MB)
    proto.rs          Binary Frame codec, ping/pong, multi-part fragment reassembly
    client.rs         Tenant token refresh (Semaphore-serialized), REST/CardKit/Reaction/resource download clients
    emoticons.rs      Official 185-entry Feishu :EmojiKey: normalization outside code spans
    card_budget.rs    Schema 2.0 sanitizer, 28 KB budget, 5-table degradation, emoticon normalization
    card_builder.rs   CardKit v1 & Card JSON 2.0 builders + standard_icon headers
    stream.rs         CardKit v1 typewriter streamer, collapsible tool panel, Typing/CrossMark reactions, fallbacks
  telegram/
    mod.rs            Bot API getUpdates polling loop, cursor recovery & ImAdapter implementation
    client.rs         Async Bot API REST client, HTML fallback, 429 retry-after & <= 20 MB media download
    inbound.rs        UTF-16 @mention / /cmd@bot parsing, forum/DM topic scoping, attachment staging & callbacks
    markdown.rs       CommonMark -> Telegram HTML converter, entity-parse plain fallback & 4,096 UTF-16 chunker
    stream.rs         Immediate 👀 reaction + 😱 failure swap, typing keepalive & throttled HTML preview edits
```

### 2.1 Core Trait & Normalized Messages

```rust
#[async_trait]
pub trait ImAdapter: Send + Sync {
    fn platform(&self) -> PlatformId;
    fn capabilities(&self) -> AdapterCapabilities;
    async fn run(&self, ingress: mpsc::Sender<InboundEvent>, cancel: CancellationToken) -> Result<()>;
    async fn send(&self, target: &ConversationRef, msg: OutboundPayload) -> Result<String>;
    async fn edit(&self, target: &ConversationRef, msg_id: &str, msg: OutboundPayload) -> Result<()>;
}
```

`AdapterCapabilities` declares per-platform constraints centrally so the shared router handles chunking and progressive streaming uniformly without per-platform branching:

| Capability | Feishu / Lark | Telegram |
|---|---|---|
| Transport | Outbound WebSocket | HTTPS Long Poll |
| Max message chars | ~28 KB card | 4,096 UTF-16 units |
| Supports live edit | Yes (CardKit v1 / Card `PATCH`) | Yes (`editMessageText`) |
| Edit min interval | 350 ms (configurable) | 800 ms (configurable) |
| Thread / topic scope | `thread_id` / `root_id` | `message_thread_id` |
| Interactive buttons | Card action callback | Inline keyboard (`< 64B`) |
| Media staging | `image`, `audio`, `file`, `media`, mixed `post` (`<= 20 MB`) | `photo`, `document`, `voice`, `audio`, `video` (`<= 20 MB`) |

### 2.2 Multimodal Attachments & Audio STT Pipeline

Both Feishu and Telegram stage incoming media files under `<FEILIAN_HOME>/im-staging/<chat_id>/` (with `0600` permissions on Unix for Feishu staged files) and pass additive `Attachment` metadata on `Request::TurnStart`:

1. **Daemon path validation (`feilian-gateway`)**: Every `Attachment.path` is canonicalized and required to be a regular file inside `<FEILIAN_HOME>/im-staging/` or the session `workspace`. Paths outside those roots and `<FEILIAN_HOME>/secrets.env` are explicitly rejected.
2. **Metadata-only persistence**: SQLite stores `Message::User { content, attachments }` containing path/MIME/size/transcript metadata only — raw base64 blobs are never written to `state.db`.
3. **Google AI Studio Gemini STT (`[audio]`)**: When an audio attachment arrives without a transcript, `stt_mode` controls handling (`auto` default, `gemini`, `native`, `off`). In `auto` mode, if `GEMINI_API_KEY` (or an active `gemini` provider key) is configured, the daemon calls Gemini `generateContent` to transcribe the clip, saves the transcript on `Attachment.transcript`, and appends `[Voice transcript]: ...` to the user text so it is searchable in SQLite FTS5 and usable by every LLM provider. When no separate STT call runs and the active wire is `gemini`, the raw `audio/*` bytes are sent directly via `inlineData`.
4. **On-demand wire encoding**: `feilian-provider` reads staged files on demand within a 20 MB per-request budget and emits native `inlineData` (Gemini), base64 `image` (Anthropic), `input_image` (Responses), or `image_url`/`input_audio` (Chat Completions).

### 2.3 Session Routing, Concurrency, and Interruption Triad

Session identity maps deterministically to a binding key:

```
BindingKey = (platform, account_id, chat_id, thread_id) -> active_session_id
```

- **Database migration (`003_im_bindings.sql` in `feilian-store`)**:
  `im_bindings (platform TEXT, account_id TEXT, chat_id TEXT, thread_id TEXT NOT NULL DEFAULT '', session_id TEXT NOT NULL, updated_at INTEGER NOT NULL, PRIMARY KEY (platform, account_id, chat_id, thread_id))`.
- **When a message arrives while no turn is active**:
  Look up or auto-create a session (`cwd` from channel default or `[agent] workspace`), send `TurnStart` (with `attachments` when present), and drive the `ReplyStream`.
- **When a message arrives while a turn IS active on that `session_id`**:
  - Text message without command prefix -> forwards to `TurnSteer` (`[steer]`) so follow-up context lands right after the running tool batch without crashing the turn. Any staged attachment metadata is appended to the steer text so files are not silently dropped.
  - `/stop` or `/cancel` -> sends `TurnInterrupt`.
  - `/redirect <prompt>` -> sends `TurnRedirect` to abort the current model step and pivot immediately.
  - `/new`, `/compact`, `/sessions`, `/mode <m>` -> dispatches matching daemon RPCs cleanly.

### 2.4 Progressive Streaming & Code-Fence Chunking

Instead of flushing raw token deltas over HTTP (which triggers `429` rate limits on Feishu/Telegram), each adapter's `ReplyStream` throttles incremental updates:

1. On `TurnStarted` or first `TextDelta`: open a streaming card/placeholder (respecting `show_thinking` on Feishu).
2. While deltas arrive: flush buffer every `min_edit_interval`, updating compact tool status footers (e.g., `:OnIt: read_file` -> `:DONE: read_file`).
3. On `TurnCompleted`: perform one final clean edit if within platform limits; otherwise split cleanly at newline / whitespace boundaries while tracking open ` ``` ` Markdown code fences (closing open fences at chunk end and reopening them with the language tag on the next chunk).

### 2.5 Security: Pairing, Allowlists, and Group Activation

IM channels expose an AI with shell/file tools (`sandboxed`). By default, **nobody is authorized** until explicitly paired or allowlisted:

- **Pairing flow (Hermes parity)**:
  Unknown DM sender receives a short one-time code (e.g., `FL-4829`, 1-hour TTL, rate-limited) and instructions: `Run feilian im approve feishu FL-4829 on the host`. Approval adds `(platform, sender_id)` to the local allowlist.
- **Group policy**:
  Configurable per platform (`mention_only_in_groups = true` by default): ignore group chatter unless the bot is `@mentioned` (including `at` nodes inside Feishu `post` messages) or the user replies to a bot message. Bot mention tokens are stripped before forwarding to the model.
- **Event deduplication**:
  Daemon-backed `im_event_claim` (TTL 15 min) ensures platform retries after brief reconnects never execute duplicate turns.

## 3. Platform Specifications

### 3.1 Feishu / Lark (`feishu/`) — M4 ✅ Implemented

- **Transport**: Pure-Rust outbound protobuf WebSocket (`wss://` endpoint fetched via `/callback/ws/endpoint` using `app_id` + `app_secret`), handling control `ping`/`pong` frames and out-of-order multi-fragment payloads (`FragmentAssembler`). No public HTTPS callback port required.
- **Token lifecycle**: Single-flight refresh of `tenant_access_token` (`POST /open-apis/auth/v3/tenant_access_token/internal`) 5 minutes before 2h expiry via `tokio::sync::Semaphore(1)`.
- **ACK & synchronous card callback contract**: Ordinary events (`im.message.receive_v1`) ACK `{"code": 200}` immediately (`< 3s`) and deduplicate via daemon `im_event_claim`. Card callbacks (`card.action.trigger`) await router authorization and reply within ~2.2s with `biz_rt: "0"` and base64-encoded `{toast, card}` payload for instant card replacement.
- **Reactions & CardKit v1 streaming**: Immediately attaches Feishu's `Typing` reaction upon accepting an authorized `om_*` message, removes it on completion, and swaps to `CrossMark` on failure. Streams responses via `CardKit v1` (`POST /cardkit/v1/cards`, throttled `PUT .../content`, on-demand collapsible tool panel with `standard_icon`, `PATCH .../settings` closing with non-empty `summary.content`), falling back automatically to static Card 2.0 `PATCH` and chunked plain text. Enforces `width_mode: "fill"`, <= 5 tables (`ErrCode 11310` guard), <= 28 KB budget, and Feishu built-in `:EmojiKey:` emoticon normalization outside code spans. `show_thinking` switches between the thinking status line and a neutral working label.
- **Media & mixed `post` staging**: Requires `im:resource` scope. Supports `text`, `image` (`type=image`), `audio` (`type=file`), `file` (`type=file`), `media` (`type=file`), `sticker` (`[Sticker]` note), and mixed `post` messages containing `title`, `text`/`md`/`a`/`at`/`emotion`, plus multiple `img` and `media` elements in order. Image-only or audio-only messages are preserved and never dropped. Downloads stream chunk-by-chunk up to 20 MB, sniff MIME/extension from `Content-Type` and magic bytes, and write atomically with `0600` mode on Unix. Failed or oversized downloads emit graceful fallback notes without discarding accompanying text.
- **Thread, DM & CLI tooling**: Supports DM pairing (`feilian im pairing` / `feilian im approve feishu <CODE>`), `@mention` stripping preserving peer mentions, group per-user isolation, `#new` / `开启一个新话题` topic spawning, `feilian im setup/status/serve`, and companion skill `skills/feishu-cli/SKILL.md` for official `lark-cli` workspace workflows.

### 3.2 Telegram (`telegram/`) — M5 ✅ Implemented

- **Transport**: Bot API `POST /bot<token>/getUpdates` (`timeout = 30`, `allowed_updates = ["message", "callback_query"]`), persisting `last_update_id + 1` in SQLite (`im_cursors`) via daemon RPC to survive restarts without replaying old prompts.
- **Immediate Reactions & Streaming**: Attaches configurable `processing_reaction` (default `"👀"`) via `setMessageReaction` and fires `sendChatAction("typing")` (+ 4s keepalive while active) immediately upon receiving an authorized message; clears reaction (`[]`) on finish and swaps to `"😱"` on turn failure. Formats replies via CommonMark -> Telegram HTML (`4,096` UTF-16 code-unit chunking) with automatic plain-text fallback and throttled inline preview edits.
- **Forum topics & threads**: Private chats bind `(telegram, bot_id, chat_id, "")`; Forum supergroups and DM topics bind `(telegram, bot_id, chat_id, message_thread_id.to_string())`, isolating sessions per topic with optional `allowed_topics` filtering (`"1"` for General) and UTF-16 entity `@mention` / `/cmd@bot` gating.
- **Media & voice**: Downloads incoming `photo` (largest resolution), `document`, `voice`, `audio`, or `video` via `getFile` (enforcing Telegram's 20 MB cap) into `<FEILIAN_HOME>/im-staging/<chat_id>/`, populates additive `Attachment` entries with inferred MIME types for the shared multimodal/STT pipeline, and keeps `[Attached <kind>: <path>]` metadata notes in the prompt text.
- **Inline keyboards**: Destructive tool approvals, `/sessions` picker, `/mode` selector, and active turn `[⏹️ Stop]` footer mapped to compact `< 64B` `callback_data` tokens (`ea:<id>:<0|1>`, `st:<tok>`, `ss:<tok>`, `sm:<mode>:<tok>`); settled approvals clear inline buttons cleanly.
- **Rate limits**: Parses Telegram `parameters.retry_after` (capped at 15s) on HTTP `429` without exposing the bot token in errors or logs.

## 4. Configuration & Secrets

All credentials stay in OS keychain / `<FEILIAN_HOME>/secrets.env` (`0600`), never in `config.toml`:

```toml
[im]
default_cwd = "~/code"
mention_only_in_groups = true

[im.feishu]
enabled = true
app_id = "cli_xxx"
app_secret_env = "FEILIAN_FEISHU_APP_SECRET"
domain = "feishu" # or "lark"

[im.telegram]
enabled = true
bot_token_env = "FEILIAN_TG_BOT_TOKEN"

[gemini]
google_search = true
url_context = true
thinking_level = "medium" # minimal | low | medium | high | xhigh
max_output_tokens = 65536

[audio]
stt_mode = "auto" # auto | gemini | native | off
stt_model = "gemini-helium"
stt_api_key_env = "GEMINI_API_KEY"
```

## 5. Rollout Order (`D5` & `docs/architecture.md §17`)

1. **M4 — Feishu / Lark first ✅**: `crates/feilian-im` core (`adapter.rs`, `chunking.rs`, `pairing.rs`, `router/`), `003_im_bindings.sql` + daemon IM RPCs, **Feishu / Lark** outbound WS adapter (`feishu/`), CardKit v1 streaming + Schema 2.0 cards with bounded-TTL `[Approve]` / `[Deny]` card taps, `Typing`/`CrossMark` reactions, CLI `feilian im ...`, and `skills/feishu-cli/SKILL.md`.
2. **M5 — Telegram second ✅**: **Telegram** Bot API `getUpdates` long polling, `im_cursors` persistence, immediate `"👀"` reaction + `"😱"` error feedback + typing keepalive, HTML + UTF-16 chunking, forum/DM topic session isolation, `<= 20 MB` media staging, and `< 64B` inline keyboards over the same `ImAdapter` trait (`telegram/` + `feilian im setup telegram`).
