import { useEffect, useMemo, useState } from "react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import {
  Cloud,
  Gauge,
  History,
  RefreshCw,
  Settings as SettingsIcon,
  Trash2,
  UserRound,
} from "lucide-react";
import { createClient, type CloudboxClient } from "./api";
import { ToastProvider } from "./components/toast";
import { useCloudboxEvents } from "./hooks/useEvents";
import TasksPage from "./pages/TasksPage";
import AccountsPage from "./pages/AccountsPage";
import TrashPage from "./pages/TrashPage";
import QuotaPage from "./pages/QuotaPage";
import RunsPage from "./pages/RunsPage";
import SettingsPage from "./pages/SettingsPage";

type PageId = "tasks" | "accounts" | "trash" | "quota" | "runs" | "settings";
const PAGES: { id: PageId; label: string; icon: typeof RefreshCw }[] = [
  { id: "tasks", label: "同步任务", icon: RefreshCw },
  { id: "accounts", label: "账户", icon: UserRound },
  { id: "trash", label: "回收站", icon: Trash2 },
  { id: "quota", label: "流量", icon: Gauge },
  { id: "runs", label: "运行记录", icon: History },
  { id: "settings", label: "设置", icon: SettingsIcon },
];

function pageFromHash(): PageId {
  const raw = window.location.hash.replace(/^#\/?/, "").split("?")[0];
  return (PAGES.some((p) => p.id === raw) ? raw : "tasks") as PageId;
}

export default function App() {
  const client = useMemo(() => createClient(), []);
  const qc = useMemo(
    () =>
      new QueryClient({
        defaultOptions: {
          queries: { refetchOnWindowFocus: false, retry: 1, staleTime: 1000 },
        },
      }),
    [],
  );
  return (
    <QueryClientProvider client={qc}>
      <ToastProvider>
        <Shell client={client} qc={qc} />
      </ToastProvider>
    </QueryClientProvider>
  );
}

function Shell({ client, qc }: { client: CloudboxClient; qc: QueryClient }) {
  const [page, setPage] = useState<PageId>(pageFromHash);
  useCloudboxEvents(client, qc);

  useEffect(() => {
    const onHash = () => setPage(pageFromHash());
    window.addEventListener("hashchange", onHash);
    return () => window.removeEventListener("hashchange", onHash);
  }, []);

  const go = (id: PageId) => {
    window.location.hash = `#/${id}`;
    setPage(id);
  };

  return (
    <div className="app-shell">
      <header className="topbar">
        <div className="brand">
          <span className="brand-mark">
            <Cloud size={16} fill="currentColor" strokeWidth={2.2} />
          </span>
          cloudBox
        </div>
        <nav className="topnav" aria-label="主导航">
          {PAGES.map((p) => {
            const Icon = p.icon;
            return (
              <button
                key={p.id}
                className={page === p.id ? "active" : ""}
                onClick={() => go(p.id)}
              >
                <Icon size={15} />
                {p.label}
              </button>
            );
          })}
        </nav>
        <div className="topbar-spacer" />
        <div className="topbar-meta">
          <span className="badge">{client.kind === "tauri" ? "桌面端" : "Web 管理端"}</span>
        </div>
      </header>
      <main className="content">
        {page === "tasks" && <TasksPage client={client} />}
        {page === "accounts" && <AccountsPage client={client} />}
        {page === "trash" && <TrashPage client={client} />}
        {page === "quota" && <QuotaPage client={client} />}
        {page === "runs" && <RunsPage client={client} />}
        {page === "settings" && <SettingsPage client={client} />}
      </main>
    </div>
  );
}
