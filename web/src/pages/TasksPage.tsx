export function TasksPage() {
  return (
    <div>
      <section className="app-hero">
        <div>
          <p className="eyebrow">Automation</p>
          <h1>Scheduled Tasks.</h1>
          <p className="app-hero__lede">
            Unattended cron schedules with IM and local delivery channels.
          </p>
        </div>
        <span className="role-badge">Planned · M7</span>
      </section>

      <div className="grid-2">
        <section className="panel">
          <p className="eyebrow">Roadmap</p>
          <h2>M7 Scheduler & Delivery</h2>
          <p style={{ color: "var(--text-secondary)" }}>
            Per <code>docs/architecture.md §17</code>, the cron scheduler, <code>cronjob</code>{" "}
            tool, unattended <code>DontAsk</code> execution, and delivery target picker (Feishu,
            Telegram, or local session) arrive in milestone <strong>M7</strong> cleanly on top of
            this daemon RPC layer.
          </p>
        </section>

        <section className="panel">
          <p className="eyebrow">Security rule</p>
          <h2>Unattended safety invariant</h2>
          <p style={{ color: "var(--text-secondary)" }}>
            Scheduled jobs never block on interactive approval prompts — commands requiring human
            confirmation fail closed and are recorded to <code>daemon.log</code>.
          </p>
        </section>
      </div>
    </div>
  );
}
