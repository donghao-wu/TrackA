import { useEffect, useMemo, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type {
  AppSettings,
  IngestStatsSnapshot,
  SessionRecord,
  SessionSummaryCounts,
} from "../types";
import { AgentsSettingsPanel } from "./AgentsSettingsPanel";
import { HistoryTimelineView } from "./HistoryTimelineView";
import { SessionCard } from "./SessionCard";
import { WorkspaceGroupList } from "./WorkspaceGroupList";

type FilterMode = "all" | "action" | "running" | "unread" | "archived";
type ViewMode = "flat" | "grouped";

export function DrawerView({
  stats,
  sessions,
  sessionsRev,
  counts,
  settings,
  onSettingsChange,
}: {
  stats: IngestStatsSnapshot | null;
  sessions: SessionRecord[];
  sessionsRev: number;
  counts: SessionSummaryCounts;
  settings: AppSettings;
  onSettingsChange: (next: AppSettings) => void;
}) {
  const [tab, setTab] = useState<"sessions" | "history" | "settings">("sessions");
  const [filter, setFilter] = useState<FilterMode>("all");
  const [viewMode, setViewMode] = useState<ViewMode>(() => {
    try {
      return localStorage.getItem("tracka.drawer.viewMode") === "grouped"
        ? "grouped"
        : "flat";
    } catch {
      return "flat";
    }
  });
  const [query, setQuery] = useState("");
  const [pinnedOpen, setPinnedOpen] = useState(false);
  const [archivedSessions, setArchivedSessions] = useState<SessionRecord[]>([]);
  const [nowMs, setNowMs] = useState(() => Date.now());

  const changeViewMode = (next: ViewMode) => {
    setViewMode(next);
    try {
      localStorage.setItem("tracka.drawer.viewMode", next);
    } catch {
      // Ignore localStorage quota/privacy error
    }
  };

  useEffect(() => {
    const id = window.setInterval(() => setNowMs(Date.now()), 10_000);
    return () => window.clearInterval(id);
  }, []);

  useEffect(() => {
    const unlistenTab = listen<string>("drawer:switch_tab", (event) => {
      if (
        event.payload === "settings" ||
        event.payload === "sessions" ||
        event.payload === "history"
      ) {
        setTab(event.payload);
      }
    });
    return () => {
      void unlistenTab.then((u) => u());
    };
  }, []);

  useEffect(() => {
    if (filter !== "archived") return;
    void invoke<SessionRecord[]>("cmd_list_sessions", { includeArchived: true })
      .then((all) => {
        if (all) setArchivedSessions(all.filter((s) => s.flags.archived));
      })
      .catch(() => {});
  }, [filter, sessions]);

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        void invoke("cmd_hide_drawer");
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, []);

  const filteredSessions = useMemo(() => {
    const q = query.trim().toLowerCase();
    const sourceList = filter === "archived" ? archivedSessions : sessions;
    return sourceList.filter((s) => {
      if (filter === "action") {
        const isAction =
          (s.status === "WAITING_APPROVAL" &&
            s.approval_confidence === "confirmed") ||
          s.status === "WAITING_INPUT" ||
          s.status === "ERROR";
        if (!isAction) return false;
      } else if (filter === "running") {
        if (
          s.status !== "RUNNING" &&
          s.status !== "STALLED" &&
          !(
            s.status === "WAITING_APPROVAL" &&
            s.approval_confidence === "suspected"
          )
        ) {
          return false;
        }
      } else if (filter === "unread") {
        if (!s.flags.unread) return false;
      }

      if (!q) return true;
      const hay = [
        s.project_name,
        s.git_branch ?? "",
        s.context.goal ?? "",
        s.context.user_note ?? "",
        s.status_reason ?? "",
      ]
        .join(" ")
        .toLowerCase();
      return hay.includes(q);
    });
  }, [sessions, archivedSessions, filter, query]);

  const togglePinDrawer = () => {
    const next = !pinnedOpen;
    setPinnedOpen(next);
    void invoke("cmd_set_drawer_pinned", { pinned: next });
  };

  const toggleDnd = async () => {
    const next = { ...settings, dnd: !settings.dnd };
    const saved = await invoke<AppSettings>("cmd_update_settings", {
      settings: next,
    });
    onSettingsChange(saved);
  };

  return (
    <div className="h-screen w-screen p-1.5">
      <div className="flex h-full w-full flex-col overflow-hidden rounded-2xl border border-slate-700/85 bg-slate-900/95 text-slate-100 shadow-2xl backdrop-blur-xl">
        {/* Header */}
        <header
          data-tauri-drag-region
          className="flex items-center justify-between border-b border-slate-800 px-4 py-2.5"
        >
          <div data-tauri-drag-region className="flex items-center gap-2">
            <span className="inline-block h-2.5 w-2.5 rounded-full bg-emerald-400" />
            <h1
              data-tauri-drag-region
              className="text-sm font-semibold tracking-tight"
            >
              TrackA
            </h1>
            <span className="rounded-full bg-slate-800 px-2 py-0.5 text-[10px] text-slate-400">
              {counts.total_active} 活跃
            </span>
          </div>

          <div className="flex items-center gap-1">
            <button
              type="button"
              onClick={() => void toggleDnd()}
              className={`cursor-pointer rounded-lg px-2 py-1 text-[11px] transition ${
                settings.dnd
                  ? "bg-amber-500/20 text-amber-300"
                  : "text-slate-400 hover:bg-slate-800 hover:text-slate-200"
              }`}
              title="切换勿扰模式"
            >
              {settings.dnd ? "勿扰中" : "提醒开"}
            </button>
            <button
              type="button"
              onClick={togglePinDrawer}
              className={`cursor-pointer rounded-lg px-2 py-1 text-[11px] transition ${
                pinnedOpen
                  ? "bg-sky-500/20 text-sky-300"
                  : "text-slate-400 hover:bg-slate-800 hover:text-slate-200"
              }`}
              title="钉住抽屉（失焦不自动隐藏）"
            >
              {pinnedOpen ? "已钉住" : "钉住"}
            </button>
            <button
              type="button"
              onClick={() => void invoke("cmd_hide_drawer")}
              className="cursor-pointer rounded-lg px-2 py-1 text-[11px] text-slate-400 transition hover:bg-slate-800 hover:text-slate-200"
            >
              Esc
            </button>
          </div>
        </header>

        {/* Tabs */}
        <div className="flex items-center gap-1 border-b border-slate-800/80 px-3 pt-2">
          <button
            type="button"
            onClick={() => setTab("sessions")}
            className={`cursor-pointer rounded-t-lg px-3 py-1.5 text-xs font-medium transition ${
              tab === "sessions"
                ? "border-b-2 border-emerald-400 text-slate-100"
                : "text-slate-400 hover:text-slate-200"
            }`}
          >
            活跃会话 ({sessions.length})
          </button>
          <button
            type="button"
            onClick={() => setTab("history")}
            className={`cursor-pointer rounded-t-lg px-3 py-1.5 text-xs font-medium transition ${
              tab === "history"
                ? "border-b-2 border-emerald-400 text-slate-100"
                : "text-slate-400 hover:text-slate-200"
            }`}
          >
            30天历史
          </button>
          <button
            type="button"
            onClick={() => setTab("settings")}
            className={`cursor-pointer rounded-t-lg px-3 py-1.5 text-xs font-medium transition ${
              tab === "settings"
                ? "border-b-2 border-emerald-400 text-slate-100"
                : "text-slate-400 hover:text-slate-200"
            }`}
          >
            接入与设置
          </button>
        </div>

        {tab === "sessions" ? (
          <>
            {/* Search, Filter Chips & Flat/Grouped Toggle */}
            <div className="space-y-2 border-b border-slate-800/60 px-3 py-2">
              <div className="flex items-center gap-1.5">
                <input
                  type="text"
                  value={query}
                  onChange={(e) => setQuery(e.target.value)}
                  placeholder="搜索项目名、分支、目标或备忘..."
                  className="min-w-0 flex-1 rounded-lg border border-slate-800 bg-slate-950/70 px-2.5 py-1.5 text-xs text-slate-100 placeholder-slate-500 outline-none focus:border-slate-600"
                />
                <div className="flex shrink-0 rounded-lg border border-slate-800 bg-slate-950/80 p-0.5 text-[10px]">
                  <button
                    type="button"
                    onClick={() => changeViewMode("flat")}
                    className={`cursor-pointer rounded-md px-2 py-1 transition ${
                      viewMode === "flat"
                        ? "bg-slate-800 font-semibold text-slate-100"
                        : "text-slate-400 hover:text-slate-200"
                    }`}
                    title="按紧急优先级平铺列表"
                  >
                    列表
                  </button>
                  <button
                    type="button"
                    onClick={() => changeViewMode("grouped")}
                    className={`cursor-pointer rounded-md px-2 py-1 transition ${
                      viewMode === "grouped"
                        ? "bg-slate-800 font-semibold text-emerald-300"
                        : "text-slate-400 hover:text-slate-200"
                    }`}
                    title="按项目仓库聚合同目录下的多 Agent 会话"
                  >
                    按仓库
                  </button>
                </div>
              </div>
              <div className="flex flex-wrap items-center gap-1.5 text-[11px]">
                {(
                  [
                    ["all", `全部 (${sessions.length})`],
                    [
                      "action",
                      `待处理 (${counts.waiting_action + counts.error})`,
                    ],
                    ["running", `运行中 (${counts.running})`],
                    ["unread", `未读 (${counts.completed_unread})`],
                    ["archived", "已归档"],
                  ] as [FilterMode, string][]
                ).map(([key, label]) => (
                  <button
                    key={key}
                    type="button"
                    onClick={() => setFilter(key)}
                    className={`cursor-pointer rounded-full px-2.5 py-0.5 transition ${
                      filter === key
                        ? "bg-emerald-500/20 font-semibold text-emerald-300"
                        : "bg-slate-800/70 text-slate-400 hover:text-slate-200"
                    }`}
                  >
                    {label}
                  </button>
                ))}
              </div>
            </div>

            {/* Session List or Workspace Grouped View */}
            <main className="flex-1 space-y-2.5 overflow-y-auto p-3">
              {filteredSessions.length === 0 ? (
                <div className="flex h-full flex-col items-center justify-center px-4 text-center text-xs text-slate-400">
                  <p className="font-medium text-slate-300">
                    {sessions.length === 0
                      ? "当前暂无活跃 AI 会话"
                      : "没有匹配当前筛选条件的会话"}
                  </p>
                  {sessions.length === 0 && (
                    <button
                      type="button"
                      onClick={() => setTab("settings")}
                      className="mt-2.5 cursor-pointer rounded-lg bg-emerald-500/20 px-3 py-1.5 text-[11px] font-semibold text-emerald-300 hover:bg-emerald-500/30"
                    >
                      前往「接入与设置」一键接入 Agent →
                    </button>
                  )}
                </div>
              ) : viewMode === "grouped" ? (
                <WorkspaceGroupList sessions={filteredSessions} nowMs={nowMs} />
              ) : (
                filteredSessions.map((s) => (
                  <SessionCard key={s.session_id} session={s} nowMs={nowMs} />
                ))
              )}
            </main>
          </>
        ) : tab === "history" ? (
          <main className="min-h-0 flex-1 overflow-hidden">
            <HistoryTimelineView liveSignal={sessionsRev} />
          </main>
        ) : (
          <main className="flex-1 overflow-y-auto p-3">
            <AgentsSettingsPanel
              stats={stats}
              settings={settings}
              onSettingsChange={onSettingsChange}
            />
          </main>
        )}
      </div>
    </div>
  );
}
