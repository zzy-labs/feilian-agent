# Feilian IM Gateway — Telegram & Mainland China Platform Architecture

Design specification for `feilian-im` (`M4` Feishu long connection → `M5` Telegram → deferred CN platforms per `docs/architecture.md` Decision `D5` & `§17`): connecting Feilian's daemon (`feilian serve`) to mobile and desktop chat platforms while preserving daemon session authority, unattended safety, and single-binary deployment.

## 1. Design Principles

1. **Daemon is the single session authority (`AGENTS.md` invariant 5).**
   IM adapters never touch SQLite directly and never instantiate `Agent` in-process outside the gateway contract. Every adapter translates platform frames into `feilian-protocol` operations (`SessionCreate`, `SessionResume`, `TurnStart`, `TurnSteer`, `TurnRedirect`, `TurnInterrupt`, `SessionCompact`, `SessionModeSet`) and subscribes to `ServerEvent` streams.
2. **Unattended and bounded-TTL safety (`AGENTS.md` invariant 3).**
   Scheduled/background sessions always run with `interactive = false` and `ApprovalMode::DontAsk`. By default, IM sessions also start conservative (`DontAsk`); when `AlwaysAsk` interactive card/keyboard confirmation is explicitly enabled for Feishu/Telegram (`§17` M4), prompts require bound `sender_id` allowlist verification and a short TTL that **fails closed to `Deny` on timeout** (never proceeds unattended). Missing sandbox always fails the turn.
3. **Outbound-first transport.**
   Telegram, Feishu/Lark, DingTalk, and QQ Bot all connect via outbound long polling or outbound WebSocket streams — a user can deploy `feilian` behind NAT on a home Mac/Linux box or a VPS with zero inbound ports, no public domain, and no TLS certificate. Only Enterprise WeCom (`wecom`) requires an HTTPS callback receiver unless fronted by an outbound tunnel.
4. **No personal WeChat protocol hooking.**
   Unofficial reverse-engineered personal WeChat protocols (`itchat`, desktop hook DLLs, web-protocol emulators) are explicitly out of scope due to account-ban risk and protocol churn.

## 2. Crate Layout (`crates/feilian-im`)

Boundary position: **Layer 3** (already registered in `.github/scripts/verify_boundaries.py`), allowed to depend on `feilian-protocol`, `feilian-config`, `feilian-client`, `tokio`, `reqwest`, `serde`, `serde_json`, `thiserror`. Consistent with `AGENTS.md` invariant 5, `feilian-im` never touches SQLite directly — `im_bindings` and deduplication state go through daemon RPCs (`feilian-client` / gateway authority).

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
    inbound.rs        Mention stripping, post/text parsing, thread/user scope, card trigger parsing
    proto.rs          Binary Frame codec, ping/pong, multi-part fragment reassembly
    client.rs         Tenant token refresh (Semaphore-serialized), REST/CardKit/Reaction clients
    emoticons.rs      Official 185-entry Feishu :EmojiKey: normalization outside code spans
    card_budget.rs    Schema 2.0 sanitizer, 28 KB budget, 5-table degradation, emoticon normalization
    card_builder.rs   CardKit v1 & Card JSON 2.0 builders + standard_icon headers
    stream.rs         CardKit v1 typewriter streamer, collapsible tool panel, Typing/CrossMark reactions, fallbacks
  telegram/
    mod.rs            Bot API getUpdates polling loop, cursor recovery & ImAdapter implementation
    client.rs         Async Bot API REST client, HTML fallback, 429 retry-after & <= 20 MB media download
    inbound.rs        UTF-16 @mention / /cmd@bot parsing, forum/DM topic scoping & compact callback tokens
    markdown.rs       CommonMark -> Telegram HTML converter, entity-parse plain fallback & 4,096 UTF-16 chunker
    stream.rs         Immediate 👀 reaction + 😱 failure swap, typing keepalive & throttled HTML preview edits
  dingtalk.rs         [Deferred post-M5] DingTalk Stream mode WS + sessionWebhook / AI Card
  qq.rs               [Deferred post-M5] QQ Bot API v2 WS Gateway + Heartbeat/Resume
  wecom.rs            [Deferred post-M5] Enterprise WeCom AES callback + active reply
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

`AdapterCapabilities` declares per-platform constraints centrally so the shared router (`stream.rs`) handles chunking and progressive streaming uniformly without per-platform branching:

| Capability | Telegram | Feishu / Lark | DingTalk | WeCom | QQ Bot v2 |
|---|---|---|---|---|---|
| Transport | HTTPS Long Poll | Outbound WS | Outbound WS | HTTPS Callback | Outbound WS |
| Max message chars | 4,096 | ~30 KB card | ~20 KB card | 2,048 text / md | ~2,000 passive |
| Supports live edit | Yes (`editMessageText`) | Yes (Card `PATCH`) | Yes (AI Card) | No (append msgs) | No (reply-once/quota) |
| Edit min interval | 800 ms | 500 ms | 500 ms | N/A | N/A |
| Thread / topic scope | `message_thread_id` | `root_id` / `thread_id` | `conversationId` | `ChatId` | `group_openid` / `c2c` |
| Interactive buttons | Inline keyboard | Card action callback | ActionCard | Template card | Markdown button (whitelist) |

### 2.2 Session Routing, Concurrency, and Interruption Triad

Session identity maps deterministically to a binding key:

```
BindingKey = (platform, account_id, chat_id, thread_id) -> active_session_id
```

- **Database migration (`003_im_bindings.sql` in `feilian-store`)**:
  `im_bindings (platform TEXT, account_id TEXT, chat_id TEXT, thread_id TEXT NOT NULL DEFAULT '', session_id TEXT NOT NULL, updated_at INTEGER NOT NULL, PRIMARY KEY (platform, account_id, chat_id, thread_id))`.
- **When a message arrives while no turn is active**:
  Look up or auto-create a session (`interactive = false`, `cwd` from channel default or config `[im.<platform>].default_cwd`), send `TurnStart`, and drive the `StreamSink`.
- **When a message arrives while a turn IS active on that `session_id`**:
  - Text message without command prefix -> forwards to `TurnSteer` (`[steer]`) so follow-up context lands right after the running tool batch without crashing the turn.
  - `/stop` or `/cancel` -> sends `TurnInterrupt`.
  - `/redirect <prompt>` -> sends `TurnRedirect` to abort the current model step and pivot immediately.
  - `/new`, `/compact`, `/sessions`, `/mode <m>` -> dispatches matching daemon RPCs cleanly.

### 2.3 Progressive Streaming & Code-Fence Chunking (`stream.rs`)

Instead of flushing raw token deltas over HTTP (which triggers `429` rate limits on Telegram/Feishu), `StreamDriver` maintains a per-turn state machine:

1. On `TurnStarted` or first `TextDelta`: send a lightweight placeholder (`Thinking…` or initial chunk) or wait up to 400 ms so short answers deliver in a single message without an extra edit.
2. While deltas arrive and `supports_edit == true`: flush buffer every `min_edit_interval` (`500–800 ms`), appending compact tool status footers (e.g., `running search_files…` -> `✓ search_files`).
3. On `TurnCompleted`: if final text fits within `max_chars`, perform one final clean edit. If longer, split cleanly at newline / whitespace boundaries while tracking open ` ``` ` Markdown code fences (closing open fences at chunk end and reopening them with the language tag on the next chunk).
4. If `supports_edit == false` (WeCom, QQ passive reply): buffer deltas until tool pause or `TurnCompleted` and emit finalized chunks respecting passive reply caps.

### 2.4 Security: Pairing, Allowlists, and Group Activation

IM channels expose an AI with shell/file tools (`sandboxed`, `DontAsk`). By default, **nobody is authorized** until explicitly paired or allowlisted:

- **Pairing flow (Hermes parity)**:
  Unknown DM sender receives a short one-time code (e.g., `FL-4829`, 10-minute TTL, rate-limited) and instructions: `Run feilian im approve telegram FL-4829 on the host`. Approval adds `(platform, sender_id)` to `<FEILIAN_HOME>/im_allowlist.toml`.
- **Group policy**:
  Configurable per platform (`mention_only = true` by default): ignore group chatter unless the bot is `@mentioned` or the user replies to a bot message. Bot mention tokens (`@bot_name`, Feishu `@_user_1`) are stripped before forwarding to the model.
- **Event deduplication**:
  Maintain a bounded in-memory + SQLite-backed `seen_event_ids` cache (TTL 15 min) so platform retries after brief reconnects never execute duplicate turns.

## 3. Platform Specifications

### 3.1 Telegram (`telegram/`) — M5 ✅ Implemented

- **Transport**: Bot API `POST /bot<token>/getUpdates` (`timeout = 30`, `allowed_updates = ["message", "callback_query"]`), persisting `last_update_id + 1` in SQLite (`im_cursors`) via daemon RPC to survive restarts without replaying old prompts.
- **Immediate Reactions & Streaming**: Attaches configurable `processing_reaction` (default `"👀"`) via `setMessageReaction` and fires `sendChatAction("typing")` (+ 4s keepalive while active) immediately upon receiving an authorized message; clears reaction (`[]`) on finish and swaps to `"😱"` on turn failure. Formats replies via CommonMark -> Telegram HTML (`4,096` UTF-16 code-unit chunking) with automatic plain-text fallback and throttled inline preview edits.
- **Forum topics & threads**: Private chats bind `(telegram, bot_id, chat_id, "")`; Forum supergroups and DM topics bind `(telegram, bot_id, chat_id, message_thread_id.to_string())`, isolating sessions per topic with optional `allowed_topics` filtering (`"1"` for General) and UTF-16 entity `@mention` / `/cmd@bot` gating.
- **Media & voice**: Downloads incoming `photo` (largest resolution), `document`, `voice`, `audio`, `video`, or `sticker` via `getFile` (enforcing Telegram's 20 MB cap) into `<FEILIAN_HOME>/im-staging/<chat_id>/` and injects staging metadata into the prompt.
- **Inline keyboards**:
  - Destructive tool approvals, `/sessions` picker, `/mode` selector, and active turn `[⏹️ Stop]` footer mapped to compact `< 64B` `callback_data` tokens (`ea:<id>:<0|1>`, `st:<tok>`, `ss:<tok>`, `sm:<mode>:<tok>`); settled approvals clear inline buttons cleanly.
- **Rate limits**: Parses Telegram `parameters.retry_after` (capped at 15s) on HTTP `429` without exposing the bot token in errors or logs.

### 3.2 Feishu / Lark (`feishu/`) — M4 ✅ Implemented

- **Transport**: Pure-Rust outbound protobuf WebSocket (`wss://` endpoint fetched via `/callback/ws/endpoint` using `app_id` + `app_secret`), handling control `ping`/`pong` frames and out-of-order multi-fragment payloads (`FragmentAssembler`). No public HTTPS callback port required.
- **Token lifecycle**: Single-flight refresh of `tenant_access_token` (`POST /open-apis/auth/v3/tenant_access_token/internal`) 5 minutes before 2h expiry via `tokio::sync::Semaphore(1)`.
- **ACK & synchronous card callback contract**: Ordinary events (`im.message.receive_v1`) ACK `{"code": 200}` immediately (`< 3s`) and deduplicate via daemon `im_event_claim`. Card callbacks (`card.action.trigger`) await router authorization and reply within ~2.2s with `biz_rt: "0"` and base64-encoded `{toast, card}` payload for instant card replacement.
- **Reactions & CardKit v1 streaming**: Immediately attaches Feishu's `Typing` reaction upon accepting an authorized `om_*` message, removes it on completion, and swaps to `CrossMark` on failure. Streams responses via `CardKit v1` (`POST /cardkit/v1/cards`, throttled `PUT .../content`, on-demand collapsible tool panel with `standard_icon`, `PATCH .../settings` closing with non-empty `summary.content`), falling back automatically to static Card 2.0 `PATCH` and chunked plain text. Enforces `width_mode: "fill"`, <= 5 tables (`ErrCode 11310` guard), <= 28 KB budget, and Feishu built-in `:EmojiKey:` emoticon normalization outside code spans.
- **Thread, DM & CLI tooling**: Supports DM pairing (`feilian im pairing` / `feilian im approve feishu <CODE>`), `@mention` stripping preserving peer mentions, group per-user isolation, `#new` / `开启一个新话题` topic spawning, `feilian im setup/status/serve`, and companion skill `skills/feishu-cli/SKILL.md` for official `lark-cli` workspace workflows.

### 3.3 DingTalk (`dingtalk.rs`)

- **Transport**: DingTalk **Stream Mode** (`POST https://api.dingtalk.com/v1.0/gateway/connections/open` with `clientId` + `clientSecret` and subscription `/v1.0/im/chat/messages/get`).
- **Message loop**: Handle `SYSTEM` ping frames and `CALLBACK` bot message frames, replying `{"code": 200}` ACK immediately before queueing the turn. Re-dial cleanly when the server issues a `disconnect` reconnect notice.
- **Egress**:
  - Fast path: `POST` to the inbound `sessionWebhook` (valid ~2 hours) for Markdown / ActionCard messages (`msgtype: "markdown"` or `"actionCard"`).
  - Streaming path (optional): DingTalk AI Card (`cardTemplateId` create/deliver/streaming update) when `streaming_cards = true` is configured, falling back to `sessionWebhook` completion summary on error.

### 3.4 Enterprise WeCom (`wecom.rs`)

- **Transport**: WeCom App API does not offer a native outbound WebSocket. Enable only when explicitly configured with `[im.wecom]`:
  - Option A (recommended for homelabs): run local HTTP listener bound strictly to `127.0.0.1:<port>` behind an outbound tunnel (Cloudflare Tunnel / Tailscale Funnel / reverse proxy).
  - Option B: VPS HTTPS reverse proxy forwarding `/im/wecom` to `127.0.0.1:<port>`.
- **Security & Crypto**:
  Validate `msg_signature = SHA1(sort(token, timestamp, nonce, encrypt))`, decrypt AES-256-CBC payload using `encoding_aes_key`, respond `200 OK` immediately, and deliver answers asynchronously via `POST /cgi-bin/message/send` (chunked to <= 2,048 UTF-8 bytes per Markdown/text message).

### 3.5 QQ Bot (`qq.rs`)

- **Transport**: QQ Open Platform **Bot API v2 WebSocket Gateway**:
  1. Fetch OAuth token (`POST https://bots.qq.com/app/getAppAccessToken`) and `GET /wss` gateway URL.
  2. Connect WebSocket, read `Hello (op=10)` (`heartbeat_interval`), send `Identify (op=2)` with `intents` (`GROUP_AT_MESSAGE_CREATE | C2C_MESSAGE_CREATE`, `shards = [0, 1]`).
  3. Maintain heartbeat jitter loop (`op=1` / `op=11` ACK) and save `(session_id, s)` for `Resume (op=6)` on transient drops.
- **Passive reply constraints**:
  QQ Group/C2C bots are strictly limited in passive replies per `msg_id` (~5 min TTL, bounded `msg_seq` >= 1 per reply) and restrict unverified URLs in messages:
  - Set `supports_edit = false`; buffer output during streaming and send **one final consolidated response** (or cleanly paged chunks with incrementing `msg_seq` anchored on inbound `msg_id`), avoiding frequent partial edits that exhaust the `msg_id` reply quota.
  - Sanitize raw URLs unless allowed by domain policy so QQ does not reject the entire message with URL-blocking error codes.

## 4. Configuration & Secrets

All credentials stay in OS keychain / `<FEILIAN_HOME>/secrets.env` (`0600`), never in `config.toml`:

```toml
[im]
default_cwd = "/home/user/code"
mention_only_in_groups = true

[im.telegram]
enabled = true
bot_token_env = "FEILIAN_TG_BOT_TOKEN"

[im.feishu]
enabled = true
app_id = "cli_xxx"
app_secret_env = "FEILIAN_FEISHU_APP_SECRET"
domain = "feishu" # or "lark"

[im.dingtalk]
enabled = false
client_id = "ding_xxx"
client_secret_env = "FEILIAN_DINGTALK_SECRET"

[im.wecom]
enabled = false
corp_id = "ww_xxx"
agent_id = 1000002
secret_env = "FEILIAN_WECOM_SECRET"
token_env = "FEILIAN_WECOM_TOKEN"
encoding_aes_key_env = "FEILIAN_WECOM_AES_KEY"
listen_addr = "127.0.0.1:8788"

[im.qq]
enabled = false
app_id = "102000000"
app_secret_env = "FEILIAN_QQ_APP_SECRET"
```

## 5. Rollout Order (`D5` & `docs/architecture.md §17`)

1. **M4 — Feishu / Lark first ✅**: `crates/feilian-im` core (`adapter.rs`, `chunking.rs`, `pairing.rs`, `router/`), `003_im_bindings.sql` + daemon IM RPCs, **Feishu / Lark** outbound WS adapter (`feishu/`), CardKit v1 streaming + Schema 2.0 cards with bounded-TTL `[Approve]` / `[Deny]` card taps, `Typing`/`CrossMark` reactions, CLI `feilian im ...`, and `skills/feishu-cli/SKILL.md`.
2. **M5 — Telegram second ✅**: **Telegram** Bot API `getUpdates` long polling, `im_cursors` persistence, immediate `"👀"` reaction + `"😱"` error feedback + typing keepalive, HTML + UTF-16 chunking, forum/DM topic session isolation, `<= 20 MB` media staging, and `< 64B` inline keyboards over the same `ImAdapter` trait (`telegram/` + `feilian im setup telegram`).
3. **Post-M5 Deferred (`D5`)**: **DingTalk** Stream adapter, **QQ Bot v2** WebSocket adapter, and optional **WeCom** loopback HTTPS callback adapter (documented exception behind tunnel/reverse proxy to `docs/architecture.md §14` outbound-only default).
