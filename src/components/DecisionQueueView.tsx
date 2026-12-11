import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import {
  formatAgentLabel,
  formatElapsed,
  getSessionDisplayTitle,
  type FocusOutcome,
  type PendingApprovalView,
  type SessionRecord,
} from "../types";
import { AgentLogo, CheckIcon, JumpIcon } from "./Icons";
import { QuickReplyBar } from "./QuickReplyBar";
import { getRiskBadgeMeta, getStatusMeta } from "./session/sessionHelpers";
import { SessionTranscriptTail } from "./session/SessionTranscriptTail";

export function DecisionQueueView({
  sessions,
  approvalsBySession,
  nowMs,
  quickReplyPresets,
  onResolveApproval,
  onClose,
}: {
  sessions: SessionRecord[];
  approvalsBySession: Map<string, PendingApprovalView>;
  nowMs: number;
  quickReplyPresets?: string[];
  onResolveApproval: (
    approvalId: string,
    decision: "allow" | "deny" | "fallback",
    reason?: string,
  ) => void;
  onClose: () => void;
}) {
  const [cursor, setCursor] = useState(0);
  const [denyReasonOpen, setDenyReasonOpen] = useState(false);
  const [denyReason, setDenyReason] = useState("");
  const [confirmHighRisk, setConfirmHighRisk] = useState(false);
  const [feedback, setFeedback] = useState<string | null>(null);

  const safeIndex = sessions.length > 0 ? cursor % sessions.length : 0;
  const current = sessions[safeIndex] ?? null;
  const pendingApproval = current
    ? approvalsBySession.get(current.session_id) ?? null
    : null;

  useEffect(() => {
    setDenyReasonOpen(false);
    setDenyReason("");
    setConfirmHighRisk(false);
    setFeedback(null);
  }, [current?.session_id, pendingApproval?.approval_id]);

  if (!current) {
    return (
      <div className="flex h-full flex-col items-center justify-center gap-3 px-6 text-center">
        <div
          className="flex h-10 w-10 items-center justify-center rounded-full"
          style={{
            background: "var(--st-done-soft)",
            border: "1px solid var(--st-done-border)",
            color: "var(--st-done)",
          }}
        >
          <CheckIcon size={18} />
        </div>
        <p className="text-hud-md font-medium" style={{ color: "var(--ink)" }}>
          待办决策队列已全部清零
        </p>
        <p className="text-hud-xs" style={{ color: "var(--ink-3)" }}>
          当前没有等待审批、待回复或异常会话
        </p>
        <button
          type="button"
          onClick={onClose}
          className="hud-btn text-hud-xs mt-1 h-8 cursor-pointer rounded-md px-4 font-medium"
          style={{
            background: "var(--accent-soft)",
            border: "1px solid var(--accent-border)",
            color: "var(--accent)",
          }}
        >
          返回会话列表
        </button>
      </div>
    );
  }

  const meta = getStatusMeta(current);
  const displayTitle = getSessionDisplayTitle(current);
  const riskBadge = getRiskBadgeMeta(
    pendingApproval?.risk_level ?? current.risk_level,
  );
  const isHighRisk =
    (pendingApproval?.risk_level ?? current.risk_level) === "high";

  const handleJump = async () => {
    try {
      const outcome = await invoke<FocusOutcome>("cmd_jump_to_session", {
        sessionId: current.session_id,
      });
      if (outcome === "not_found") {
        setFeedback("未找到原窗口，请手动切回对应终端或 IDE");
      } else {
        setFeedback(`已切回 ${current.project_name} · ${displayTitle}`);
      }
    } catch {
      setFeedback("切窗失败");
    }
  };

  return (
    <div className="hud-scroller flex h-full flex-col gap-3 px-4 py-3">
      {/* Queue Progress Header */}
      <div className="flex items-center justify-between gap-2">
        <div className="flex items-center gap-2">
          <span
            className="font-mono-tabular text-hud-xs rounded px-2 py-0.5 font-semibold"
            style={{
              background: "var(--st-wait-soft)",
              border: "1px solid var(--st-wait-border)",
              color: "var(--st-wait)",
            }}
          >
            待办决策 {safeIndex + 1} / {sessions.length}
          </span>
          <span className="text-hud-xs" style={{ color: "var(--ink-3)" }}>
            逐条聚焦处理
          </span>
        </div>
        <div className="flex items-center gap-1.5">
          {sessions.length > 1 && (
            <button
              type="button"
              onClick={() => setCursor((c) => (c + 1) % sessions.length)}
              className="hud-btn text-hud-xs h-7 cursor-pointer rounded px-2.5"
              style={{
                background: "var(--well)",
                border: "1px solid var(--hairline)",
                color: "var(--ink-2)",
              }}
            >
              跳过下一条
            </button>
          )}
          <button
            type="button"
            onClick={onClose}
            className="hud-btn text-hud-xs h-7 cursor-pointer rounded px-2.5"
            style={{
              background: "var(--well)",
              border: "1px solid var(--hairline)",
              color: "var(--ink-3)",
            }}
          >
            退出队列
          </button>
        </div>
      </div>

      {/* Focused Decision Card */}
      <div
        className="space-y-3 rounded-lg p-3.5"
        style={{
          background: "var(--well)",
          border: `1px solid ${
            isHighRisk ? "var(--st-error-border)" : "var(--rim)"
          }`,
        }}
      >
        {/* Title & Status */}
        <div className="flex items-start justify-between gap-2">
          <div className="min-w-0 space-y-1">
            <div className="flex items-center gap-2">
              <span className={`led-dot ${meta.ledClass}`} />
              <AgentLogo agent={current.agent} size={15} />
              <span
                className="text-hud-md truncate font-semibold"
                style={{ color: "var(--ink)" }}
              >
                {displayTitle}
              </span>
            </div>
            <div
              className="font-mono-tabular text-hud-2xs flex flex-wrap items-center gap-2"
              style={{ color: "var(--ink-3)" }}
            >
              <span>{current.project_name}</span>
              <span>·</span>
              <span>{formatAgentLabel(current.agent)}</span>
              {current.git_branch && (
                <>
                  <span>·</span>
                  <span>{current.git_branch}</span>
                </>
              )}
              <span>·</span>
              <span>已等待 {formatElapsed(current.status_changed_at_ms, nowMs)}</span>
            </div>
          </div>

          <div className="flex shrink-0 items-center gap-1.5">
            {riskBadge && (
              <span
                className="text-hud-2xs rounded px-2 py-0.5 font-semibold"
                style={{
                  background: riskBadge.bg,
                  border: `1px solid ${riskBadge.border}`,
                  color: riskBadge.color,
                }}
              >
                {riskBadge.label}
              </span>
            )}
            <span
              className="text-hud-xs font-medium"
              style={{ color: meta.textColor }}
            >
              {meta.label}
            </span>
          </div>
        </div>

        {/* Active Pending Approval Command Gate */}
        {pendingApproval ? (
          <div
            className="space-y-2.5 rounded-md p-3"
            style={{
              background: isHighRisk
                ? "var(--st-error-soft)"
                : "var(--st-wait-soft)",
              border: `1px solid ${
                isHighRisk ? "var(--st-error-border)" : "var(--st-wait-border)"
              }`,
            }}
          >
            <div className="flex items-center justify-between gap-2">
              <span
                className="text-hud-xs font-semibold"
                style={{
                  color: isHighRisk ? "var(--st-error)" : "var(--st-wait)",
                }}
              >
                待审批工具：{pendingApproval.tool_name}
              </span>
              <span
                className="font-mono-tabular text-hud-2xs"
                style={{ color: "var(--ink-3)" }}
              >
                剩余{" "}
                {Math.max(
                  0,
                  Math.ceil((pendingApproval.expires_at_ms - nowMs) / 1000),
                )}
                s
              </span>
            </div>
            <pre
              className="font-mono-tabular text-hud-xs m-0 max-h-[100px] overflow-auto rounded p-2 whitespace-pre-wrap break-all"
              style={{
                background: "var(--shell-solid)",
                border: "1px solid var(--hairline)",
                color: "var(--ink)",
              }}
            >
              {pendingApproval.command_summary}
            </pre>

            {denyReasonOpen && (
              <input
                type="text"
                autoFocus
                value={denyReason}
                onChange={(e) => setDenyReason(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === "Enter") {
                    e.preventDefault();
                    onResolveApproval(
                      pendingApproval.approval_id,
                      "deny",
                      denyReason.trim() || undefined,
                    );
                  } else if (e.key === "Escape") {
                    setDenyReasonOpen(false);
                  }
                }}
                placeholder="可选：填写拒绝理由，回车拒绝..."
                className="text-hud-xs h-7.5 w-full rounded px-2.5 outline-none"
                style={{
                  background: "var(--shell-solid)",
                  border: "1px solid var(--st-error-border)",
                  color: "var(--ink)",
                }}
              />
            )}

            <div className="flex flex-wrap items-center gap-2">
              <button
                type="button"
                onClick={() => {
                  if (isHighRisk && !confirmHighRisk) {
                    setConfirmHighRisk(true);
                    return;
                  }
                  onResolveApproval(pendingApproval.approval_id, "allow");
                }}
                className="hud-btn text-hud-xs h-7.5 cursor-pointer rounded px-3 font-medium"
                style={
                  isHighRisk
                    ? {
                        background: confirmHighRisk
                          ? "var(--st-error)"
                          : "var(--st-error-soft)",
                        border: "1px solid var(--st-error-border)",
                        color: confirmHighRisk ? "#ffffff" : "var(--st-error)",
                      }
                    : {
                        background: "var(--st-done-soft)",
                        border: "1px solid var(--st-done-border)",
                        color: "var(--st-done)",
                      }
                }
              >
                {isHighRisk
                  ? confirmHighRisk
                    ? "再次点击确认放行高危命令"
                    : "高危放行（需二次确认）"
                  : "批准执行"}
              </button>
              <button
                type="button"
                onClick={() => {
                  if (!denyReasonOpen) {
                    setDenyReasonOpen(true);
                  } else {
                    onResolveApproval(
                      pendingApproval.approval_id,
                      "deny",
                      denyReason.trim() || undefined,
                    );
                  }
                }}
                className="hud-btn text-hud-xs h-7.5 cursor-pointer rounded px-3 font-medium"
                style={{
                  background: "var(--st-error-soft)",
                  border: "1px solid var(--st-error-border)",
                  color: "var(--st-error)",
                }}
              >
                {denyReasonOpen ? "确认拒绝" : "拒绝"}
              </button>
              <button
                type="button"
                onClick={() => {
                  onResolveApproval(pendingApproval.approval_id, "fallback");
                  void handleJump();
                }}
                className="hud-btn text-hud-xs h-7.5 cursor-pointer rounded px-2.5"
                style={{
                  background: "var(--shell-solid)",
                  border: "1px solid var(--hairline)",
                  color: "var(--ink-2)",
                }}
              >
                切回原终端处理
              </button>
            </div>
          </div>
        ) : (
          current.status_reason && (
            <div
              className="text-hud-xs rounded-md px-3 py-2 leading-relaxed"
              style={{
                background: "var(--shell-solid)",
                borderLeft: `2px solid ${meta.textColor}`,
                color: "var(--ink)",
              }}
            >
              {current.status_reason}
            </div>
          )
        )}

        {/* Scrubbed Transcript Tail (No LLM Needed) */}
        <SessionTranscriptTail
          sessionId={current.session_id}
          refreshKey={current.last_heartbeat_at_ms}
          isOpen
          defaultExpanded
          maxTurns={4}
        />

        {/* Direct Quick Reply right inside Decision Queue */}
        <QuickReplyBar
          sessionId={current.session_id}
          presets={quickReplyPresets}
          onClose={() => {}}
        />

        {/* Secondary Actions */}
        <div className="flex items-center justify-between gap-2 pt-0.5">
          <button
            type="button"
            onClick={() =>
              void invoke("cmd_mark_read", { sessionId: current.session_id })
            }
            className="hud-btn text-hud-xs h-7 cursor-pointer rounded px-2.5"
            style={{
              background: "var(--shell-solid)",
              border: "1px solid var(--hairline)",
              color: "var(--ink-2)",
            }}
          >
            标记已读
          </button>
          <button
            type="button"
            onClick={() => void handleJump()}
            className="hud-btn text-hud-xs inline-flex h-7 cursor-pointer items-center gap-1.5 rounded px-3 font-medium"
            style={{
              background: "var(--accent-soft)",
              border: "1px solid var(--accent-border)",
              color: "var(--accent)",
            }}
          >
            <span>跳回会话</span>
            <JumpIcon size={12} />
          </button>
        </div>

        {feedback && (
          <p className="text-hud-xs" style={{ color: "var(--st-wait)" }}>
            {feedback}
          </p>
        )}
      </div>
    </div>
  );
}
