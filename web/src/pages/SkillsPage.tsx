import { useEffect, useState } from "react";
import { Markdown } from "../components/Markdown";
import type { SkillDetail, SkillSummary } from "../types";
import type { FeilianWsClient } from "../wsClient";

interface SkillsPageProps {
  client: FeilianWsClient;
}

export function SkillsPage({ client }: SkillsPageProps) {
  const [skills, setSkills] = useState<SkillSummary[]>([]);
  const [filter, setFilter] = useState("");
  const [selected, setSelected] = useState<SkillDetail | null>(null);
  const [error, setError] = useState<string | null>(null);

  async function loadList() {
    setError(null);
    try {
      const list = await client.listSkills();
      setSkills(list);
      if (list.length > 0 && !selected) {
        const detail = await client.getSkill(list[0].name);
        setSelected(detail);
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  }

  useEffect(() => {
    void loadList();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [client]);

  async function handleSelect(name: string) {
    setError(null);
    try {
      const detail = await client.getSkill(name);
      setSelected(detail);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  }

  async function handleToggle(name: string, currentEnabled: boolean) {
    setError(null);
    try {
      const next = await client.setSkillEnabled(name, !currentEnabled);
      setSkills((prev) => prev.map((s) => (s.name === name ? { ...s, enabled: next } : s)));
      if (selected?.name === name) {
        setSelected({ ...selected, enabled: next });
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  }

  const visible = skills.filter(
    (s) =>
      filter.trim() === "" ||
      s.name.toLowerCase().includes(filter.toLowerCase()) ||
      s.description.toLowerCase().includes(filter.toLowerCase()),
  );

  return (
    <div>
      <section className="app-hero">
        <div>
          <p className="eyebrow">Capabilities</p>
          <h1>Skills.</h1>
          <p className="app-hero__lede">
            Inspect installed <code>SKILL.md</code> bundles and control which skills enter future
            session prompts.
          </p>
        </div>
        <button type="button" className="btn" onClick={() => void loadList()}>
          ↻ Rescan skills
        </button>
      </section>

      {error && <div className="banner banner--err">{error}</div>}

      <div className="chat-layout">
        <aside className="sidebar">
          <div className="field">
            <input
              type="search"
              value={filter}
              onChange={(e) => setFilter(e.target.value)}
              placeholder="Search skills..."
              aria-label="Search skills"
            />
          </div>
          <div className="session-list">
            {visible.length === 0 && (
              <p style={{ color: "var(--text-tertiary)", fontSize: "0.875rem", padding: 8 }}>
                No skills indexed under <code>skills/</code>.
              </p>
            )}
            {visible.map((s) => (
              <div
                key={s.name}
                className={`session-item ${selected?.name === s.name ? "is-active" : ""}`}
                style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8 }}
              >
                <button
                  type="button"
                  onClick={() => void handleSelect(s.name)}
                  style={{
                    flex: 1,
                    textAlign: "left",
                    background: "none",
                    border: 0,
                    padding: 0,
                    cursor: "pointer",
                    minWidth: 0,
                  }}
                >
                  <span className="session-item__title">{s.name}</span>
                  <span className="session-item__meta">{s.description || "No description"}</span>
                </button>
                <button
                  type="button"
                  className={`btn btn--pill ${s.enabled ? "btn--primary" : ""}`}
                  onClick={() => void handleToggle(s.name, s.enabled)}
                >
                  {s.enabled ? "On" : "Off"}
                </button>
              </div>
            ))}
          </div>
        </aside>

        <section className="panel">
          {selected ? (
            <div>
              <div className="panel__head">
                <div>
                  <p className="eyebrow">SKILL.md</p>
                  <h2>{selected.name}</h2>
                  <p style={{ margin: "4px 0 0", color: "var(--text-secondary)" }}>
                    {selected.description}
                  </p>
                </div>
                <button
                  type="button"
                  className={`btn ${selected.enabled ? "btn--primary" : ""}`}
                  onClick={() => void handleToggle(selected.name, selected.enabled)}
                >
                  {selected.enabled ? "Enabled ✓" : "Disabled — Enable"}
                </button>
              </div>

              {selected.supporting_files.length > 0 && (
                <div style={{ display: "flex", flexWrap: "wrap", gap: 6, marginBottom: 14 }}>
                  {selected.supporting_files.map((f) => (
                    <span key={f} className="tool-chip">
                      {f}
                    </span>
                  ))}
                </div>
              )}

              <Markdown text={selected.body} />
            </div>
          ) : (
            <p style={{ color: "var(--text-secondary)" }}>Select a skill to read its instructions.</p>
          )}
        </section>
      </div>
    </div>
  );
}
