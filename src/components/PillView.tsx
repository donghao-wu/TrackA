import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type CSSProperties,
  type KeyboardEvent,
  type PointerEvent,
} from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import {
  agentKey,
  formatAgentLabel,
  formatElapsed,
  getSessionDisplayTitle,
  isActionableSession,
  isRunningSession,
  type AppSettings,
  type IngestStatsSnapshot,
  type IslandStageMode,
  type IslandStageResponse,
  type IslandTransitionPayload,
  type PendingApprovalView,
  type PillDockInfo,
  type SessionRecord,
  type SessionSummaryCounts,
} from "../types";
import { AgentLogo, ChevronDownIcon, CloseIcon } from "./Icons";
import {
  avatarMoodColor,
  avatarMoodGlow,
  deriveAvatarMood,
  IslandAvatar,
} from "./IslandAvatars";
import { IslandAlertCard, islandAlertTone } from "./IslandAlertCard";
import { computePeekStageHeight, IslandPeekCard } from "./IslandPeekCard";
import { isMacOS, traySurfaceLabel } from "../utils/platform";
import { playTrackaSound } from "../utils/sound";
import {
  createNativeHoverController,
  type NativeHoverPayload,
} from "../utils/nativeHover";

const DRAG_THRESHOLD_PX = 5;
const MAX_PILL_AGENT_BADGES = 4;
const MAX_ALERT_QUEUE = 8;
const ALERT_STAGE_W = 392;
const ALERT_STAGE_H = 180;
const ALERT_STAGE_EXPANDED_H = 264;
const PEEK_STAGE_W = 344;
const EDGE_EXPANDED_W = 216;
const EDGE_EXPANDED_H = 42;

interface PillAgentGroup {
  key: string;
  agent: SessionRecord["agent"];
  label: string;
  total: number;
  running: number;
  urgent: number;
  doneUnread: number;
}

function shortBlockerVerb(s: SessionRecord): string {
  if (s.status === "ERROR") {
    return s.status_reason ? s.status_reason.slice(0, 18) : "执行异常";
  }
  if (s.status === "WAITING_APPROVAL") {
    const highPrefix = s.risk_level === "high" ? "高危 · " : "";
    if (s.context.last_tool_call) {
      const tool = s.context.last_tool_call.split(/[\s:(]/)[0];
      if (tool) return `${highPrefix}${tool} 审批`;
    }
    return s.risk_level === "high" ? "高危审批" : "待审批";
  }
  if (s.status === "WAITING_INPUT") return "待回复";
  return "待处理";
}

function alertPriority(item: IslandTransitionPayload): number {
  const s = item.session;
  if (s.status === "WAITING_APPROVAL" && s.risk_level === "high") return 5;
  if (s.status === "ERROR") return 4;
  if (s.status === "WAITING_APPROVAL" || s.status === "WAITING_INPUT") return 3;
  if (s.status === "STALLED") return 2;
  if (s.status === "COMPLETED") return 1;
  return 0;
}

function sortAlertQueue(queue: IslandTransitionPayload[]): IslandTransitionPayload[] {
  return [...queue].sort(
    (a, b) => alertPriority(b) - alertPriority(a) || b.timestamp_ms - a.timestamp_ms,
  );
}

export function PillView({
  stats,
  sessions,
  counts,
  settings,
}: {
  stats: IngestStatsSnapshot | null;
  sessions: SessionRecord[];
  counts: SessionSummaryCounts;
  settings: AppSettings;
}) {
  const [nowMs, setNowMs] = useState(() => Date.now());
  const [dockEdge, setDockEdge] = useState<"left" | "right" | "top_center" | null>(
    () =>
      settings.pill_style === "notch_island"
        ? "top_center"
        : settings.pill_style === "edge_dock"
          ? "right"
          : null,
  );
  const [notchWidth, setNotchWidth] = useState(0);
  const [notchHeight, setNotchHeight] = useState(0);
  const [customAvatarUrl, setCustomAvatarUrl] = useState<string | null>(null);
  const [drawerVisible, setDrawerVisible] = useState(false);

  // Dynamic Island expansion & morphing state
  const [stageMode, setStageMode] = useState<IslandStageMode>("resting");
  const [stageGeo, setStageGeo] = useState<IslandStageResponse | null>(null);
  const [expandedVisually, setExpandedVisually] = useState(false);
  const [isHovered, setIsHovered] = useState(false);

  // Alert queue & zero-repaint countdown state
  const [alertQueue, setAlertQueue] = useState<IslandTransitionPayload[]>([]);
  const [activeAlertIdx, setActiveAlertIdx] = useState(0);
  const [countdownDurationMs, setCountdownDurationMs] = useState(0);
  const [countdownFromScale, setCountdownFromScale] = useState(1);
  const [countdownAnimKey, setCountdownAnimKey] = useState("idle");
  const [pendingApprovals, setPendingApprovals] = useState<PendingApprovalView[]>([]);
  const [islandExtraExpanded, setIslandExtraExpanded] = useState(false);
  const [islandInputActive, setIslandInputActive] = useState(false);

  // Rim flash state on any incoming transition (including focus-suppressed pulse)
  const [isRimFlashing, setIsRimFlashing] = useState(false);
  const [rimFlashGlow, setRimFlashGlow] = useState("rgba(56, 189, 248, 0.45)");

  const dragOriginRef = useRef<{ x: number; y: number } | null>(null);
  const isDraggingRef = useRef(false);
  const didDragRef = useRef(false);
  const pointerLeftDuringDragRef = useRef(false);
  const surfaceRef = useRef<HTMLDivElement | null>(null);
  const pendingCollapseReqRef = useRef<number | null>(null);
  const prevHoveredRef = useRef(false);
  const hoverOpenTimerRef = useRef<number | null>(null);
  const hoverCloseTimerRef = useRef<number | null>(null);
  const collapseRestoreTimerRef = useRef<number | null>(null);
  const rimFlashTimerRef = useRef<number | null>(null);
  const stageReqIdRef = useRef(0);
  const settingsRef = useRef(settings);
  settingsRef.current = settings;
  const stageModeRef = useRef(stageMode);
  stageModeRef.current = stageMode;
  const stageGeoRef = useRef(stageGeo);
  stageGeoRef.current = stageGeo;
  const drawerVisibleRef = useRef(drawerVisible);
  drawerVisibleRef.current = drawerVisible;
  const alertQueueRef = useRef(alertQueue);
  alertQueueRef.current = alertQueue;
  const activeAlertIdxRef = useRef(activeAlertIdx);
  activeAlertIdxRef.current = activeAlertIdx;
  const isHoveredRef = useRef(isHovered);
  isHoveredRef.current = isHovered;
  const pillVisibleRef = useRef(true);

  // Remaining alert auto-dismiss ms (single-shot timer, paused while hovered — 0 React interval churn)
  const countdownRemainingRef = useRef<number>(0);
  const countdownTotalRef = useRef<number>(0);
  const countdownStartedAtRef = useRef<number | null>(null);
  const countdownTimerRef = useRef<number | null>(null);
  const countdownGraceSeqRef = useRef<number>(0);

  useEffect(() => {
    const id = window.setInterval(() => setNowMs(Date.now()), 10_000);
    return () => window.clearInterval(id);
  }, []);

  const clearHoverTimers = useCallback(() => {
    if (hoverOpenTimerRef.current !== null) {
      window.clearTimeout(hoverOpenTimerRef.current);
      hoverOpenTimerRef.current = null;
    }
    if (hoverCloseTimerRef.current !== null) {
      window.clearTimeout(hoverCloseTimerRef.current);
      hoverCloseTimerRef.current = null;
    }
  }, []);

  const clearCollapseTimer = useCallback(() => {
    if (collapseRestoreTimerRef.current !== null) {
      window.clearTimeout(collapseRestoreTimerRef.current);
      collapseRestoreTimerRef.current = null;
    }
  }, []);

  // Morph window to expanded stage and spring-grow `.island-surface` from resting size
  const expandStage = useCallback(
    async (mode: Exclude<IslandStageMode, "resting">, width: number, height: number) => {
      clearCollapseTimer();
      const reqId = ++stageReqIdRef.current;
      const alreadyExpanded = stageModeRef.current !== "resting";
      try {
        const res = await invoke<IslandStageResponse>("cmd_set_pill_island_bounds", {
          mode,
          width,
          height,
        });
        if (reqId !== stageReqIdRef.current) return;
        setStageGeo(res);
        setStageMode(mode);
        if (res.dock_edge !== undefined) {
          setDockEdge(res.dock_edge);
        }
        setNotchWidth(res.notch_width ?? 0);
        setNotchHeight(res.notch_height ?? 0);
        if (alreadyExpanded) {
          setExpandedVisually(true);
        } else {
          setExpandedVisually(false);
          window.requestAnimationFrame(() => {
            window.requestAnimationFrame(() => {
              if (reqId === stageReqIdRef.current) {
                setExpandedVisually(true);
              }
            });
          });
        }
      } catch {
        // Backend refused (e.g. hardware cursor already left pill) or window hidden -> clear stale hover
        if (mode === "peek" || mode === "edge_expanded") {
          setIsHovered(false);
          nativeHoveredRef.current = false;
        }
      }
    },
    [clearCollapseTimer],
  );

  const triggerRimFlash = useCallback((glowColor: string) => {
    if (rimFlashTimerRef.current !== null) {
      window.clearTimeout(rimFlashTimerRef.current);
      rimFlashTimerRef.current = null;
    }
    setRimFlashGlow(glowColor);
    setIsRimFlashing(false);
    window.requestAnimationFrame(() => {
      setIsRimFlashing(true);
      rimFlashTimerRef.current = window.setTimeout(() => {
        rimFlashTimerRef.current = null;
        setIsRimFlashing(false);
      }, 780);
    });
  }, []);

  const finishCollapseToResting = useCallback((reqId: number) => {
    clearCollapseTimer();
    pendingCollapseReqRef.current = null;
    if (reqId !== stageReqIdRef.current) return;
    setStageMode("resting");
    setStageGeo(null);
    void invoke<IslandStageResponse>("cmd_restore_pill_resting_bounds")
      .then((res) => {
        if (res.dock_edge !== undefined) {
          setDockEdge(res.dock_edge);
        }
        setNotchWidth(res.notch_width ?? 0);
        setNotchHeight(res.notch_height ?? 0);
      })
      .catch(() => {});
  }, [clearCollapseTimer]);

  // Spring-collapse `.island-surface` back to resting size, then atomically shrink OS window
  // via `transitionend` (with a 300ms fallback timer) so the 260ms spring never gets truncated.
  const collapseToResting = useCallback(
    (immediate = false) => {
      clearHoverTimers();
      clearCollapseTimer();
      const reqId = ++stageReqIdRef.current;

      if (stageModeRef.current === "resting" && !stageGeoRef.current) {
        return;
      }

      setIsHovered(false);
      setExpandedVisually(false);
      const isOff =
        immediate ||
        settingsRef.current.motion_level === "off" ||
        (typeof window !== "undefined" &&
          window.matchMedia("(prefers-reduced-motion: reduce)").matches);
      if (isOff) {
        pendingCollapseReqRef.current = null;
        collapseRestoreTimerRef.current = window.setTimeout(() => {
          collapseRestoreTimerRef.current = null;
          finishCollapseToResting(reqId);
        }, 16);
        return;
      }

      pendingCollapseReqRef.current = reqId;
      collapseRestoreTimerRef.current = window.setTimeout(() => {
        collapseRestoreTimerRef.current = null;
        finishCollapseToResting(reqId);
      }, 300);
    },
    [clearCollapseTimer, clearHoverTimers, finishCollapseToResting],
  );

  // P0-14: Pure state transition — compute next alert queue OUTSIDE React state updater
  const dismissCurrentAlert = useCallback(() => {
    const prev = alertQueueRef.current;
    if (prev.length === 0) return;
    const idx = Math.min(activeAlertIdxRef.current, prev.length - 1);
    const next = prev.filter((_, i) => i !== idx);
    alertQueueRef.current = next;
    setAlertQueue(next);
    if (next.length === 0) {
      activeAlertIdxRef.current = 0;
      setActiveAlertIdx(0);
      collapseToResting(false);
    } else {
      const nextIdx = Math.min(idx, next.length - 1);
      activeAlertIdxRef.current = nextIdx;
      setActiveAlertIdx(nextIdx);
    }
  }, [collapseToResting]);

  // Initial sync for dock edge, hardware notch bounds, pill/drawer visibility, and custom avatar
  useEffect(() => {
    void invoke<boolean>("cmd_get_pill_visible")
      .then((vis) => {
        pillVisibleRef.current = Boolean(vis);
      })
      .catch(() => {});
    void invoke<PillDockInfo>("cmd_get_pill_dock_info")
      .then((info) => {
        setDockEdge(info.dock_edge);
        setNotchWidth(info.notch_width ?? 0);
        setNotchHeight(info.notch_height ?? 0);
      })
      .catch(() => {});
    void invoke<boolean>("cmd_get_drawer_visible")
      .then((vis) => setDrawerVisible(vis))
      .catch(() => {});
    void invoke<string | null>("cmd_load_pill_avatar")
      .then((url) => setCustomAvatarUrl(url))
      .catch(() => {});
    void invoke<PendingApprovalView[]>("cmd_list_pending_approvals")
      .then((list) => {
        if (Array.isArray(list)) setPendingApprovals(list);
      })
      .catch(() => {});
  }, []);

  // Reset dock info & collapse smoothly whenever user switches pill_style or pill_density
  useEffect(() => {
    if (stageModeRef.current !== "resting") {
      collapseToResting(true);
    }
    void invoke<PillDockInfo>("cmd_get_pill_dock_info")
      .then((info) => {
        setDockEdge(info.dock_edge);
        setNotchWidth(info.notch_width ?? 0);
        setNotchHeight(info.notch_height ?? 0);
      })
      .catch(() => {});
  }, [settings.pill_style, settings.pill_density, collapseToResting]);

  // Listen to backend Tauri events for Dynamic Island transitions, dock changes, avatar updates, drawer visibility
  useEffect(() => {
    const unlisteners: Array<() => void> = [];
    let cancelled = false;

    const bind = async () => {
      const u1 = await listen<IslandTransitionPayload>("island:transition", (ev) => {
        const payload = ev.payload;
        // Decision #2: Rust backend only emits `island:transition` when the pill is visible or
        // temporarily popped out, so synchronize `pillVisibleRef` immediately without race drops.
        if (!payload.suppressed_by_focus) {
          pillVisibleRef.current = true;
        }
        const curSettings = settingsRef.current;

        // Always flash semantic rim glow on status change
        const tone = islandAlertTone(payload);
        const glowColor =
          tone.isHighRisk || payload.session.status === "ERROR"
            ? "rgba(224, 90, 109, 0.62)"
            : payload.session.status === "COMPLETED"
              ? "rgba(61, 166, 120, 0.56)"
              : "rgba(229, 169, 60, 0.58)";
        triggerRimFlash(glowColor);

        // Optional crisp Web Audio chime (suppressed when user is already focused on that IDE)
        if (
          curSettings.sound_cues &&
          !curSettings.dnd &&
          !payload.suppressed_by_focus
        ) {
          if (tone.isHighRisk || payload.session.status === "ERROR") {
            playTrackaSound("error");
          } else if (payload.session.status === "COMPLETED") {
            playTrackaSound("completed");
          } else {
            playTrackaSound("attention");
          }
        }

        // Focus-suppressed: rim flash only, never expand over the IDE the user is looking at
        if (payload.suppressed_by_focus) {
          return;
        }

        // P0-14: Pure queue merge OUTSIDE React state updater
        const prevQueue = alertQueueRef.current;
        const withoutSame = prevQueue.filter(
          (item) => item.session.session_id !== payload.session.session_id,
        );
        const merged = sortAlertQueue([payload, ...withoutSame]).slice(
          0,
          MAX_ALERT_QUEUE,
        );
        const newIdx = merged.findIndex((i) => i.event_id === payload.event_id);
        const clampedIdx = newIdx >= 0 ? newIdx : 0;
        alertQueueRef.current = merged;
        activeAlertIdxRef.current = clampedIdx;
        setAlertQueue(merged);
        setActiveAlertIdx(clampedIdx);

        clearHoverTimers();
        void expandStage("alert", ALERT_STAGE_W, ALERT_STAGE_H);
      });
      if (cancelled) {
        u1();
        return;
      }
      unlisteners.push(u1);

      const u2 = await listen<PillDockInfo>(
        "pill:dock_changed",
        (ev) => {
          setDockEdge(ev.payload.dock_edge);
          setNotchWidth(ev.payload.notch_width ?? 0);
          setNotchHeight(ev.payload.notch_height ?? 0);
        },
      );
      if (cancelled) {
        u2();
        return;
      }
      unlisteners.push(u2);

      const u3 = await listen<string | null>("pill:avatar_updated", (ev) => {
        setCustomAvatarUrl(ev.payload);
      });
      if (cancelled) {
        u3();
        return;
      }
      unlisteners.push(u3);

      const u4 = await listen<boolean>("drawer:visibility_changed", (ev) => {
        const visible = Boolean(ev.payload);
        clearHoverTimers();
        setIsHovered(false);
        setDrawerVisible(visible);
        if (visible && (stageModeRef.current === "peek" || stageModeRef.current === "edge_expanded")) {
          collapseToResting(true);
        }
      });
      if (cancelled) {
        u4();
        return;
      }
      unlisteners.push(u4);

      const u5 = await listen<boolean>("pill:visibility_changed", (ev) => {
        const vis = Boolean(ev.payload);
        pillVisibleRef.current = vis;
        if (!vis) {
          clearHoverTimers();
          clearCollapseTimer();
          stageReqIdRef.current += 1;
          nativeHoveredRef.current = false;
          setIsHovered(false);
          setExpandedVisually(false);
          setStageMode("resting");
          setStageGeo(null);
        }
      });
      if (cancelled) {
        u5();
        return;
      }
      unlisteners.push(u5);

      const u6 = await listen<null>("pill:force_resting", () => {
        clearHoverTimers();
        clearCollapseTimer();
        stageReqIdRef.current += 1;
        setIsHovered(false);
        setExpandedVisually(false);
        setIslandExtraExpanded(false);
        setIslandInputActive(false);
        setStageMode("resting");
        setStageGeo(null);
      });
      if (cancelled) {
        u6();
        return;
      }
      unlisteners.push(u6);

      const u7 = await listen<PendingApprovalView[]>("approvals:updated", (ev) => {
        if (Array.isArray(ev.payload)) {
          setPendingApprovals(ev.payload);
        }
      });
      if (cancelled) {
        u7();
        return;
      }
      unlisteners.push(u7);
    };

    void bind();
    return () => {
      cancelled = true;
      for (const u of unlisteners) u();
      clearHoverTimers();
      clearCollapseTimer();
      if (rimFlashTimerRef.current !== null) {
        window.clearTimeout(rimFlashTimerRef.current);
        rimFlashTimerRef.current = null;
      }
    };
  }, [clearCollapseTimer, clearHoverTimers, collapseToResting, expandStage, triggerRimFlash]);

  // Auto-prune real alerts whose blocker has already resolved or been marked read externally
  useEffect(() => {
    if (alertQueue.length === 0) return;
    const byId = new Map(sessions.map((s) => [s.session_id, s]));
    const filtered = alertQueue.filter((item) => {
      if (item.is_simulation) return true;
      const live = byId.get(item.session.session_id);
      if (!live || live.flags.archived) return false;
      if (
        item.session.status === "WAITING_APPROVAL" ||
        item.session.status === "WAITING_INPUT" ||
        item.session.status === "ERROR" ||
        item.session.status === "STALLED"
      ) {
        return live.status === item.session.status;
      }
      if (item.session.status === "COMPLETED") {
        return live.status === "COMPLETED" && live.flags.unread;
      }
      return true;
    });
    if (filtered.length !== alertQueue.length) {
      setAlertQueue(filtered);
      if (filtered.length === 0 && stageModeRef.current === "alert") {
        setActiveAlertIdx(0);
        collapseToResting(false);
      } else {
        setActiveAlertIdx((i) => Math.min(i, Math.max(filtered.length - 1, 0)));
      }
    }
  }, [sessions, alertQueue, collapseToResting]);

  // Pause-aware JS auto-dismiss timer for active alert item (works identically across motion_level=full/subtle/off)
  const activeAlert =
    alertQueue.length > 0
      ? alertQueue[Math.min(activeAlertIdx, alertQueue.length - 1)]
      : null;

  const activePendingApproval = useMemo(() => {
    if (!activeAlert || activeAlert.is_simulation) return null;
    return (
      pendingApprovals.find((p) => p.session_id === activeAlert.session.session_id) ??
      null
    );
  }, [activeAlert, pendingApprovals]);

  const handleResolveApproval = useCallback(
    (
      approvalId: string,
      decision: "allow" | "deny" | "fallback",
      reason?: string,
    ) => {
      void invoke("cmd_resolve_pending_approval", {
        approvalId,
        decision,
        reason: reason ?? null,
      }).catch(() => {});
    },
    [],
  );

  useEffect(() => {
    if (stageMode !== "alert") {
      if (islandExtraExpanded) setIslandExtraExpanded(false);
      if (islandInputActive) setIslandInputActive(false);
      return;
    }
    const targetH = islandExtraExpanded ? ALERT_STAGE_EXPANDED_H : ALERT_STAGE_H;
    if (stageGeoRef.current && Math.abs(stageGeoRef.current.stage_h - targetH) > 4) {
      void expandStage("alert", ALERT_STAGE_W, targetH);
    }
  }, [stageMode, islandExtraExpanded, islandInputActive, expandStage]);

  // Temporarily allow macOS non-activating `TrackaPillPanel` to receive keyboard typing
  // ONLY while an inline Dynamic Island input box (Quick Reply / Deny Reason) is open.
  useEffect(() => {
    const wantKey = stageMode === "alert" && islandInputActive;
    void invoke("cmd_set_pill_key_input", { enabled: wantKey })
      .then(() => {
        if (wantKey) {
          const active = document.activeElement as HTMLElement | null;
          if (!active || active.tagName !== "INPUT") {
            surfaceRef.current?.querySelector<HTMLInputElement>("input")?.focus();
          }
        }
      })
      .catch(() => {});
  }, [stageMode, islandInputActive]);

  useEffect(() => {
    if (countdownTimerRef.current !== null) {
      window.clearTimeout(countdownTimerRef.current);
      countdownTimerRef.current = null;
    }
    countdownStartedAtRef.current = null;

    if (stageMode !== "alert" || !activeAlert) {
      countdownTotalRef.current = 0;
      countdownRemainingRef.current = 0;
      setCountdownDurationMs(0);
      setCountdownFromScale(1);
      return;
    }
    const tone = islandAlertTone(activeAlert);
    const isPersistent =
      tone.isHighRisk ||
      Boolean(activePendingApproval) ||
      islandInputActive ||
      (settings.island_persist_approval &&
        activeAlert.session.status === "WAITING_APPROVAL");
    if (isPersistent) {
      countdownTotalRef.current = 0;
      countdownRemainingRef.current = 0;
      setCountdownDurationMs(0);
      setCountdownFromScale(1);
      return;
    }
    const baseSecs = Math.max(3, Math.min(30, settings.island_auto_dismiss_secs || 6));
    // PRD v0.3 §3.3: COMPLETED alerts clamp to at most 5s so benign finishes stay light
    const effectiveSecs =
      activeAlert.session.status === "COMPLETED" ? Math.min(baseSecs, 5) : baseSecs;
    const totalMs = effectiveSecs * 1000;
    countdownTotalRef.current = totalMs;
    countdownRemainingRef.current = totalMs;
    setCountdownDurationMs(totalMs);
    setCountdownFromScale(1);
    setCountdownAnimKey(`${activeAlert.event_id}-${totalMs}`);
  }, [
    stageMode,
    activeAlert?.event_id,
    activePendingApproval,
    islandInputActive,
    settings.island_auto_dismiss_secs,
    settings.island_persist_approval,
  ]);

  // Single-shot auto-dismiss timer with pause/resume on hover and 1.5s post-hover grace buffer
  // (PRD v0.3 §3.3) — zero 10Hz React re-renders while an alert card is open!
  useEffect(() => {
    const wasHovered = prevHoveredRef.current;
    prevHoveredRef.current = isHovered;

    if (countdownTimerRef.current !== null) {
      window.clearTimeout(countdownTimerRef.current);
      countdownTimerRef.current = null;
    }

    if (stageMode !== "alert" || !activeAlert || countdownTotalRef.current <= 0) {
      countdownStartedAtRef.current = null;
      return;
    }
    const tone = islandAlertTone(activeAlert);
    const isPersistent =
      tone.isHighRisk ||
      Boolean(activePendingApproval) ||
      islandInputActive ||
      (settings.island_persist_approval &&
        activeAlert.session.status === "WAITING_APPROVAL");
    if (isPersistent) {
      countdownStartedAtRef.current = null;
      return;
    }

    const pausedNow = isHovered || islandInputActive;
    if (pausedNow) {
      if (countdownStartedAtRef.current !== null) {
        const elapsed = Math.max(0, Date.now() - countdownStartedAtRef.current);
        countdownRemainingRef.current = Math.max(
          0,
          countdownRemainingRef.current - elapsed,
        );
        countdownStartedAtRef.current = null;
      }
      return;
    }

    if (wasHovered && !isHovered && countdownTotalRef.current > 0) {
      const floorMs = Math.min(1500, countdownTotalRef.current);
      if (countdownRemainingRef.current < floorMs) {
        countdownRemainingRef.current = floorMs;
        countdownGraceSeqRef.current += 1;
        setCountdownDurationMs(floorMs);
        setCountdownFromScale(floorMs / countdownTotalRef.current);
        setCountdownAnimKey(
          `${activeAlert.event_id}-grace-${countdownGraceSeqRef.current}`,
        );
      }
    }

    const rem = countdownRemainingRef.current;
    if (rem <= 0) {
      dismissCurrentAlert();
      return;
    }
    countdownStartedAtRef.current = Date.now();
    countdownTimerRef.current = window.setTimeout(() => {
      countdownTimerRef.current = null;
      countdownStartedAtRef.current = null;
      countdownRemainingRef.current = 0;
      dismissCurrentAlert();
    }, rem);

    return () => {
      if (countdownTimerRef.current !== null) {
        window.clearTimeout(countdownTimerRef.current);
        countdownTimerRef.current = null;
      }
    };
  }, [
    stageMode,
    activeAlert?.event_id,
    activePendingApproval,
    isHovered,
    islandInputActive,
    settings.island_auto_dismiss_secs,
    settings.island_persist_approval,
    dismissCurrentAlert,
  ]);

  const rootSessions = useMemo(() => {
    const idSet = new Set(sessions.map((s) => s.session_id));
    return sessions.filter(
      (s) => !s.parent_session_id || !idSet.has(s.parent_session_id),
    );
  }, [sessions]);

  const urgentCount = counts.waiting_action + counts.error;
  const isAlertTicker = !settings.dnd && urgentCount > 0;
  const hasHighRiskApproval =
    !settings.dnd &&
    rootSessions.some(
      (s) =>
        s.status === "WAITING_APPROVAL" &&
        s.approval_confidence === "confirmed" &&
        s.risk_level === "high",
    );
  const hasCrimsonAlert = !settings.dnd && (counts.error > 0 || hasHighRiskApproval);
  const avatarMood = deriveAvatarMood(counts, settings, rootSessions);

  const topUrgent = useMemo(() => {
    if (!isAlertTicker) return null;
    return (
      rootSessions.find(
        (s) =>
          s.status === "WAITING_APPROVAL" &&
          s.approval_confidence === "confirmed" &&
          s.risk_level === "high",
      ) ??
      rootSessions.find((s) => s.status === "ERROR") ??
      rootSessions.find(isActionableSession) ??
      null
    );
  }, [isAlertTicker, rootSessions]);

  const { visibleAgents, overflowTotal, breakdownHint } = useMemo(() => {
    const map = new Map<string, PillAgentGroup>();
    for (const s of rootSessions) {
      if (s.flags.archived) continue;
      const key = agentKey(s.agent).toLowerCase();
      let grp = map.get(key);
      if (!grp) {
        grp = {
          key,
          agent: s.agent,
          label: formatAgentLabel(s.agent),
          total: 0,
          running: 0,
          urgent: 0,
          doneUnread: 0,
        };
        map.set(key, grp);
      }
      grp.total += 1;
      if (isRunningSession(s)) grp.running += 1;
      if (isActionableSession(s)) grp.urgent += 1;
      if (s.status === "COMPLETED" && s.flags.unread) grp.doneUnread += 1;
    }

    const sorted = Array.from(map.values()).sort(
      (a, b) =>
        b.urgent - a.urgent ||
        b.running - a.running ||
        b.doneUnread - a.doneUnread ||
        b.total - a.total ||
        a.key.localeCompare(b.key),
    );
    const visible = sorted.slice(0, MAX_PILL_AGENT_BADGES);
    const overflow = sorted
      .slice(MAX_PILL_AGENT_BADGES)
      .reduce((acc, g) => acc + g.total, 0);
    const hint = sorted.map((g) => `${g.label} ${g.total}`).join(" · ");
    return {
      visibleAgents: visible,
      overflowTotal: overflow,
      breakdownHint: hint,
    };
  }, [rootSessions]);

  const activeSessionCount = useMemo(
    () => rootSessions.filter((s) => !s.flags.archived).length,
    [rootSessions],
  );

  // Hover Quick-Peek & Edge Dock auto-slide logic (stable refs for both DOM & macOS native hover bridge)
  const activeSessionCountRef = useRef(activeSessionCount);
  activeSessionCountRef.current = activeSessionCount;
  const nativeHoveredRef = useRef(false);
  const hasNativeHoverBridgeRef = useRef(false);

  const handleStageMouseEnter = useCallback(() => {
    if (isDraggingRef.current) {
      return;
    }
    setIsHovered(true);
    clearHoverTimers();
    if (stageModeRef.current === "alert") {
      // Hover pauses alert countdown only; never overrides an active alert with peek
      return;
    }
    if (drawerVisibleRef.current) {
      return;
    }
    if (stageModeRef.current === "resting") {
      if (settingsRef.current.pill_style === "edge_dock") {
        hoverOpenTimerRef.current = window.setTimeout(() => {
          hoverOpenTimerRef.current = null;
          if (
            !isHoveredRef.current ||
            isDraggingRef.current ||
            stageModeRef.current !== "resting" ||
            drawerVisibleRef.current ||
            dragOriginRef.current !== null
          ) {
            return;
          }
          if (settingsRef.current.island_hover_peek) {
            void expandStage(
              "peek",
              PEEK_STAGE_W,
              computePeekStageHeight(activeSessionCountRef.current),
            );
          } else {
            void expandStage("edge_expanded", EDGE_EXPANDED_W, EDGE_EXPANDED_H);
          }
        }, 160);
      } else if (settingsRef.current.island_hover_peek) {
        hoverOpenTimerRef.current = window.setTimeout(() => {
          hoverOpenTimerRef.current = null;
          if (
            !isHoveredRef.current ||
            isDraggingRef.current ||
            stageModeRef.current !== "resting" ||
            drawerVisibleRef.current ||
            dragOriginRef.current !== null
          ) {
            return;
          }
          void expandStage(
            "peek",
            PEEK_STAGE_W,
            computePeekStageHeight(activeSessionCountRef.current),
          );
        }, 320);
      }
    }
  }, [clearHoverTimers, expandStage]);

  const handleStageMouseLeave = useCallback(() => {
    if (isDraggingRef.current) {
      pointerLeftDuringDragRef.current = true;
      return;
    }
    setIsHovered(false);
    clearHoverTimers();
    if (
      stageModeRef.current === "peek" ||
      stageModeRef.current === "edge_expanded"
    ) {
      // PRD v0.3 §5.1: edge_expanded stays open for 2s idle grace before gliding back to bezel
      const leaveDelay = stageModeRef.current === "edge_expanded" ? 2000 : 280;
      hoverCloseTimerRef.current = window.setTimeout(() => {
        hoverCloseTimerRef.current = null;
        if (
          stageModeRef.current === "peek" ||
          stageModeRef.current === "edge_expanded"
        ) {
          collapseToResting(false);
        }
      }, leaveDelay);
    }
  }, [clearHoverTimers, collapseToResting]);

  // macOS zero-focus-theft native cursor hover bridge (SOLE authoritative hover source on macOS)
  useEffect(() => {
    const controller = createNativeHoverController({ dispatchMouseEvents: false });
    let unlisten: (() => void) | null = null;
    void listen<NativeHoverPayload>("pill:native_hover", (ev) => {
      hasNativeHoverBridgeRef.current = true;
      if (ev.payload.hovered) {
        const needsEnter =
          !nativeHoveredRef.current || hoverCloseTimerRef.current !== null;
        nativeHoveredRef.current = true;
        if (needsEnter) {
          handleStageMouseEnter();
        }
        controller.update(ev.payload.x, ev.payload.y);
      } else {
        controller.clear();
        const hadHover = nativeHoveredRef.current || isHoveredRef.current;
        nativeHoveredRef.current = false;
        if (hadHover) {
          handleStageMouseLeave();
        }
      }
    }).then((fn) => {
      unlisten = fn;
    });
    return () => {
      controller.clear();
      if (unlisten) unlisten();
    };
  }, [handleStageMouseEnter, handleStageMouseLeave]);

  // Unified pointer gesture: < 5px movement triggers click/toggle; >= 5px starts smooth OS drag
  // across ALL non-notch stages (resting, orb, edge_expanded, hover peek, and alert card).
  const handleBodyPointerDown = (e: PointerEvent<HTMLDivElement>) => {
    if (e.button !== 0) return;
    if (hoverOpenTimerRef.current !== null) {
      window.clearTimeout(hoverOpenTimerRef.current);
      hoverOpenTimerRef.current = null;
    }
    if (
      (e.target as HTMLElement).closest(
        "input, textarea, select, [data-pill-no-drag]",
      )
    ) {
      return;
    }
    dragOriginRef.current = { x: e.clientX, y: e.clientY };
  };

  const handleBodyPointerMove = (e: PointerEvent<HTMLDivElement>) => {
    const origin = dragOriginRef.current;
    if (!origin) return;
    if ((e.buttons & 1) === 0) {
      dragOriginRef.current = null;
      return;
    }
    const dist = Math.hypot(e.clientX - origin.x, e.clientY - origin.y);
    if (dist >= DRAG_THRESHOLD_PX) {
      dragOriginRef.current = null;
      if (settingsRef.current.pill_style === "notch_island") {
        return;
      }
      didDragRef.current = true;
      isDraggingRef.current = true;
      pointerLeftDuringDragRef.current = false;
      clearHoverTimers();
      void invoke<boolean>("cmd_start_pill_drag")
        .then(async (handledNatively) => {
          if (!handledNatively) {
            try {
              await getCurrentWindow().startDragging();
            } finally {
              await invoke("cmd_snap_pill_position");
            }
          }
        })
        .catch(() => {})
        .finally(() => {
          isDraggingRef.current = false;
          const shouldLeave = hasNativeHoverBridgeRef.current
            ? !nativeHoveredRef.current && isHoveredRef.current
            : pointerLeftDuringDragRef.current && isHoveredRef.current;
          pointerLeftDuringDragRef.current = false;
          if (shouldLeave) {
            handleStageMouseLeave();
          }
          window.setTimeout(() => {
            didDragRef.current = false;
          }, 120);
        });
    }
  };

  const handleBodyPointerUp = (e: PointerEvent<HTMLDivElement>) => {
    if (e.button !== 0) return;
    if (dragOriginRef.current) {
      dragOriginRef.current = null;
      if (
        (e.target as HTMLElement).closest(
          "button, a, input, textarea, select, [data-pill-no-drag]",
        )
      ) {
        return;
      }
      if (stageModeRef.current === "alert") {
        const cur =
          alertQueueRef.current[
            Math.min(activeAlertIdxRef.current, alertQueueRef.current.length - 1)
          ];
        if (cur && !cur.is_simulation) {
          void invoke("cmd_open_drawer_for_session", {
            sessionId: cur.session.session_id,
          }).catch(() => {});
        } else {
          void invoke("cmd_toggle_drawer").catch(() => {});
        }
        dismissCurrentAlert();
        return;
      }
      if (stageModeRef.current === "peek" || stageModeRef.current === "edge_expanded") {
        void invoke("cmd_toggle_drawer")
          .catch(() => {})
          .finally(() => collapseToResting(true));
        return;
      }
      void invoke("cmd_toggle_drawer");
    }
  };

  const handleBodyKeyDown = (e: KeyboardEvent<HTMLDivElement>) => {
    if (e.key === "Escape" && stageModeRef.current !== "resting") {
      e.preventDefault();
      if (stageModeRef.current === "alert") {
        dismissCurrentAlert();
      } else {
        collapseToResting(false);
      }
      return;
    }
    if (e.key === "Enter" || e.key === " ") {
      e.preventDefault();
      void invoke("cmd_toggle_drawer");
    }
  };

  const isExpandedStage = stageMode !== "resting" && stageGeo !== null;
  const effectiveDockEdge = stageGeo?.dock_edge ?? dockEdge;
  const effectiveNotchW = stageGeo?.notch_width ?? notchWidth;
  const effectiveNotchH = stageGeo?.notch_height ?? notchHeight;
  const isNotch = settings.pill_style === "notch_island" || effectiveDockEdge === "top_center";
  const hasHardwareNotch = isNotch && effectiveNotchW > 0 && effectiveNotchH > 0;
  const isEdgeDock = settings.pill_style === "edge_dock";
  const isOrb = settings.pill_style === "orb";

  // Anchor flex positioning for the transparent stage container
  const stageAlignClass = (() => {
    if (hasHardwareNotch) {
      return "items-start justify-center p-0";
    }
    if (!isExpandedStage) {
      if (isNotch) return "items-start justify-center px-1 pb-1 pt-0";
      if (isEdgeDock) {
        return effectiveDockEdge === "left"
          ? "items-center justify-start py-1 pl-0 pr-0"
          : "items-center justify-end py-1 pl-0 pr-0";
      }
      return "items-center justify-center p-1";
    }
    const justify =
      stageGeo.anchor_x === "left"
        ? "justify-start"
        : stageGeo.anchor_x === "center"
          ? "justify-center"
          : "justify-end";
    const items = stageGeo.anchor_y === "bottom" ? "items-end" : "items-start";
    const pad = isNotch
      ? "px-1 pb-1 pt-0"
      : isEdgeDock
        ? effectiveDockEdge === "left"
          ? "py-1 pl-0 pr-1"
          : "py-1 pl-1 pr-0"
        : "p-1";
    return `${items} ${justify} ${pad}`;
  })();

  // Morphing surface dimensions & border radius
  const surfaceStyle = useMemo<CSSProperties>(() => {
    const idleOpacity =
      !isExpandedStage &&
      !isHovered &&
      !isAlertTicker &&
      counts.running === 0
        ? Math.max(0.35, Math.min(1, settings.pill_idle_opacity / 100))
        : 1;

    let borderColor = "var(--rim)";
    let boxShadow = "var(--pill-shadow)";

    if (stageMode === "alert" && activeAlert) {
      const t = islandAlertTone(activeAlert);
      borderColor = t.border;
      if (settings.pill_border_glow) {
        boxShadow = `0 0 0 1px ${t.border}, 0 2px 6px rgba(0, 0, 0, 0.44)`;
      }
    } else if (isAlertTicker) {
      borderColor = hasCrimsonAlert
        ? "var(--st-error-border)"
        : "var(--st-wait-border)";
      if (settings.pill_border_glow) {
        boxShadow = `inset 0 0 0 0.5px ${borderColor}, 0 0 4px ${avatarMoodGlow(avatarMood)}`;
      }
    } else if (
      settings.pill_border_glow &&
      (avatarMood === "running" || avatarMood === "completed")
    ) {
      boxShadow = `inset 0 0 6px ${avatarMoodGlow(avatarMood)}, 0 1px 3px rgba(0, 0, 0, 0.32)`;
    }

    const base: CSSProperties = {
      border: `1px solid ${borderColor}`,
      boxShadow,
      opacity: idleOpacity,
      ["--island-glow" as string]: rimFlashGlow,
      ["--island-shimmer" as string]:
        avatarMood === "error"
          ? "rgba(224, 90, 109, 0.2)"
          : avatarMood === "waiting"
            ? "rgba(229, 169, 60, 0.2)"
            : avatarMood === "running"
              ? "rgba(56, 189, 248, 0.16)"
              : "rgba(255, 255, 255, 0.1)",
    };

    if (isExpandedStage && stageGeo) {
      if (hasHardwareNotch) {
        const targetW = Math.max(32, stageGeo.stage_w);
        const targetH = Math.max(effectiveNotchH, stageGeo.stage_h);
        const restW = Math.max(32, stageGeo.resting_w);
        const restH = Math.max(effectiveNotchH, stageGeo.resting_h);
        return {
          ...base,
          opacity: 1,
          background: "#050608",
          borderColor:
            stageMode === "alert" && activeAlert
              ? islandAlertTone(activeAlert).border
              : "rgba(255, 255, 255, 0.1)",
          width: expandedVisually ? targetW : restW,
          height: expandedVisually ? targetH : restH,
          borderRadius: expandedVisually ? "0 0 22px 22px" : "0 0 14px 14px",
          borderTopWidth: 0,
          paddingTop: expandedVisually ? effectiveNotchH : 0,
        };
      }

      const padX = isEdgeDock ? 4 : 8;
      const padY = isNotch ? 4 : 8;
      const targetW = Math.max(32, stageGeo.stage_w - padX);
      const targetH = Math.max(28, stageGeo.stage_h - padY);
      const restW = Math.max(isEdgeDock ? 6 : 32, stageGeo.resting_w - padX);
      const restH = Math.max(26, stageGeo.resting_h - padY);

      const expandedRadius = isNotch
        ? "0 0 18px 18px"
        : isEdgeDock
          ? effectiveDockEdge === "left"
            ? "0 16px 16px 0"
            : "16px 0 0 16px"
          : "18px";
      const restingRadius = isNotch
        ? "0 0 15px 15px"
        : isEdgeDock
          ? effectiveDockEdge === "left"
            ? "0 9999px 9999px 0"
            : "9999px 0 0 9999px"
          : "9999px";

      return {
        ...base,
        width: expandedVisually ? targetW : restW,
        height: expandedVisually ? targetH : restH,
        borderRadius: expandedVisually ? expandedRadius : restingRadius,
        borderTopWidth: isNotch ? 0 : 1,
        borderLeftWidth: isEdgeDock && effectiveDockEdge === "left" ? 0 : 1,
        borderRightWidth: isEdgeDock && effectiveDockEdge === "right" ? 0 : 1,
      };
    }

    // Resting surface dimensions per form factor
    if (isEdgeDock) {
      const tone = avatarMoodColor(avatarMood);
      return {
        ...base,
        width: 6,
        height: 54,
        borderRadius:
          effectiveDockEdge === "left"
            ? "0 9999px 9999px 0"
            : "9999px 0 0 9999px",
        background: tone,
        border: "none",
        boxShadow: `0 0 4px ${avatarMoodGlow(avatarMood)}`,
      };
    }

    if (isOrb) {
      // P0-10: 40x40 orb inside 50x50 stage; badge rendered outside `.island-surface` overflow-hidden
      return {
        ...base,
        width: 40,
        height: 40,
        borderRadius: "9999px",
      };
    }

    if (hasHardwareNotch) {
      return {
        ...base,
        opacity: 1,
        background: "#000000",
        borderColor: isAlertTicker
          ? hasCrimsonAlert
            ? "var(--st-error-border)"
            : "var(--st-wait-border)"
          : "rgba(255, 255, 255, 0.08)",
        width: "100%",
        height: effectiveNotchH,
        borderRadius: "0 0 14px 14px",
        borderTopWidth: 0,
      };
    }

    if (isNotch) {
      return {
        ...base,
        width: "100%",
        height: 29,
        borderRadius: "0 0 15px 15px",
        borderTopWidth: 0,
      };
    }

    // Classic capsule
    return {
      ...base,
      width: "100%",
      height: isAlertTicker && settings.pill_density !== "compact" ? 36 : 30,
      borderRadius: "9999px",
    };
  }, [
    isExpandedStage,
    isHovered,
    isAlertTicker,
    counts.running,
    settings.pill_idle_opacity,
    settings.pill_border_glow,
    settings.pill_density,
    stageMode,
    activeAlert,
    hasCrimsonAlert,
    avatarMood,
    rimFlashGlow,
    stageGeo,
    isEdgeDock,
    isNotch,
    hasHardwareNotch,
    effectiveNotchH,
    isOrb,
    effectiveDockEdge,
    expandedVisually,
  ]);

  const statusHint = settings.dnd
    ? "勿扰模式"
    : urgentCount > 0
      ? `${urgentCount} 个待处理`
      : counts.running > 0
        ? `${counts.running} 个任务进行中`
        : counts.completed_unread > 0
          ? `${counts.completed_unread} 个任务已完成`
          : "待命";
  const fullHint = breakdownHint ? `${breakdownHint} · ${statusHint}` : statusHint;

  const showShimmer =
    settings.pill_border_glow &&
    !settings.dnd &&
    (stageMode === "alert" || avatarMood === "running" || avatarMood === "waiting" || avatarMood === "error");

  const renderRestingCapsuleInner = (forceCompact = false) => {
    const compact = forceCompact || settings.pill_density === "compact";
    const asResting =
      stageMode === "resting" ||
      (stageMode !== "edge_expanded" && !expandedVisually);

    if (isEdgeDock && asResting) {
      return null;
    }

    // True Hardware MacBook Notch Wrapping: Left wing (status avatar) + center camera dead-zone + Right wing (agent badges/counts)
    if (hasHardwareNotch && asResting) {
      const verbColor = hasCrimsonAlert ? "var(--st-error)" : "var(--st-wait)";
      return (
        <div className="flex h-full w-full items-center justify-between">
          {/* Left wing flanking hardware notch */}
          <div className="flex min-w-0 flex-1 items-center justify-start gap-1.5 pl-3 pr-1.5">
            <IslandAvatar
              avatar={settings.pill_avatar}
              mood={avatarMood}
              size={15}
              customAvatarUrl={customAvatarUrl}
            />
            {isAlertTicker && topUrgent ? (
              <span
                className="truncate text-[11px] font-medium"
                style={{ color: verbColor }}
              >
                {getSessionDisplayTitle(topUrgent)}
              </span>
            ) : !compact && counts.running > 0 ? (
              <span className="led-dot led-running" />
            ) : null}
          </div>

          {/* Center spacer aligned pixel-for-pixel behind the physical MacBook camera housing */}
          <div
            className="h-full shrink-0"
            style={{ width: effectiveNotchW }}
            aria-hidden="true"
          />

          {/* Right wing flanking hardware notch */}
          <div className="flex min-w-0 flex-1 items-center justify-end gap-1.5 pl-1.5 pr-3 text-[11.5px] font-semibold">
            {isAlertTicker ? (
              <span
                className="font-mono-tabular truncate text-[11px] font-semibold"
                style={{ color: verbColor }}
              >
                {urgentCount} 待处理
              </span>
            ) : compact ? (
              <span
                className="font-mono-tabular leading-none"
                style={{ color: "var(--ink)" }}
              >
                {counts.total_active}
              </span>
            ) : visibleAgents.length > 0 ? (
              <div className="flex items-center gap-1.5">
                {visibleAgents.slice(0, 3).map((g) => (
                  <span
                    key={g.key}
                    className="inline-flex shrink-0 items-center gap-1"
                  >
                    <AgentLogo agent={g.agent} size={12} />
                    <span
                      className="font-mono-tabular leading-none"
                      style={{ color: "var(--ink)" }}
                    >
                      {g.total}
                    </span>
                  </span>
                ))}
                {overflowTotal > 0 && (
                  <span
                    className="font-mono-tabular text-[10.5px] leading-none"
                    style={{ color: "var(--ink-2)" }}
                  >
                    +{overflowTotal}
                  </span>
                )}
              </div>
            ) : (
              <span
                className="font-mono-tabular leading-none"
                style={{ color: "var(--ink-2)" }}
              >
                0
              </span>
            )}
          </div>
        </div>
      );
    }

    if (isOrb && asResting) {
      return (
        <div className="flex h-full w-full items-center justify-center">
          <IslandAvatar
            avatar={settings.pill_avatar}
            mood={avatarMood}
            size={22}
            customAvatarUrl={customAvatarUrl}
          />
        </div>
      );
    }

    if (compact) {
      const displayNum = urgentCount > 0 ? urgentCount : counts.total_active;
      return (
        <div className="flex h-full w-full items-center justify-between gap-1.5 px-2.5">
          <IslandAvatar
            avatar={settings.pill_avatar}
            mood={avatarMood}
            size={16}
            customAvatarUrl={customAvatarUrl}
          />
          <span
            className="font-mono-tabular text-[12px] font-semibold leading-none"
            style={{
              color:
                urgentCount > 0
                  ? hasCrimsonAlert
                    ? "var(--st-error)"
                    : "var(--st-wait)"
                  : "var(--ink)",
            }}
          >
            {displayNum}
          </span>
        </div>
      );
    }

    if (isAlertTicker && topUrgent && !isNotch) {
      const verbColor = hasCrimsonAlert ? "var(--st-error)" : "var(--st-wait)";
      const elapsed = formatElapsed(topUrgent.status_changed_at_ms, nowMs);
      return (
        <div className="flex h-full w-full items-center justify-between gap-2 px-3">
          <div className="flex min-w-0 flex-1 items-center gap-1.5 text-[12px]">
            <IslandAvatar
              avatar={settings.pill_avatar}
              mood={avatarMood}
              size={16}
              customAvatarUrl={customAvatarUrl}
            />
            <AgentLogo agent={topUrgent.agent} size={13} />
            <span
              className="max-w-[96px] truncate font-semibold"
              style={{ color: "var(--ink)" }}
            >
              {getSessionDisplayTitle(topUrgent)}
            </span>
            <span
              className="min-w-0 truncate text-[11.5px] font-medium"
              style={{ color: verbColor }}
            >
              {shortBlockerVerb(topUrgent)}
            </span>
            {elapsed && (
              <span
                className="font-mono-tabular shrink-0 text-[10.5px]"
                style={{ color: "var(--ink-3)" }}
              >
                {elapsed}
              </span>
            )}
          </div>

          <div className="flex shrink-0 items-center gap-1.5">
            <span
              className="h-3.5 w-px"
              style={{ background: "var(--hairline)" }}
            />
            <span
              className="font-mono-tabular px-0.5 text-[11px] font-medium"
              style={{ color: verbColor }}
            >
              {counts.total_active > 0
                ? `${urgentCount}/${counts.total_active}`
                : `${urgentCount}`}
            </span>
            <button
              type="button"
              data-pill-no-drag
              onClick={(e) => {
                e.stopPropagation();
                void invoke("cmd_hide_pill");
              }}
              className="pill-hover-reveal hidden h-5 w-5 cursor-pointer items-center justify-center rounded-full transition-colors hover:bg-[var(--hover)] group-hover:flex group-focus-within:flex"
              style={{ color: "var(--ink-3)" }}
              aria-label={`收进${traySurfaceLabel()}`}
            >
              <CloseIcon size={10} />
            </button>
          </div>
        </div>
      );
    }

    // Standard calm / notch / edge-expanded capsule content
    return (
      <div className="flex h-full w-full items-center justify-between gap-1.5 px-2.5">
        <div className="flex min-w-0 items-center gap-1.5 text-[12px] font-semibold">
          <IslandAvatar
            avatar={settings.pill_avatar}
            mood={avatarMood}
            size={isNotch ? 15 : 16}
            customAvatarUrl={customAvatarUrl}
          />
          {visibleAgents.length > 0 ? (
            <div className="flex items-center gap-2">
              {visibleAgents.map((g) => (
                <span
                  key={g.key}
                  className="inline-flex shrink-0 items-center gap-1"
                >
                  <AgentLogo agent={g.agent} size={13} />
                  <span
                    className="font-mono-tabular leading-none"
                    style={{
                      color:
                        g.urgent > 0
                          ? hasCrimsonAlert
                            ? "var(--st-error)"
                            : "var(--st-wait)"
                          : "var(--ink)",
                    }}
                  >
                    {g.total}
                  </span>
                </span>
              ))}
              {overflowTotal > 0 && (
                <span
                  className="font-mono-tabular text-[11px] leading-none"
                  style={{ color: "var(--ink-2)" }}
                >
                  +{overflowTotal}
                </span>
              )}
            </div>
          ) : (
            <span
              className="font-mono-tabular leading-none"
              style={{ color: "var(--ink-2)" }}
            >
              0
            </span>
          )}
        </div>

        <div className="flex shrink-0 items-center gap-0.5">
          {!isNotch && (
            <span
              className="pill-hover-bright flex h-4.5 w-4.5 items-center justify-center rounded-full opacity-45 transition-opacity group-hover:opacity-100"
              style={{ color: "var(--ink-2)" }}
              aria-hidden="true"
            >
              <ChevronDownIcon size={11} />
            </span>
          )}
          <button
            type="button"
            data-pill-no-drag
            onClick={(e) => {
              e.stopPropagation();
              void invoke("cmd_hide_pill");
            }}
            className="pill-hover-reveal hidden h-4.5 w-4.5 cursor-pointer items-center justify-center rounded-full transition-colors hover:bg-[var(--hover)] group-hover:flex group-focus-within:flex"
            style={{ color: "var(--ink-3)" }}
            aria-label={`收进${traySurfaceLabel()}`}
          >
            <CloseIcon size={10} />
          </button>
        </div>
      </div>
    );
  };

  const orbBadgeNum = urgentCount > 0 ? urgentCount : counts.total_active;
  const orbLightBadgeText =
    urgentCount === 0 &&
    (settings.theme === "light" || settings.theme === "graphite");
  const showOrbExternalBadge =
    isOrb && !isExpandedStage && orbBadgeNum > 0;

  const useNativeHoverOnly = isMacOS();

  return (
    <div
      className={`flex h-screen w-screen ${stageAlignClass}`}
      onMouseEnter={useNativeHoverOnly ? undefined : handleStageMouseEnter}
      onMouseLeave={useNativeHoverOnly ? undefined : handleStageMouseLeave}
    >
      <div className={isOrb && !isExpandedStage ? "relative inline-flex" : "contents"}>
        <div
          ref={surfaceRef}
          role="button"
          tabIndex={0}
          data-hovered={isHovered ? "true" : undefined}
          onPointerDown={handleBodyPointerDown}
          onPointerMove={handleBodyPointerMove}
          onPointerUp={handleBodyPointerUp}
          onClickCapture={(e) => {
            if (didDragRef.current) {
              didDragRef.current = false;
              e.preventDefault();
              e.stopPropagation();
            }
          }}
          onKeyDown={handleBodyKeyDown}
          onTransitionEnd={(e) => {
            if (
              e.target === surfaceRef.current &&
              (e.propertyName === "width" || e.propertyName === "height") &&
              pendingCollapseReqRef.current !== null &&
              !expandedVisually
            ) {
              finishCollapseToResting(pendingCollapseReqRef.current);
            }
          }}
          className={`pill-shell island-surface group ${
            hasHardwareNotch ? "island-notch-dark" : ""
          } ${
            isAlertTicker || stageMode !== "resting" || isNotch || isOrb
              ? "pill-alert"
              : "pill-calm"
          } ${isRimFlashing ? "island-rim-flash" : ""} ${
            showShimmer ? "island-border-shimmer" : ""
          } ${
            !isNotch
              ? "cursor-grab active:cursor-grabbing"
              : "cursor-default"
          }`}
          style={surfaceStyle}
          aria-label={`TrackA 灵动岛，${fullHint}${stats ? ` (:${stats.port})` : ""}`}
        >
          {stageMode === "alert" && expandedVisually && alertQueue.length > 0 ? (
            <IslandAlertCard
              queue={alertQueue}
              activeIndex={activeAlertIdx}
              onSelectIndex={setActiveAlertIdx}
              onDismissCurrent={dismissCurrentAlert}
              autoDismissSecs={settings.island_auto_dismiss_secs}
              persistApproval={settings.island_persist_approval}
              paused={isHovered || islandInputActive}
              countdownDurationMs={countdownDurationMs}
              countdownFromScale={countdownFromScale}
              countdownAnimKey={countdownAnimKey}
              pendingApproval={activePendingApproval}
              quickReplyPresets={settings.quick_reply_presets}
              onResolveApproval={handleResolveApproval}
              onExpandedHeightNeeded={setIslandExtraExpanded}
              onInputActiveChange={setIslandInputActive}
            />
          ) : stageMode === "peek" && expandedVisually ? (
            <IslandPeekCard
              sessions={rootSessions}
              counts={counts}
              nowMs={nowMs}
              onClosePeek={() => collapseToResting(false)}
            />
          ) : stageMode === "edge_expanded" && expandedVisually ? (
            renderRestingCapsuleInner(false)
          ) : (
            renderRestingCapsuleInner(false)
          )}
        </div>
        {/* P0-10: Rendered as sibling outside `.island-surface` (`overflow: hidden`) so badge is 100% unclipped */}
        {showOrbExternalBadge && (
          <span
            className="font-mono-tabular pointer-events-none absolute -bottom-0.5 -right-0.5 z-10 flex h-4 min-w-[16px] items-center justify-center rounded-full px-1 text-[10px] font-bold leading-none"
            style={{
              background:
                urgentCount > 0
                  ? hasCrimsonAlert
                    ? "var(--st-error)"
                    : "var(--st-wait)"
                  : "var(--accent)",
              color: orbLightBadgeText ? "#ffffff" : "#090a0d",
              boxShadow: "0 0 0 1.5px var(--shell-solid)",
            }}
          >
            {orbBadgeNum > 9 ? "9+" : orbBadgeNum}
          </span>
        )}
      </div>
    </div>
  );
}
