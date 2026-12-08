import { useEffect, useRef, useState } from "react";
import { DropdownSelect } from "../components/DropdownSelect";
import { IconSend, IconSidebar } from "../components/Icons";
import { Markdown } from "../components/Markdown";
import { ToolTraceGroup } from "../components/ToolCallCard";
import type { Messages } from "../i18n";
import {
  parseExecOutput,
  safeParseJsonObject,
  unwrapToolOutput,
} from "../toolPresentation";
import type {
  ServerEvent,
  SessionInfo,
  StoredMessage,
  ToolCallEntry,
} from "../types";
import type { FeilianWsClient } from "../wsClient";

interface ChatPageProps {
  client: FeilianWsClient;
  activeSession: SessionInfo | null;
  sidebarCollapsed: boolean;
  t: Messages;
  onExpandSidebar: () => void;
  onOpenMobileSidebar: () => void;
  onSessionsChanged: () => Promise<void>;
}

/** Show `~/code` rather than `/Users/someone/code` in a dense header line. */
function shortenPath(path: string): string {
  const home = "/Users/";
  if (path.startsWith(home)) {
    const rest = path.slice(home.length).split("/");
    if (rest.length > 1) return `~/${rest.slice(1).join("/")}`;
  }
  if (path === "." || path === "") return "—";
  return path;
}

type TranscriptItem =
  | { id: string; kind: "user"; text: string }
  | { id: string; kind: "tool_group"; tools: ToolCallEntry[] }
  | { id: string; kind: "assistant"; text: string; streaming?: boolean }
  | { id: string; kind: "system"; text: string }
  | {
      id: string;
      kind: "approval";
      approvalId: number;
      tool: string;
      preview: string;
      resolved?: "approved" | "denied";
    };

const TAIL_EVENT_SEQ = Number.MAX_SAFE_INTEGER;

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

interface RawToolCallPayload {
  id?: unknown;
  name?: unknown;
  arguments?: unknown;
  function?: {
    name?: unknown;
    arguments?: unknown;
  };
}

function normalizeRawToolCall(tc: RawToolCallPayload): ToolCallEntry {
  const callId = typeof tc.id === "string" && tc.id ? tc.id : undefined;
  const rawName = tc.name ?? tc.function?.name;
  const name = typeof rawName === "string" && rawName ? rawName : "tool";
  const rawArgs = tc.arguments ?? tc.function?.arguments;
  const argumentsRaw =
    typeof rawArgs === "string"
      ? rawArgs
      : rawArgs !== undefined && rawArgs !== null
        ? JSON.stringify(rawArgs)
        : "";
  return {
    id: uid(),
    callId,
    name,
    argumentsRaw,
    args: safeParseJsonObject(argumentsRaw),
    status: "ok",
  };
}

function pushToolsToTranscript(out: TranscriptItem[], tools: ToolCallEntry[]) {
  if (tools.length === 0) return;
  const tail = out[out.length - 1];
  if (tail && tail.kind === "tool_group") {
    tail.tools.push(...tools);
  } else {
    out.push({ id: uid(), kind: "tool_group", tools: [...tools] });
  }
}

function stripSystemReminders(raw: string): string {
  return raw.replace(/<system-reminder>[\s\S]*?<\/system-reminder>/gi, "").trim();
}

export function parseHistory(rows: StoredMessage[]): TranscriptItem[] {
  const out: TranscriptItem[] = [];
  const byCallId = new Map<string, ToolCallEntry>();
  const unresolved: ToolCallEntry[] = [];
  const resolved = new Set<ToolCallEntry>();

  for (const row of rows) {
    let parsed: {
      content?: unknown;
      tool_call_id?: unknown;
      tool_calls?: RawToolCallPayload[];
    };
    try {
      parsed = JSON.parse(row.content) as typeof parsed;
    } catch {
      continue;
    }
    const text = typeof parsed.content === "string" ? parsed.content : "";

    if (row.role === "user") {
      const visible = stripSystemReminders(text);
      if (visible !== "") {
        out.push({ id: uid(), kind: "user", text: visible });
      }
    } else if (row.role === "assistant") {
      if (text.trim() !== "") {
        out.push({ id: uid(), kind: "assistant", text });
      }
      if (Array.isArray(parsed.tool_calls) && parsed.tool_calls.length > 0) {
        const entries = parsed.tool_calls.map(normalizeRawToolCall);
        for (const entry of entries) {
          if (entry.callId) {
            byCallId.set(entry.callId, entry);
          }
          unresolved.push(entry);
        }
        pushToolsToTranscript(out, entries);
      }
    } else if (row.role === "tool") {
      const toolCallId =
        typeof parsed.tool_call_id === "string" && parsed.tool_call_id
          ? parsed.tool_call_id
          : undefined;
      const unwrapped = unwrapToolOutput(text);
      let target = toolCallId ? byCallId.get(toolCallId) : undefined;
      if (!target) {
        target = unresolved.find((entry) => !resolved.has(entry));
      }
      if (target) {
        resolved.add(target);
        target.output = unwrapped.body;
        target.notices = unwrapped.notices;
        const execErr =
          target.name === "exec_command" &&
          (() => {
            const p = parseExecOutput(unwrapped.body);
            return p.exitCode !== null && p.exitCode !== 0;
          })();
        target.status = unwrapped.statusHint === "error" || execErr ? "err" : "ok";
      } else if (unwrapped.body.trim() !== "") {
        pushToolsToTranscript(out, [
          {
            id: uid(),
            callId: toolCallId,
            name: "tool",
            argumentsRaw: "",
            args: null,
            status: unwrapped.statusHint === "error" ? "err" : "ok",
            output: unwrapped.body,
            notices: unwrapped.notices,
          },
        ]);
      }
    }
  }
  return out;
}

export function ChatPage({
  client,
  activeSession,
  sidebarCollapsed,
  t,
  onExpandSidebar,
  onOpenMobileSidebar,
  onSessionsChanged,
}: ChatPageProps) {
  const [items, setItems] = useState<TranscriptItem[]>([]);
  const [input, setInput] = useState("");
  const [busy, setBusy] = useState(false);
  const [mode, setMode] = useState("auto");
  const [tokenStats, setTokenStats] = useState<string | null>(null);
  const [errorBanner, setErrorBanner] = useState<string | null>(null);
  const [loadingHistory, setLoadingHistory] = useState(false);

  const activeId = activeSession?.id ?? null;
  const [renaming, setRenaming] = useState(false);
  const [titleDraft, setTitleDraft] = useState("");
  const activeIdRef = useRef<string | null>(activeId);
  const selectionGenRef = useRef(0);
  const transcriptEndRef = useRef<HTMLDivElement | null>(null);
  const transcriptBoxRef = useRef<HTMLDivElement | null>(null);
  const tRef = useRef(t);

  useEffect(() => {
    tRef.current = t;
  }, [t]);

  useEffect(() => {
    activeIdRef.current = activeId;
  }, [activeId]);

  async function syncSession(id: string) {
    const gen = ++selectionGenRef.current;
    setErrorBanner(null);
    setBusy(false);
    setTokenStats(null);
    setLoadingHistory(true);
    try {
      const info = await client.resumeSession(id);
      // A turn may already be running here: started from another surface, or from this
      // tab before a reload. Without this the stop button would never appear, and the
      // only way to react would be to send another message.
      setBusy(Boolean(info?.running));
      const msgs = await client.sessionMessages(id);
      if (selectionGenRef.current !== gen) return;
      setItems(parseHistory(msgs));
      // Subscribe strictly at the tail after loading persisted messages so
      // historical events never replay and duplicate past turns.
      await client.subscribe(id, TAIL_EVENT_SEQ);
      if (selectionGenRef.current !== gen) return;
      window.requestAnimationFrame(() => {
        if (transcriptBoxRef.current) {
          transcriptBoxRef.current.scrollTop = transcriptBoxRef.current.scrollHeight;
        }
      });
    } catch (err) {
      if (selectionGenRef.current === gen) {
        setErrorBanner(err instanceof Error ? err.message : String(err));
      }
    } finally {
      if (selectionGenRef.current === gen) {
        setLoadingHistory(false);
      }
    }
  }

  useEffect(() => {
    if (!activeId) {
      setItems([]);
      return;
    }
    void syncSession(activeId);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [activeId, client]);

  useEffect(() => {
    const unsubReconnect = client.onReconnect(() => {
      const sid = activeIdRef.current;
      if (sid) {
        void syncSession(sid);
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

  useEffect(() => {
    if (busy) {
      transcriptEndRef.current?.scrollIntoView({ behavior: "smooth" });
    }
  }, [items, busy]);

  async function commitRename() {
    const title = titleDraft.trim();
    setRenaming(false);
    if (!activeId || !title || title === activeSession?.title) return;
    try {
      await client.renameSession(activeId, title);
      await onSessionsChanged();
    } catch (err) {
      setErrorBanner(err instanceof Error ? err.message : String(err));
    }
  }

  function handleServerEvent(ev: ServerEvent) {
    // A turn outlives the view that started it: switching conversations keeps the
    // previous stream arriving on the same socket. Every turn-scoped event names its
    // session now, so anything that is not the current conversation is dropped here
    // instead of being rendered into the wrong transcript.
    const owner = (ev as { session_id?: string }).session_id;
    if (owner && owner !== activeIdRef.current) return;

    const curT = tRef.current;
    switch (ev.event) {
      case "session_renamed": {
        // Either the agent named the conversation from its first exchange, or another
        // surface renamed it. Refresh the sidebar so every view agrees.
        void onSessionsChanged();
        break;
      }
      case "turn_started": {
        const sid = (ev as { session_id: string }).session_id;
        if (sid !== activeIdRef.current) return;
        setBusy(true);
        setItems((prev) => {
          const last = prev[prev.length - 1];
          if (last?.kind === "assistant" && last.streaming) return prev;
          return [...prev, { id: uid(), kind: "assistant", text: "", streaming: true }];
        });
        break;
      }
      case "text_delta": {
        const delta = (ev as { text: string }).text;
        setItems((prev) => {
          const next = [...prev];
          const targetIdx = findLastIdx(
            next,
            (it) => it.kind === "assistant" && it.streaming === true,
          );
          if (targetIdx === -1) {
            next.push({ id: uid(), kind: "assistant", text: delta, streaming: true });
            return next;
          }
          const cur = next[targetIdx] as Extract<TranscriptItem, { kind: "assistant" }>;
          next[targetIdx] = { ...cur, text: cur.text + delta };
          return next;
        });
        break;
      }
      case "tool_started": {
        const { name, call_id, arguments: rawArgs } = ev as {
          name: string;
          call_id?: string;
          arguments?: string;
        };
        const argumentsRaw = rawArgs ?? "";
        const entry: ToolCallEntry = {
          id: uid(),
          callId: call_id,
          name,
          argumentsRaw,
          args: safeParseJsonObject(argumentsRaw),
          status: "running",
        };
        setItems((prev) => {
          const next = [...prev];
          const last = next[next.length - 1];
          if (last?.kind === "assistant" && last.streaming) {
            if (last.text.trim() === "") {
              next.pop();
            } else {
              next[next.length - 1] = { ...last, streaming: false };
            }
          }
          const newLast = next[next.length - 1];
          if (newLast?.kind === "tool_group") {
            next[next.length - 1] = {
              ...newLast,
              tools: [...newLast.tools, entry],
            };
          } else {
            next.push({ id: uid(), kind: "tool_group", tools: [entry] });
          }
          return next;
        });
        break;
      }
      case "tool_finished": {
        const { name, is_error, call_id, output } = ev as {
          name: string;
          is_error: boolean;
          call_id?: string;
          output?: string;
        };
        const unwrapped = unwrapToolOutput(output ?? "");
        setItems((prev) => {
          const next = [...prev];
          for (let i = next.length - 1; i >= 0; i--) {
            const item = next[i];
            if (item.kind !== "tool_group") continue;
            const tools = [...item.tools];
            const tIdx = findLastIdx(
              tools,
              (tc) =>
                (call_id && tc.callId === call_id) ||
                (!call_id && tc.name === name && tc.status === "running"),
            );
            const fallbackIdx =
              tIdx >= 0
                ? tIdx
                : findLastIdx(tools, (tc) => tc.name === name && tc.status === "running");
            if (fallbackIdx >= 0) {
              const execErr =
                name === "exec_command" &&
                (() => {
                  const p = parseExecOutput(unwrapped.body);
                  return p.exitCode !== null && p.exitCode !== 0;
                })();
              tools[fallbackIdx] = {
                ...tools[fallbackIdx],
                status: is_error || execErr ? "err" : "ok",
                output: unwrapped.body,
                notices: unwrapped.notices,
              };
              next[i] = { ...item, tools };
              return next;
            }
          }
          return prev;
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
        setItems((prev) => {
          let hadTextInTurn = false;
          const next = prev.flatMap((it) => {
            if (it.kind === "assistant" && it.streaming) {
              const resolvedText = it.text || c.text;
              if (!resolvedText.trim()) return [];
              hadTextInTurn = true;
              return [{ ...it, streaming: false, text: resolvedText }];
            }
            return [it];
          });
          if (!hadTextInTurn && c.text.trim() !== "") {
            const tail = next[next.length - 1];
            if (!(tail?.kind === "assistant" && tail.text === c.text)) {
              next.push({ id: uid(), kind: "assistant", text: c.text });
            }
          }
          return next;
        });
        if (c.input_tokens !== undefined && c.output_tokens !== undefined) {
          setTokenStats(
            curT.chat.usageStats(
              c.steps,
              c.tools_run,
              c.input_tokens,
              c.output_tokens,
              c.cache_read_tokens,
            ),
          );
        }
        void onSessionsChanged();
        break;
      }
      case "turn_failed": {
        const msg = (ev as { message: string }).message;
        setBusy(false);
        setItems((prev) => [
          ...prev.flatMap((it) => {
            if (it.kind === "assistant" && it.streaming) {
              return it.text.trim() ? [{ ...it, streaming: false }] : [];
            }
            return [it];
          }),
          { id: uid(), kind: "system", text: curT.chat.turnFailed(msg) },
        ]);
        break;
      }
      case "turn_cancelled": {
        setBusy(false);
        setItems((prev) => [
          ...prev.flatMap((it) => {
            if (it.kind === "assistant" && it.streaming) {
              return it.text.trim() ? [{ ...it, streaming: false }] : [];
            }
            return [it];
          }),
          { id: uid(), kind: "system", text: curT.chat.stoppedByUser },
        ]);
        break;
      }
      case "suspected_injection": {
        const { tool, patterns } = ev as { tool: string; patterns: number };
        setItems((prev) => [
          ...prev,
          { id: uid(), kind: "system", text: curT.chat.injectionWarning(tool, patterns) },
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
          {
            id: uid(),
            kind: "system",
            text: curT.chat.compactedNotice(before_messages, after_messages),
          },
        ]);
        break;
      }
      case "subagent_spawned": {
        const { agent_type, description } = ev as { agent_type: string; description: string };
        setItems((prev) => [
          ...prev,
          { id: uid(), kind: "system", text: curT.chat.subagentStarted(agent_type, description) },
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
            text: curT.chat.subagentFinished(agent_type ?? "", !is_error, summary.slice(0, 140)),
          },
        ]);
        break;
      }
      default:
        break;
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
        setItems((prev) => [
          ...prev,
          { id: uid(), kind: "system", text: t.chat.steeredNotice(trimmed) },
        ]);
      } else {
        setItems((prev) => [...prev, { id: uid(), kind: "user", text: trimmed }]);
        window.requestAnimationFrame(() => {
          transcriptEndRef.current?.scrollIntoView({ behavior: "smooth" });
        });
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

  const lastAssistantIdx = findLastIdx(
    items,
    (it) => it.kind === "tool_group" || it.kind === "assistant",
  );
  const isEmptyWelcome = items.length === 0 && !busy && !loadingHistory;
  const modeOptions = [
    { value: "auto", label: t.chat.modes.auto, description: t.chat.modeDescriptions.auto },
    { value: "default", label: t.chat.modes.default, description: t.chat.modeDescriptions.default },
    { value: "dont_ask", label: t.chat.modes.dont_ask, description: t.chat.modeDescriptions.dont_ask },
    { value: "bypass", label: t.chat.modes.bypass, description: t.chat.modeDescriptions.bypass },
  ];

  const composerEl = (
    <div className={`composer-shell ${isEmptyWelcome ? "composer-shell--centered" : ""}`}>
      <div className="composer-card">
        <textarea
          value={input}
          onChange={(e) => setInput(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing) {
              e.preventDefault();
              void handleSend();
            }
          }}
          placeholder={busy ? t.chat.steerPlaceholder : t.chat.inputPlaceholder}
          rows={isEmptyWelcome ? 2 : 1}
        />
        <div className="composer__bar">
          <div className="composer__left">
            <DropdownSelect
              value={mode}
              options={modeOptions}
              onChange={(next) => void handleModeChange(next)}
              ariaLabel={t.chat.modePrefix}
              prefix={`${t.chat.modePrefix} ·`}
              direction="up"
              variant="pill"
            />
          </div>
          <div className="composer__right">
            {busy && activeId && (
              <button
                type="button"
                className="btn btn--pill btn--danger"
                onClick={() => void client.interrupt(activeId)}
              >
                ⏹ {t.chat.stop}
              </button>
            )}
            <button
              type="button"
              className="btn btn--primary btn--pill composer-send"
              disabled={!input.trim() || !activeId}
              onClick={() => void handleSend()}
            >
              <IconSend size={15} />
              <span>{busy ? t.chat.steer : t.chat.send}</span>
            </button>
          </div>
        </div>
      </div>
    </div>
  );

  return (
    <div className="chat-pane">
      <div className="stage-bar">
        <div className="stage-bar__left">
          <button
            type="button"
            className="icon-btn mobile-only-btn"
            aria-label={t.sidebar.expand}
            onClick={onOpenMobileSidebar}
          >
            <IconSidebar size={16} />
          </button>
          {sidebarCollapsed && (
            <button
              type="button"
              className="icon-btn desktop-only-btn"
              aria-label={t.sidebar.expand}
              title={t.sidebar.expand}
              onClick={onExpandSidebar}
            >
              <IconSidebar size={16} />
            </button>
          )}
          <div className="stage-bar__title-wrap">
            {renaming && activeId ? (
              <input
                className="stage-bar__title-input"
                value={titleDraft}
                autoFocus
                onChange={(e) => setTitleDraft(e.target.value)}
                onBlur={() => void commitRename()}
                onKeyDown={(e) => {
                  if (e.key === "Enter") void commitRename();
                  if (e.key === "Escape") setRenaming(false);
                }}
                maxLength={80}
              />
            ) : (
              <button
                type="button"
                className="stage-bar__title"
                title={t.chat.rename}
                onDoubleClick={() => {
                  setTitleDraft(activeSession?.title ?? "");
                  setRenaming(true);
                }}
              >
                {activeSession?.title || t.chat.activeSession}
              </button>
            )}
            {activeSession && (
              <span className="stage-bar__meta mono">
                {activeSession.id.slice(0, 8)} ·{" "}
                <span title={activeSession.cwd}>{shortenPath(activeSession.cwd)}</span>
              </span>
            )}
          </div>
        </div>
        <div className="stage-bar__right">
          {tokenStats && <span className="role-badge">{tokenStats}</span>}
        </div>
      </div>

      {isEmptyWelcome ? (
        <div className="chat-welcome">
          {errorBanner && (
            <div className="banner banner--err" style={{ width: "min(820px, 100%)" }}>
              {errorBanner}
            </div>
          )}
          <h1 className="chat-welcome__title">{t.chat.emptyGreeting}</h1>
          <p className="chat-welcome__sub">{t.chat.emptyHint}</p>
          {composerEl}
        </div>
      ) : (
        <>
          <div className="chat-transcript" ref={transcriptBoxRef}>
            <div className="chat-thread">
              {errorBanner && <div className="banner banner--err">{errorBanner}</div>}

              {items.map((item, idx) => {
                if (item.kind === "user") {
                  return (
                    <div key={item.id} className="msg-row msg-row--user">
                      <div className="msg-user">{item.text}</div>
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
                          {t.chat.approvalTitle} · {item.tool}
                        </p>
                        <pre
                          className="mono"
                          style={{ margin: 0, fontSize: 12.5, whiteSpace: "pre-wrap" }}
                        >
                          {item.preview}
                        </pre>
                      </div>
                      {item.resolved ? (
                        <span className="role-badge">
                          {t.chat.decisionPrefix}:{" "}
                          {item.resolved === "approved" ? t.chat.approved : t.chat.denied}
                        </span>
                      ) : (
                        <div className="approval-card__actions">
                          <button
                            type="button"
                            className="btn btn--primary"
                            onClick={() => void handleApproval(item.id, item.approvalId, true)}
                          >
                            ✓ {t.chat.allow}
                          </button>
                          <button
                            type="button"
                            className="btn btn--danger"
                            onClick={() => void handleApproval(item.id, item.approvalId, false)}
                          >
                            ✕ {t.chat.deny}
                          </button>
                        </div>
                      )}
                    </div>
                  );
                }
                if (item.kind === "tool_group") {
                  return (
                    <div key={item.id} className="msg-assistant">
                      <ToolTraceGroup
                        tools={item.tools}
                        isLastAssistant={idx >= lastAssistantIdx - 1}
                        t={t}
                      />
                    </div>
                  );
                }
                return (
                  <div key={item.id} className="msg-assistant">
                    {item.text ? (
                      <Markdown text={item.text} />
                    ) : (
                      item.streaming && (
                        <span className="thinking-line">{t.chat.thinking}</span>
                      )
                    )}
                  </div>
                );
              })}
              <div ref={transcriptEndRef} />
            </div>
          </div>

          <div className="composer-dock">{composerEl}</div>
        </>
      )}
    </div>
  );
}
