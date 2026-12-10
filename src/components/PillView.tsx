import {
  useEffect,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent,
  type PointerEvent,
} from "react";
import { invoke } from "@tauri-apps/api/core";
import { getCurrentWindow } from "@tauri-apps/api/window";
import {
  agentKey,
  formatAgentLabel,
  formatElapsed,
  isActionableSession,
  isRunningSession,
  type AppSettings,
  type IngestStatsSnapshot,
  type SessionRecord,
  type SessionSummaryCounts,
} from "../types";
import { AgentLogo, ChevronDownIcon, CloseIcon } from "./Icons";
import { traySurfaceLabel } from "../utils/platform";

const DRAG_THRESHOLD_PX = 4;
const MAX_PILL_AGENT_BADGES = 4;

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
  const dragOriginRef = useRef<{ x: number; y: number } | null>(null);

  useEffect(() => {
    const id = window.setInterval(() => setNowMs(Date.now()), 10_000);
    return () => window.clearInterval(id);
  }, []);

  const urgentCount = counts.waiting_action + counts.error;
  const isAlertExpanded = !settings.dnd && urgentCount > 0;
  const hasHighRiskApproval =
    !settings.dnd &&
    sessions.some(
      (s) =>
        s.status === "WAITING_APPROVAL" &&
        s.approval_confidence === "confirmed" &&
        s.risk_level === "high",
    );
  const hasCrimsonAlert = !settings.dnd && (counts.error > 0 || hasHighRiskApproval);

  const topUrgent = useMemo(() => {
    if (!isAlertExpanded) return null;
    return (
      sessions.find(
        (s) =>
          s.status === "WAITING_APPROVAL" &&
          s.approval_confidence === "confirmed" &&
          s.risk_level === "high",
      ) ??
      sessions.find((s) => s.status === "ERROR") ??
      sessions.find(isActionableSession) ??
      null
    );
  }, [isAlertExpanded, sessions]);

  // Per-agent active session breakdown: e.g. `(Cursor Logo) 1  (Gemini Logo) 1`
  const { visibleAgents, overflowTotal, breakdownHint } = useMemo(() => {
    const map = new Map<string, PillAgentGroup>();
    for (const s of sessions) {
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
  }, [sessions]);

  // Unified pointer gesture: < 4px movement toggles the drawer; >= 4px initiates native OS drag.
  const handleBodyPointerDown = (e: PointerEvent<HTMLDivElement>) => {
    if (e.button !== 0) return;
    if ((e.target as HTMLElement).closest("[data-pill-no-drag]")) return;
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
      void getCurrentWindow()
        .startDragging()
        .finally(() => {
          void invoke("cmd_snap_pill_position");
        });
    }
  };

  const handleBodyPointerUp = (e: PointerEvent<HTMLDivElement>) => {
    if (e.button !== 0) return;
    if (dragOriginRef.current) {
      dragOriginRef.current = null;
      void invoke("cmd_toggle_drawer");
    }
  };

  const handleBodyKeyDown = (e: KeyboardEvent<HTMLDivElement>) => {
    if (e.key === "Enter" || e.key === " ") {
      e.preventDefault();
      void invoke("cmd_toggle_drawer");
    }
  };

  // Calm / Running / Completed / Idle / DND capsule with per-agent Logo + count breakdown:
  if (!isAlertExpanded) {
    const ledClass = settings.dnd
      ? "led-idle"
      : counts.running > 0
        ? "led-running"
        : counts.completed_unread > 0
          ? "led-done"
          : "led-idle";

    const statusHint = settings.dnd
      ? "勿扰模式"
      : counts.running > 0
        ? `${counts.running} 个任务进行中`
        : counts.completed_unread > 0
          ? `${counts.completed_unread} 个任务已完成`
          : "待命";

    const fullHint = breakdownHint ? `${breakdownHint} · ${statusHint}` : statusHint;

    return (
      <div className="flex h-screen w-screen items-center justify-center p-1">
        <div
          role="button"
          tabIndex={0}
          onPointerDown={handleBodyPointerDown}
          onPointerMove={handleBodyPointerMove}
          onPointerUp={handleBodyPointerUp}
          onKeyDown={handleBodyKeyDown}
          className="pill-shell pill-calm group flex h-7.5 w-full cursor-grab items-center justify-between gap-1.5 rounded-full px-2.5 active:cursor-grabbing"
          style={{ boxShadow: "var(--pill-shadow)" }}
          title={
            stats
              ? `TrackA · ${fullHint} (点击展开 / 按住拖动 · :${stats.port})`
              : `TrackA · ${fullHint} (点击展开 / 按住拖动)`
          }
          aria-label={`打开 TrackA 抽屉，${fullHint}`}
        >
          <div className="flex min-w-0 items-center gap-1.5 text-[12px] font-semibold">
            <span className={`led-dot ${ledClass}`} />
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
                      style={{ color: "var(--ink)" }}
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
                style={{ color: "var(--ink)" }}
              >
                0
              </span>
            )}
          </div>

          <div className="flex shrink-0 items-center gap-0.5">
            <span
              className="flex h-4.5 w-4.5 items-center justify-center rounded-full opacity-45 transition-opacity group-hover:opacity-100"
              style={{ color: "var(--ink-2)" }}
              aria-hidden="true"
            >
              <ChevronDownIcon size={11} />
            </span>
            <button
              type="button"
              data-pill-no-drag
              onClick={(e) => {
                e.stopPropagation();
                void invoke("cmd_hide_pill");
              }}
              className="hidden h-4.5 w-4.5 cursor-pointer items-center justify-center rounded-full transition-colors hover:bg-[var(--hover)] group-hover:flex group-focus-within:flex"
              style={{ color: "var(--ink-3)" }}
              title={`收进${traySurfaceLabel()}`}
              aria-label={`收进${traySurfaceLabel()}`}
            >
              <CloseIcon size={10} />
            </button>
          </div>
        </div>
      </div>
    );
  }

  // Action-Required / Error Expanded Telemetry Ticker:
  const borderColor = hasCrimsonAlert ? "var(--st-error-border)" : "var(--st-wait-border)";
  const ledClass = hasCrimsonAlert ? "led-error" : "led-wait";
  const verbColor = hasCrimsonAlert ? "var(--st-error)" : "var(--st-wait)";
  const elapsed = topUrgent
    ? formatElapsed(topUrgent.status_changed_at_ms, nowMs)
    : "";

  return (
    <div className="flex h-screen w-screen items-center justify-center p-1">
      <div
        role="button"
        tabIndex={0}
        onPointerDown={handleBodyPointerDown}
        onPointerMove={handleBodyPointerMove}
        onPointerUp={handleBodyPointerUp}
        onKeyDown={handleBodyKeyDown}
        className="pill-shell pill-alert group flex h-9 w-full cursor-grab items-center justify-between gap-2 rounded-full px-3 active:cursor-grabbing"
        style={{
          border: `1px solid ${borderColor}`,
          boxShadow: "var(--pill-shadow)",
        }}
        title={
          topUrgent
            ? `${topUrgent.project_name} · ${topUrgent.status_reason ?? shortBlockerVerb(topUrgent)}${breakdownHint ? ` (${breakdownHint})` : ""} · 点击查看 / 按住拖动`
            : "点击查看待处理会话 / 按住拖动"
        }
        aria-label="打开 TrackA 待处理会话抽屉"
      >
        <div className="flex min-w-0 flex-1 items-center gap-1.5 text-[12px]">
          <span className={`led-dot ${ledClass}`} />
          {topUrgent && <AgentLogo agent={topUrgent.agent} size={13} />}
          <span
            className="max-w-[92px] truncate font-semibold"
            style={{ color: "var(--ink)" }}
          >
            {topUrgent ? topUrgent.project_name : "TrackA"}
          </span>
          <span
            className="min-w-0 truncate text-[11.5px] font-medium"
            style={{ color: verbColor }}
          >
            {topUrgent ? shortBlockerVerb(topUrgent) : "待处理"}
          </span>
          {elapsed && (
            <span
              className="font-mono-tabular shrink-0 text-[11px]"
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
          {visibleAgents.length > 1 ? (
            <div className="flex items-center gap-1.5 px-0.5 text-[11px] font-medium">
              {visibleAgents.map((g) => (
                <span
                  key={g.key}
                  className="inline-flex shrink-0 items-center gap-0.5"
                >
                  <AgentLogo agent={g.agent} size={12} />
                  <span
                    className="font-mono-tabular leading-none"
                    style={{
                      color:
                        g.urgent > 0
                          ? hasCrimsonAlert
                            ? "var(--st-error)"
                            : "var(--st-wait)"
                          : "var(--ink-2)",
                    }}
                  >
                    {g.total}
                  </span>
                </span>
              ))}
              {overflowTotal > 0 && (
                <span
                  className="font-mono-tabular text-[10.5px] leading-none"
                  style={{ color: "var(--ink-3)" }}
                >
                  +{overflowTotal}
                </span>
              )}
            </div>
          ) : (
            <span
              className="font-mono-tabular px-1 text-[11px]"
              style={{ color: hasCrimsonAlert ? "var(--st-error)" : "var(--ink-2)" }}
            >
              {counts.total_active > 0
                ? `${urgentCount}/${counts.total_active}`
                : `${urgentCount}`}
            </span>
          )}
          <button
            type="button"
            data-pill-no-drag
            onClick={(e) => {
              e.stopPropagation();
              void invoke("cmd_hide_pill");
            }}
            className="hidden h-5 w-5 cursor-pointer items-center justify-center rounded-full transition-colors hover:bg-[var(--hover)] group-hover:flex group-focus-within:flex"
            style={{ color: "var(--ink-3)" }}
            title={`收进${traySurfaceLabel()}`}
            aria-label={`收进${traySurfaceLabel()}`}
          >
            <CloseIcon size={10} />
          </button>
        </div>
      </div>
    </div>
  );
}
