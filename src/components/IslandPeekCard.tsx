import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import {
  formatAgentLabel,
  formatElapsed,
  formatTokenCompact,
  getSessionDisplayTitle,
  hasDistinctProjectBadge,
  isActionableSession,
  isRunningSession,
  type OfficialProviderQuota,
  type QuotaRadarSnapshot,
  type SessionRecord,
  type SessionSummaryCounts,
} from "../types";
import { AgentLogo, JumpIcon } from "./Icons";
import { HudTooltip } from "./HudTooltip";
import { formatRemainingDuration } from "./QuotaRadarCard";

function sessionSortWeight(s: SessionRecord): number {
  if (s.status === "WAITING_APPROVAL" && s.risk_level === "high") return 6;
  if (s.status === "ERROR") return 5;
  if (s.status === "WAITING_APPROVAL") return 4;
  if (s.status === "WAITING_INPUT") return 3;
  if (s.status === "STALLED") return 2;
  if (s.status === "RUNNING") return 1;
  if (s.status === "COMPLETED" && s.flags.unread) return 0.5;
  return 0;
}

function statusMeta(s: SessionRecord): {
  label: string;
  led: string;
  color: string;
} {
  if (s.status === "ERROR") {
    return { label: "异常", led: "led-error", color: "var(--st-error)" };
  }
  if (s.status === "WAITING_APPROVAL") {
    const high = s.risk_level === "high";
    return {
      label: high ? "高危审批" : "待审批",
      led: high ? "led-error" : "led-wait",
      color: high ? "var(--st-error)" : "var(--st-wait)",
    };
  }
  if (s.status === "WAITING_INPUT") {
    return { label: "待回复", led: "led-wait", color: "var(--st-wait)" };
  }
  if (s.status === "STALLED") {
    return { label: "疑似卡顿", led: "led-wait", color: "var(--st-wait)" };
  }
  if (isRunningSession(s)) {
    return { label: "进行中", led: "led-running", color: "var(--st-running)" };
  }
  if (s.status === "COMPLETED") {
    return { label: "已完成", led: "led-done", color: "var(--st-done)" };
  }
  return { label: "待命", led: "led-idle", color: "var(--ink-3)" };
}

export function computePeekStageHeight(activeCount: number): number {
  const rows = Math.min(Math.max(activeCount, 1), 4);
  if (activeCount === 0) return 132;
  // Header 36 + rows * 38 + footer 38 + stage padding & border 24
  return Math.min(280, 102 + rows * 38);
}

interface IslandPeekCardProps {
  sessions: SessionRecord[];
  counts: SessionSummaryCounts;
  nowMs: number;
  onClosePeek: () => void;
}

export function IslandPeekCard({
  sessions,
  counts,
  nowMs,
  onClosePeek,
}: IslandPeekCardProps) {
  const [quotaRadar, setQuotaRadar] = useState<QuotaRadarSnapshot | null>(null);

  useEffect(() => {
    let alive = true;
    void invoke<QuotaRadarSnapshot>("cmd_get_quota_radar")
      .then((snap) => {
        if (alive && snap) setQuotaRadar(snap);
      })
      .catch(() => {});
    return () => {
      alive = false;
    };
  }, [counts.total_active]);

  const nonArchived = sessions.filter((s) => !s.flags.archived);
  const activeIds = new Set(nonArchived.map((s) => s.session_id));
  const activeSessions = nonArchived
    .filter((s) => !s.parent_session_id || !activeIds.has(s.parent_session_id))
    .sort(
      (a, b) =>
        sessionSortWeight(b) - sessionSortWeight(a) ||
        b.status_changed_at_ms - a.status_changed_at_ms,
    );
  const topSessions = activeSessions.slice(0, 4);
  const hiddenCount = Math.max(0, activeSessions.length - topSessions.length);

  const handleJump = (sessionId: string) => {
    void invoke("cmd_jump_to_session", { sessionId }).catch(() => {});
    onClosePeek();
  };

  const handleOpenDrawer = () => {
    void invoke("cmd_toggle_drawer")
      .catch(() => {})
      .finally(() => onClosePeek());
  };

  return (
    <div className="island-content-enter flex h-full w-full flex-col justify-between px-3 py-2.5">
      {/* Header (draggable across screen) */}
      <div className="flex items-center justify-between gap-2 pb-1.5 select-none">
        <div className="flex items-center gap-1.5">
          <svg
            width="8"
            height="12"
            viewBox="0 0 8 12"
            fill="currentColor"
            aria-hidden="true"
            className="shrink-0 opacity-40"
            style={{ color: "var(--ink-3)" }}
          >
            <circle cx="2" cy="2.5" r="1" />
            <circle cx="6" cy="2.5" r="1" />
            <circle cx="2" cy="6" r="1" />
            <circle cx="6" cy="6" r="1" />
            <circle cx="2" cy="9.5" r="1" />
            <circle cx="6" cy="9.5" r="1" />
          </svg>
          <span
            className="text-hud-sm font-semibold tracking-tight"
            style={{ color: "var(--ink)" }}
          >
            TrackA 速览
          </span>
          <span
            className="font-mono-tabular text-hud-xs"
            style={{ color: "var(--ink-3)" }}
          >
            {counts.waiting_action + counts.error > 0
              ? `${counts.waiting_action + counts.error} 待处理 · ${counts.running} 运行`
              : counts.running > 0
                ? `${counts.running} 进行中`
                : counts.completed_unread > 0
                  ? `${counts.completed_unread} 已完成`
                  : "当前空闲"}
          </span>
        </div>
        {hiddenCount > 0 && (
          <span
            className="font-mono-tabular text-hud-2xs"
            style={{ color: "var(--ink-3)" }}
          >
            +{hiddenCount} 更多
          </span>
        )}
      </div>

      {/* Compact Top-4 Sessions */}
      {topSessions.length > 0 ? (
        <div className="flex flex-1 flex-col gap-1 overflow-hidden">
          {topSessions.map((s) => {
            const meta = statusMeta(s);
            const urgent = isActionableSession(s);
            const title = getSessionDisplayTitle(s);
            const showProj = hasDistinctProjectBadge(s, title);
            return (
              <HudTooltip
                key={s.session_id}
                content={
                  showProj
                    ? `点击秒跳 ${title} (${s.project_name})`
                    : `点击秒跳 ${title}`
                }
                placement="top"
                className="w-full"
              >
                <button
                  type="button"
                  onClick={(e) => {
                    e.stopPropagation();
                    handleJump(s.session_id);
                  }}
                  className="hud-row-interactive group flex h-[34px] w-full cursor-pointer items-center justify-between gap-2 rounded-md px-2 text-left"
                  style={{
                    background: urgent ? "var(--well)" : "transparent",
                  }}
                >
                  <div className="flex min-w-0 items-center gap-1.5">
                    <span className={`led-dot ${meta.led}`} />
                    <AgentLogo agent={s.agent} size={14} />
                    <span
                      className="text-hud-sm max-w-[154px] truncate font-medium"
                      style={{ color: "var(--ink)" }}
                    >
                      {title}
                    </span>
                    {showProj && (
                      <span
                        className="font-mono-tabular text-hud-2xs max-w-[70px] shrink-0 truncate"
                        style={{ color: "var(--ink-3)" }}
                      >
                        {s.project_name}
                      </span>
                    )}
                  </div>

                  <div className="flex shrink-0 items-center gap-1.5">
                    <span
                      className="text-hud-xs font-medium"
                      style={{ color: meta.color }}
                    >
                      {meta.label}
                    </span>
                    <span
                      className="font-mono-tabular text-hud-2xs"
                      style={{ color: "var(--ink-3)" }}
                    >
                      {formatElapsed(s.status_changed_at_ms, nowMs)}
                    </span>
                    <span
                      className="opacity-0 transition-opacity group-hover:opacity-100 group-data-[native-hover=true]:opacity-100"
                      style={{ color: "var(--accent)" }}
                    >
                      <JumpIcon size={11} />
                    </span>
                  </div>
                </button>
              </HudTooltip>
            );
          })}
        </div>
      ) : (
        <div
          className="text-hud-xs flex flex-1 items-center justify-center"
          style={{ color: "var(--ink-3)" }}
        >
          暂无活跃 Agent 会话，点击下方打开控制面板
        </div>
      )}

      {/* Footer */}
      {(() => {
        const topOfficial: OfficialProviderQuota | null =
          (quotaRadar?.official ?? [])
            .filter((o) => o.source !== "unavailable" && o.primary)
            .sort(
              (a, b) =>
                (b.primary?.used_pct ?? 0) - (a.primary?.used_pct ?? 0),
            )[0] ?? null;
        return (
          <div
            className="mt-1.5 flex items-center justify-between gap-2 border-t pt-1.5"
            style={{ borderColor: "var(--hairline)" }}
          >
            {topOfficial && topOfficial.primary ? (
              <span
                className="font-mono-tabular text-hud-2xs truncate"
                style={{
                  color:
                    topOfficial.primary.used_pct >= 85
                      ? "var(--st-error)"
                      : topOfficial.primary.used_pct >= 65
                        ? "var(--st-wait)"
                        : "var(--st-done)",
                }}
              >
                {formatAgentLabel(topOfficial.agent)}{" "}
                {topOfficial.primary.label}{" "}
                {Math.round(topOfficial.primary.used_pct)}%
                {topOfficial.primary.reset_at_ms
                  ? ` · 剩 ${formatRemainingDuration(
                      Math.max(0, topOfficial.primary.reset_at_ms - nowMs),
                    )}`
                  : ""}
              </span>
            ) : quotaRadar?.overall.active ? (
              <span
                className="font-mono-tabular text-hud-2xs truncate"
                style={{
                  color:
                    quotaRadar.overall.utilization_pct >= 85
                      ? "var(--st-error)"
                      : quotaRadar.overall.utilization_pct >= 65
                        ? "var(--st-wait)"
                        : "var(--ink-3)",
                }}
              >
                本地 {quotaRadar.window_hours}h{" "}
                {Math.round(quotaRadar.overall.utilization_pct)}% · 剩{" "}
                {formatRemainingDuration(
                  quotaRadar.overall.reset_at_ms
                    ? Math.max(0, quotaRadar.overall.reset_at_ms - nowMs)
                    : quotaRadar.overall.remaining_ms,
                )}
                {quotaRadar.overall.burn_rate_tokens_per_min > 0
                  ? ` · ${formatTokenCompact(quotaRadar.overall.burn_rate_tokens_per_min)}/m`
                  : ""}
              </span>
            ) : (
              <span className="text-hud-2xs" style={{ color: "var(--ink-3)" }}>
                点击任意会话秒跳窗口
              </span>
            )}
            <button
              type="button"
              onClick={(e) => {
                e.stopPropagation();
                handleOpenDrawer();
              }}
              className="hud-btn text-hud-xs cursor-pointer rounded px-2.5 py-0.5 font-medium"
              style={{
                background: "var(--accent-soft)",
                color: "var(--accent)",
                border: "1px solid var(--accent-border)",
              }}
            >
              打开完整面板
            </button>
          </div>
        );
      })()}
    </div>
  );
}
