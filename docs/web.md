# Web Surface

> Status: **M6 ✅ Implemented** (Vite + React + TypeScript SPA embedded into `feilian-web`, hosted on loopback behind Pingclair + Cloudflare Access JWT verification + CSRF).

The web app is the product's primary surface: chat plus everything that cannot be done from a chat
window — providers and keys, approval mode, skills, memory, and scheduled-task readiness.

## Constraints that shape it

| Constraint | Consequence |
|---|---|
| Single-binary distribution | The SPA is compiled into the daemon; no CDN, no separate static host |
| Daemon runs on a VPS behind Cloudflare | Auth is Cloudflare Access, and the daemon must verify the JWT itself |
| Three front ends share one session | The SPA speaks the existing `feilian-protocol`, not a new API |
| Most users never open a terminal | Every setting must be reachable from here, or it does not exist for them |

## Stack

| Layer | Choice | Why |
|---|---|---|
| UI | SPA (framework choice open — see §9) | Rich settings forms and a chat view; server-rendered HTML would need a build step anyway once we want a decent chat |
| Build | Vite | Fast dev server, small production bundle, no framework lock-in |
| Embedding | `include_dir` of the Vite output | `feilian-web` crate exposes the assets; the binary stays a single file |
| Server | Axum | Small, tokio-native, good WebSocket and SSE support |
| Transport | **One WebSocket carrying the existing protocol** | No second schema to keep in sync; replay and subscriptions already work |
| Auth | Cloudflare Access JWT verification | Managed login, no password handling of our own |

## Shape

```
Browser ──HTTPS──► Cloudflare (Access) ──► Pingclair ──► feilian daemon
                                             (TLS,         (127.0.0.1:8080
                                              HTTP/2/3,     only)
                                              compression)
```

One origin, no CORS, no separate API host. The SPA is served from the same place the WebSocket
lives, so cookies and CSRF rules stay simple.

**Pingclair** (<https://github.com/dorianverlaine/pingclair>) is the front door: a Rust server on
Pingora that terminates TLS, speaks HTTP/2 and HTTP/3, compresses, and reverse-proxies.

Keeping the boundary there means the daemon does not implement TLS, certificate renewal, or
compression — the pieces most likely to be subtly wrong — and it can bind `127.0.0.1` with **no
public listener at all**, so a bug in the Rust HTTP layer cannot expose the daemon directly.

```caddyfile
# Pingclairfile — the only process listening on a public address
chat.example.com {
    tls auto
    reverse_proxy 127.0.0.1:8080
}
```

The Cloudflare Access JWT is still verified **in the daemon**, not in the proxy (§Auth): trusting a
header because a proxy added it assumes the proxy is the only way in, which stops being true the
moment someone reaches the port directly. Two independent checks is the point.

Install scripts should ship both binaries and a `Pingclairfile` that is already valid, so a fresh VPS
is one command away from a working surface.

## Session transport

The SPA opens `/api/ws` and sends the same `Request` frames the TUI sends over UDS:

- `initialize`, `session/create`, `session/list`, `session/messages`, `session/events`,
  `turn/start`, `turn/interrupt`, `approval/respond`.

The daemon pushes `ServerEvent` frames on the same socket. Two consequences worth stating:

- **Reconnect is a replay**, not a reload: the SPA keeps the last `seq` it saw and asks for
  `session/events { from_seq }`. Nothing is lost if the tab slept.
- **Several tabs are just several clients.** The broadcast work planned for M3 covers this; the web
  layer must not add its own fan-out.

Chat is deliberately a WebSocket rather than SSE: approvals and interrupts travel the other way.

## Pages

| Route | Contents | Why it is not in TUI or IM |
|---|---|---|
| `/` | Chat: transcript, streaming, inline approvals | Same session as everywhere |
| `/settings` | Provider and key, default model, approval mode, compaction threshold, review model | Needs a form and secrets |
| `/skills` | List, enable/disable, read the body | Read-only in chat, unmanageable there |
| `/memory` | Notes by scope, curation history (before/after), restore archived | Curation must be auditable and reversible |
| `/tasks` | Scheduled tasks, delivery target | Cron needs a target picker |

Every page mutates through the same protocol calls the CLI uses. No page gets a private endpoint that
the other clients cannot reach — otherwise behaviour drifts between surfaces.

## Auth

Cloudflare Access authenticates the human; it does not authenticate the request. All three of these,
or the door is decorative:

1. **Origin is not directly reachable.** Cloudflare Tunnel dials out, or the firewall admits only
   Cloudflare's ranges to Pingclair. The daemon itself listens on loopback only.
2. **The daemon verifies `Cf-Access-Jwt-Assertion`** against Cloudflare's JWKS: signature, `aud`,
   `iss`, `exp`. Cache the keys; refetch on unknown `kid`. Reject requests without the header
   unless `FEILIAN_WEB_INSECURE=1` **and** the peer is loopback (development only).
3. **CSRF protection on mutations.** The settings page writes API keys; a cross-site form post must
   not be able to do that. Same-origin check plus a per-session token on non-GET requests.

Identity is displayed, not stored as an account: the daemon is single-user (D8), so the JWT's email
is shown in the header and logged with each turn. No user table, no roles.

## Secrets and the settings page

Key input is **write-only**: the UI shows whether a key is present and its last four characters,
never the value. Saving writes to the OS keychain via `feilian-config`, with the same fallback to
`secrets.env` the CLI uses. Changing a key takes effect on the next turn; no daemon restart, because
the provider client is rebuilt per turn.

## Asset pipeline

```
web/            pnpm workspace (Vite + React + TypeScript)
web/dist/       build output, embedded by feilian-web via include_dir
```

- `just web-build` runs `pnpm --dir web install --frozen-lockfile && pnpm --dir web build`; `web/dist/` is checked in so `cargo build` / Rust CI works without requiring Node on headless runners.
- Development: `just web-dev` proxies `/api` to `http://127.0.0.1:8080`, so the edit loop does
  not require rebuilding the Rust side (`FEILIAN_WEB_INSECURE=1 feilian serve` or `feilian web serve`).
- CLI management: `feilian web setup`, `feilian web status`, `feilian web pingclair`, `feilian web serve`.
- The daemon fails to start if `web/dist/index.html` is missing, rather than serving a blank page.

## Implementation notes & remaining items

1. **SPA framework (resolved).** Implemented with **Vite + React + TypeScript** using a viewport-locked two-island layout (left sidebar with product branding, feature navigation, scrollable recent sessions, and user popover for Settings/theme/language; right conversation/management island) with ToneCraft-inspired palette and soft rounded buttons (`web/src/styles/theme.css`).
2. **Tool execution traces & localization.** Chat transcripts pair assistant `tool_calls` with `tool` outputs (and stream optional `call_id` / `arguments` / `output` metadata in `ServerEvent::ToolStarted` / `ToolFinished`) inside structured terminal/diff/IO cards, and support Simplified Chinese (`zh`) and English (`en`).
3. **Curation history & responsive drawer.** Memory curation history (before/after + restore) lands in M8; mobile viewports collapse the sidebar island into a slide-over drawer.

## Not in scope

- Multi-user accounts, roles, sharing. Single user (D8).
- A public API for third parties.
- Offline mode: the SPA is useless without the daemon, and pretending otherwise is worse than a clear
  error.
