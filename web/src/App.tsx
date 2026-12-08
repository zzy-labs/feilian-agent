import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { IconSidebar } from "./components/Icons";
import { Sidebar } from "./components/Sidebar";
import { DICT } from "./i18n";
import { ChatPage } from "./pages/ChatPage";
import { MemoryPage } from "./pages/MemoryPage";
import { SettingsPage, type SettingsCategory } from "./pages/SettingsPage";
import { SkillsPage } from "./pages/SkillsPage";
import { TasksPage } from "./pages/TasksPage";
import type { BootstrapInfo, LangMode, RouteTab, SessionInfo, ThemeMode } from "./types";
import { FeilianWsClient, type WsStatus } from "./wsClient";

const STORAGE_THEME_KEY = "feilian-theme";
const STORAGE_LANG_KEY = "feilian-lang";

function tabFromPath(pathname: string): RouteTab {
  if (pathname.startsWith("/settings")) return "settings";
  if (pathname.startsWith("/skills")) return "skills";
  if (pathname.startsWith("/memory")) return "memory";
  if (pathname.startsWith("/tasks")) return "tasks";
  return "chat";
}

function pathForTab(tab: RouteTab): string {
  return tab === "chat" ? "/" : `/${tab}`;
}

function readStoredTheme(): ThemeMode {
  try {
    const val = window.localStorage.getItem(STORAGE_THEME_KEY);
    if (val === "light" || val === "dark") return val;
  } catch {
    // ignore storage errors
  }
  return "system";
}

function readStoredLang(): LangMode {
  try {
    const val = window.localStorage.getItem(STORAGE_LANG_KEY);
    if (val === "en" || val === "zh") return val;
  } catch {
    // ignore storage errors
  }
  return "zh";
}

function applyTheme(mode: ThemeMode) {
  if (mode === "system") {
    document.documentElement.removeAttribute("data-theme");
  } else {
    document.documentElement.setAttribute("data-theme", mode);
  }
}

export function App() {
  const client = useMemo(() => new FeilianWsClient(), []);
  const [tab, setTab] = useState<RouteTab>(() => tabFromPath(window.location.pathname));
  const [wsStatus, setWsStatus] = useState<WsStatus>("connecting");
  const [statusError, setStatusError] = useState<string | null>(null);
  const [bootstrap, setBootstrap] = useState<BootstrapInfo | null>(null);
  const [theme, setTheme] = useState<ThemeMode>(readStoredTheme);
  const [lang, setLang] = useState<LangMode>(readStoredLang);
  const [sidebarCollapsed, setSidebarCollapsed] = useState(false);
  const [mobileSidebarOpen, setMobileSidebarOpen] = useState(false);
  const [requestedSettingsSection, setRequestedSettingsSection] =
    useState<SettingsCategory | null>(null);
  const [needsFirstSetup, setNeedsFirstSetup] = useState(false);

  const [sessions, setSessions] = useState<SessionInfo[]>([]);
  // The archive view lists archived sessions instead of hiding them.
  const [showArchived, setShowArchived] = useState(false);
  const [activeSessionId, setActiveSessionId] = useState<string | null>(null);
  const activeSessionIdRef = useRef<string | null>(null);
  const showArchivedRef = useRef(false);

  useEffect(() => {
    activeSessionIdRef.current = activeSessionId;
  }, [activeSessionId]);

  const t = DICT[lang];

  useEffect(() => {
    applyTheme(theme);
  }, [theme]);

  useEffect(() => {
    document.documentElement.lang = lang === "zh" ? "zh-CN" : "en";
    document.title = lang === "zh" ? "飞廉 Feilian" : "Feilian — Personal Agent";
  }, [lang]);

  useEffect(() => {
    const onPop = () => setTab(tabFromPath(window.location.pathname));
    window.addEventListener("popstate", onPop);
    return () => window.removeEventListener("popstate", onPop);
  }, []);

  const refreshSessions = useCallback(
    async (pickFirstIfNone = false) => {
      try {
        const list = await client.listSessions(showArchivedRef.current);
        setSessions(list);
        if (pickFirstIfNone && !activeSessionIdRef.current) {
          if (list.length > 0) {
            setActiveSessionId(list[0].id);
          } else {
            const created = await client.createSession(
              lang === "zh" ? "新对话" : "New chat",
              // Empty means "no preference": the daemon resolves it to the configured
              // default workspace. "." meant the daemon's launch directory, which made
              // two clients answer the same question from different directories.
              "",
            );
            setSessions([created]);
            setActiveSessionId(created.id);
          }
        }
      } catch (err) {
        setStatusError(err instanceof Error ? err.message : String(err));
      }
    },
    [client, lang],
  );

  useEffect(() => {
    const unsub = client.onStatus((st, detail) => {
      setWsStatus(st);
      if (detail) setStatusError(detail);
    });
    void client
      .connect()
      .then((boot) => {
        setBootstrap(boot);
        setStatusError(null);
        void refreshSessions(true);
        void client
          .getSettings()
          .then((s) => {
            setNeedsFirstSetup(!s.api_key_present);
          })
          .catch(() => {});
      })
      .catch((err) => {
        setStatusError(err instanceof Error ? err.message : String(err));
      });
    return () => {
      unsub();
      client.dispose();
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [client]);

  function navigate(next: RouteTab) {
    setTab(next);
    const nextPath = pathForTab(next);
    if (window.location.pathname !== nextPath) {
      window.history.pushState({}, "", nextPath);
    }
  }

  function openWizard() {
    setRequestedSettingsSection("wizard");
    navigate("settings");
  }

  function handleSetTheme(next: ThemeMode) {
    setTheme(next);
    try {
      if (next === "system") {
        window.localStorage.removeItem(STORAGE_THEME_KEY);
      } else {
        window.localStorage.setItem(STORAGE_THEME_KEY, next);
      }
    } catch {
      // ignore storage errors
    }
  }

  function handleSetLang(next: LangMode) {
    setLang(next);
    try {
      window.localStorage.setItem(STORAGE_LANG_KEY, next);
    } catch {
      // ignore storage errors
    }
  }

  async function handleNewChat() {
    navigate("chat");
    try {
      const created = await client.createSession(
        lang === "zh" ? "新对话" : "New chat",
        "",
      );
      await refreshSessions(false);
      setActiveSessionId(created.id);
    } catch (err) {
      setStatusError(err instanceof Error ? err.message : String(err));
    }
  }

  async function handlePinSession(id: string, pinned: boolean) {
    await client.pinSession(id, pinned);
    await refreshSessions();
  }

  async function handleArchiveSession(id: string, archived: boolean) {
    await client.archiveSession(id, archived);
    await refreshSessions();
  }

  function handleToggleArchived() {
    const next = !showArchived;
    setShowArchived(next);
    showArchivedRef.current = next;
    void refreshSessions();
  }

  function handleSelectSession(id: string) {
    setActiveSessionId(id);
    navigate("chat");
  }

  async function handleDeleteSession(id: string) {
    try {
      await client.deleteSession(id);
      const remaining = sessions.filter((s) => s.id !== id);
      if (remaining.length > 0) {
        setSessions(remaining);
        if (activeSessionIdRef.current === id) {
          setActiveSessionId(remaining[0].id);
        }
      } else {
        const created = await client.createSession(
          lang === "zh" ? "新对话" : "New chat",
          "",
        );
        setSessions([created]);
        setActiveSessionId(created.id);
      }
    } catch (err) {
      setStatusError(err instanceof Error ? err.message : String(err));
    }
  }

  const activeSession = sessions.find((s) => s.id === activeSessionId) ?? null;

  return (
    <div className={`app-shell ${sidebarCollapsed ? "is-sidebar-collapsed" : ""}`}>
      {mobileSidebarOpen && (
        <div
          className="mobile-backdrop"
          aria-hidden="true"
          onClick={() => setMobileSidebarOpen(false)}
        />
      )}

      <Sidebar
        activeTab={tab}
        sessions={sessions}
        activeSessionId={activeSessionId}
        collapsed={sidebarCollapsed}
        mobileOpen={mobileSidebarOpen}
        bootstrap={bootstrap}
        wsStatus={wsStatus}
        theme={theme}
        lang={lang}
        t={t}
        onToggleCollapse={() => setSidebarCollapsed((c) => !c)}
        onCloseMobile={() => setMobileSidebarOpen(false)}
        onNavigate={navigate}
        onOpenWizard={openWizard}
        onNewChat={() => void handleNewChat()}
        onSelectSession={handleSelectSession}
        onDeleteSession={handleDeleteSession}
        onPinSession={handlePinSession}
        onArchiveSession={handleArchiveSession}
        showArchived={showArchived}
        onToggleArchived={handleToggleArchived}
        onSetTheme={handleSetTheme}
        onSetLang={handleSetLang}
      />

      <main className="stage-island">
        {tab !== "chat" && (
          <div className="stage-bar">
            <div className="stage-bar__left">
              <button
                type="button"
                className="icon-btn mobile-only-btn"
                aria-label={t.sidebar.expand}
                onClick={() => setMobileSidebarOpen(true)}
              >
                <IconSidebar size={16} />
              </button>
              {sidebarCollapsed && (
                <button
                  type="button"
                  className="icon-btn desktop-only-btn"
                  aria-label={t.sidebar.expand}
                  title={t.sidebar.expand}
                  onClick={() => setSidebarCollapsed(false)}
                >
                  <IconSidebar size={16} />
                </button>
              )}
              <span className="stage-bar__title">{t.sidebar.nav[tab]}</span>
            </div>
            <div className="stage-bar__right">
              {bootstrap?.insecure && (
                <span className="role-badge" title={t.banners.insecureDev}>
                  {t.sidebar.devMode}
                </span>
              )}
              <button
                type="button"
                className="btn btn--pill"
                onClick={() => navigate("chat")}
              >
                {t.settings.backToChat}
              </button>
            </div>
          </div>
        )}

        {needsFirstSetup && tab === "chat" && (
          <div className="setup-callout">
            <div>
              <strong>{t.banners.firstRunSetupTitle}</strong>
              <span style={{ color: "var(--text-secondary)", marginLeft: 8 }}>
                {t.banners.firstRunSetupDesc}
              </span>
            </div>
            <button type="button" className="btn btn--primary btn--pill" onClick={openWizard}>
              {t.banners.openWizardBtn} →
            </button>
          </div>
        )}

        {statusError && wsStatus !== "connected" && (
          <div className="banner banner--err" style={{ margin: "10px 16px 0" }}>
            {t.status.connectionIssue} ({statusError})
          </div>
        )}

        <div className={`tab-panel ${tab === "chat" ? "is-active" : "is-hidden"}`}>
          <ChatPage
            client={client}
            activeSession={activeSession}
            sidebarCollapsed={sidebarCollapsed}
            t={t}
            onExpandSidebar={() => setSidebarCollapsed(false)}
            onOpenMobileSidebar={() => setMobileSidebarOpen(true)}
            onSessionsChanged={() => refreshSessions(false)}
          />
        </div>

        {tab === "settings" && (
          <div className="tab-panel is-active">
            <SettingsPage
              client={client}
              t={t}
              requestedSection={requestedSettingsSection}
              onConsumedSection={() => setRequestedSettingsSection(null)}
              onBackToChat={() => navigate("chat")}
              onSettingsSynced={(s) => setNeedsFirstSetup(!s.api_key_present)}
            />
          </div>
        )}
        {tab === "skills" && (
          <div className="tab-panel is-active">
            <SkillsPage client={client} t={t} />
          </div>
        )}
        {tab === "memory" && (
          <div className="tab-panel is-active">
            <MemoryPage client={client} t={t} />
          </div>
        )}
        {tab === "tasks" && (
          <div className="tab-panel is-active">
            <TasksPage t={t} />
          </div>
        )}
      </main>
    </div>
  );
}
