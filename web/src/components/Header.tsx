import type { BootstrapInfo, RouteTab, ThemeMode } from "../types";
import type { WsStatus } from "../wsClient";

interface HeaderProps {
  activeTab: RouteTab;
  onNavigate: (tab: RouteTab) => void;
  wsStatus: WsStatus;
  bootstrap: BootstrapInfo | null;
  theme: ThemeMode;
  onCycleTheme: () => void;
}

const TABS: Array<{ id: RouteTab; label: string }> = [
  { id: "chat", label: "Chat" },
  { id: "settings", label: "Settings" },
  { id: "skills", label: "Skills" },
  { id: "memory", label: "Memory" },
  { id: "tasks", label: "Tasks" },
];

export function Header({
  activeTab,
  onNavigate,
  wsStatus,
  bootstrap,
  theme,
  onCycleTheme,
}: HeaderProps) {
  const dotClass =
    wsStatus === "connected"
      ? "status-dot status-dot--ok"
      : wsStatus === "error"
        ? "status-dot status-dot--err"
        : "status-dot status-dot--warn";

  return (
    <header className="site-header">
      <div className="shell site-header__inner">
        <button
          type="button"
          className="brand"
          onClick={() => onNavigate("chat")}
          aria-label="Feilian home"
        >
          <span className="brand__mark" aria-hidden="true">
            飞
          </span>
          <span className="brand__wordmark">Feilian</span>
        </button>

        <nav className="auth-nav" aria-label="Primary">
          {TABS.map((t) => (
            <button
              key={t.id}
              type="button"
              className="nav-pill"
              aria-current={activeTab === t.id ? "page" : undefined}
              onClick={() => onNavigate(t.id)}
            >
              {t.label}
            </button>
          ))}
        </nav>

        <div className="header-actions">
          <span className="status-pill" title="Daemon WebSocket link">
            <span className={dotClass} aria-hidden="true" />
            <span>{wsStatus}</span>
          </span>

          {bootstrap && (
            <span
              className="role-badge"
              title={bootstrap.insecure ? "Loopback dev bypass active" : "Verified Cloudflare Access"}
            >
              {bootstrap.insecure ? "DEV · " : ""}
              {bootstrap.email}
            </span>
          )}

          <button
            type="button"
            className="btn btn--pill"
            onClick={onCycleTheme}
            title="Switch System / Light / Dark theme"
          >
            <svg width="14" height="14" viewBox="0 0 16 16" aria-hidden="true">
              <circle cx="8" cy="8" r="6.25" fill="none" stroke="currentColor" strokeWidth="1.2" />
              <path d="M8 1.75a6.25 6.25 0 0 0 0 12.5Z" fill="currentColor" />
            </svg>
            <span style={{ textTransform: "capitalize" }}>{theme}</span>
          </button>
        </div>
      </div>
    </header>
  );
}
