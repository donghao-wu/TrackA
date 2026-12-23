import { useEffect, useRef, useState, type WheelEvent } from "react";
import { invoke } from "@tauri-apps/api/core";
import {
  formatAgentLabel,
  getSessionDisplayTitle,
  hasDistinctProjectBadge,
  type IslandTransitionPayload,
  type PendingApprovalView,
  type SessionRecord,
} from "../types";
import { AgentLogo, CheckIcon, CloseIcon, JumpIcon } from "./Icons";
import { HudTooltip } from "./HudTooltip";
import { QuickReplyBar } from "./QuickReplyBar";

function statusShortLabel(status: SessionRecord["status"] | null): string {
  switch (status) {
    case "RUNNING":
      return "进行中";
    case "WAITING_APPROVAL":
      return "待审批";
    case "WAITING_INPUT":
      return "待回复";
    case "COMPLETED":
      return "已完成";
    case "ERROR":
      return "执行异常";
    case "STALLED":
      return "疑似卡顿";
    case "IDLE":
      return "待命";
    case "ARCHIVED":
      return "已归档";
    default:
      return "状态变更";
  }
}

export function islandAlertTone(item: IslandTransitionPayload): {
  accent: string;
  border: string;
  soft: string;
  ledClass: string;
  isHighRisk: boolean;
} {
  const s = item.session;
  const isHighRisk =
    s.status === "WAITING_APPROVAL" && s.risk_level === "high";
  if (isHighRisk || s.status === "ERROR") {
    return {
      accent: "var(--st-error)",
      border: "var(--st-error-border)",
      soft: "var(--st-error-soft)",
      ledClass: "led-error",
      isHighRisk,
    };
  }
  if (
    s.status === "WAITING_APPROVAL" ||
    s.status === "WAITING_INPUT" ||
    s.status === "STALLED"
  ) {
    return {
      accent: "var(--st-wait)",
      border: "var(--st-wait-border)",
      soft: "var(--st-wait-soft)",
      ledClass: "led-wait",
      isHighRisk: false,
    };
  }
  if (s.status === "COMPLETED") {
    return {
      accent: "var(--st-done)",
      border: "var(--st-done-border)",
      soft: "var(--st-done-soft)",
      ledClass: "led-done",
      isHighRisk: false,
    };
  }
  return {
    accent: "var(--st-running)",
    border: "var(--st-running-border)",
    soft: "var(--st-running-soft)",
    ledClass: "led-running",
    isHighRisk: false,
  };
}

interface IslandAlertCardProps {
  queue: IslandTransitionPayload[];
  activeIndex: number;
  onSelectIndex: (index: number) => void;
  onDismissCurrent: () => void;
  autoDismissSecs: number;
  persistApproval?: boolean;
  paused: boolean;
  countdownDurationMs: number;
  countdownFromScale: number;
  countdownAnimKey: string;
  pendingApproval?: PendingApprovalView | null;
  quickReplyPresets?: string[];
  onResolveApproval?: (
    approvalId: string,
    decision: "allow" | "deny" | "fallback",
    reason?: string,
  ) => void;
  onExpandedHeightNeeded?: (expanded: boolean) => void;
  onInputActiveChange?: (active: boolean) => void;
}

export function IslandAlertCard({
  queue,
  activeIndex,
  onSelectIndex,
  onDismissCurrent,
  autoDismissSecs,
  persistApproval = false,
  paused,
  countdownDurationMs,
  countdownFromScale,
  countdownAnimKey,
  pendingApproval = null,
  quickReplyPresets,
  onResolveApproval,
  onExpandedHeightNeeded,
  onInputActiveChange,
}: IslandAlertCardProps) {
  const [simNotice, setSimNotice] = useState<string | null>(null);
  const [replyOpen, setReplyOpen] = useState(false);
  const [denyReasonOpen, setDenyReasonOpen] = useState(false);
  const [denyReason, setDenyReason] = useState("");
  const [nowTick, setNowTick] = useState(() => Date.now());
  const denyInputRef = useRef<HTMLInputElement | null>(null);
  const safeIdx = Math.min(Math.max(activeIndex, 0), Math.max(queue.length - 1, 0));
  const item = queue[safeIdx];

  useEffect(() => {
    setSimNotice(null);
    setReplyOpen(false);
    setDenyReasonOpen(false);
    setDenyReason("");
  }, [item?.event_id]);

  useEffect(() => {
    const needExtra = replyOpen || denyReasonOpen;
    onExpandedHeightNeeded?.(needExtra);
    onInputActiveChange?.(needExtra);
    if (denyReasonOpen) {
      const id = window.setTimeout(() => denyInputRef.current?.focus(), 45);
      return () => window.clearTimeout(id);
    }
  }, [replyOpen, denyReasonOpen, onExpandedHeightNeeded, onInputActiveChange]);

  useEffect(() => {
    if (!pendingApproval) return;
    const id = window.setInterval(() => setNowTick(Date.now()), 1000);
    return () => window.clearInterval(id);
  }, [pendingApproval]);

  if (!item) return null;

  const s = item.session;
  const tone = islandAlertTone(item);
  const total = queue.length;

  const transitionChip = (() => {
    if (item.is_nag && item.waited_ms) {
      const mins = Math.max(1, Math.round(item.waited_ms / 60_000));
      return `已搁置 ${mins}m`;
    }
    if (item.previous_status && item.previous_status !== s.status) {
      return `${statusShortLabel(item.previous_status)} → ${statusShortLabel(s.status)}`;
    }
    return statusShortLabel(s.status);
  })();

  const primaryLine =
    s.status === "COMPLETED"
      ? s.memory_anchor?.progress ||
        s.context.last_agent_conclusion ||
        s.status_reason ||
        s.context.goal ||
        `${formatAgentLabel(s.agent)} 已完成本轮任务`
      : s.status_reason ||
        s.memory_anchor?.next_action ||
        s.context.last_agent_conclusion ||
        s.context.last_tool_call ||
        s.context.current_focus ||
        s.context.goal ||
        `${formatAgentLabel(s.agent)} 状态已更新`;
  const isApprovalCommand =
    s.status === "WAITING_APPROVAL" &&
    Boolean(s.status_reason || s.context.last_tool_call);

  const secondaryMeta = (() => {
    if (item.is_simulation && simNotice) return simNotice;
    if (item.is_simulation) {
      return "演练提醒 · 悬停自动暂停倒计时";
    }
    if (s.context.modified_files.length > 0) {
      const firstFile = s.context.modified_files[0].split(/[\\/]/).pop() ?? s.context.modified_files[0];
      return s.context.modified_files.length > 1
        ? `改动 ${s.context.modified_files.length} 个文件 · ${firstFile} 等`
        : `改动文件 · ${firstFile}`;
    }
    if (
      s.context.last_tool_call &&
      s.context.last_tool_call !== primaryLine
    ) {
      return s.context.last_tool_call;
    }
    return `${formatAgentLabel(s.agent)}${s.git_branch ? ` · ${s.git_branch}` : ""}`;
  })();

  const handleWheel = (e: WheelEvent<HTMLDivElement>) => {
    if (total <= 1) return;
    e.stopPropagation();
    const next =
      e.deltaY > 0
        ? (safeIdx + 1) % total
        : (safeIdx - 1 + total) % total;
    onSelectIndex(next);
  };

  const handleJump = () => {
    if (item.is_simulation) {
      setSimNotice("演练模式：真实会话点击此处将直接聚焦对应 IDE 窗口");
      return;
    }
    void invoke("cmd_jump_to_session", { sessionId: s.session_id }).catch(
      () => {},
    );
    onDismissCurrent();
  };

  const handleOpenDrawer = () => {
    if (item.is_simulation) {
      void invoke("cmd_toggle_drawer").catch(() => {});
    } else {
      void invoke("cmd_open_drawer_for_session", {
        sessionId: s.session_id,
      }).catch(() => {});
    }
    onDismissCurrent();
  };

  const handleMarkRead = () => {
    if (!item.is_simulation) {
      void invoke("cmd_mark_read", { sessionId: s.session_id }).catch(() => {});
    }
    onDismissCurrent();
  };

  const canRemoteApprove =
    !item.is_simulation &&
    Boolean(pendingApproval) &&
    pendingApproval?.session_id === s.session_id &&
    pendingApproval?.risk_level !== "high" &&
    Boolean(onResolveApproval);
  const canQuickReply =
    !item.is_simulation &&
    !canRemoteApprove &&
    !tone.isHighRisk &&
    (s.status === "WAITING_INPUT" || s.status === "COMPLETED");

  const isPersistentAlert =
    tone.isHighRisk ||
    canRemoteApprove ||
    replyOpen ||
    denyReasonOpen ||
    (persistApproval && s.status === "WAITING_APPROVAL");
  const showCountdown = autoDismissSecs > 0 && !isPersistentAlert;
  const displayTitle = getSessionDisplayTitle(s);
  const showProjectChip = hasDistinctProjectBadge(s, displayTitle);
  const approvalSecsLeft = pendingApproval
    ? Math.max(0, Math.ceil((pendingApproval.expires_at_ms - nowTick) / 1000))
    : 0;

  return (
    <div
      key={s.session_id}
      onWheel={handleWheel}
      className="island-content-enter relative flex h-full w-full flex-col justify-between px-3.5 pb-2.5 pt-2.5"
    >
      {/* Row 1: Semantic dot + Agent + Session Name + Project/Branch Chip + Transition Chip + Close */}
      <div className="flex items-center justify-between gap-2">
        <div className="flex min-w-0 items-center gap-1.5">
          <span className={`led-dot ${tone.ledClass}`} />
          <AgentLogo agent={s.agent} size={15} />
          <HudTooltip
            content={
              showProjectChip ? `${displayTitle} (${s.project_name})` : displayTitle
            }
            placement="bottom"
          >
            <span
              className="text-hud-md max-w-[144px] truncate font-semibold tracking-tight"
              style={{ color: "var(--ink)" }}
            >
              {displayTitle}
            </span>
          </HudTooltip>
          {(showProjectChip || s.git_branch) && (
            <HudTooltip
              content={
                showProjectChip && s.git_branch
                  ? `${s.project_name} · ${s.git_branch}`
                  : showProjectChip
                    ? s.project_name
                    : (s.git_branch ?? "")
              }
              placement="bottom"
            >
              <span
                className="font-mono-tabular text-hud-2xs inline-block max-w-[96px] truncate rounded px-1.5 py-0.5"
                style={{
                  background: "var(--well)",
                  color: "var(--ink-2)",
                }}
              >
                {showProjectChip ? s.project_name : s.git_branch}
              </span>
            </HudTooltip>
          )}
        </div>

        <div className="flex shrink-0 items-center gap-1">
          {tone.isHighRisk && (
            <span
              className="text-hud-2xs rounded px-1.5 py-0.5 font-semibold leading-none"
              style={{
                background: "var(--st-error-soft)",
                color: "var(--st-error)",
                border: "1px solid var(--st-error-border)",
              }}
            >
              高危
            </span>
          )}
          <span
            className="text-hud-2xs rounded-full px-2 py-0.5 font-medium leading-none"
            style={{
              background: tone.soft,
              color: tone.accent,
              border: `1px solid ${tone.border}`,
            }}
          >
            {transitionChip}
          </span>
          <HudTooltip content="收起提醒" placement="bottom">
            <button
              type="button"
              data-pill-no-drag
              onClick={(e) => {
                e.stopPropagation();
                onDismissCurrent();
              }}
              className="hud-icon-btn flex h-5.5 w-5.5 cursor-pointer items-center justify-center rounded-full"
              style={{ color: "var(--ink-3)" }}
              aria-label="收起提醒"
            >
              <CloseIcon size={11} />
            </button>
          </HudTooltip>
        </div>
      </div>

      {/* Row 2: Actionable summary + secondary file/tool metadata */}
      <div className="my-1.5 min-w-0 space-y-1">
        {isApprovalCommand ? (
          <p
            className="font-mono-tabular text-hud-xs line-clamp-2 rounded px-2 py-1"
            style={{
              background: "var(--well)",
              color: "var(--ink)",
              border: `1px solid ${tone.border}`,
            }}
          >
            {primaryLine}
          </p>
        ) : (
          <p
            className="text-hud-sm line-clamp-2"
            style={{ color: "var(--ink)" }}
          >
            {primaryLine}
          </p>
        )}
        <p
          className="text-hud-xs truncate"
          style={{ color: simNotice ? tone.accent : "var(--ink-3)" }}
        >
          {secondaryMeta}
        </p>
      </div>

      {/* Optional Deny Reason or Inline Quick Reply Composer */}
      {canRemoteApprove && denyReasonOpen && pendingApproval && (
        <div
          data-pill-no-drag
          onClick={(e) => e.stopPropagation()}
          className="mb-1.5 flex items-center gap-1.5"
        >
          <input
            ref={denyInputRef}
            type="text"
            autoFocus
            value={denyReason}
            onChange={(e) => setDenyReason(e.target.value)}
            onKeyDown={(e) => {
              e.stopPropagation();
              if (e.key === "Enter") {
                e.preventDefault();
                onResolveApproval?.(
                  pendingApproval.approval_id,
                  "deny",
                  denyReason.trim() || undefined,
                );
                onDismissCurrent();
              } else if (e.key === "Escape") {
                e.preventDefault();
                setDenyReasonOpen(false);
              }
            }}
            placeholder="可选拒绝理由，回车发送给 Claude..."
            className="text-hud-xs h-7 min-w-0 flex-1 rounded px-2 outline-none"
            style={{
              background: "var(--well)",
              border: "1px solid var(--st-error-border)",
              color: "var(--ink)",
            }}
          />
        </div>
      )}

      {canQuickReply && replyOpen && (
        <div className="mb-1">
          <QuickReplyBar
            sessionId={s.session_id}
            presets={quickReplyPresets}
            compact
            autoFocus
            onClose={() => setReplyOpen(false)}
            onSent={() => {
              window.setTimeout(() => onDismissCurrent(), 450);
            }}
          />
        </div>
      )}

      {/* Row 3: Quick Actions / Remote Approval Controls + Queue Pager */}
      <div className="flex items-center justify-between gap-1.5">
        <div className="flex items-center gap-1.5">
          {canRemoteApprove && pendingApproval ? (
            <>
              <button
                type="button"
                data-pill-no-drag
                onClick={(e) => {
                  e.stopPropagation();
                  onResolveApproval?.(pendingApproval.approval_id, "allow");
                  onDismissCurrent();
                }}
                className="hud-btn text-hud-xs inline-flex h-7 cursor-pointer items-center gap-1 rounded-md px-2.5 font-medium"
                style={{
                  background: "var(--st-done-soft)",
                  color: "var(--st-done)",
                  border: "1px solid var(--st-done-border)",
                }}
              >
                <CheckIcon size={11} />
                <span>批准</span>
              </button>
              <button
                type="button"
                data-pill-no-drag
                onClick={(e) => {
                  e.stopPropagation();
                  if (!denyReasonOpen) {
                    setDenyReasonOpen(true);
                  } else {
                    onResolveApproval?.(
                      pendingApproval.approval_id,
                      "deny",
                      denyReason.trim() || undefined,
                    );
                    onDismissCurrent();
                  }
                }}
                className="hud-btn text-hud-xs inline-flex h-7 cursor-pointer items-center rounded-md px-2.5 font-medium"
                style={{
                  background: "var(--st-error-soft)",
                  color: "var(--st-error)",
                  border: "1px solid var(--st-error-border)",
                }}
              >
                {denyReasonOpen ? "确认拒绝" : "拒绝"}
              </button>
              <button
                type="button"
                data-pill-no-drag
                onClick={(e) => {
                  e.stopPropagation();
                  onResolveApproval?.(pendingApproval.approval_id, "fallback");
                  handleJump();
                }}
                className="hud-btn text-hud-xs inline-flex h-7 cursor-pointer items-center gap-1 rounded-md px-2"
                style={{
                  background: "var(--well)",
                  color: "var(--ink-2)",
                  border: "1px solid var(--hairline)",
                }}
              >
                <JumpIcon size={11} />
                <span>前往终端</span>
              </button>
            </>
          ) : (
            <>
              <button
                type="button"
                data-pill-no-drag
                onClick={(e) => {
                  e.stopPropagation();
                  handleJump();
                }}
                className="hud-btn text-hud-xs inline-flex h-7 cursor-pointer items-center gap-1 rounded-md px-2.5 font-medium"
                style={{
                  background: tone.soft,
                  color: tone.accent,
                  border: `1px solid ${tone.border}`,
                }}
              >
                <JumpIcon size={12} />
                <span>{tone.isHighRisk ? "前往终端确认" : "秒跳会话"}</span>
              </button>

              {canQuickReply && (
                <button
                  type="button"
                  data-pill-no-drag
                  onClick={(e) => {
                    e.stopPropagation();
                    setReplyOpen((v) => !v);
                  }}
                  className="hud-btn text-hud-xs inline-flex h-7 cursor-pointer items-center rounded-md px-2.5 font-medium"
                  style={{
                    background: replyOpen ? "var(--accent-soft)" : "var(--well)",
                    color: replyOpen ? "var(--accent)" : "var(--ink-2)",
                    border: `1px solid ${replyOpen ? "var(--accent-border)" : "var(--hairline)"}`,
                  }}
                >
                  {replyOpen ? "收起回复" : "快捷回复"}
                </button>
              )}

              {!replyOpen && (
                <button
                  type="button"
                  data-pill-no-drag
                  onClick={(e) => {
                    e.stopPropagation();
                    handleOpenDrawer();
                  }}
                  className="hud-btn text-hud-xs inline-flex h-7 cursor-pointer items-center rounded-md px-2.5 font-medium"
                  style={{
                    background: "var(--well)",
                    color: "var(--ink-2)",
                    border: "1px solid var(--hairline)",
                  }}
                >
                  详情
                </button>
              )}

              {!replyOpen && (
                <HudTooltip content="标记已阅并收起" placement="top">
                  <button
                    type="button"
                    data-pill-no-drag
                    onClick={(e) => {
                      e.stopPropagation();
                      handleMarkRead();
                    }}
                    className="hud-btn text-hud-xs inline-flex h-7 cursor-pointer items-center gap-1 rounded-md px-2"
                    style={{
                      background: "transparent",
                      color: "var(--ink-3)",
                      border: "1px solid transparent",
                    }}
                    aria-label="标记已阅并收起"
                  >
                    <CheckIcon size={11} />
                    <span>已阅</span>
                  </button>
                </HudTooltip>
              )}
            </>
          )}
        </div>

        {total > 1 ? (
          <div
            data-pill-no-drag
            className="flex shrink-0 items-center gap-0.5 rounded-md px-1 py-0.5"
            style={{
              background: "var(--well)",
              border: "1px solid var(--hairline)",
            }}
          >
            <button
              type="button"
              onClick={(e) => {
                e.stopPropagation();
                onSelectIndex((safeIdx - 1 + total) % total);
              }}
              className="hud-icon-btn text-hud-2xs flex h-5 w-5 cursor-pointer items-center justify-center rounded"
              style={{ color: "var(--ink-2)" }}
              aria-label="上一条提醒"
            >
              &lsaquo;
            </button>
            <span
              className="font-mono-tabular text-hud-2xs px-0.5"
              style={{ color: "var(--ink-2)" }}
            >
              {safeIdx + 1}/{total}
            </span>
            <button
              type="button"
              onClick={(e) => {
                e.stopPropagation();
                onSelectIndex((safeIdx + 1) % total);
              }}
              className="hud-icon-btn text-hud-2xs flex h-5 w-5 cursor-pointer items-center justify-center rounded"
              style={{ color: "var(--ink-2)" }}
              aria-label="下一条提醒"
            >
              &rsaquo;
            </button>
          </div>
        ) : (
          isPersistentAlert && (
            <span
              className="font-mono-tabular text-hud-2xs shrink-0"
              style={{ color: canRemoteApprove ? "var(--st-wait)" : "var(--ink-3)" }}
            >
              {canRemoteApprove
                ? `远程审批 ${approvalSecsLeft}s`
                : tone.isHighRisk
                  ? "需手动确认"
                  : replyOpen
                    ? "回复已暂停"
                    : "待处理常驻"}
            </span>
          )
        )}
      </div>

      {/* Bottom 2px live countdown bar (pure GPU CSS transform — 0 React re-renders during countdown) */}
      {showCountdown && countdownDurationMs > 0 && (
        <div
          className="pointer-events-none absolute inset-x-0 bottom-0 h-[2px] overflow-hidden"
          style={{ background: "var(--hairline)" }}
        >
          <div
            key={countdownAnimKey}
            className="island-countdown-bar h-full"
            style={{
              background: tone.accent,
              opacity: paused ? 0.5 : 0.9,
              ["--countdown-from" as string]: Math.max(
                0.02,
                Math.min(1, countdownFromScale),
              ),
              animationDuration: `${Math.max(100, Math.round(countdownDurationMs))}ms`,
              animationPlayState: paused ? "paused" : "running",
            }}
          />
        </div>
      )}
    </div>
  );
}
