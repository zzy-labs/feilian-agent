import type { Messages } from "../i18n";

interface TasksPageProps {
  t: Messages;
}

export function TasksPage({ t }: TasksPageProps) {
  return (
    <div className="stage-scroll">
      <div className="stage-scroll__inner">
        <section className="app-hero">
          <div>
            <p className="eyebrow">{t.tasks.eyebrow}</p>
            <h1>{t.tasks.title}</h1>
            <p className="app-hero__lede">{t.tasks.lede}</p>
          </div>
          <span className="role-badge">{t.tasks.plannedBadge}</span>
        </section>

        <div className="grid-2">
          <section className="panel">
            <p className="eyebrow">{t.tasks.roadmapEyebrow}</p>
            <h2>{t.tasks.roadmapTitle}</h2>
            <p style={{ color: "var(--text-secondary)" }}>{t.tasks.roadmapBody}</p>
          </section>

          <section className="panel">
            <p className="eyebrow">{t.tasks.securityEyebrow}</p>
            <h2>{t.tasks.securityTitle}</h2>
            <p style={{ color: "var(--text-secondary)" }}>{t.tasks.securityBody}</p>
          </section>
        </div>
      </div>
    </div>
  );
}
