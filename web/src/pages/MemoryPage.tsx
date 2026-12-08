import { useEffect, useState } from "react";
import { DropdownSelect } from "../components/DropdownSelect";
import type { Messages } from "../i18n";
import type { MemorySnapshot } from "../types";
import type { FeilianWsClient } from "../wsClient";

interface MemoryPageProps {
  client: FeilianWsClient;
  t: Messages;
}

export function MemoryPage({ client, t }: MemoryPageProps) {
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
      setNotice(t.memory.savedNotice);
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
    <div className="stage-scroll">
      <div className="stage-scroll__inner">
        <section className="app-hero">
          <div>
            <p className="eyebrow">{t.memory.eyebrow}</p>
            <h1>{t.memory.title}</h1>
            <p className="app-hero__lede">{t.memory.lede}</p>
          </div>
          <button type="button" className="btn" onClick={() => void refresh()}>
            ↻ {t.memory.refresh}
          </button>
        </section>

        {notice && <div className="banner banner--ok">{notice}</div>}
        {error && <div className="banner banner--err">{error}</div>}

        <div className="grid-2" style={{ marginBottom: 18 }}>
          <article className="panel">
            <div className="panel__head">
              <p className="eyebrow" style={{ margin: 0 }}>
                {t.memory.userScope}
              </p>
              <span className="mono" style={{ fontSize: 12, color: "var(--text-tertiary)" }}>
                {snap?.user_used_chars ?? 0} / {snap?.user_limit_chars ?? 1375} {t.memory.charsUnit}
              </span>
            </div>
            <div className="budget-track">
              <div className="budget-fill" style={{ width: `${userPct}%` }} />
            </div>
          </article>

          <article className="panel">
            <div className="panel__head">
              <p className="eyebrow" style={{ margin: 0 }}>
                {t.memory.memoryScope}
              </p>
              <span className="mono" style={{ fontSize: 12, color: "var(--text-tertiary)" }}>
                {snap?.memory_used_chars ?? 0} / {snap?.memory_limit_chars ?? 2200} {t.memory.charsUnit}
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
              <p className="eyebrow">{t.memory.writeEyebrow}</p>
              <h2>{t.memory.writeTitle}</h2>
            </div>

            <form onSubmit={(e) => void handleSave(e)} className="form-stack">
              <div className="field">
                <span>{t.memory.scope}</span>
                <DropdownSelect
                  value={scope}
                  onChange={(next) => setScope(next as "user" | "memory")}
                  ariaLabel={t.memory.scope}
                  options={[
                    { value: "memory", label: t.memory.scopeMemoryOption },
                    { value: "user", label: t.memory.scopeUserOption },
                  ]}
                />
              </div>
              <label className="field">
                <span>{t.memory.key}</span>
                <input
                  type="text"
                  value={keyInput}
                  onChange={(e) => setKeyInput(e.target.value)}
                  placeholder={t.memory.keyPlaceholder}
                  required
                />
              </label>
              <label className="field">
                <span>{t.memory.content}</span>
                <textarea
                  rows={4}
                  value={contentInput}
                  onChange={(e) => setContentInput(e.target.value)}
                  placeholder={t.memory.contentPlaceholder}
                  required
                />
              </label>
              <button type="submit" className="btn btn--primary">
                {t.memory.saveBtn} →
              </button>
            </form>

            {snap && !snap.curation_supported && (
              <div className="msg-system" style={{ marginTop: 6 }}>
                {t.memory.curationFallbackNote}
              </div>
            )}
          </section>

          <section className="panel form-stack">
            <div>
              <p className="eyebrow">{t.memory.entriesEyebrow(snap?.entries.length ?? 0)}</p>
              <h2>{t.memory.activeNotes}</h2>
            </div>

            {snap && snap.entries.length === 0 && (
              <p style={{ color: "var(--text-secondary)" }}>{t.memory.emptyEntries}</p>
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
                    {t.memory.remove}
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
    </div>
  );
}
