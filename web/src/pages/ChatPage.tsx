import { useEffect, useRef, useState } from "react";
import { Markdown } from "../components/Markdown";
import type { ServerEvent, SessionInfo, StoredMessage } from "../types";
import type { FeilianWsClient } from "../wsClient";

interface ChatPageProps {
  client: FeilianWsClient;
}

type TranscriptItem =
  | { id: string; kind: "user"; text: string }
  | { id: string; kind: "assistant"; text: string; streaming?: boolean; tools?: Array<{ name: string; status: "running" | "ok" | "err" }> }
  | { id: string; kind: "system"; text: string }
  | { id: string; kind: "approval"; approvalId: number; tool: string; preview: string; resolved?: "approved" | "denied" };

let nextItemId = 1;
function uid(): string {
  return `item-${nextItemId++}`;
}

function findLastIdx<T>(arr: T[], pred: (item: T) => boolean): number {
  for (let i = arr.length - 1; i >= 0; i--) {
    if (pred(arr[i])) return i;
  }
  return -1;
}

function parseHistory(rows: StoredMessage[]): TranscriptItem[] {
  const out: TranscriptItem[] = [];
  for (const row of rows) {
    let parsed: { content?: unknown; tool_calls?: Array<{ function?: { name?: string }; name?: string }> };
    try {
      parsed = JSON.parse(row.content) as typeof parsed;
    } catch {
      continue;
    }
    const text = typeof parsed.content === "string" ? parsed.content : "";
    if (row.role === "user") {
      out.push({ id: uid(), kind: "user", text });
    } else if (row.role === "assistant") {
      const tools =
        Array.isArray(parsed.tool_calls) && parsed.tool_calls.length > 0
          ? parsed.tool_calls.map((tc) => ({
              name: tc.function?.name ?? tc.name ?? "tool",
              status: "ok" as const,
            }))
          : undefined;
      if (text.trim() !== "" || tools) {
        out.push({ id: uid(), kind: "assistant", text, tools });
      }
    } else if (row.role === "tool" && text.trim() !== "") {
      const first = text.split("\n")[0]?.slice(0, 120) ?? "";
      out.push({ id: uid(), kind: "system", text: `tool result: ${first}` });
    }
  }
  return out;
}

function formatAge(ms: number): string {
  if (!ms) return "just now";
  const diffSec = Math.max(0, Math.floor((Date.now() - ms) / 1000));
  if (diffSec < 60) return `${diffSec}s ago`;
  const mins = Math.floor(diffSec / 60);
  if (mins < 60) return `${mins}m ago`;
  const hrs = Math.floor(mins / 60);
  if (hrs < 24) return `${hrs}h ago`;
  return `${Math.floor(hrs / 24)}d ago`;
}

export function ChatPage({ client }: ChatPageProps) {
  const [sessions, setSessions] = useState<SessionInfo[]>([]);
  const [sessionFilter, setSessionFilter] = useState("");
  const [activeId, setActiveId] = useState<string | null>(null);
  const [items, setItems] = useState<TranscriptItem[]>([]);
  const [input, setInput] = useState("");
  const [busy, setBusy] = useState(false);
  const [mode, setMode] = useState("auto");
  const [tokenStats, setTokenStats] = useState<string | null>(null);
  const [errorBanner, setErrorBanner] = useState<string | null>(null);

  const activeIdRef = useRef<string | null>(null);
  const lastSeqRef = useRef<number>(0);
  const transcriptEndRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    activeIdRef.current = activeId;
  }, [activeId]);

  useEffect(() => {
    transcriptEndRef.current?.scrollIntoView({ behavior: "smooth" });
  }, [items]);

  async function selectSession(id: string) {
    setErrorBanner(null);
    setActiveId(id);
    activeIdRef.current = id;
    setBusy(false);
    setTokenStats(null);
    try {
      await client.resumeSession(id);
      const msgs = await client.sessionMessages(id);
      setItems(parseHistory(msgs));
      const seq = await client.subscribe(id);
      lastSeqRef.current = seq;
    } catch (err) {
      setErrorBanner(err instanceof Error ? err.message : String(err));
    }
  }

  async function refreshSessions(pickFirstIfNone = false) {
    try {
      const list = await client.listSessions();
      setSessions(list);
      if (pickFirstIfNone && !activeIdRef.current) {
        if (list.length > 0) {
          await selectSession(list[0].id);
        } else {
          const created = await client.createSession("Web conversation", ".");
          setSessions([created]);
          await selectSession(created.id);
        }
      }
    } catch (err) {
      setErrorBanner(err instanceof Error ? err.message : String(err));
    }
  }

  useEffect(() => {
    void refreshSessions(true);
    const unsubReconnect = client.onReconnect(() => {
      const sid = activeIdRef.current;
      if (sid) {
        void client.subscribe(sid, lastSeqRef.current + 1).then((seq) => {
          lastSeqRef.current = Math.max(lastSeqRef.current, seq);
        });
      }
    });
    const unsubEvent = client.onEvent((ev: ServerEvent) => {
      handleServerEvent(ev);
    });
    return () => {
      unsubReconnect();
      unsubEvent();
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [client]);

  function handleServerEvent(ev: ServerEvent) {
    switch (ev.event) {
      case "turn_started": {
        const sid = (ev as { session_id: string }).session_id;
        if (sid !== activeIdRef.current) return;
        setBusy(true);
        setItems((prev) => {
          const last = prev[prev.length - 1];
          if (last?.kind === "assistant" && last.streaming) return prev;
          return [...prev, { id: uid(), kind: "assistant", text: "", streaming: true, tools: [] }];
        });
        break;
      }
      case "text_delta": {
        const delta = (ev as { text: string }).text;
        setItems((prev) => {
          const next = [...prev];
          const targetIdx = findLastIdx(next, (it) => it.kind === "assistant" && it.streaming === true);
          if (targetIdx === -1) {
            next.push({ id: uid(), kind: "assistant", text: delta, streaming: true, tools: [] });
            return next;
          }
          const cur = next[targetIdx] as Extract<TranscriptItem, { kind: "assistant" }>;
          next[targetIdx] = { ...cur, text: cur.text + delta };
          return next;
        });
        break;
      }
      case "tool_started": {
        const name = (ev as { name: string }).name;
        setItems((prev) => {
          const next = [...prev];
          const idx = findLastIdx(next, (it) => it.kind === "assistant" && it.streaming === true);
          if (idx === -1) {
            next.push({
              id: uid(),
              kind: "assistant",
              text: "",
              streaming: true,
              tools: [{ name, status: "running" }],
            });
            return next;
          }
          const cur = next[idx] as Extract<TranscriptItem, { kind: "assistant" }>;
          next[idx] = {
            ...cur,
            tools: [...(cur.tools ?? []), { name, status: "running" }],
          };
          return next;
        });
        break;
      }
      case "tool_finished": {
        const { name, is_error } = ev as { name: string; is_error: boolean };
        setItems((prev) => {
          const next = [...prev];
          const idx = findLastIdx(next, (it) => it.kind === "assistant" && it.streaming === true);
          if (idx === -1) return prev;
          const cur = next[idx] as Extract<TranscriptItem, { kind: "assistant" }>;
          const tools = [...(cur.tools ?? [])];
          const tIdx = findLastIdx(tools, (t) => t.name === name && t.status === "running");
          if (tIdx >= 0) {
            tools[tIdx] = { name, status: is_error ? "err" : "ok" };
          }
          next[idx] = { ...cur, tools };
          return next;
        });
        break;
      }
      case "approval_requested": {
        const { id, tool, preview } = ev as { id: number; tool: string; preview: string };
        setItems((prev) => [
          ...prev,
          { id: uid(), kind: "approval", approvalId: id, tool, preview },
        ]);
        break;
      }
      case "turn_completed": {
        const c = ev as Extract<ServerEvent, { event: "turn_completed" }>;
        setBusy(false);
        setItems((prev) =>
          prev.map((it) =>
            it.kind === "assistant" && it.streaming
              ? { ...it, streaming: false, text: it.text || c.text }
              : it,
          ),
        );
        if (c.input_tokens !== undefined && c.output_tokens !== undefined) {
          setTokenStats(
            `${c.steps} steps · ${c.tools_run} tools · ${c.input_tokens} in / ${c.output_tokens} out` +
              (c.cache_read_tokens ? ` · ${c.cache_read_tokens} cached` : ""),
          );
        }
        break;
      }
      case "turn_failed": {
        const msg = (ev as { message: string }).message;
        setBusy(false);
        setItems((prev) => [
          ...prev.map((it) => (it.kind === "assistant" && it.streaming ? { ...it, streaming: false } : it)),
          { id: uid(), kind: "system", text: `turn failed: ${msg}` },
        ]);
        break;
      }
      case "turn_cancelled": {
        setBusy(false);
        setItems((prev) => [
          ...prev.map((it) => (it.kind === "assistant" && it.streaming ? { ...it, streaming: false } : it)),
          { id: uid(), kind: "system", text: "stopped by user" },
        ]);
        break;
      }
      case "suspected_injection": {
        const { tool, patterns } = ev as { tool: string; patterns: number };
        setItems((prev) => [
          ...prev,
          { id: uid(), kind: "system", text: `warning: ${tool} returned ${patterns} suspected injection pattern(s)` },
        ]);
        break;
      }
      case "session_compacted": {
        const { before_messages, after_messages } = ev as {
          before_messages: number;
          after_messages: number;
        };
        setItems((prev) => [
          ...prev,
          { id: uid(), kind: "system", text: `compacted ${before_messages} -> ${after_messages} messages` },
        ]);
        break;
      }
      case "subagent_spawned": {
        const { agent_type, description } = ev as { agent_type: string; description: string };
        setItems((prev) => [
          ...prev,
          { id: uid(), kind: "system", text: `subagent [${agent_type}] started: ${description}` },
        ]);
        break;
      }
      case "subagent_finished": {
        const { agent_type, summary, is_error } = ev as {
          agent_type?: string;
          summary: string;
          is_error: boolean;
        };
        setItems((prev) => [
          ...prev,
          {
            id: uid(),
            kind: "system",
            text: `subagent ${agent_type ?? ""} ${is_error ? "failed" : "finished"}: ${summary.slice(0, 120)}`,
          },
        ]);
        break;
      }
      default:
        break;
    }
  }

  async function handleNewSession() {
    setErrorBanner(null);
    try {
      const created = await client.createSession("Web conversation", ".");
      await refreshSessions(false);
      await selectSession(created.id);
    } catch (err) {
      setErrorBanner(err instanceof Error ? err.message : String(err));
    }
  }

  async function handleSend() {
    const trimmed = input.trim();
    if (!trimmed || !activeId) return;
    setErrorBanner(null);
    setInput("");
    try {
      if (busy) {
        await client.steer(activeId, trimmed);
        setItems((prev) => [...prev, { id: uid(), kind: "system", text: `steered: ${trimmed}` }]);
      } else {
        setItems((prev) => [...prev, { id: uid(), kind: "user", text: trimmed }]);
        await client.startTurn(activeId, trimmed);
      }
    } catch (err) {
      setErrorBanner(err instanceof Error ? err.message : String(err));
    }
  }

  async function handleApproval(itemId: string, approvalId: number, approved: boolean) {
    try {
      await client.respondApproval(approvalId, approved);
      setItems((prev) =>
        prev.map((it) =>
          it.id === itemId && it.kind === "approval"
            ? { ...it, resolved: approved ? "approved" : "denied" }
            : it,
        ),
      );
    } catch (err) {
      setErrorBanner(err instanceof Error ? err.message : String(err));
    }
  }

  async function handleModeChange(nextMode: string) {
    setMode(nextMode);
    if (!activeId) return;
    try {
      await client.setMode(activeId, nextMode);
    } catch (err) {
      setErrorBanner(err instanceof Error ? err.message : String(err));
    }
  }

  async function handleCompact() {
    if (!activeId) return;
    try {
      const res = await client.compact(activeId);
      setItems((prev) => [
        ...prev,
        { id: uid(), kind: "system", text: `compacted ${res.before_messages} -> ${res.after_messages} messages` },
      ]);
    } catch (err) {
      setErrorBanner(err instanceof Error ? err.message : String(err));
    }
  }

  const filteredSessions = sessions.filter(
    (s) =>
      sessionFilter.trim() === "" ||
      s.title.toLowerCase().includes(sessionFilter.toLowerCase()) ||
      s.id.toLowerCase().includes(sessionFilter.toLowerCase()),
  );
  const currentSession = sessions.find((s) => s.id === activeId);

  return (
    <div className="chat-layout">
      <aside className="sidebar" aria-label="Sessions">
        <button type="button" className="btn btn--full" onClick={() => void handleNewSession()}>
          + New session
        </button>

        <div className="field">
          <input
            type="search"
            value={sessionFilter}
            onChange={(e) => setSessionFilter(e.target.value)}
            placeholder="Filter sessions..."
            aria-label="Filter sessions"
            style={{ minHeight: 38, padding: "7px 11px", fontSize: "0.875rem" }}
          />
        </div>

        <div className="session-list">
          {filteredSessions.map((s) => (
            <button
              key={s.id}
              type="button"
              className={`session-item ${s.id === activeId ? "is-active" : ""}`}
              onClick={() => void selectSession(s.id)}
            >
              <span className="session-item__title">{s.title || "Untitled session"}</span>
              <span className="session-item__meta">
                {s.id.slice(0, 8)} · {formatAge(s.updated_at)}
              </span>
            </button>
          ))}
        </div>
      </aside>

      <section className="chat-stage" aria-label="Conversation">
        <div className="chat-stage__top">
          <div>
            <strong style={{ fontFamily: "var(--serif)", fontSize: 18, fontWeight: 500 }}>
              {currentSession?.title || "Active session"}
            </strong>
            {currentSession && (
              <div className="mono" style={{ fontSize: 11, color: "var(--text-tertiary)" }}>
                {currentSession.id.slice(0, 12)} · {currentSession.cwd}
              </div>
            )}
          </div>
          {tokenStats && (
            <span className="role-badge" title="Latest turn usage">
              {tokenStats}
            </span>
          )}
        </div>

        <div className="chat-transcript">
          {errorBanner && <div className="banner banner--err">{errorBanner}</div>}

          {items.length === 0 && (
            <div style={{ color: "var(--text-secondary)", padding: "24px 0" }}>
              <p className="eyebrow">Ready</p>
              <p style={{ margin: 0 }}>
                Same session authority across Web, TUI, Feishu, and Telegram. Send a message or
                pick an existing session on the left.
              </p>
            </div>
          )}

          {items.map((item) => {
            if (item.kind === "user") {
              return (
                <div key={item.id} className="msg-user">
                  {item.text}
                </div>
              );
            }
            if (item.kind === "system") {
              return (
                <div key={item.id} className="msg-system">
                  {item.text}
                </div>
              );
            }
            if (item.kind === "approval") {
              return (
                <div key={item.id} className="approval-card">
                  <div>
                    <p className="eyebrow" style={{ marginBottom: 4 }}>
                      Approval requested · {item.tool}
                    </p>
                    <pre
                      className="mono"
                      style={{ margin: 0, fontSize: 12.5, whiteSpace: "pre-wrap" }}
                    >
                      {item.preview}
                    </pre>
                  </div>
                  {item.resolved ? (
                    <span className="role-badge">Decision: {item.resolved}</span>
                  ) : (
                    <div className="approval-card__actions">
                      <button
                        type="button"
                        className="btn btn--primary"
                        onClick={() => void handleApproval(item.id, item.approvalId, true)}
                      >
                        ✓ Allow
                      </button>
                      <button
                        type="button"
                        className="btn btn--danger"
                        onClick={() => void handleApproval(item.id, item.approvalId, false)}
                      >
                        ✕ Deny
                      </button>
                    </div>
                  )}
                </div>
              );
            }
            return (
              <div key={item.id} className="msg-assistant">
                {item.tools && item.tools.length > 0 && (
                  <div className="tool-timeline">
                    {item.tools.map((t, idx) => (
                      <span key={idx} className="tool-chip">
                        <span>{t.status === "running" ? "⏳" : t.status === "ok" ? "✅" : "❌"}</span>
                        <span>{t.name}</span>
                      </span>
                    ))}
                  </div>
                )}
                {item.text ? (
                  <Markdown text={item.text} />
                ) : (
                  item.streaming && (
                    <span style={{ color: "var(--text-tertiary)" }}>🤔 Thinking…</span>
                  )
                )}
              </div>
            );
          })}
          <div ref={transcriptEndRef} />
        </div>

        <div className="composer">
          <textarea
            value={input}
            onChange={(e) => setInput(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing) {
                e.preventDefault();
                void handleSend();
              }
            }}
            placeholder={
              busy
                ? "Turn running — type steering guidance and press Enter…"
                : "Ask Feilian anything… (Enter to send, Shift+Enter for newline)"
            }
          />
          <div className="composer__bar">
            <div className="composer__left">
              <select
                value={mode}
                onChange={(e) => void handleModeChange(e.target.value)}
                aria-label="Approval mode"
                className="btn btn--pill"
                style={{ paddingRight: 12 }}
              >
                <option value="auto">Mode: auto</option>
                <option value="default">Mode: default</option>
                <option value="dont_ask">Mode: dont_ask</option>
                <option value="bypass">Mode: bypass</option>
              </select>
              <button
                type="button"
                className="btn btn--pill"
                disabled={busy || !activeId}
                onClick={() => void handleCompact()}
              >
                Compact
              </button>
            </div>
            <div className="composer__right">
              {busy && activeId && (
                <button
                  type="button"
                  className="btn btn--danger"
                  onClick={() => void client.interrupt(activeId)}
                >
                  ⏹ Stop
                </button>
              )}
              <button
                type="button"
                className="btn btn--primary"
                disabled={!input.trim() || !activeId}
                onClick={() => void handleSend()}
              >
                {busy ? "Steer →" : "Send →"}
              </button>
            </div>
          </div>
        </div>
      </section>
    </div>
  );
}
