import { useEffect, useMemo, useState } from "react";
import { Header } from "./components/Header";
import { ChatPage } from "./pages/ChatPage";
import { MemoryPage } from "./pages/MemoryPage";
import { SettingsPage } from "./pages/SettingsPage";
import { SkillsPage } from "./pages/SkillsPage";
import { TasksPage } from "./pages/TasksPage";
import type { BootstrapInfo, RouteTab, ThemeMode } from "./types";
import { FeilianWsClient, type WsStatus } from "./wsClient";

const STORAGE_THEME_KEY = "feilian-theme";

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

  useEffect(() => {
    applyTheme(theme);
  }, [theme]);

  useEffect(() => {
    const onPop = () => setTab(tabFromPath(window.location.pathname));
    window.addEventListener("popstate", onPop);
    return () => window.removeEventListener("popstate", onPop);
  }, []);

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
      })
      .catch((err) => {
        setStatusError(err instanceof Error ? err.message : String(err));
      });
    return () => {
      unsub();
      client.dispose();
    };
  }, [client]);

  function navigate(next: RouteTab) {
    setTab(next);
    const nextPath = pathForTab(next);
    if (window.location.pathname !== nextPath) {
      window.history.pushState({}, "", nextPath);
    }
  }

  function cycleTheme() {
    const order: ThemeMode[] = ["system", "light", "dark"];
    const next = order[(order.indexOf(theme) + 1) % order.length];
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

  return (
    <div className="app-page">
      <Header
        activeTab={tab}
        onNavigate={navigate}
        wsStatus={wsStatus}
        bootstrap={bootstrap}
        theme={theme}
        onCycleTheme={cycleTheme}
      />

      <main className="page-main">
        <div className="shell">
          {bootstrap?.insecure && (
            <div className="banner banner--warn">
              Local development mode (<code>FEILIAN_WEB_INSECURE=1</code>) on loopback — Cloudflare
              Access JWT checks are bypassed only because this server binds localhost.
            </div>
          )}
          {statusError && wsStatus !== "connected" && (
            <div className="banner banner--err">
              Connection issue: {statusError}. Confirm the daemon is running (<code>feilian serve</code>).
            </div>
          )}

          {tab === "chat" && <ChatPage client={client} />}
          {tab === "settings" && <SettingsPage client={client} />}
          {tab === "skills" && <SkillsPage client={client} />}
          {tab === "memory" && <MemoryPage client={client} />}
          {tab === "tasks" && <TasksPage />}
        </div>
      </main>
    </div>
  );
}
