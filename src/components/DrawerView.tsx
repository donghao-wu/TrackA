import { useEffect, useMemo, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import {
  isActionableSession,
  isRunningSession,
  type AppSettings,
  type IngestStatsSnapshot,
  type SessionRecord,
  type SessionSummaryCounts,
} from "../types";
import { AgentsSettingsPanel } from "./AgentsSettingsPanel";
import { HistoryTimelineView } from "./HistoryTimelineView";
import {
  BellIcon,
  BellOffIcon,
  PinIcon,
  SearchIcon,
  TrackaRadarIcon,
} from "./Icons";
import { SessionCard } from "./SessionCard";
import { WorkspaceGroupList } from "./WorkspaceGroupList";

type FilterMode = "all" | "action" | "running" | "done" | "archived";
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
      // Ignore storage error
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
      if (e.key !== "Escape" || e.defaultPrevented) return;
      if (
        e.target instanceof HTMLInputElement ||
        e.target instanceof HTMLSelectElement
      ) {
        e.target.blur();
        return;
      }
      void invoke("cmd_hide_drawer");
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, []);

  const doneCount = useMemo(
    () => sessions.filter((s) => s.status === "COMPLETED").length,
    [sessions],
  );

  const filteredSessions = useMemo(() => {
    const q = query.trim().toLowerCase();
    const sourceList = filter === "archived" ? archivedSessions : sessions;
    return sourceList.filter((s) => {
      if (filter === "action") {
        if (!isActionableSession(s)) return false;
      } else if (filter === "running") {
        if (!isRunningSession(s)) return false;
      } else if (filter === "done") {
        if (s.status !== "COMPLETED") return false;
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

  const actionTotal = counts.waiting_action + counts.error;

  return (
    <div className="h-screen w-screen p-1.5">
      <div
        className="hud-shell flex h-full w-full flex-col overflow-hidden rounded-xl backdrop-blur-xl"
        style={{
          background: "var(--shell)",
          border: "1px solid var(--rim)",
          boxShadow: "var(--drawer-shadow)",
          color: "var(--ink)",
        }}
      >
        {/* Compact 40px Header */}
        <header
          data-tauri-drag-region
          className="flex h-10 shrink-0 items-center justify-between px-3.5"
          style={{ borderBottom: "1px solid var(--hairline)" }}
        >
          <div data-tauri-drag-region className="flex items-center gap-2">
            <TrackaRadarIcon size={15} />
            <h1
              data-tauri-drag-region
              className="text-[13px] font-semibold tracking-tight"
              style={{ color: "var(--ink)" }}
            >
              TrackA
            </h1>
            <span
              className="font-mono-tabular rounded px-1.5 py-px text-[11px]"
              style={{
                background: "var(--well)",
                border: "1px solid var(--hairline)",
                color: "var(--ink-2)",
              }}
            >
              {counts.total_active}
            </span>
          </div>

          <div className="flex items-center gap-1">
            <button
              type="button"
              onClick={() => void toggleDnd()}
              className="flex h-6.5 w-6.5 cursor-pointer items-center justify-center rounded-md transition-colors hover:bg-[var(--hover)]"
              style={{
                color: settings.dnd ? "var(--st-wait)" : "var(--ink-2)",
                background: settings.dnd ? "var(--st-wait-soft)" : "transparent",
              }}
              title={settings.dnd ? "勿扰模式已开启（点击恢复提醒）" : "开启全局勿扰模式"}
              aria-label="切换勿扰模式"
            >
              {settings.dnd ? <BellOffIcon size={13} /> : <BellIcon size={13} />}
            </button>
            <button
              type="button"
              onClick={togglePinDrawer}
              className="flex h-6.5 w-6.5 cursor-pointer items-center justify-center rounded-md transition-colors hover:bg-[var(--hover)]"
              style={{
                color: pinnedOpen ? "var(--accent)" : "var(--ink-2)",
                background: pinnedOpen ? "var(--accent-soft)" : "transparent",
              }}
              title={pinnedOpen ? "已固定抽屉（失焦不自动隐藏）" : "固定抽屉"}
              aria-label="固定抽屉"
            >
              <PinIcon size={13} />
            </button>
            <button
              type="button"
              onClick={() => void invoke("cmd_hide_drawer")}
              className="font-mono-tabular cursor-pointer rounded px-1.5 py-0.5 text-[10.5px] transition-colors hover:bg-[var(--hover)]"
              style={{
                background: "var(--well)",
                border: "1px solid var(--hairline)",
                color: "var(--ink-3)",
              }}
              title="隐藏抽屉 (Esc)"
            >
              Esc
            </button>
          </div>
        </header>

        {/* Segmented 3-Tab Navigation */}
        <nav
          className="flex h-9 shrink-0 items-center justify-between px-3.5"
          style={{ borderBottom: "1px solid var(--hairline)" }}
          aria-label="主导航"
        >
          <div className="flex h-full items-center gap-4">
            {(
              [
                ["sessions", "活跃"],
                ["history", "历史"],
                ["settings", "接入"],
              ] as const
            ).map(([id, label]) => {
              const active = tab === id;
              return (
                <button
                  key={id}
                  type="button"
                  onClick={() => setTab(id)}
                  className="flex h-full cursor-pointer items-center border-b-2 px-0.5 text-[12px] transition-colors"
                  style={{
                    borderBottomColor: active ? "var(--accent)" : "transparent",
                    color: active ? "var(--ink)" : "var(--ink-2)",
                    fontWeight: active ? 600 : 400,
                  }}
                >
                  {label}
                </button>
              );
            })}
          </div>

          <span
            className="font-mono-tabular text-[10.5px]"
            style={{ color: "var(--ink-3)" }}
          >
            {tab === "sessions"
              ? `${sessions.length} 会话`
              : tab === "history"
                ? "近 30 天"
                : "配置"}
          </span>
        </nav>

        {tab === "sessions" ? (
          <>
            {/* Search + List/Repo Toggle + Compact Filter Chips */}
            <div
              className="shrink-0 space-y-2 px-3.5 py-2"
              style={{ borderBottom: "1px solid var(--hairline)" }}
            >
              <div className="flex items-center gap-2">
                <div className="relative flex min-w-0 flex-1 items-center">
                  <SearchIcon
                    size={12}
                    className="pointer-events-none absolute left-2.5 text-[var(--ink-3)]"
                  />
                  <input
                    type="text"
                    value={query}
                    onChange={(e) => setQuery(e.target.value)}
                    placeholder="搜索项目、分支、目标..."
                    className="h-7 w-full rounded-md pl-7 pr-2.5 text-[11.5px] outline-none transition-colors focus:border-[var(--accent-border)]"
                    style={{
                      background: "var(--well)",
                      border: "1px solid var(--hairline)",
                      color: "var(--ink)",
                    }}
                  />
                </div>

                <div
                  className="flex shrink-0 rounded-md p-0.5 text-[11px]"
                  style={{
                    background: "var(--well)",
                    border: "1px solid var(--hairline)",
                  }}
                >
                  <button
                    type="button"
                    onClick={() => changeViewMode("flat")}
                    className="h-6 cursor-pointer rounded px-2 transition-colors"
                    style={{
                      background: viewMode === "flat" ? "var(--hover)" : "transparent",
                      color: viewMode === "flat" ? "var(--ink)" : "var(--ink-2)",
                      fontWeight: viewMode === "flat" ? 500 : 400,
                    }}
                  >
                    列表
                  </button>
                  <button
                    type="button"
                    onClick={() => changeViewMode("grouped")}
                    className="h-6 cursor-pointer rounded px-2 transition-colors"
                    style={{
                      background:
                        viewMode === "grouped" ? "var(--hover)" : "transparent",
                      color:
                        viewMode === "grouped" ? "var(--ink)" : "var(--ink-2)",
                      fontWeight: viewMode === "grouped" ? 500 : 400,
                    }}
                  >
                    仓库
                  </button>
                </div>
              </div>

              <div className="flex flex-wrap items-center gap-1.5 text-[11px]">
                {(
                  [
                    ["all", "全部", sessions.length, null],
                    ["action", "待处理", actionTotal, "led-wait"],
                    ["running", "进行中", counts.running, "led-running"],
                    ["done", "已完成", doneCount, "led-done"],
                    ["archived", "归档", null, null],
                  ] as [FilterMode, string, number | null, string | null][]
                ).map(([key, label, num, dot]) => {
                  const active = filter === key;
                  return (
                    <button
                      key={key}
                      type="button"
                      onClick={() => setFilter(key)}
                      className="inline-flex h-5.5 cursor-pointer items-center gap-1.5 rounded px-2 transition-colors hover:bg-[var(--hover)]"
                      style={{
                        background: active ? "var(--accent-soft)" : "transparent",
                        border: `1px solid ${active ? "var(--accent-border)" : "var(--hairline)"}`,
                        color: active ? "var(--ink)" : "var(--ink-2)",
                        fontWeight: active ? 500 : 400,
                      }}
                    >
                      {dot && <span className={`led-dot ${dot}`} />}
                      <span>{label}</span>
                      {num !== null && (
                        <span
                          className="font-mono-tabular text-[10.5px]"
                          style={{ color: active ? "var(--ink)" : "var(--ink-3)" }}
                        >
                          {num}
                        </span>
                      )}
                    </button>
                  );
                })}
              </div>
            </div>

            {/* Session List or Workspace Grouped View */}
            <main className="hud-scroller min-h-0 flex-1">
              {filteredSessions.length === 0 ? (
                <div
                  className="flex h-full flex-col items-center justify-center px-6 text-center text-[12px]"
                  style={{ color: "var(--ink-2)" }}
                >
                  <p style={{ color: "var(--ink)" }}>
                    {sessions.length === 0 ? "暂无活跃会话" : "无匹配结果"}
                  </p>
                  {sessions.length === 0 && (
                    <button
                      type="button"
                      onClick={() => setTab("settings")}
                      className="mt-2.5 cursor-pointer rounded-md px-3 py-1 text-[11.5px] transition-opacity hover:opacity-90"
                      style={{
                        background: "var(--accent-soft)",
                        border: "1px solid var(--accent-border)",
                        color: "var(--accent)",
                      }}
                    >
                      前往接入 Agent
                    </button>
                  )}
                </div>
              ) : viewMode === "grouped" ? (
                <WorkspaceGroupList sessions={filteredSessions} nowMs={nowMs} />
              ) : (
                filteredSessions.map((s) => (
                  <SessionCard
                    key={s.session_id}
                    session={s}
                    nowMs={nowMs}
                    enableViewTransition
                  />
                ))
              )}
            </main>
          </>
        ) : tab === "history" ? (
          <main className="min-h-0 flex-1 overflow-hidden">
            <HistoryTimelineView liveSignal={sessionsRev} />
          </main>
        ) : (
          <main className="hud-scroller min-h-0 flex-1">
            <AgentsSettingsPanel
              stats={stats}
              settings={settings}
              onSettingsChange={onSettingsChange}
            />
          </main>
        )}

        {/* Terse Technical Telemetry Footer */}
        <footer
          className="font-mono-tabular flex h-7 shrink-0 items-center justify-between px-3.5 text-[10px]"
          style={{
            background: "var(--well)",
            borderTop: "1px solid var(--hairline)",
            color: "var(--ink-3)",
          }}
        >
          <span>
            {stats ? `${stats.host}:${stats.port}` : "127.0.0.1"} · Alt+Shift+A
          </span>
          <span>SQLite WAL</span>
        </footer>
      </div>
    </div>
  );
}
