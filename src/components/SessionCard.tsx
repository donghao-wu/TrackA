import {
  useEffect,
  useRef,
  useState,
  type CSSProperties,
  type MouseEvent,
} from "react";
import { invoke } from "@tauri-apps/api/core";
import {
  formatAgentLabel,
  formatElapsed,
  formatTokenCompact,
  toViewTransitionName,
  type CommandRiskLevel,
  type FocusOutcome,
  type SessionRecord,
} from "../types";
import { copyTextToClipboard } from "../utils/clipboard";
import {
  AgentLogo,
  ArchiveIcon,
  BellOffIcon,
  CheckIcon,
  CircleOutlineIcon,
  CopyIcon,
  JumpIcon,
  NoteIcon,
  PinIcon,
} from "./Icons";

interface StatusMeta {
  label: string;
  ledClass: string;
  textColor: string;
  railColor: string | null;
}

function getStatusMeta(s: SessionRecord): StatusMeta {
  if (s.status === "WAITING_APPROVAL") {
    if (s.approval_confidence === "confirmed") {
      const isHigh = s.risk_level === "high";
      return {
        label: "待审批",
        ledClass: isHigh ? "led-error" : "led-wait",
        textColor: isHigh ? "var(--st-error)" : "var(--st-wait)",
        railColor: isHigh ? "var(--st-error)" : "var(--st-wait)",
      };
    }
    return {
      label: "疑似等待",
      ledClass: "led-wait",
      textColor: "var(--st-wait)",
      railColor: null,
    };
  }
  switch (s.status) {
    case "WAITING_INPUT":
      return {
        label: "待回复",
        ledClass: "led-wait",
        textColor: "var(--st-wait)",
        railColor: "var(--st-wait)",
      };
    case "ERROR":
      return {
        label: "异常",
        ledClass: "led-error",
        textColor: "var(--st-error)",
        railColor: "var(--st-error)",
      };
    case "RUNNING":
      return {
        label: "进行中",
        ledClass: "led-running",
        textColor: "var(--st-running)",
        railColor: null,
      };
    case "STALLED":
      return {
        label: "疑似卡死",
        ledClass: "led-wait",
        textColor: "var(--st-wait)",
        railColor: "var(--st-wait)",
      };
    case "COMPLETED":
      return {
        label: s.flags.unread ? "已完成" : "已阅",
        ledClass: "led-done",
        textColor: "var(--st-done)",
        railColor: null,
      };
    default:
      return {
        label: "待命",
        ledClass: "led-idle",
        textColor: "var(--ink-3)",
        railColor: null,
      };
  }
}

function getRiskBadgeMeta(level: CommandRiskLevel | null | undefined): {
  label: string;
  bg: string;
  border: string;
  color: string;
  title: string;
} | null {
  switch (level) {
    case "high":
      return {
        label: "高危",
        bg: "var(--st-error-soft)",
        border: "var(--st-error-border)",
        color: "var(--st-error)",
        title: "检测到破坏性删除、强制覆盖或敏感路径高危操作，请仔细核对命令后再放行",
      };
    case "medium":
      return {
        label: "变更",
        bg: "var(--st-wait-soft)",
        border: "var(--st-wait-border)",
        color: "var(--st-wait)",
        title: "包含文件修改、依赖安装或常规状态变更",
      };
    case "low":
      return {
        label: "只读",
        bg: "var(--well)",
        border: "var(--hairline)",
        color: "var(--ink-3)",
        title: "纯查询或本地测试验证命令",
      };
    default:
      return null;
  }
}

export function SessionCard({
  session,
  nowMs,
  enableViewTransition = false,
  isSelected = false,
  isExpanded,
  onToggleExpand,
  onSelect,
  shortcutNumber = null,
  contextWarnTokens = 120_000,
  contextCriticalTokens = 160_000,
}: {
  session: SessionRecord;
  nowMs: number;
  enableViewTransition?: boolean;
  isSelected?: boolean;
  isExpanded?: boolean;
  onToggleExpand?: (open: boolean) => void;
  onSelect?: () => void;
  shortcutNumber?: number | null;
  contextWarnTokens?: number;
  contextCriticalTokens?: number;
}) {
  const [editingNote, setEditingNote] = useState(false);
  const [noteDraft, setNoteDraft] = useState(session.context.user_note ?? "");
  const [jumpFeedback, setJumpFeedback] = useState<string | null>(null);
  const [copiedSummary, setCopiedSummary] = useState(false);
  const skipNextBlurSaveRef = useRef(false);
  const detailsRef = useRef<HTMLDetailsElement | null>(null);

  useEffect(() => {
    if (isSelected && detailsRef.current) {
      detailsRef.current.scrollIntoView({ block: "nearest" });
    }
  }, [isSelected]);

  const meta = getStatusMeta(session);
  const riskBadge =
    session.status === "WAITING_APPROVAL" &&
    session.approval_confidence === "confirmed"
      ? getRiskBadgeMeta(session.risk_level)
      : null;
  const ctxTokens = session.latest_context_tokens ?? 0;
  const totalTokens = session.total_session_tokens ?? 0;
  const isCtxCritical = ctxTokens >= contextCriticalTokens;
  const isCtxWarn = !isCtxCritical && ctxTokens >= contextWarnTokens;
  const elapsed = formatElapsed(session.status_changed_at_ms, nowMs);
  const doneSteps = session.context.steps.filter(
    (st) => st.status === "done",
  ).length;
  const totalSteps = session.context.steps.length;
  const pct = totalSteps > 0 ? Math.round((doneSteps / totalSteps) * 100) : 0;
  const isBlocker =
    session.status === "WAITING_APPROVAL" ||
    session.status === "WAITING_INPUT" ||
    session.status === "ERROR";

  const summaryLine =
    isBlocker && session.status_reason
      ? session.status_reason
      : session.context.goal ??
        session.context.current_focus ??
        session.context.last_tool_call ??
        "等待任务输入...";

  const saveNote = async () => {
    setEditingNote(false);
    const trimmed = noteDraft.trim();
    if (trimmed === (session.context.user_note ?? "")) return;
    await invoke("cmd_update_user_note", {
      sessionId: session.session_id,
      note: trimmed.length > 0 ? trimmed : null,
    });
  };

  const handleJump = async (e?: MouseEvent) => {
    e?.preventDefault();
    e?.stopPropagation();
    try {
      const outcome = await invoke<FocusOutcome>("cmd_jump_to_session", {
        sessionId: session.session_id,
      });
      if (outcome === "not_found") {
        setJumpFeedback("未找到原窗口，请手动切回对应终端或 IDE");
        setTimeout(() => setJumpFeedback(null), 3000);
      }
    } catch {
      setJumpFeedback("切窗失败");
      setTimeout(() => setJumpFeedback(null), 2500);
    }
  };

  const handleCopySummary = async () => {
    try {
      const md = await invoke<string>("cmd_export_handoff_markdown", {
        sessionId: session.session_id,
      });
      const ok = await copyTextToClipboard(md);
      if (ok) {
        setCopiedSummary(true);
        setTimeout(() => setCopiedSummary(false), 1800);
      } else {
        setJumpFeedback("复制剪贴板失败");
        setTimeout(() => setJumpFeedback(null), 2500);
      }
    } catch (err) {
      setJumpFeedback(`导出失败: ${String(err)}`);
      setTimeout(() => setJumpFeedback(null), 2500);
    }
  };

  const controlledExpand = typeof isExpanded === "boolean" && Boolean(onToggleExpand);
  const rowStyle: CSSProperties = {
    borderBottom: "1px solid var(--hairline)",
    ...(isSelected
      ? {
          outline: "1px solid var(--accent-border)",
          outlineOffset: "-1px",
          background: isExpanded ? undefined : "var(--hover)",
        }
      : {}),
    ...(enableViewTransition
      ? { viewTransitionName: toViewTransitionName(session.session_id) }
      : {}),
  };

  return (
    <details
      ref={detailsRef}
      {...(controlledExpand ? { open: isExpanded } : {})}
      data-session-selected={isSelected ? "true" : undefined}
      className={`session-details group/row relative ${enableViewTransition ? "session-vt-row" : ""}`}
      style={rowStyle}
    >
      {meta.railColor && (
        <span
          aria-hidden="true"
          className="pointer-events-none absolute inset-y-0 left-0 w-[2px]"
          style={{ background: meta.railColor }}
        />
      )}

      {/* Default Collapsed Row: 1-second scan (Status + Risk + Elapsed + Project/Branch + Official Logo + Jump) */}
      <summary
        onClick={(e) => {
          if ((e.target as HTMLElement).closest("button, a, input")) return;
          onSelect?.();
          if (controlledExpand && onToggleExpand) {
            e.preventDefault();
            onToggleExpand(!isExpanded);
          }
        }}
        className="cursor-pointer px-3.5 py-2.5 transition-colors hover:bg-[var(--hover)]"
      >
        <div className="flex items-center justify-between gap-2">
          <div className="flex min-w-0 items-center gap-1.5 text-[12px]">
            <span className={`led-dot ${meta.ledClass}`} />
            <span
              className="shrink-0 text-[11.5px] font-medium"
              style={{ color: meta.textColor }}
            >
              {meta.label}
            </span>
            {riskBadge && (
              <span
                title={riskBadge.title}
                className="shrink-0 rounded px-1 py-px text-[10px] font-semibold leading-tight"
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
              className="font-mono-tabular shrink-0 text-[11px]"
              style={{ color: "var(--ink-3)" }}
            >
              {elapsed}
            </span>
            <span style={{ color: "var(--ink-3)" }}>·</span>
            <span
              className="truncate text-[12.5px] font-semibold"
              style={{ color: "var(--ink)" }}
            >
              {session.project_name}
              {session.disambiguation_index > 0
                ? ` #${session.disambiguation_index}`
                : ""}
            </span>
            {session.git_branch && (
              <span
                className="font-mono-tabular truncate text-[11px]"
                style={{ color: "var(--ink-3)" }}
              >
                ({session.git_branch})
              </span>
            )}
            {session.flags.pinned && (
              <span
                className="shrink-0"
                style={{ color: "var(--st-wait)" }}
                title="已置顶"
              >
                <PinIcon size={11} />
              </span>
            )}
          </div>

          <div className="flex shrink-0 items-center gap-1.5">
            {(isCtxCritical || isCtxWarn) && (
              <span
                className="font-mono-tabular rounded px-1 py-px text-[9.5px] font-medium"
                style={
                  isCtxCritical
                    ? {
                        background: "var(--st-error-soft)",
                        border: "1px solid var(--st-error-border)",
                        color: "var(--st-error)",
                      }
                    : {
                        background: "var(--st-wait-soft)",
                        border: "1px solid var(--st-wait-border)",
                        color: "var(--st-wait)",
                      }
                }
                title={
                  isCtxCritical
                    ? `当前会话上下文已达 ${ctxTokens.toLocaleString()} tok（高膨胀衰减区），建议展开复制接力摘要新开会话`
                    : `当前会话上下文已达 ${ctxTokens.toLocaleString()} tok，接近长上下文预警线`
                }
              >
                {formatTokenCompact(ctxTokens)} ctx
              </span>
            )}
            {session.environment.type === "wsl" && (
              <span
                className="font-mono-tabular rounded px-1 py-px text-[9.5px]"
                style={{
                  border: "1px solid var(--hairline)",
                  background: "var(--well)",
                  color: "var(--ink-2)",
                }}
              >
                WSL:{session.environment.distro || "Linux"}
              </span>
            )}
            <span
              className="inline-flex items-center"
              title={formatAgentLabel(session.agent)}
            >
              <AgentLogo agent={session.agent} size={14} />
            </span>
            {shortcutNumber !== null && shortcutNumber >= 1 && shortcutNumber <= 9 && (
              <span
                className={`font-mono-tabular rounded px-1 py-px text-[9.5px] transition-opacity ${
                  isSelected ? "opacity-90" : "opacity-0 group-hover/row:opacity-70"
                }`}
                style={{
                  background: "var(--well)",
                  border: "1px solid var(--hairline)",
                  color: "var(--ink-3)",
                }}
                title={`按数字键 ${shortcutNumber} 直接跳回此会话`}
              >
                {shortcutNumber}
              </span>
            )}
            <button
              type="button"
              onClick={(e) => void handleJump(e)}
              className="flex h-6 w-6 cursor-pointer items-center justify-center rounded-md transition-colors hover:bg-[var(--accent-soft)] hover:text-[var(--accent)]"
              style={{ color: "var(--ink-3)" }}
              title="跳回对应窗口"
              aria-label={`跳回 ${session.project_name} 窗口`}
            >
              <JumpIcon size={12} />
            </button>
          </div>
        </div>

        <p
          className="mt-1 truncate text-[12px] leading-snug"
          style={{ color: isBlocker ? "var(--ink)" : "var(--ink-2)" }}
        >
          {summaryLine}
        </p>
      </summary>

      {/* Click-to-Expand Detail Well (3-Second Full Context Recovery) */}
      <div className="px-3.5 pb-3 pt-0.5">
        <div
          className="hud-well space-y-2.5 rounded-lg p-2.5 text-[11.5px]"
          style={{
            background: "var(--well)",
            border: "1px solid var(--hairline)",
          }}
        >
          {/* Full Goal if collapsed line showed blocker reason */}
          {isBlocker && session.status_reason && session.context.goal && (
            <div className="leading-relaxed" style={{ color: "var(--ink-2)" }}>
              {session.context.goal}
            </div>
          )}

          {/* Context Bloat Warning Banner (>= 120K / >= 160K ctx) */}
          {(isCtxCritical || isCtxWarn) && (
            <div
              className="flex items-center justify-between gap-2 rounded-md px-2 py-1.5 text-[11px]"
              style={
                isCtxCritical
                  ? {
                      background: "var(--st-error-soft)",
                      border: "1px solid var(--st-error-border)",
                      color: "var(--st-error)",
                    }
                  : {
                      background: "var(--st-wait-soft)",
                      border: "1px solid var(--st-wait-border)",
                      color: "var(--st-wait)",
                    }
              }
            >
              <span className="min-w-0 truncate">
                上下文窗口 {formatTokenCompact(ctxTokens)} ·{" "}
                {isCtxCritical ? "建议新开清爽会话降本提速" : "上下文水位偏高"}
              </span>
              <button
                type="button"
                onClick={() => void handleCopySummary()}
                className="shrink-0 cursor-pointer rounded px-1.5 py-0.5 text-[10.5px] font-medium transition-opacity hover:opacity-85"
                style={{
                  background: "var(--shell-solid)",
                  border: "1px solid var(--hairline)",
                  color: "var(--ink)",
                }}
              >
                {copiedSummary ? "已复制接力" : "复制新会话接力"}
              </button>
            </div>
          )}

          {/* Dual-Mode Progress: Linear Bar + Step Ratio OR Tool/File Telemetry */}
          {totalSteps > 0 ? (
            <div className="space-y-2">
              <div className="flex items-center gap-2.5">
                <div
                  className="h-[3px] flex-1 overflow-hidden rounded-full"
                  style={{ background: "var(--hairline)" }}
                >
                  <div
                    className="h-full rounded-full transition-all duration-200"
                    style={{
                      width: `${pct}%`,
                      background:
                        session.status === "COMPLETED" || doneSteps === totalSteps
                          ? "var(--st-done)"
                          : "var(--st-running)",
                    }}
                  />
                </div>
                <span
                  className="font-mono-tabular shrink-0 text-[11px]"
                  style={{ color: "var(--ink-2)" }}
                >
                  {doneSteps}/{totalSteps}
                </span>
              </div>

              <ul className="space-y-1">
                {session.context.steps.map((st, idx) => (
                  <li key={idx} className="flex items-start gap-2">
                    <span className="mt-0.5 shrink-0">
                      {st.status === "done" ? (
                        <CheckIcon
                          size={12}
                          className="text-[var(--st-done)]"
                        />
                      ) : st.status === "in_progress" ? (
                        <span
                          className={`led-dot mt-[2px] ${isBlocker ? "led-wait" : "led-running"}`}
                        />
                      ) : (
                        <CircleOutlineIcon
                          size={11}
                          className="text-[var(--ink-3)]"
                        />
                      )}
                    </span>
                    <span
                      style={{
                        color:
                          st.status === "done"
                            ? "var(--ink-3)"
                            : st.status === "in_progress"
                              ? "var(--ink)"
                              : "var(--ink-2)",
                      }}
                    >
                      {st.title}
                    </span>
                  </li>
                ))}
              </ul>
            </div>
          ) : (
            <div
              className="font-mono-tabular flex items-center justify-between gap-2 text-[11px]"
              style={{ color: "var(--ink-3)" }}
            >
              <span className="truncate">
                {session.context.tool_call_count} tools ·{" "}
                {session.context.modified_files.length} files
                {ctxTokens > 0
                  ? ` · ${formatTokenCompact(ctxTokens)} ctx`
                  : totalTokens > 0
                    ? ` · ${formatTokenCompact(totalTokens)} tok`
                    : ""}
                {session.context.last_tool_call
                  ? ` · ${session.context.last_tool_call}`
                  : ""}
              </span>
              {session.active_subagent_count > 0 && (
                <span
                  className="shrink-0 rounded px-1.5 py-0.5 text-[10px]"
                  style={{
                    background: "var(--st-running-soft)",
                    color: "var(--st-running)",
                  }}
                >
                  +{session.active_subagent_count} sub
                </span>
              )}
            </div>
          )}

          {/* Modified Files */}
          {session.context.modified_files.length > 0 && (
            <div className="flex flex-wrap gap-1">
              {session.context.modified_files.slice(-6).map((f) => (
                <span
                  key={f}
                  title={f}
                  className="font-mono-tabular max-w-[180px] truncate rounded px-1.5 py-0.5 text-[10.5px]"
                  style={{
                    background: "var(--shell-solid)",
                    border: "1px solid var(--hairline)",
                    color: "var(--ink-2)",
                  }}
                >
                  {f}
                </span>
              ))}
              {session.context.modified_files.length > 6 && (
                <span
                  className="font-mono-tabular px-1 text-[10.5px]"
                  style={{ color: "var(--ink-3)" }}
                >
                  +{session.context.modified_files.length - 6}
                </span>
              )}
            </div>
          )}

          {/* Latest Agent Conclusion */}
          {session.context.last_agent_conclusion && (
            <div
              className="pl-2.5 leading-relaxed"
              style={{
                borderLeft: "2px solid var(--accent)",
                color: "var(--ink-2)",
              }}
            >
              {session.context.last_agent_conclusion}
            </div>
          )}

          {/* Inline Personal Context Note */}
          <div>
            {editingNote ? (
              <input
                type="text"
                autoFocus
                value={noteDraft}
                onChange={(e) => setNoteDraft(e.target.value)}
                onBlur={() => {
                  if (skipNextBlurSaveRef.current) {
                    skipNextBlurSaveRef.current = false;
                    return;
                  }
                  void saveNote();
                }}
                onKeyDown={(e) => {
                  if (e.key === "Enter") {
                    e.preventDefault();
                    e.stopPropagation();
                    skipNextBlurSaveRef.current = true;
                    void saveNote();
                  } else if (e.key === "Escape") {
                    e.preventDefault();
                    e.stopPropagation();
                    skipNextBlurSaveRef.current = true;
                    setNoteDraft(session.context.user_note ?? "");
                    setEditingNote(false);
                  }
                }}
                placeholder="输入个人备忘，回车保存..."
                className="h-7 w-full rounded-md px-2 text-[11.5px] outline-none"
                style={{
                  background: "var(--shell-solid)",
                  border: "1px solid var(--accent-border)",
                  color: "var(--ink)",
                }}
              />
            ) : (
              <button
                type="button"
                onClick={() => {
                  skipNextBlurSaveRef.current = false;
                  setNoteDraft(session.context.user_note ?? "");
                  setEditingNote(true);
                }}
                className="flex h-7 w-full cursor-pointer items-center gap-1.5 rounded-md px-2 text-left text-[11.5px] transition-colors hover:border-[var(--rim)]"
                style={{
                  background: "var(--shell-solid)",
                  border: "1px solid var(--hairline)",
                  color: session.context.user_note ? "var(--ink)" : "var(--ink-3)",
                }}
              >
                <NoteIcon size={11} className="shrink-0 opacity-70" />
                <span className="truncate">
                  {session.context.user_note || "添加个人备忘..."}
                </span>
              </button>
            )}
          </div>

          {jumpFeedback && (
            <p className="text-[10.5px]" style={{ color: "var(--st-wait)" }}>
              {jumpFeedback}
            </p>
          )}

          {/* Quiet Utility Toolbar + Primary Jump CTA */}
          <div className="flex items-center justify-between gap-2 pt-0.5">
            <div className="flex items-center gap-0.5">
              <button
                type="button"
                onClick={() =>
                  void invoke("cmd_set_pinned", {
                    sessionId: session.session_id,
                    pinned: !session.flags.pinned,
                  })
                }
                className="flex h-6 w-6 cursor-pointer items-center justify-center rounded-md transition-colors hover:bg-[var(--hover)]"
                style={{
                  color: session.flags.pinned ? "var(--st-wait)" : "var(--ink-3)",
                  background: session.flags.pinned
                    ? "var(--st-wait-soft)"
                    : "transparent",
                }}
                title={session.flags.pinned ? "取消置顶" : "置顶"}
                aria-label={session.flags.pinned ? "取消置顶" : "置顶"}
              >
                <PinIcon size={12} />
              </button>

              <button
                type="button"
                onClick={() =>
                  void invoke("cmd_set_muted", {
                    sessionId: session.session_id,
                    muted: !session.flags.muted,
                  })
                }
                className="flex h-6 w-6 cursor-pointer items-center justify-center rounded-md transition-colors hover:bg-[var(--hover)]"
                style={{
                  color: session.flags.muted ? "var(--ink)" : "var(--ink-3)",
                  background: session.flags.muted ? "var(--hover)" : "transparent",
                }}
                title={session.flags.muted ? "取消静音" : "静音通知"}
                aria-label={session.flags.muted ? "取消静音" : "静音通知"}
              >
                <BellOffIcon size={12} />
              </button>

              {session.flags.unread && (
                <button
                  type="button"
                  onClick={() =>
                    void invoke("cmd_mark_read", {
                      sessionId: session.session_id,
                    })
                  }
                  className="flex h-6 w-6 cursor-pointer items-center justify-center rounded-md transition-colors hover:bg-[var(--st-done-soft)]"
                  style={{ color: "var(--st-done)" }}
                  title="标记已读"
                  aria-label="标记已读"
                >
                  <CheckIcon size={12} />
                </button>
              )}

              <button
                type="button"
                onClick={() => void handleCopySummary()}
                className="inline-flex h-6 cursor-pointer items-center gap-1 rounded-md px-2 text-[11px] transition-colors hover:bg-[var(--hover)]"
                style={{
                  color: copiedSummary ? "var(--st-done)" : "var(--ink-2)",
                  background: copiedSummary
                    ? "var(--st-done-soft)"
                    : "transparent",
                }}
                title="复制脱敏 Markdown 上下文摘要，便于粘贴给其他 Agent 延续任务"
              >
                {copiedSummary ? <CheckIcon size={11} /> : <CopyIcon size={11} />}
                <span>{copiedSummary ? "已复制" : "复制摘要"}</span>
              </button>

              {!session.flags.archived && (
                <button
                  type="button"
                  onClick={() =>
                    void invoke("cmd_archive_session", {
                      sessionId: session.session_id,
                    })
                  }
                  className="flex h-6 w-6 cursor-pointer items-center justify-center rounded-md transition-colors hover:bg-[var(--hover)]"
                  style={{ color: "var(--ink-3)" }}
                  title="归档会话"
                  aria-label="归档会话"
                >
                  <ArchiveIcon size={12} />
                </button>
              )}
            </div>

            <button
              type="button"
              onClick={(e) => void handleJump(e)}
              className="inline-flex h-6.5 cursor-pointer items-center gap-1 rounded-md px-2.5 text-[11px] font-medium transition-opacity hover:opacity-90 active:scale-[0.98]"
              style={{
                background: "var(--accent-soft)",
                border: "1px solid var(--accent-border)",
                color: "var(--accent)",
              }}
            >
              <span>跳回窗口</span>
              <JumpIcon size={11} />
            </button>
          </div>
        </div>
      </div>
    </details>
  );
}
