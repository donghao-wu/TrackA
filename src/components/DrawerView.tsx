import { useEffect, useMemo, useRef, useState, type MouseEvent } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import {
  formatTokenCompact,
  getSessionDisplayTitle,
  isActionableSession,
  isRunningSession,
  type AppSettings,
  type CrossSessionSynthesis,
  type FocusOutcome,
  type IngestStatsSnapshot,
  type PendingApprovalView,
  type SessionRecord,
  type SessionSummaryCounts,
  type UsageReportPayload,
  type UsageTotals,
  type WorkspaceBriefSnapshot,
} from "../types";
import { copyTextToClipboard } from "../utils/clipboard";
import { CrossSessionSynthesisPanel } from "./CrossSessionSynthesisPanel";
import { DecisionQueueView } from "./DecisionQueueView";
import {
  createNativeHoverController,
  type NativeHoverPayload,
} from "../utils/nativeHover";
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
  SparklesIcon,
  TrackaRadarIcon,
} from "./Icons";
import { HudTooltip } from "./HudTooltip";
import { SessionCard } from "./SessionCard";
import { SlidingSegmented, SlidingTabBar } from "./SlidingTabs";
import { UsageAnalyticsView } from "./UsageAnalyticsView";
import {
  buildWorkspaceGroups,
  normalizeWorkspaceKey,
  WorkspaceGroupList,
} from "./WorkspaceGroupList";

type FilterMode = "all" | "action" | "running" | "done" | "archived";
type ViewMode = "flat" | "grouped";

function childSortWeight(s: SessionRecord): number {
  if (isActionableSession(s)) return 3;
  if (isRunningSession(s)) return 2;
  if (s.status === "COMPLETED") return 1;
  return 0;
}

function partitionSessionTree(list: SessionRecord[]): {
  roots: SessionRecord[];
  childrenByParent: Map<string, SessionRecord[]>;
} {
  const roots: SessionRecord[] = [];
  const byId = new Map<string, SessionRecord>();
  for (const s of list) {
    byId.set(s.session_id, s);
    if (!s.parent_session_id) {
      roots.push(s);
    }
  }
  const rootSet = new Set(roots.map((r) => r.session_id));
  const childrenByParent = new Map<string, SessionRecord[]>();

  for (const s of list) {
    if (!s.parent_session_id) continue;
    let anchor = s.parent_session_id;
    const visited = new Set<string>([s.session_id]);
    while (!rootSet.has(anchor)) {
      if (visited.has(anchor)) break;
      visited.add(anchor);
      const parentRec = byId.get(anchor);
      if (!parentRec?.parent_session_id) break;
      anchor = parentRec.parent_session_id;
    }
    if (rootSet.has(anchor)) {
      const bucket = childrenByParent.get(anchor);
      if (bucket) {
        bucket.push(s);
      } else {
        childrenByParent.set(anchor, [s]);
      }
    } else {
      // Orphan subagent whose parent is absent/archived in this view -> surface as visible root
      roots.push(s);
      rootSet.add(s.session_id);
    }
  }

  for (const children of childrenByParent.values()) {
    children.sort(
      (a, b) =>
        childSortWeight(b) - childSortWeight(a) ||
        b.last_heartbeat_at_ms - a.last_heartbeat_at_ms,
    );
  }

  return { roots, childrenByParent };
}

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
  const [pulsedSessionId, setPulsedSessionId] = useState<string | null>(null);
  const [historyExternalProject, setHistoryExternalProject] = useState<string | null>(null);
  const [workspaceBriefsList, setWorkspaceBriefsList] = useState<WorkspaceBriefSnapshot[]>([]);
  const [pendingApprovals, setPendingApprovals] = useState<PendingApprovalView[]>([]);
  const [multiSelectMode, setMultiSelectMode] = useState(false);
  const [selectedMultiIds, setSelectedMultiIds] = useState<Set<string>>(() => new Set());
  const [activeSynthesis, setActiveSynthesis] = useState<CrossSessionSynthesis | null>(null);
  const [synthesisLoading, setSynthesisLoading] = useState(false);
  const [recentSyntheses, setRecentSyntheses] = useState<CrossSessionSynthesis[]>([]);
  const [decisionQueueOpen, setDecisionQueueOpen] = useState(false);
  const searchInputRef = useRef<HTMLInputElement | null>(null);
  const shellRef = useRef<HTMLDivElement | null>(null);
  const sessionsRef = useRef<SessionRecord[]>(sessions);
  sessionsRef.current = sessions;
  const motionLevelRef = useRef(settings.motion_level);
  motionLevelRef.current = settings.motion_level;

  // macOS fallback hover bridge when drawer is visible while NSApp is inactive (e.g. pinned mode)
  useEffect(() => {
    const controller = createNativeHoverController({ dispatchMouseEvents: true });
    let unlisten: (() => void) | null = null;
    void listen<NativeHoverPayload>("drawer:native_hover", (ev) => {
      if (ev.payload.hovered) {
        controller.update(ev.payload.x, ev.payload.y);
      } else {
        controller.clear();
      }
    }).then((fn) => {
      unlisten = fn;
    });
    return () => {
      controller.clear();
      if (unlisten) unlisten();
    };
  }, []);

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
    void invoke<PendingApprovalView[]>("cmd_list_pending_approvals")
      .then((list) => {
        if (Array.isArray(list)) setPendingApprovals(list);
      })
      .catch(() => {});
    const unlistenApprovals = listen<PendingApprovalView[]>("approvals:updated", (event) => {
      if (Array.isArray(event.payload)) {
        setPendingApprovals(event.payload);
      }
    });
    void invoke<CrossSessionSynthesis[]>("cmd_list_recent_syntheses", { limit: 10 })
      .then((list) => {
        if (Array.isArray(list)) setRecentSyntheses(list);
      })
      .catch(() => {});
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
    const unlistenShown = listen<number>("drawer:shown", () => {
      const reduced =
        motionLevelRef.current === "off" ||
        (typeof window !== "undefined" &&
          window.matchMedia("(prefers-reduced-motion: reduce)").matches);
      if (reduced) return;
      shellRef.current?.animate?.(
        [
          { opacity: 0.92, transform: "translate3d(0, -3px, 0) scale(0.992)" },
          { opacity: 1, transform: "translate3d(0, 0, 0) scale(1)" },
        ],
        {
          duration: 180,
          easing: "cubic-bezier(0.22, 1, 0.36, 1)",
        },
      );
    });
    const unlistenFocusSession = listen<string>("drawer:focus_session", (event) => {
      const rawId = event.payload;
      if (!rawId) return;
      const curList = sessionsRef.current;
      const byId = new Map(curList.map((s) => [s.session_id, s]));
      let targetRec = byId.get(rawId);
      if (targetRec?.parent_session_id) {
        const visited = new Set<string>([targetRec.session_id]);
        let cur = targetRec;
        while (cur.parent_session_id && !visited.has(cur.parent_session_id)) {
          const parent = byId.get(cur.parent_session_id);
          if (!parent) break;
          visited.add(parent.session_id);
          cur = parent;
        }
        targetRec = cur;
      }
      const targetId = targetRec?.session_id ?? rawId;
      if (targetRec) {
        const wsKey = normalizeWorkspaceKey(targetRec);
        setCollapsedGroups((prev) =>
          prev[wsKey] ? { ...prev, [wsKey]: false } : prev,
        );
      }
      setTab("sessions");
      setFilter("all");
      setQuery("");
      setSelectedId(targetId);
      setKeyboardNavActive(true);
      setExpandedMap((prev) => ({ ...prev, [targetId]: true }));
      setPulsedSessionId(targetId);
      window.setTimeout(() => {
        setPulsedSessionId((cur) => (cur === targetId ? null : cur));
      }, 1000);
    });
    return () => {
      void unlistenPill.then((u) => u());
      void unlistenFs.then((u) => u());
      void unlistenApprovals.then((u) => u());
      void unlistenTab.then((u) => u());
      void unlistenShown.then((u) => u());
      void unlistenFocusSession.then((u) => u());
    };
  }, []);

  // Keep zero-token Workspace Situation Cards & File Collision Radar fresh as sessions evolve
  useEffect(() => {
    const timer = window.setTimeout(() => {
      void invoke<WorkspaceBriefSnapshot[]>("cmd_get_workspace_briefs")
        .then((briefs) => {
          if (Array.isArray(briefs)) setWorkspaceBriefsList(briefs);
        })
        .catch(() => {});
    }, 180);
    return () => window.clearTimeout(timer);
  }, [sessionsRev, tab]);

  const workspaceBriefsMap = useMemo(() => {
    const m = new Map<string, WorkspaceBriefSnapshot>();
    for (const b of workspaceBriefsList) {
      m.set(b.workspace_key, b);
    }
    return m;
  }, [workspaceBriefsList]);

  const approvalsBySession = useMemo(() => {
    const m = new Map<string, PendingApprovalView>();
    for (const a of pendingApprovals) {
      m.set(a.session_id, a);
    }
    return m;
  }, [pendingApprovals]);

  const totalCollisionFiles = useMemo(
    () =>
      workspaceBriefsList.reduce(
        (acc, b) => acc + (b.file_collisions?.length ?? 0),
        0,
      ),
    [workspaceBriefsList],
  );

  const handleResolveApproval = (
    approvalId: string,
    decision: "allow" | "deny" | "fallback",
    reason?: string,
  ) => {
    void invoke("cmd_resolve_pending_approval", {
      approvalId,
      decision,
      reason: reason ?? null,
    }).catch(() => {});
  };

  const handleToggleMultiCheck = (sessionId: string) => {
    if (!multiSelectMode) setMultiSelectMode(true);
    setSelectedMultiIds((prev) => {
      const next = new Set(prev);
      if (next.has(sessionId)) {
        next.delete(sessionId);
      } else {
        next.add(sessionId);
      }
      return next;
    });
  };

  const handleToggleGroupCheck = (sessionIds: string[]) => {
    if (!multiSelectMode) setMultiSelectMode(true);
    setSelectedMultiIds((prev) => {
      const next = new Set(prev);
      const allChecked =
        sessionIds.length > 0 && sessionIds.every((id) => next.has(id));
      for (const id of sessionIds) {
        if (allChecked) next.delete(id);
        else next.add(id);
      }
      return next;
    });
  };

  const runSynthesis = async (
    sessionIds: string[],
    scopeKind: "workspace" | "selection",
    scopeKey: string,
    useLlm: boolean,
    forceRefresh = false,
  ) => {
    if (sessionIds.length === 0 || synthesisLoading) return;
    setSynthesisLoading(true);
    try {
      const res = await invoke<CrossSessionSynthesis>("cmd_synthesize_sessions", {
        sessionIds,
        scopeKind,
        scopeKey,
        useLlm,
        forceRefresh,
      });
      setActiveSynthesis(res);
      void invoke<CrossSessionSynthesis[]>("cmd_list_recent_syntheses", { limit: 10 })
        .then((list) => {
          if (Array.isArray(list)) setRecentSyntheses(list);
        })
        .catch(() => {});
    } catch (err) {
      flashKbdNotice(`跨会话综合失败: ${String(err)}`);
    } finally {
      setSynthesisLoading(false);
    }
  };

  const handleCopyMultiHandoff = async (sessionIds: string[], useLlm: boolean) => {
    if (sessionIds.length === 0) return;
    try {
      await invoke<string>("cmd_export_multi_session_handoff", {
        sessionIds,
        useLlm,
      });
      flashKbdNotice(
        useLlm
          ? `已复制 ${sessionIds.length} 会话 AI 压缩合并接力 Prompt`
          : `已复制 ${sessionIds.length} 会话合并接力 Prompt`,
      );
    } catch (err) {
      flashKbdNotice(`合并接力失败: ${String(err)}`);
    }
  };

  const handleJumpById = (sessionId: string) => {
    void invoke<FocusOutcome>("cmd_jump_to_session", { sessionId })
      .then((outcome) => {
        if (outcome === "not_found") {
          flashKbdNotice("未找到目标窗口，请手动切回对应 IDE 或终端");
        }
      })
      .catch(() => flashKbdNotice("切窗失败"));
  };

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

  const activeTree = useMemo(() => partitionSessionTree(sessions), [sessions]);
  const archivedTree = useMemo(
    () => partitionSessionTree(archivedSessions),
    [archivedSessions],
  );
  const rootSessions = activeTree.roots;
  const currentChildrenByParent =
    filter === "archived"
      ? archivedTree.childrenByParent
      : activeTree.childrenByParent;

  const doneCount = useMemo(
    () => rootSessions.filter((s) => s.status === "COMPLETED").length,
    [rootSessions],
  );

  const filteredSessions = useMemo(() => {
    const q = query.trim().toLowerCase();
    const sourceList = filter === "archived" ? archivedTree.roots : rootSessions;
    const childMap =
      filter === "archived"
        ? archivedTree.childrenByParent
        : activeTree.childrenByParent;
    return sourceList.filter((s) => {
      if (filter === "action") {
        if (!isActionableSession(s)) return false;
      } else if (filter === "running") {
        if (!isRunningSession(s)) return false;
      } else if (filter === "done") {
        if (s.status !== "COMPLETED") return false;
      }

      if (!q) return true;
      const children = childMap.get(s.session_id) ?? [];
      const hay = [
        s.session_title ?? "",
        s.project_name,
        s.git_branch ?? "",
        s.context.goal ?? "",
        s.context.user_note ?? "",
        s.status_reason ?? "",
        ...children.flatMap((c) => [
          c.session_title ?? "",
          c.context.goal ?? "",
          c.context.current_focus ?? "",
          c.context.last_agent_conclusion ?? "",
        ]),
      ]
        .join(" ")
        .toLowerCase();
      return hay.includes(q);
    });
  }, [rootSessions, archivedTree, activeTree, filter, query]);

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

  const actionableSessions = useMemo(
    () =>
      sessions.filter(
        (s) =>
          !s.flags.archived &&
          !s.parent_session_id &&
          (isActionableSession(s) || approvalsBySession.has(s.session_id)),
      ),
    [sessions, approvalsBySession],
  );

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
        if (decisionQueueOpen) {
          e.preventDefault();
          setDecisionQueueOpen(false);
          return;
        }
        if (activeSynthesis) {
          e.preventDefault();
          setActiveSynthesis(null);
          return;
        }
        if (multiSelectMode || selectedMultiIds.size > 0) {
          e.preventDefault();
          setMultiSelectMode(false);
          setSelectedMultiIds(new Set());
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

      // Ctrl/Cmd + (= / - / 0) instant UI typography scale adjustment
      if ((e.ctrlKey || e.metaKey) && !e.altKey) {
        const isZoomIn = e.key === "=" || e.key === "+";
        const isZoomOut = e.key === "-" || e.key === "_";
        const isZoomReset = e.key === "0";
        if (isZoomIn || isZoomOut || isZoomReset) {
          e.preventDefault();
          const order: Array<AppSettings["ui_scale"]> = [
            "compact",
            "comfortable",
            "large",
          ];
          const curIdxScale = Math.max(
            0,
            order.indexOf(settings.ui_scale ?? "comfortable"),
          );
          const nextScale = isZoomReset
            ? "comfortable"
            : isZoomIn
              ? order[Math.min(order.length - 1, curIdxScale + 1)]
              : order[Math.max(0, curIdxScale - 1)];
          const scaleLabel =
            nextScale === "large"
              ? "大字"
              : nextScale === "compact"
                ? "紧凑"
                : "舒适";
          if (nextScale !== settings.ui_scale) {
            void invoke<AppSettings>("cmd_update_settings", {
              settings: { ...settings, ui_scale: nextScale },
            })
              .then((saved) => {
                onSettingsChange(saved);
                flashKbdNotice(`界面字号已切换为：${scaleLabel}`);
              })
              .catch(() => {});
          } else {
            flashKbdNotice(`当前已是${scaleLabel}字号`);
          }
          return;
        }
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

      if (e.key === "q" || e.key === "Q") {
        e.preventDefault();
        setDecisionQueueOpen((v) => !v);
        return;
      }

      if (navigableSessions.length === 0) return;
      const curIdx = Math.max(
        0,
        navigableSessions.findIndex((s) => s.session_id === effectiveSelectedId),
      );

      if (e.key === "ArrowDown" || e.key === "j") {
        e.preventDefault();
        // P0-11: Release focus from any previously clicked button OR `<div role="button">` SessionCard
        // so subsequent Enter/Space strictly acts on the keyboard-highlighted session!
        if (
          document.activeElement instanceof HTMLElement &&
          document.activeElement !== document.body
        ) {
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
        if (
          document.activeElement instanceof HTMLElement &&
          document.activeElement !== document.body
        ) {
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
              flashKbdNotice(`未找到 ${getSessionDisplayTitle(target)} 原窗口`);
            }
          });
        }
        return;
      }

      const isButtonFocused =
        e.target instanceof HTMLButtonElement ||
        (e.target instanceof HTMLElement && e.target.getAttribute("role") === "button");
      const activeSession = navigableSessions[curIdx];
      if (!activeSession) return;

      if (e.key === "Enter" && !isButtonFocused) {
        e.preventDefault();
        setKeyboardNavActive(true);
        void invoke<FocusOutcome>("cmd_jump_to_session", {
          sessionId: activeSession.session_id,
        }).then((outcome) => {
          if (outcome === "not_found") {
            flashKbdNotice(`未找到 ${getSessionDisplayTitle(activeSession)} 原窗口`);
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
                ? `已复制 ${getSessionDisplayTitle(activeSession)} 摘要`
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
    activeSynthesis,
    multiSelectMode,
    selectedMultiIds,
    settings,
    onSettingsChange,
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
    !isFullscreen && (settings.drawer_width ?? 488) >= 720;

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
        ref={shellRef}
        className={`hud-shell drawer-enter relative flex h-full w-full flex-col overflow-hidden ${
          isFullscreen ? "rounded-none" : "rounded-xl"
        }`}
        style={{
          background: isFullscreen ? "var(--shell-solid)" : "var(--shell)",
          border: isFullscreen ? "none" : "1px solid var(--rim)",
          boxShadow: isFullscreen ? "none" : "var(--drawer-shadow)",
          color: "var(--ink)",
        }}
      >
        {/* Header */}
        <header
          data-tauri-drag-region={dragAttr}
          onDoubleClick={handleHeaderDoubleClick}
          className="flex h-11 shrink-0 select-none items-center justify-between px-4"
          style={{ borderBottom: "1px solid var(--hairline)" }}
        >
          <div data-tauri-drag-region={dragAttr} className="flex items-center gap-2">
            <TrackaRadarIcon size={16} />
            <h1
              data-tauri-drag-region={dragAttr}
              className="text-hud-lg font-semibold tracking-tight"
              style={{ color: "var(--ink)" }}
            >
              TrackA
            </h1>
            <span
              className="font-mono-tabular text-hud-xs rounded px-1.5 py-px"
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
            <HudTooltip
              placement="bottom"
              content={
                isWideFloating
                  ? "恢复舒适单栏 (488×628)，也可拖拽任意边框自由调节"
                  : "切换双栏宽屏看板 (900×700)，也可拖拽任意边框自由调节"
              }
            >
              <button
                type="button"
                onClick={() => void toggleSizePreset()}
                className="hud-btn font-mono-tabular text-hud-xs h-7 cursor-pointer rounded-md px-2"
                style={{
                  color: isWideFloating ? "var(--accent)" : "var(--ink-2)",
                  background: isWideFloating ? "var(--accent-soft)" : "transparent",
                  border: `1px solid ${isWideFloating ? "var(--accent-border)" : "var(--hairline)"}`,
                }}
                aria-label={isWideFloating ? "恢复舒适单栏" : "切换宽屏看板"}
              >
                {isWideFloating ? "单栏" : "宽屏"}
              </button>
            </HudTooltip>
            <HudTooltip
              placement="bottom"
              content={
                isFullscreen
                  ? `还原浮动窗口 (${fullscreenHotkeyHint()} / Esc / 双击标题栏)`
                  : `全屏展开看板 (${fullscreenHotkeyHint()} / 双击标题栏)`
              }
            >
              <button
                type="button"
                onClick={() => void toggleFullscreen()}
                className="hud-icon-btn flex h-6.5 w-6.5 cursor-pointer items-center justify-center rounded-md"
                style={{
                  color: isFullscreen ? "var(--accent)" : "var(--ink-2)",
                  background: isFullscreen ? "var(--accent-soft)" : "transparent",
                }}
                aria-label={isFullscreen ? "还原浮动窗口" : "全屏展开看板"}
              >
                {isFullscreen ? <RestoreIcon size={13} /> : <MaximizeIcon size={13} />}
              </button>
            </HudTooltip>
            <HudTooltip
              placement="bottom"
              content={
                pillVisible
                  ? `隐藏桌面悬浮胶囊${settings.hotkey_toggle_pill ? ` (${formatHotkeyDisplay(settings.hotkey_toggle_pill)})` : ""}`
                  : `显示桌面悬浮胶囊${settings.hotkey_toggle_pill ? ` (${formatHotkeyDisplay(settings.hotkey_toggle_pill)})` : `（免${traySurfaceLabel()}一键召回）`}`
              }
            >
              <button
                type="button"
                onClick={() => void togglePillVisibility()}
                className="hud-icon-btn flex h-6.5 w-6.5 cursor-pointer items-center justify-center rounded-md"
                style={{
                  color: pillVisible ? "var(--ink-2)" : "var(--st-wait)",
                  background: pillVisible ? "transparent" : "var(--st-wait-soft)",
                }}
                aria-label={pillVisible ? "隐藏悬浮胶囊" : "显示悬浮胶囊"}
              >
                <PillCapsuleIcon size={13} hidden={!pillVisible} />
              </button>
            </HudTooltip>
            <HudTooltip
              placement="bottom"
              content={settings.dnd ? "勿扰模式已开启（点击恢复提醒）" : "开启全局勿扰模式"}
            >
              <button
                type="button"
                onClick={() => void toggleDnd()}
                className="hud-icon-btn flex h-6.5 w-6.5 cursor-pointer items-center justify-center rounded-md"
                style={{
                  color: settings.dnd ? "var(--st-wait)" : "var(--ink-2)",
                  background: settings.dnd ? "var(--st-wait-soft)" : "transparent",
                }}
                aria-label="切换勿扰模式"
              >
                {settings.dnd ? <BellOffIcon size={13} /> : <BellIcon size={13} />}
              </button>
            </HudTooltip>
            <HudTooltip
              placement="bottom"
              content={pinnedOpen ? "已固定抽屉（失焦不自动隐藏）" : "固定抽屉"}
            >
              <button
                type="button"
                onClick={togglePinDrawer}
                className="hud-icon-btn flex h-6.5 w-6.5 cursor-pointer items-center justify-center rounded-md"
                style={{
                  color: pinnedOpen ? "var(--accent)" : "var(--ink-2)",
                  background: pinnedOpen ? "var(--accent-soft)" : "transparent",
                }}
                aria-label="固定抽屉"
              >
                <PinIcon size={13} />
              </button>
            </HudTooltip>
            <HudTooltip placement="bottom" content="隐藏抽屉 (Esc)">
              <button
                type="button"
                onClick={() => void invoke("cmd_hide_drawer")}
                className="hud-btn font-mono-tabular text-hud-xs cursor-pointer rounded px-2 py-0.5"
                style={{
                  background: "var(--well)",
                  border: "1px solid var(--hairline)",
                  color: "var(--ink-3)",
                }}
              >
                Esc
              </button>
            </HudTooltip>
          </div>
        </header>

        {/* Segmented 4-Tab Navigation with Smooth Sliding Inkbar */}
        <nav
          className="flex h-10 shrink-0 items-center justify-between px-4"
          style={{ borderBottom: "1px solid var(--hairline)" }}
          aria-label="主导航"
        >
          <SlidingTabBar
            items={[
              { id: "sessions", label: "活跃" },
              { id: "history", label: "历史" },
              { id: "usage", label: "用量" },
              { id: "settings", label: "接入" },
            ]}
            activeId={tab}
            onChange={setTab}
          />

          <span
            className="font-mono-tabular text-hud-xs"
            style={{ color: "var(--ink-3)" }}
          >
            {tab === "sessions"
              ? `${rootSessions.length} 会话`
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
              className="shrink-0 space-y-2.5 px-4 py-2.5"
              style={{ borderBottom: "1px solid var(--hairline)" }}
            >
              <div className="flex items-center gap-2">
                <div className="relative flex min-w-0 flex-1 items-center">
                  <SearchIcon
                    size={13}
                    className="pointer-events-none absolute left-2.5 text-[var(--ink-3)]"
                  />
                  <input
                    ref={searchInputRef}
                    type="text"
                    value={query}
                    onChange={(e) => setQuery(e.target.value)}
                    placeholder="搜索会话名、项目、分支、目标... (按 / 聚焦)"
                    className="text-hud-sm h-8 w-full rounded-md pl-8 pr-2.5 outline-none transition-colors focus:border-[var(--accent-border)]"
                    style={{
                      background: "var(--well)",
                      border: "1px solid var(--hairline)",
                      color: "var(--ink)",
                    }}
                  />
                </div>

                <SlidingSegmented
                  items={[
                    { id: "flat" as ViewMode, label: "列表" },
                    { id: "grouped" as ViewMode, label: "仓库" },
                  ]}
                  value={viewMode}
                  onChange={changeViewMode}
                />

                <HudTooltip
                  content="多选任意会话合成全景摘要或合并接力 Prompt（也可按住 Shift 点击会话行）"
                  placement="bottom"
                >
                  <button
                    type="button"
                    onClick={() => {
                      if (multiSelectMode) {
                        setMultiSelectMode(false);
                        setSelectedMultiIds(new Set());
                      } else {
                        setMultiSelectMode(true);
                      }
                    }}
                    className="hud-btn text-hud-xs h-8 shrink-0 cursor-pointer rounded-md px-2.5 font-medium"
                    style={{
                      background: multiSelectMode ? "var(--accent-soft)" : "var(--well)",
                      border: `1px solid ${multiSelectMode ? "var(--accent-border)" : "var(--hairline)"}`,
                      color: multiSelectMode ? "var(--accent)" : "var(--ink-2)",
                    }}
                  >
                    {multiSelectMode ? "退出多选" : "多选"}
                  </button>
                </HudTooltip>
              </div>

              <div className="text-hud-xs flex flex-wrap items-center gap-1.5">
                {totalCollisionFiles > 0 && (
                  <HudTooltip
                    content="有工作区存在多 Agent 同时修改相同文件，点击切换仓库视图查看碰撞雷达"
                    placement="bottom"
                  >
                    <button
                      type="button"
                      onClick={() => changeViewMode("grouped")}
                      className="hud-chip inline-flex h-6.5 cursor-pointer items-center gap-1 rounded px-2 font-medium"
                      style={{
                        background: "var(--st-wait-soft)",
                        border: "1px solid var(--st-wait-border)",
                        color: "var(--st-wait)",
                      }}
                    >
                      <span>碰撞 · {totalCollisionFiles}</span>
                    </button>
                  </HudTooltip>
                )}
                {(
                  [
                    ["all", "全部", rootSessions.length, null],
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
                      className="hud-chip inline-flex h-6.5 cursor-pointer items-center gap-1.5 rounded px-2.5"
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
                          className="font-mono-tabular text-hud-2xs"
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

            {/* Cross-Session Synthesis Panel (Workspace Situation / Multi-Select Synthesis) */}
            {activeSynthesis && (
              <div className="shrink-0">
                <CrossSessionSynthesisPanel
                  synthesis={activeSynthesis}
                  loading={synthesisLoading}
                  llmEnabled={Boolean(settings.llm_mode && settings.llm_mode !== "off")}
                  nowMs={nowMs}
                  recentList={recentSyntheses}
                  onSelectRecent={(item) => setActiveSynthesis(item)}
                  onRefresh={(useLlm, force) =>
                    void runSynthesis(
                      activeSynthesis.session_ids,
                      activeSynthesis.scope_kind === "workspace"
                        ? "workspace"
                        : "selection",
                      activeSynthesis.scope_key,
                      useLlm,
                      force,
                    )
                  }
                  onJumpSession={handleJumpById}
                  onClose={() => setActiveSynthesis(null)}
                />
              </div>
            )}

            {/* Compact Actionable Decision Queue Entry Banner (v0.5 M1) */}
            {!decisionQueueOpen && actionableSessions.length >= 1 && (
              <div
                className="flex shrink-0 items-center justify-between gap-2 px-4 py-1.5"
                style={{
                  background: "var(--st-wait-soft)",
                  borderBottom: "1px solid var(--st-wait-border)",
                }}
              >
                <div className="flex min-w-0 items-center gap-2">
                  <span className="led-dot led-wait shrink-0" />
                  <span
                    className="text-hud-xs truncate font-medium"
                    style={{ color: "var(--st-wait)" }}
                  >
                    {actionableSessions.length} 项会话等待决策（审批 / 回复 / 异常）
                  </span>
                </div>
                <button
                  type="button"
                  onClick={() => setDecisionQueueOpen(true)}
                  className="hud-btn text-hud-2xs h-6 shrink-0 cursor-pointer rounded px-2.5 font-medium"
                  style={{
                    background: "var(--shell-solid)",
                    border: "1px solid var(--st-wait-border)",
                    color: "var(--ink)",
                  }}
                >
                  集中决策 (q)
                </button>
              </div>
            )}

            {/* Session List, Decision Queue or Workspace Grouped View */}
            <main className="hud-scroller min-h-0 flex-1">
              {decisionQueueOpen ? (
                <DecisionQueueView
                  sessions={actionableSessions}
                  approvalsBySession={approvalsBySession}
                  nowMs={nowMs}
                  quickReplyPresets={settings.quick_reply_presets}
                  onResolveApproval={handleResolveApproval}
                  onClose={() => setDecisionQueueOpen(false)}
                />
              ) : filteredSessions.length === 0 ? (
                <div
                  className="text-hud-sm flex h-full flex-col items-center justify-center px-6 text-center"
                  style={{ color: "var(--ink-2)" }}
                >
                  <p style={{ color: "var(--ink)" }}>
                    {rootSessions.length === 0 ? "暂无活跃会话" : "无匹配结果"}
                  </p>
                  {rootSessions.length === 0 && (
                    <button
                      type="button"
                      onClick={() => setTab("settings")}
                      className="text-hud-xs mt-2.5 cursor-pointer rounded-md px-3.5 py-1.5 transition-opacity hover:opacity-90"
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
                  workspaceBriefs={workspaceBriefsMap}
                  childrenByParent={currentChildrenByParent}
                  nowMs={nowMs}
                  selectedSessionId={
                    keyboardNavActive ? effectiveSelectedId : null
                  }
                  pulsedSessionId={pulsedSessionId}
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
                  selectable={multiSelectMode}
                  selectedIds={selectedMultiIds}
                  onToggleCheck={handleToggleMultiCheck}
                  onToggleGroupCheck={handleToggleGroupCheck}
                  onSynthesizeWorkspace={(wsKey, sids, useLlm) =>
                    void runSynthesis(sids, "workspace", wsKey, useLlm, false)
                  }
                  onJumpSession={handleJumpById}
                  quickReplyPresets={settings.quick_reply_presets}
                  approvalsBySession={approvalsBySession}
                  onResolveApproval={handleResolveApproval}
                />
              ) : (
                <div className="session-grid">
                  {filteredSessions.map((s, idx) => (
                    <SessionCard
                      key={s.session_id}
                      session={s}
                      childSessions={currentChildrenByParent.get(s.session_id)}
                      nowMs={nowMs}
                      enableViewTransition
                      isSelected={
                        keyboardNavActive && effectiveSelectedId === s.session_id
                      }
                      isPulsed={pulsedSessionId === s.session_id}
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
                      selectable={multiSelectMode}
                      checked={selectedMultiIds.has(s.session_id)}
                      onToggleCheck={handleToggleMultiCheck}
                      quickReplyPresets={settings.quick_reply_presets}
                      pendingApproval={approvalsBySession.get(s.session_id) ?? null}
                      onResolveApproval={handleResolveApproval}
                    />
                  ))}
                </div>
              )}
            </main>
          </>
        ) : tab === "history" ? (
          <main className="flex min-h-0 flex-1 flex-col overflow-hidden">
            {activeSynthesis && (
              <div className="shrink-0">
                <CrossSessionSynthesisPanel
                  synthesis={activeSynthesis}
                  loading={synthesisLoading}
                  llmEnabled={Boolean(settings.llm_mode && settings.llm_mode !== "off")}
                  nowMs={nowMs}
                  recentList={recentSyntheses}
                  onSelectRecent={(item) => setActiveSynthesis(item)}
                  onRefresh={(useLlm, force) =>
                    void runSynthesis(
                      activeSynthesis.session_ids,
                      activeSynthesis.scope_kind === "workspace"
                        ? "workspace"
                        : "selection",
                      activeSynthesis.scope_key,
                      useLlm,
                      force,
                    )
                  }
                  onJumpSession={handleJumpById}
                  onClose={() => setActiveSynthesis(null)}
                />
              </div>
            )}
            <div className="min-h-0 flex-1 overflow-hidden">
              <HistoryTimelineView
                liveSignal={sessionsRev}
                llmEnabled={Boolean(settings.llm_mode && settings.llm_mode !== "off")}
                externalProjectFilter={historyExternalProject}
                onConsumeExternalProject={() => setHistoryExternalProject(null)}
                selectable={multiSelectMode}
                selectedIds={selectedMultiIds}
                onToggleCheck={handleToggleMultiCheck}
                onToggleMultiSelect={() => {
                  if (multiSelectMode) {
                    setMultiSelectMode(false);
                    setSelectedMultiIds(new Set());
                  } else {
                    setMultiSelectMode(true);
                  }
                }}
              />
            </div>
          </main>
        ) : tab === "usage" ? (
          <main className="min-h-0 flex-1 overflow-hidden">
            <UsageAnalyticsView
              liveSignal={sessionsRev}
              llmEnabled={Boolean(settings.llm_mode && settings.llm_mode !== "off")}
              settings={settings}
              onSettingsChange={onSettingsChange}
              onReportLoaded={(rep) => setTodayUsage(rep.today_quick)}
              onSelectProjectHistory={(projName) => {
                setHistoryExternalProject(projName);
                setTab("history");
              }}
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

        {/* Multi-Select Cross-Session Synthesis Floating Action Bar */}
        {selectedMultiIds.size > 0 && (tab === "sessions" || tab === "history") && (
          <div
            className="flex shrink-0 flex-wrap items-center justify-between gap-2 px-4 py-2"
            style={{
              background: "var(--surface)",
              borderTop: "1px solid var(--accent-border)",
            }}
          >
            <span
              className="font-mono-tabular text-hud-xs font-medium"
              style={{ color: "var(--ink)" }}
            >
              已选 {selectedMultiIds.size} 个会话
            </span>
            <div className="flex flex-wrap items-center gap-1.5">
              <button
                type="button"
                disabled={synthesisLoading}
                onClick={() =>
                  void runSynthesis(
                    Array.from(selectedMultiIds),
                    "selection",
                    "",
                    false,
                    false,
                  )
                }
                className="hud-btn text-hud-xs h-7 cursor-pointer rounded px-2.5 font-medium disabled:opacity-50"
                style={{
                  background: "var(--well)",
                  border: "1px solid var(--hairline)",
                  color: "var(--ink)",
                }}
              >
                {synthesisLoading ? "合成中..." : "全景摘要"}
              </button>
              {Boolean(settings.llm_mode && settings.llm_mode !== "off") && (
                <button
                  type="button"
                  disabled={synthesisLoading}
                  onClick={() =>
                    void runSynthesis(
                      Array.from(selectedMultiIds),
                      "selection",
                      "",
                      true,
                      false,
                    )
                  }
                  className="hud-btn text-hud-xs inline-flex h-7 cursor-pointer items-center gap-1 rounded px-2.5 font-medium disabled:opacity-50"
                  style={{
                    background: "var(--accent-soft)",
                    border: "1px solid var(--accent-border)",
                    color: "var(--accent)",
                  }}
                >
                  <SparklesIcon size={11} />
                  <span>AI 综合</span>
                </button>
              )}
              <button
                type="button"
                onClick={() =>
                  void handleCopyMultiHandoff(Array.from(selectedMultiIds), false)
                }
                className="hud-btn text-hud-xs h-7 cursor-pointer rounded px-2.5 font-medium"
                style={{
                  background: "var(--accent)",
                  color: "var(--accent-fg)",
                }}
              >
                合并接力
              </button>
              <button
                type="button"
                onClick={() => {
                  setSelectedMultiIds(new Set());
                  setMultiSelectMode(false);
                }}
                className="hud-btn text-hud-xs h-7 cursor-pointer rounded px-2"
                style={{
                  background: "transparent",
                  color: "var(--ink-3)",
                }}
              >
                清空
              </button>
            </div>
          </div>
        )}

        {/* Terse Technical Telemetry Footer */}
        <footer
          className="font-mono-tabular text-hud-2xs flex h-8 shrink-0 items-center justify-between gap-2 px-4"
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
            <HudTooltip content="点击查看跨平台 Token 消耗与缓存效率" placement="top">
              <button
                type="button"
                onClick={() => setTab("usage")}
                className="shrink-0 cursor-pointer transition-colors hover:text-[var(--ink)]"
              >
                {todayUsage && todayUsage.total_tokens > 0
                  ? `今日 ${formatTokenCompact(todayUsage.total_tokens, todayUsage.has_estimated)} tok · 缓 ${Math.round(todayUsage.cache_hit_pct)}%`
                  : "今日 0 tok · 用量"}
              </button>
            </HudTooltip>
            {!isFullscreen && (
              <HudTooltip content="按住拖拽调整看板尺寸" placement="top">
                <span
                  onPointerDown={(e) => {
                    e.stopPropagation();
                    beginResize("SouthEast");
                  }}
                  className="flex h-4 w-4 cursor-nwse-resize items-center justify-center opacity-55 transition-opacity hover:opacity-100"
                  style={{ color: "var(--ink-3)" }}
                  aria-hidden="true"
                >
                  <ResizeGripIcon size={11} />
                </span>
              </HudTooltip>
            )}
          </div>
        </footer>
      </div>
    </div>
  );
}
