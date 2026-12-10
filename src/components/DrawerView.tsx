import { useEffect, useMemo, useRef, useState, type MouseEvent } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import {
  formatTokenCompact,
  isActionableSession,
  isRunningSession,
  type AppSettings,
  type FocusOutcome,
  type IngestStatsSnapshot,
  type SessionRecord,
  type SessionSummaryCounts,
  type UsageReportPayload,
  type UsageTotals,
} from "../types";
import { copyTextToClipboard } from "../utils/clipboard";
import {
  formatHotkeyDisplay,
  fullscreenHotkeyHint,
  traySurfaceLabel,
} from "../utils/platform";
import { AgentsSettingsPanel } from "./AgentsSettingsPanel";
import { HistoryTimelineView } from "./HistoryTimelineView";
import {
  BellIcon,
  BellOffIcon,
  MaximizeIcon,
  PillCapsuleIcon,
  PinIcon,
  ResizeGripIcon,
  RestoreIcon,
  SearchIcon,
  TrackaRadarIcon,
} from "./Icons";
import { SessionCard } from "./SessionCard";
import { UsageAnalyticsView } from "./UsageAnalyticsView";
import {
  buildWorkspaceGroups,
  WorkspaceGroupList,
} from "./WorkspaceGroupList";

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
  const [tab, setTab] = useState<"sessions" | "history" | "usage" | "settings">(
    "sessions",
  );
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
  const [isFullscreen, setIsFullscreen] = useState(false);
  const [pillVisible, setPillVisible] = useState(true);
  const [archivedSessions, setArchivedSessions] = useState<SessionRecord[]>([]);
  const [nowMs, setNowMs] = useState(() => Date.now());
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [keyboardNavActive, setKeyboardNavActive] = useState(false);
  const [expandedMap, setExpandedMap] = useState<Record<string, boolean>>({});
  const [collapsedGroups, setCollapsedGroups] = useState<
    Record<string, boolean>
  >({});
  const [kbdFeedback, setKbdFeedback] = useState<string | null>(null);
  const [todayUsage, setTodayUsage] = useState<UsageTotals | null>(null);
  const searchInputRef = useRef<HTMLInputElement | null>(null);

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
    void invoke<boolean>("cmd_get_pill_visible")
      .then((vis) => setPillVisible(Boolean(vis)))
      .catch(() => {});
    void invoke<boolean>("cmd_get_drawer_fullscreen")
      .then((fs) => setIsFullscreen(Boolean(fs)))
      .catch(() => {});
    const unlistenPill = listen<boolean>("pill:visibility_changed", (event) => {
      setPillVisible(Boolean(event.payload));
    });
    const unlistenFs = listen<boolean>("drawer:fullscreen_changed", (event) => {
      setIsFullscreen(Boolean(event.payload));
    });
    const unlistenTab = listen<string>("drawer:switch_tab", (event) => {
      if (
        event.payload === "settings" ||
        event.payload === "sessions" ||
        event.payload === "history" ||
        event.payload === "usage"
      ) {
        setTab(event.payload);
      }
    });
    return () => {
      void unlistenPill.then((u) => u());
      void unlistenFs.then((u) => u());
      void unlistenTab.then((u) => u());
    };
  }, []);

  useEffect(() => {
    let cancelled = false;
    void invoke<UsageReportPayload>("cmd_get_usage_report", { days: 1 })
      .then((rep) => {
        if (!cancelled && rep?.today_quick) setTodayUsage(rep.today_quick);
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [sessionsRev]);

  useEffect(() => {
    if (filter !== "archived") return;
    void invoke<SessionRecord[]>("cmd_list_sessions", { includeArchived: true })
      .then((all) => {
        if (all) setArchivedSessions(all.filter((s) => s.flags.archived));
      })
      .catch(() => {});
  }, [filter, sessions]);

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

  // Visible & keyboard-navigable sessions in exact rendered order (excludes collapsed groups in grouped mode, AUD-06)
  const navigableSessions = useMemo(() => {
    if (viewMode !== "grouped") return filteredSessions;
    const groups = buildWorkspaceGroups(filteredSessions);
    const out: SessionRecord[] = [];
    for (const grp of groups) {
      if (!collapsedGroups[grp.key]) {
        out.push(...grp.sessions);
      }
    }
    return out;
  }, [filteredSessions, viewMode, collapsedGroups]);

  const effectiveSelectedId = useMemo(() => {
    if (navigableSessions.length === 0) return null;
    if (
      selectedId &&
      navigableSessions.some((s) => s.session_id === selectedId)
    ) {
      return selectedId;
    }
    return navigableSessions[0].session_id;
  }, [navigableSessions, selectedId]);

  const indexById = useMemo(() => {
    const map = new Map<string, number>();
    navigableSessions.forEach((s, idx) => map.set(s.session_id, idx));
    return map;
  }, [navigableSessions]);

  const flashKbdNotice = (msg: string) => {
    setKbdFeedback(msg);
    window.setTimeout(() => {
      setKbdFeedback((cur) => (cur === msg ? null : cur));
    }, 2000);
  };

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.defaultPrevented) return;
      // Never intercept keys while recording a global shortcut in Settings
      if (document.querySelector('[data-hotkey-recorder="true"]')) return;

      const isInputFocused =
        e.target instanceof HTMLInputElement ||
        e.target instanceof HTMLTextAreaElement ||
        e.target instanceof HTMLSelectElement;

      if (
        e.key === "F11" ||
        (e.ctrlKey && e.metaKey && !e.altKey && !e.shiftKey && e.key.toLowerCase() === "f")
      ) {
        e.preventDefault();
        void invoke<boolean>("cmd_toggle_drawer_fullscreen")
          .then((fs) => setIsFullscreen(Boolean(fs)))
          .catch(() => {});
        return;
      }

      if (e.key === "Escape") {
        if (isInputFocused) {
          (e.target as HTMLElement).blur();
          return;
        }
        if (isFullscreen) {
          e.preventDefault();
          void invoke<boolean>("cmd_toggle_drawer_fullscreen")
            .then((fs) => setIsFullscreen(Boolean(fs)))
            .catch(() => {});
          return;
        }
        void invoke("cmd_hide_drawer");
        return;
      }

      // Ctrl+1..4 / Cmd+1..4 quick tab switching
      if ((e.ctrlKey || e.metaKey) && !e.altKey && !e.shiftKey) {
        if (e.key === "1") {
          e.preventDefault();
          setTab("sessions");
          return;
        }
        if (e.key === "2") {
          e.preventDefault();
          setTab("history");
          return;
        }
        if (e.key === "3") {
          e.preventDefault();
          setTab("usage");
          return;
        }
        if (e.key === "4") {
          e.preventDefault();
          setTab("settings");
          return;
        }
      }

      if (isInputFocused || tab !== "sessions") return;
      if (e.ctrlKey || e.altKey || e.metaKey) return;

      if (e.key === "/") {
        e.preventDefault();
        searchInputRef.current?.focus();
        searchInputRef.current?.select();
        return;
      }

      if (navigableSessions.length === 0) return;
      const curIdx = Math.max(
        0,
        navigableSessions.findIndex((s) => s.session_id === effectiveSelectedId),
      );

      if (e.key === "ArrowDown" || e.key === "j") {
        e.preventDefault();
        // Release focus from any previously clicked filter/tab button so subsequent Enter/Space acts on the highlighted card (AUD-06)
        if (document.activeElement instanceof HTMLButtonElement) {
          document.activeElement.blur();
        }
        if (!keyboardNavActive) {
          setKeyboardNavActive(true);
          setSelectedId(navigableSessions[curIdx].session_id);
        } else {
          const nextIdx = Math.min(navigableSessions.length - 1, curIdx + 1);
          setSelectedId(navigableSessions[nextIdx].session_id);
        }
        return;
      }

      if (e.key === "ArrowUp" || e.key === "k") {
        e.preventDefault();
        if (document.activeElement instanceof HTMLButtonElement) {
          document.activeElement.blur();
        }
        setKeyboardNavActive(true);
        const prevIdx = Math.max(0, curIdx - 1);
        setSelectedId(navigableSessions[prevIdx].session_id);
        return;
      }

      // 1..9 instant jump by visible row index
      if (e.key >= "1" && e.key <= "9") {
        const targetIdx = Number(e.key) - 1;
        const target = navigableSessions[targetIdx];
        if (target) {
          e.preventDefault();
          setSelectedId(target.session_id);
          void invoke<FocusOutcome>("cmd_jump_to_session", {
            sessionId: target.session_id,
          }).then((outcome) => {
            if (outcome === "not_found") {
              flashKbdNotice(`未找到 ${target.project_name} 原窗口`);
            }
          });
        }
        return;
      }

      const isButtonFocused = e.target instanceof HTMLButtonElement;
      const activeSession = navigableSessions[curIdx];
      if (!activeSession) return;

      if (e.key === "Enter" && !isButtonFocused) {
        e.preventDefault();
        setKeyboardNavActive(true);
        void invoke<FocusOutcome>("cmd_jump_to_session", {
          sessionId: activeSession.session_id,
        }).then((outcome) => {
          if (outcome === "not_found") {
            flashKbdNotice(`未找到 ${activeSession.project_name} 原窗口`);
          }
        });
        return;
      }

      if (e.key === " " && !isButtonFocused) {
        e.preventDefault();
        setKeyboardNavActive(true);
        setSelectedId(activeSession.session_id);
        setExpandedMap((prev) => ({
          ...prev,
          [activeSession.session_id]: !prev[activeSession.session_id],
        }));
        return;
      }

      if (e.key === "c" || e.key === "C") {
        e.preventDefault();
        setKeyboardNavActive(true);
        void invoke<string>("cmd_export_handoff_markdown", {
          sessionId: activeSession.session_id,
        })
          .then((md) => copyTextToClipboard(md))
          .then((ok) => {
            flashKbdNotice(
              ok
                ? `已复制 ${activeSession.project_name} 摘要`
                : "复制剪贴板失败",
            );
          })
          .catch(() => flashKbdNotice("导出摘要失败"));
      }
    };

    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [
    tab,
    navigableSessions,
    effectiveSelectedId,
    keyboardNavActive,
    isFullscreen,
  ]);

  const togglePillVisibility = async () => {
    try {
      const vis = await invoke<boolean>("cmd_toggle_pill");
      setPillVisible(vis);
    } catch {
      // Ignore error
    }
  };

  const handleToggleSessionExpand = (sessionId: string, open: boolean) => {
    setExpandedMap((prev) => ({ ...prev, [sessionId]: open }));
  };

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

  const toggleFullscreen = async () => {
    try {
      const fs = await invoke<boolean>("cmd_toggle_drawer_fullscreen");
      setIsFullscreen(Boolean(fs));
    } catch {
      // Ignore error
    }
  };

  const isWideFloating =
    !isFullscreen && (settings.drawer_width ?? 444) >= 720;

  const toggleSizePreset = async () => {
    const nextPreset = isWideFloating ? "compact" : "wide";
    try {
      const saved = await invoke<AppSettings>("cmd_set_drawer_size_preset", {
        preset: nextPreset,
      });
      onSettingsChange(saved);
    } catch {
      // Ignore error
    }
  };

  const beginResize = (
    dir:
      | "East"
      | "West"
      | "North"
      | "South"
      | "NorthEast"
      | "NorthWest"
      | "SouthEast"
      | "SouthWest",
  ) => {
    if (isFullscreen) return;
    void getCurrentWindow().startResizeDragging(dir);
  };

  const handleHeaderDoubleClick = (e: MouseEvent<HTMLElement>) => {
    if ((e.target as HTMLElement).closest("button")) return;
    void toggleFullscreen();
  };

  const actionTotal = counts.waiting_action + counts.error;
  const dragAttr = isFullscreen ? undefined : true;

  return (
    <div className={isFullscreen ? "relative h-screen w-screen p-0" : "relative h-screen w-screen p-1.5"}>
      {/* 8-Direction Edge & Corner Resize Hit Zones when floating */}
      {!isFullscreen && (
        <>
          <div
            onPointerDown={() => beginResize("North")}
            className="absolute inset-x-3 top-0 z-30 h-2 cursor-ns-resize"
          />
          <div
            onPointerDown={() => beginResize("South")}
            className="absolute inset-x-3 bottom-0 z-30 h-2 cursor-ns-resize"
          />
          <div
            onPointerDown={() => beginResize("West")}
            className="absolute inset-y-3 left-0 z-30 w-2 cursor-ew-resize"
          />
          <div
            onPointerDown={() => beginResize("East")}
            className="absolute inset-y-3 right-0 z-30 w-2 cursor-ew-resize"
          />
          <div
            onPointerDown={() => beginResize("NorthWest")}
            className="absolute left-0 top-0 z-40 h-3.5 w-3.5 cursor-nwse-resize"
          />
          <div
            onPointerDown={() => beginResize("NorthEast")}
            className="absolute right-0 top-0 z-40 h-3.5 w-3.5 cursor-nesw-resize"
          />
          <div
            onPointerDown={() => beginResize("SouthWest")}
            className="absolute bottom-0 left-0 z-40 h-3.5 w-3.5 cursor-nesw-resize"
          />
          <div
            onPointerDown={() => beginResize("SouthEast")}
            className="absolute bottom-0 right-0 z-40 h-4 w-4 cursor-nwse-resize"
          />
        </>
      )}

      <div
        className={`hud-shell relative flex h-full w-full flex-col overflow-hidden ${
          isFullscreen ? "rounded-none" : "rounded-xl"
        }`}
        style={{
          background: isFullscreen ? "var(--shell-solid)" : "var(--shell)",
          border: isFullscreen ? "none" : "1px solid var(--rim)",
          boxShadow: isFullscreen ? "none" : "var(--drawer-shadow)",
          color: "var(--ink)",
        }}
      >
        {/* Compact 40px Header */}
        <header
          data-tauri-drag-region={dragAttr}
          onDoubleClick={handleHeaderDoubleClick}
          className="flex h-10 shrink-0 select-none items-center justify-between px-3.5"
          style={{ borderBottom: "1px solid var(--hairline)" }}
        >
          <div data-tauri-drag-region={dragAttr} className="flex items-center gap-2">
            <TrackaRadarIcon size={15} />
            <h1
              data-tauri-drag-region={dragAttr}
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
              onClick={() => void toggleSizePreset()}
              className="font-mono-tabular h-6.5 cursor-pointer rounded-md px-1.5 text-[10.5px] transition-colors hover:bg-[var(--hover)]"
              style={{
                color: isWideFloating ? "var(--accent)" : "var(--ink-2)",
                background: isWideFloating ? "var(--accent-soft)" : "transparent",
                border: `1px solid ${isWideFloating ? "var(--accent-border)" : "var(--hairline)"}`,
              }}
              title={
                isWideFloating
                  ? "恢复紧凑尺寸 (444×584)，也可直接拖拽任意边框自由调节大小"
                  : "切换双栏宽屏看板 (860×680)，也可直接拖拽任意边框自由调节大小"
              }
              aria-label={isWideFloating ? "恢复紧凑尺寸" : "切换宽屏看板"}
            >
              {isWideFloating ? "紧凑" : "宽屏"}
            </button>
            <button
              type="button"
              onClick={() => void toggleFullscreen()}
              className="flex h-6.5 w-6.5 cursor-pointer items-center justify-center rounded-md transition-colors hover:bg-[var(--hover)]"
              style={{
                color: isFullscreen ? "var(--accent)" : "var(--ink-2)",
                background: isFullscreen ? "var(--accent-soft)" : "transparent",
              }}
              title={
                isFullscreen
                  ? `还原浮动窗口 (${fullscreenHotkeyHint()} / Esc / 双击标题栏)`
                  : `全屏展开看板 (${fullscreenHotkeyHint()} / 双击标题栏)`
              }
              aria-label={isFullscreen ? "还原浮动窗口" : "全屏展开看板"}
            >
              {isFullscreen ? <RestoreIcon size={13} /> : <MaximizeIcon size={13} />}
            </button>
            <button
              type="button"
              onClick={() => void togglePillVisibility()}
              className="flex h-6.5 w-6.5 cursor-pointer items-center justify-center rounded-md transition-colors hover:bg-[var(--hover)]"
              style={{
                color: pillVisible ? "var(--ink-2)" : "var(--st-wait)",
                background: pillVisible ? "transparent" : "var(--st-wait-soft)",
              }}
              title={
                pillVisible
                  ? `隐藏桌面悬浮胶囊${settings.hotkey_toggle_pill ? ` (${formatHotkeyDisplay(settings.hotkey_toggle_pill)})` : ""}`
                  : `显示桌面悬浮胶囊${settings.hotkey_toggle_pill ? ` (${formatHotkeyDisplay(settings.hotkey_toggle_pill)})` : `（免${traySurfaceLabel()}一键召回）`}`
              }
              aria-label={pillVisible ? "隐藏悬浮胶囊" : "显示悬浮胶囊"}
            >
              <PillCapsuleIcon size={13} hidden={!pillVisible} />
            </button>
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

        {/* Segmented 4-Tab Navigation */}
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
                ["usage", "用量"],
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
                : tab === "usage"
                  ? "本地账本"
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
                    ref={searchInputRef}
                    type="text"
                    value={query}
                    onChange={(e) => setQuery(e.target.value)}
                    placeholder="搜索项目、分支、目标... (按 / 聚焦)"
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
                <WorkspaceGroupList
                  sessions={filteredSessions}
                  nowMs={nowMs}
                  selectedSessionId={
                    keyboardNavActive ? effectiveSelectedId : null
                  }
                  expandedMap={expandedMap}
                  collapsedMap={collapsedGroups}
                  onToggleGroup={(groupKey) =>
                    setCollapsedGroups((prev) => ({
                      ...prev,
                      [groupKey]: !prev[groupKey],
                    }))
                  }
                  onToggleExpand={handleToggleSessionExpand}
                  onSelectSession={(sid) => {
                    setSelectedId(sid);
                    setKeyboardNavActive(false);
                  }}
                  indexById={indexById}
                  contextWarnTokens={settings.context_warn_tokens || 120_000}
                  contextCriticalTokens={
                    settings.context_critical_tokens || 160_000
                  }
                  llmEnabled={Boolean(settings.llm_mode && settings.llm_mode !== "off")}
                />
              ) : (
                <div className="session-grid">
                  {filteredSessions.map((s, idx) => (
                    <SessionCard
                      key={s.session_id}
                      session={s}
                      nowMs={nowMs}
                      enableViewTransition
                      isSelected={
                        keyboardNavActive && effectiveSelectedId === s.session_id
                      }
                      isExpanded={Boolean(expandedMap[s.session_id])}
                      onToggleExpand={(open) =>
                        handleToggleSessionExpand(s.session_id, open)
                      }
                      onSelect={() => {
                        setSelectedId(s.session_id);
                        setKeyboardNavActive(false);
                      }}
                      shortcutNumber={idx < 9 ? idx + 1 : null}
                      contextWarnTokens={settings.context_warn_tokens || 120_000}
                      contextCriticalTokens={
                        settings.context_critical_tokens || 160_000
                      }
                      llmEnabled={Boolean(settings.llm_mode && settings.llm_mode !== "off")}
                    />
                  ))}
                </div>
              )}
            </main>
          </>
        ) : tab === "history" ? (
          <main className="min-h-0 flex-1 overflow-hidden">
            <HistoryTimelineView
              liveSignal={sessionsRev}
              llmEnabled={Boolean(settings.llm_mode && settings.llm_mode !== "off")}
            />
          </main>
        ) : tab === "usage" ? (
          <main className="min-h-0 flex-1 overflow-hidden">
            <UsageAnalyticsView
              liveSignal={sessionsRev}
              llmEnabled={Boolean(settings.llm_mode && settings.llm_mode !== "off")}
              onReportLoaded={(rep) => setTodayUsage(rep.today_quick)}
            />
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
          className="font-mono-tabular flex h-7 shrink-0 items-center justify-between gap-2 px-3.5 text-[10px]"
          style={{
            background: "var(--well)",
            borderTop: "1px solid var(--hairline)",
            color: "var(--ink-3)",
          }}
        >
          <span className="truncate">
            {kbdFeedback ? (
              <span style={{ color: "var(--st-done)" }}>{kbdFeedback}</span>
            ) : (
              <>
                {stats ? `${stats.host}:${stats.port}` : "127.0.0.1"}
                {settings.hotkey_toggle_drawer
                  ? ` · ${formatHotkeyDisplay(settings.hotkey_toggle_drawer)} 抽屉`
                  : ""}
                {settings.hotkey_instant_jump
                  ? ` · ${formatHotkeyDisplay(settings.hotkey_instant_jump)} 秒跳`
                  : ""}
              </>
            )}
          </span>
          <div className="flex shrink-0 items-center gap-2">
            <button
              type="button"
              onClick={() => setTab("usage")}
              className="shrink-0 cursor-pointer transition-colors hover:text-[var(--ink)]"
              title="点击查看跨平台 Token 消耗与缓存效率"
            >
              {todayUsage && todayUsage.total_tokens > 0
                ? `今日 ${formatTokenCompact(todayUsage.total_tokens, todayUsage.has_estimated)} tok · 缓 ${Math.round(todayUsage.cache_hit_pct)}%`
                : "今日 0 tok · 用量"}
            </button>
            {!isFullscreen && (
              <span
                onPointerDown={(e) => {
                  e.stopPropagation();
                  beginResize("SouthEast");
                }}
                className="flex h-4 w-4 cursor-nwse-resize items-center justify-center opacity-55 transition-opacity hover:opacity-100"
                style={{ color: "var(--ink-3)" }}
                title="按住拖拽调整看板尺寸"
                aria-hidden="true"
              >
                <ResizeGripIcon size={11} />
              </span>
            )}
          </div>
        </footer>
      </div>
    </div>
  );
}
