import { useEffect, useRef, useState } from "react";
import { formatRelativeAge, type Messages } from "../i18n";
import type { BootstrapInfo, LangMode, RouteTab, SessionInfo, ThemeMode } from "../types";
import type { WsStatus } from "../wsClient";
import {
  IconMemory,
  IconNewChat,
  IconSearch,
  IconSettings,
  IconSidebar,
  IconSkills,
  IconTasks,
  IconTrash,
  IconWand,
} from "./Icons";

interface SidebarProps {
  activeTab: RouteTab;
  sessions: SessionInfo[];
  activeSessionId: string | null;
  collapsed: boolean;
  mobileOpen: boolean;
  bootstrap: BootstrapInfo | null;
  wsStatus: WsStatus;
  theme: ThemeMode;
  lang: LangMode;
  t: Messages;
  onToggleCollapse: () => void;
  onCloseMobile: () => void;
  onNavigate: (tab: RouteTab) => void;
  onOpenWizard: () => void;
  onNewChat: () => void;
  onSelectSession: (id: string) => void;
  onDeleteSession: (id: string) => Promise<void>;
  onPinSession: (id: string, pinned: boolean) => Promise<void>;
  onArchiveSession: (id: string, archived: boolean) => Promise<void>;
  /** Whether the archive view is showing; drives the toggle's label. */
  showArchived: boolean;
  onToggleArchived: () => void;
  onSetTheme: (mode: ThemeMode) => void;
  onSetLang: (lang: LangMode) => void;
}

function statusDotClass(status: WsStatus): string {
  if (status === "connected") return "status-dot status-dot--ok";
  if (status === "connecting" || status === "reconnecting") return "status-dot status-dot--warn";
  return "status-dot status-dot--err";
}

function statusText(status: WsStatus, t: Messages): string {
  switch (status) {
    case "connected":
      return t.status.connected;
    case "connecting":
      return t.status.connecting;
    case "reconnecting":
      return t.status.reconnecting;
    default:
      return t.status.error;
  }
}

export function Sidebar({
  activeTab,
  sessions,
  activeSessionId,
  collapsed,
  mobileOpen,
  bootstrap,
  wsStatus,
  theme,
  lang,
  t,
  onToggleCollapse,
  onCloseMobile,
  onNavigate,
  onOpenWizard,
  onNewChat,
  onSelectSession,
  onDeleteSession,
  onPinSession,
  onArchiveSession,
  showArchived,
  onToggleArchived,
  onSetTheme,
  onSetLang,
}: SidebarProps) {
  const [searchOpen, setSearchOpen] = useState(false);
  const [filter, setFilter] = useState("");
  const [menuOpen, setMenuOpen] = useState(false);
  const [confirmDeleteId, setConfirmDeleteId] = useState<string | null>(null);
  const [deletingId, setDeletingId] = useState<string | null>(null);
  const menuWrapRef = useRef<HTMLDivElement | null>(null);
  const searchInputRef = useRef<HTMLInputElement | null>(null);

  useEffect(() => {
    if (searchOpen) {
      searchInputRef.current?.focus();
    }
  }, [searchOpen]);

  useEffect(() => {
    if (!menuOpen) return;
    function onDocClick(ev: MouseEvent) {
      if (menuWrapRef.current && !menuWrapRef.current.contains(ev.target as Node)) {
        setMenuOpen(false);
      }
    }
    function onKeyDown(ev: KeyboardEvent) {
      if (ev.key === "Escape") setMenuOpen(false);
    }
    document.addEventListener("mousedown", onDocClick);
    window.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("mousedown", onDocClick);
      window.removeEventListener("keydown", onKeyDown);
    };
  }, [menuOpen]);

  const filteredSessions = sessions.filter(
    (s) =>
      filter.trim() === "" ||
      s.title.toLowerCase().includes(filter.toLowerCase()) ||
      s.id.toLowerCase().includes(filter.toLowerCase()),
  );

  const userEmail = bootstrap?.email || "feilian";
  const initial = userEmail.trim().charAt(0).toUpperCase() || "F";

  async function handleConfirmDelete(id: string) {
    setDeletingId(id);
    try {
      await onDeleteSession(id);
      setConfirmDeleteId(null);
    } finally {
      setDeletingId(null);
    }
  }

  return (
    <aside
      className={`sidebar-island ${collapsed ? "is-collapsed" : ""} ${
        mobileOpen ? "is-mobile-open" : ""
      }`}
      aria-label={t.sidebar.navSection}
    >
      <div className="sidebar-top">
        <button
          type="button"
          className="brand"
          onClick={() => {
            onNavigate("chat");
            onCloseMobile();
          }}
        >
          <span className="brand__mark" aria-hidden="true">
            飞
          </span>
          <span className="brand__name">{t.brandName}</span>
          <span className="brand__sub">{t.brandTag}</span>
        </button>

        <div className="sidebar-top__actions">
          <button
            type="button"
            className={`icon-btn ${searchOpen ? "is-active" : ""}`}
            aria-label={t.sidebar.searchSessions}
            title={t.sidebar.searchSessions}
            onClick={() => {
              setSearchOpen((prev) => {
                if (prev) setFilter("");
                return !prev;
              });
            }}
          >
            <IconSearch size={16} />
          </button>
          <button
            type="button"
            className="icon-btn"
            aria-label={t.sidebar.collapse}
            title={t.sidebar.collapse}
            onClick={() => {
              if (mobileOpen) {
                onCloseMobile();
              } else {
                onToggleCollapse();
              }
            }}
          >
            <IconSidebar size={16} />
          </button>
        </div>
      </div>

      <div className="sidebar-actions">
        <button
          type="button"
          className="btn btn--full sidebar-new-btn"
          onClick={() => {
            onNewChat();
            onCloseMobile();
          }}
        >
          <IconNewChat size={15} />
          <span>{t.sidebar.newChat}</span>
        </button>

        {searchOpen && (
          <div className="sidebar-search">
            <input
              ref={searchInputRef}
              type="search"
              value={filter}
              onChange={(e) => setFilter(e.target.value)}
              placeholder={t.sidebar.filterPlaceholder}
              aria-label={t.sidebar.searchSessions}
            />
          </div>
        )}

        <nav className="sidebar-nav" aria-label={t.sidebar.navSection}>
          <button
            type="button"
            className={`sidebar-link ${activeTab === "skills" ? "is-active" : ""}`}
            onClick={() => {
              onNavigate("skills");
              onCloseMobile();
            }}
          >
            <IconSkills size={15} />
            <span>{t.sidebar.nav.skills}</span>
          </button>
          <button
            type="button"
            className={`sidebar-link ${activeTab === "memory" ? "is-active" : ""}`}
            onClick={() => {
              onNavigate("memory");
              onCloseMobile();
            }}
          >
            <IconMemory size={15} />
            <span>{t.sidebar.nav.memory}</span>
          </button>
          <button
            type="button"
            className={`sidebar-link ${activeTab === "tasks" ? "is-active" : ""}`}
            onClick={() => {
              onNavigate("tasks");
              onCloseMobile();
            }}
          >
            <IconTasks size={15} />
            <span>{t.sidebar.nav.tasks}</span>
          </button>
        </nav>
      </div>

      <div className="sidebar-section-label sidebar-section-label--with-action">
        <span>{showArchived ? t.sidebar.archivedSessions : t.sidebar.recentSessions}</span>
        <button
          type="button"
          className="sidebar-section-label__action"
          onClick={onToggleArchived}
          title={showArchived ? t.sidebar.showActive : t.sidebar.showArchived}
        >
          {showArchived ? t.sidebar.showActive : t.sidebar.showArchived}
        </button>
      </div>
      <div className="session-list">
        {filteredSessions.length === 0 && (
          <div className="session-empty">{t.sidebar.noSessions}</div>
        )}
        {filteredSessions.map((s) => {
          const selected = activeTab === "chat" && s.id === activeSessionId;
          const confirming = confirmDeleteId === s.id;
          const isDeleting = deletingId === s.id;
          return (
            <div
              key={s.id}
              className={`session-row ${selected ? "is-active" : ""}`}
            >
              {confirming ? (
                <div className="session-row__confirm">
                  <span className="session-item__title" style={{ flex: 1 }}>
                    {s.title || t.sidebar.untitledSession}
                  </span>
                  <button
                    type="button"
                    className="btn btn--pill btn--danger session-mini-btn"
                    disabled={isDeleting}
                    onClick={() => void handleConfirmDelete(s.id)}
                  >
                    {t.sidebar.confirmDelete}
                  </button>
                  <button
                    type="button"
                    className="btn btn--pill session-mini-btn"
                    disabled={isDeleting}
                    onClick={() => setConfirmDeleteId(null)}
                  >
                    {t.sidebar.cancelDelete}
                  </button>
                </div>
              ) : (
                <>
                  <button
                    type="button"
                    className="session-row__main"
                    onClick={() => {
                      setConfirmDeleteId(null);
                      onSelectSession(s.id);
                      onCloseMobile();
                    }}
                  >
                    <span className="session-item__title">
                      {s.pinned && (
                        <span className="session-row__pin" aria-hidden="true">
                          📌
                        </span>
                      )}
                      {s.title || t.sidebar.untitledSession}
                    </span>
                    <span className="session-item__meta">
                      {formatRelativeAge(s.updated_at, t)}
                    </span>
                  </button>
                  <span className="session-row__actions">
                    <button
                      type="button"
                      className="session-row__action"
                      aria-label={s.pinned ? t.sidebar.unpin : t.sidebar.pin}
                      title={s.pinned ? t.sidebar.unpin : t.sidebar.pin}
                      onClick={(e) => {
                        e.stopPropagation();
                        void onPinSession(s.id, !s.pinned);
                      }}
                    >
                      {s.pinned ? "📌" : "📍"}
                    </button>
                    <button
                      type="button"
                      className="session-row__action"
                      aria-label={s.archived ? t.sidebar.unarchive : t.sidebar.archive}
                      title={s.archived ? t.sidebar.unarchive : t.sidebar.archive}
                      onClick={(e) => {
                        e.stopPropagation();
                        void onArchiveSession(s.id, !s.archived);
                      }}
                    >
                      {s.archived ? "↩" : "🗄"}
                    </button>
                    <button
                      type="button"
                      className="session-row__delete"
                      aria-label={t.sidebar.deleteChat}
                      title={t.sidebar.deleteChat}
                      onClick={(e) => {
                        e.stopPropagation();
                        setConfirmDeleteId(s.id);
                      }}
                    >
                      <IconTrash size={14} />
                    </button>
                  </span>
                </>
              )}
            </div>
          );
        })}
      </div>

      <div className="sidebar-user-wrap" ref={menuWrapRef}>
        {menuOpen && (
          <div className="user-popover" role="dialog" aria-label={t.sidebar.userMenu}>
            <div className="user-popover__head">
              <div className="user-popover__identity">
                <span className="user-avatar user-avatar--sm">{initial}</span>
                <div style={{ minWidth: 0 }}>
                  <div className="user-trigger__name">{userEmail}</div>
                  <div className="user-popover__conn">
                    <span className={statusDotClass(wsStatus)} />
                    <span>{statusText(wsStatus, t)}</span>
                    {bootstrap && <span className="mono">· v{bootstrap.protocol_version}</span>}
                  </div>
                </div>
              </div>
            </div>

            <button
              type="button"
              className={`user-popover__item ${activeTab === "settings" ? "is-active" : ""}`}
              onClick={() => {
                setMenuOpen(false);
                onNavigate("settings");
                onCloseMobile();
              }}
            >
              <IconSettings size={15} />
              <span>{t.sidebar.settingsItem}</span>
            </button>

            <button
              type="button"
              className="user-popover__item"
              onClick={() => {
                setMenuOpen(false);
                onOpenWizard();
                onCloseMobile();
              }}
            >
              <IconWand size={15} />
              <span>{t.sidebar.wizardItem}</span>
            </button>

            <div className="user-popover__group">
              <span className="user-popover__label">{t.sidebar.themeLabel}</span>
              <div className="seg-group">
                {(["system", "light", "dark"] as ThemeMode[]).map((m) => (
                  <button
                    key={m}
                    type="button"
                    className={`seg-btn ${theme === m ? "is-active" : ""}`}
                    onClick={() => onSetTheme(m)}
                  >
                    {t.sidebar.themes[m]}
                  </button>
                ))}
              </div>
            </div>

            <div className="user-popover__group">
              <span className="user-popover__label">{t.sidebar.languageLabel}</span>
              <div className="seg-group">
                <button
                  type="button"
                  className={`seg-btn ${lang === "zh" ? "is-active" : ""}`}
                  onClick={() => onSetLang("zh")}
                >
                  中文
                </button>
                <button
                  type="button"
                  className={`seg-btn ${lang === "en" ? "is-active" : ""}`}
                  onClick={() => onSetLang("en")}
                >
                  English
                </button>
              </div>
            </div>
          </div>
        )}

        <button
          type="button"
          className={`user-trigger ${menuOpen ? "is-open" : ""}`}
          aria-expanded={menuOpen}
          aria-label={t.sidebar.userMenu}
          onClick={() => setMenuOpen((v) => !v)}
        >
          <span className="user-avatar">{initial}</span>
          <span className="user-trigger__meta">
            <span className="user-trigger__name">{userEmail}</span>
            <span className="user-trigger__sub">
              <span className={statusDotClass(wsStatus)} />
              <span>{bootstrap?.insecure ? t.sidebar.devMode : t.sidebar.accessMode}</span>
            </span>
          </span>
          <span className="user-trigger__pill">{t.sidebar.nav.settings}</span>
        </button>
      </div>
    </aside>
  );
}
