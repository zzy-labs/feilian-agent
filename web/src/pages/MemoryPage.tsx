import { useEffect, useState } from "react";
import type { MemorySnapshot } from "../types";
import type { FeilianWsClient } from "../wsClient";

interface MemoryPageProps {
  client: FeilianWsClient;
}

export function MemoryPage({ client }: MemoryPageProps) {
  const [snap, setSnap] = useState<MemorySnapshot | null>(null);
  const [scope, setScope] = useState<"user" | "memory">("memory");
  const [keyInput, setKeyInput] = useState("");
  const [contentInput, setContentInput] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);

  async function refresh() {
    setError(null);
    try {
      setSnap(await client.listMemory());
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  }

  useEffect(() => {
    void refresh();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [client]);

  async function handleSave(e: React.FormEvent) {
    e.preventDefault();
    setError(null);
    setNotice(null);
    try {
      const next = await client.setMemory(scope, keyInput.trim(), contentInput.trim());
      setSnap(next);
      setKeyInput("");
      setContentInput("");
      setNotice("Saved to SQLite and synced MEMORY.md / USER.md mirrors.");
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  }

  async function handleRemove(entryScope: string, entryKey: string) {
    setError(null);
    setNotice(null);
    try {
      const next = await client.removeMemory(entryScope, entryKey);
      setSnap(next);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  }

  const userPct = snap ? Math.min(100, Math.round((snap.user_used_chars / Math.max(1, snap.user_limit_chars)) * 100)) : 0;
  const memPct = snap ? Math.min(100, Math.round((snap.memory_used_chars / Math.max(1, snap.memory_limit_chars)) * 100)) : 0;

  return (
    <div>
      <section className="app-hero">
        <div>
          <p className="eyebrow">Cross-session knowledge</p>
          <h1>Memory.</h1>
          <p className="app-hero__lede">
            Bounded persistent notes checked by the threat scanner and mirrored to{" "}
            <code>MEMORY.md</code> and <code>USER.md</code>.
          </p>
        </div>
        <button type="button" className="btn" onClick={() => void refresh()}>
          ↻ Refresh
        </button>
      </section>

      {notice && <div className="banner banner--ok">{notice}</div>}
      {error && <div className="banner banner--err">{error}</div>}

      <div className="grid-2" style={{ marginBottom: 18 }}>
        <article className="panel">
          <div className="panel__head">
            <p className="eyebrow" style={{ margin: 0 }}>
              user scope · USER.md
            </p>
            <span className="mono" style={{ fontSize: 12, color: "var(--text-tertiary)" }}>
              {snap?.user_used_chars ?? 0} / {snap?.user_limit_chars ?? 1375} chars
            </span>
          </div>
          <div className="budget-track">
            <div className="budget-fill" style={{ width: `${userPct}%` }} />
          </div>
        </article>

        <article className="panel">
          <div className="panel__head">
            <p className="eyebrow" style={{ margin: 0 }}>
              memory scope · MEMORY.md
            </p>
            <span className="mono" style={{ fontSize: 12, color: "var(--text-tertiary)" }}>
              {snap?.memory_used_chars ?? 0} / {snap?.memory_limit_chars ?? 2200} chars
            </span>
          </div>
          <div className="budget-track">
            <div className="budget-fill" style={{ width: `${memPct}%` }} />
          </div>
        </article>
      </div>

      <div className="grid-2">
        <section className="panel form-stack">
          <div>
            <p className="eyebrow">Write entry</p>
            <h2>Add or update note</h2>
          </div>

          <form onSubmit={(e) => void handleSave(e)} className="form-stack">
            <label className="field">
              <span>Scope</span>
              <select value={scope} onChange={(e) => setScope(e.target.value as "user" | "memory")}>
                <option value="memory">memory (project/work knowledge)</option>
                <option value="user">user (user preferences & facts)</option>
              </select>
            </label>
            <label className="field">
              <span>Key</span>
              <input
                type="text"
                value={keyInput}
                onChange={(e) => setKeyInput(e.target.value)}
                placeholder="e.g. deployment-target"
                required
              />
            </label>
            <label className="field">
              <span>Content</span>
              <textarea
                rows={4}
                value={contentInput}
                onChange={(e) => setContentInput(e.target.value)}
                placeholder="Concise fact to remember across sessions..."
                required
              />
            </label>
            <button type="submit" className="btn btn--primary">
              Save memory →
            </button>
          </form>

          {snap && !snap.curation_supported && (
            <div className="msg-system" style={{ marginTop: 6 }}>
              {snap.curation_note}
            </div>
          )}
        </section>

        <section className="panel form-stack">
          <div>
            <p className="eyebrow">Stored entries ({snap?.entries.length ?? 0})</p>
            <h2>Active notes</h2>
          </div>

          {snap && snap.entries.length === 0 && (
            <p style={{ color: "var(--text-secondary)" }}>No saved memory entries yet.</p>
          )}

          {snap?.entries.map((entry) => (
            <div
              key={`${entry.scope}:${entry.key}`}
              style={{
                padding: 14,
                border: "1px solid var(--line)",
                borderRadius: "var(--radius-sm)",
                background: "var(--surface-soft)",
                display: "grid",
                gap: 8,
              }}
            >
              <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 8 }}>
                <span className="role-badge">
                  {entry.scope} / {entry.key}
                </span>
                <button
                  type="button"
                  className="btn btn--pill btn--danger"
                  onClick={() => void handleRemove(entry.scope, entry.key)}
                >
                  Delete
                </button>
              </div>
              <p style={{ margin: 0, whiteSpace: "pre-wrap", fontSize: "0.92rem" }}>
                {entry.content}
              </p>
            </div>
          ))}
        </section>
      </div>
    </div>
  );
}
