import { useEffect, useState } from "react";
import { Markdown } from "../components/Markdown";
import type { Messages } from "../i18n";
import type { SkillDetail, SkillSummary } from "../types";
import type { FeilianWsClient } from "../wsClient";

interface SkillsPageProps {
  client: FeilianWsClient;
  t: Messages;
}

export function SkillsPage({ client, t }: SkillsPageProps) {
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
    <div className="stage-scroll">
      <div className="stage-scroll__inner">
        <section className="app-hero">
          <div>
            <p className="eyebrow">{t.skills.eyebrow}</p>
            <h1>{t.skills.title}</h1>
            <p className="app-hero__lede">{t.skills.lede}</p>
          </div>
          <button type="button" className="btn" onClick={() => void loadList()}>
            ↻ {t.skills.rescan}
          </button>
        </section>

        {error && <div className="banner banner--err">{error}</div>}

        <div className="split-pane">
          <aside className="panel split-pane__list">
            <div className="field" style={{ marginBottom: 10 }}>
              <input
                type="search"
                value={filter}
                onChange={(e) => setFilter(e.target.value)}
                placeholder={t.skills.searchPlaceholder}
                aria-label={t.skills.searchPlaceholder}
              />
            </div>
            <div className="session-list">
              {visible.length === 0 && (
                <p style={{ color: "var(--text-tertiary)", fontSize: "0.875rem", padding: 8 }}>
                  {t.skills.emptyList}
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
                    <span className="session-item__meta">
                      {s.description || t.skills.noDescription}
                    </span>
                  </button>
                  <button
                    type="button"
                    className={`btn btn--pill ${s.enabled ? "btn--primary" : ""}`}
                    onClick={() => void handleToggle(s.name, s.enabled)}
                  >
                    {s.enabled ? t.skills.on : t.skills.off}
                  </button>
                </div>
              ))}
            </div>
          </aside>

          <section className="panel split-pane__detail">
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
                    {selected.enabled ? t.skills.enabledAction : t.skills.disabledAction}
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
              <p style={{ color: "var(--text-secondary)" }}>{t.skills.selectHint}</p>
            )}
          </section>
        </div>
      </div>
    </div>
  );
}
