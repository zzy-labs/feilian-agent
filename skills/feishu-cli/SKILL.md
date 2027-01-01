---
name: feishu-cli
description: Use official `lark-cli` for Feishu / Lark workspace workflows (Docs, Wiki, Base, Sheets, Calendar, Tasks, Approvals, Mail, IM testing, and event inspection) alongside Feilian's built-in Feishu IM channel.
---

# Feishu / Lark (`lark-cli`) Integration

Feilian ships a built-in pure-Rust Feishu WebSocket channel (`feilian-im`) for live user chat, CardKit v1 streaming, and interactive card approvals. When `lark-cli` is installed on the host, it complements the channel for setup, schema verification, live event inspection, and Feishu workspace automation.

## App & Permission Checklist

Enable these scopes and WebSocket subscriptions in the Feishu / Lark Developer Console before starting `feilian serve`:

- Connection mode: **Long Connection (WebSocket)** (outbound; no public HTTPS port required)
- Event subscription: `im.message.receive_v1`
- Callback subscription: `card.action.trigger`
- Recommended bot scopes:
  - `im:message`, `im:message:send_as_bot`, `im:message:readonly`
  - `im:message.p2p_msg:readonly`, `im:message.group_at_msg:readonly`
  - `im:chat:readonly`, `im:resource`
  - `cardkit:card:write`, `cardkit:card:read` (for CardKit v1 streaming cards)

## Local Setup & Diagnostics with `lark-cli`

```bash
# Check currently authorized Feishu/Lark app and token readiness
lark-cli whoami

# Provision or link an app interactively via QR code
lark-cli config init

# Configure Feilian to run the Feishu bot inside `feilian serve`
feilian im setup feishu --app-id <APP_ID> --domain feishu --lang zh
feilian config set-secret FEILIAN_FEISHU_APP_SECRET <APP_SECRET>
feilian im status

# Approve a DM pairing code printed in Feishu
feilian im approve feishu <CODE>
```

## Schema Inspection & Live Smoke Checks

```bash
# Inspect exact API & event payload schemas before writing or testing payloads
lark-cli event list --domain im --json
lark-cli event schema im.message.receive_v1 --json
lark-cli event schema card.action.trigger --json

# Send a test message or reply from CLI
lark-cli im +messages-send --chat-id <oc_xxx> --text "hello from lark-cli"
```

## Multimodal Media & Voice STT

Feilian natively downloads and stages inbound Feishu `image`, `audio`, `file`, `media`, and mixed `post` messages (containing text plus multiple `img`/`media` nodes in order) into `<FEILIAN_HOME>/im-staging/` (`0600` on Unix, capped at 20 MB per item). Ensure the `im:resource` scope is enabled and published in the Feishu Developer Console.

- `sticker` messages become `[Sticker]` notes because Feishu's resource API does not serve emoji stickers.
- `audio`, `file`, and `media` resources are fetched with `type=file` while `image` uses `type=image`.
- To transcribe Feishu/Telegram voice messages into FTS5-searchable text across all LLM providers (or use Gemini natively), configure `GEMINI_API_KEY` from Google AI Studio and optional `[audio]` settings in `config.toml`:

```bash
feilian config set-secret GEMINI_API_KEY <AI_STUDIO_KEY>
```

```toml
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

## Card Emoticons & Processing Reactions

- When receiving an authorized message (`om_*`), Feilian attaches Feishu's `Typing` reaction immediately, removes it on completion, and swaps to `CrossMark` if the turn fails.
- Inside Feishu Card 2.0 `markdown` components, Feishu built-in `:EmojiKey:` emoticons render natively (for example `:OK:`, `:DONE:`, `:THINKING:`, `:Typing:`, `:OnIt:`, `:CheckMark:`, `:CrossMark:`, `:THUMBSUP:`, `:LGTM:`, `:SALUTE:`, `:Coffee:`, `:Fire:`, `:OneSecond:`). Case-insensitive tokens outside code spans are normalized automatically to Feishu's official casing.

