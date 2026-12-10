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
  getSessionDisplayTitle,
  hasDistinctProjectBadge,
  isActionableSession,
  isRunningSession,
  toViewTransitionName,
  type CommandRiskLevel,
  type FocusOutcome,
  type GitDiffSnapshot,
  type MemoryAnchor,
  type PendingApprovalView,
  type SessionRecord,
} from "../types";
import { copyTextToClipboard } from "../utils/clipboard";
import { QuickReplyBar } from "./QuickReplyBar";
import {
  AgentLogo,
  ArchiveIcon,
  BellOffIcon,
  CheckIcon,
  ChevronDownIcon,
  CircleOutlineIcon,
  CopyIcon,
  JumpIcon,
  NoteIcon,
  PinIcon,
  RefreshIcon,
  SubagentBranchIcon,
} from "./Icons";
import { HudTooltip } from "./HudTooltip";
import { useDelayedUnmount } from "../utils/useDelayedUnmount";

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
  childSessions = [],
  nowMs,
  enableViewTransition = false,
  isSelected = false,
  isPulsed = false,
  isExpanded,
  onToggleExpand,
  onSelect,
  shortcutNumber = null,
  contextWarnTokens = 120_000,
  contextCriticalTokens = 160_000,
  llmEnabled = false,
  hideProjectBadge = false,
  selectable = false,
  checked = false,
  onToggleCheck,
  quickReplyPresets,
  pendingApproval = null,
  onResolveApproval,
}: {
  session: SessionRecord;
  childSessions?: SessionRecord[];
  nowMs: number;
  enableViewTransition?: boolean;
  isSelected?: boolean;
  isPulsed?: boolean;
  isExpanded?: boolean;
  onToggleExpand?: (open: boolean) => void;
  onSelect?: () => void;
  shortcutNumber?: number | null;
  contextWarnTokens?: number;
  contextCriticalTokens?: number;
  llmEnabled?: boolean;
  hideProjectBadge?: boolean;
  selectable?: boolean;
  checked?: boolean;
  onToggleCheck?: (sessionId: string) => void;
  quickReplyPresets?: string[];
  pendingApproval?: PendingApprovalView | null;
  onResolveApproval?: (
    approvalId: string,
    decision: "allow" | "deny" | "fallback",
    reason?: string,
  ) => void;
}) {
  const [editingNote, setEditingNote] = useState(false);
  const [noteDraft, setNoteDraft] = useState(session.context.user_note ?? "");
  const [jumpFeedback, setJumpFeedback] = useState<string | null>(null);
  const [replyOpen, setReplyOpen] = useState(false);
  const [denyReasonOpen, setDenyReasonOpen] = useState(false);
  const [denyReason, setDenyReason] = useState("");
  const [copiedSummary, setCopiedSummary] = useState(false);
  const [compressingHandoff, setCompressingHandoff] = useState(false);
  const [refreshingAnchor, setRefreshingAnchor] = useState(false);
  const [localAnchor, setLocalAnchor] = useState<MemoryAnchor | null>(null);
  const [uncontrolledOpen, setUncontrolledOpen] = useState(false);
  const [subagentsOpen, setSubagentsOpen] = useState(false);
  const [gitDiff, setGitDiff] = useState<GitDiffSnapshot | null>(null);
  const [diffLoading, setDiffLoading] = useState(false);
  const [showAllGitFiles, setShowAllGitFiles] = useState(false);
  const [activeDiffFile, setActiveDiffFile] = useState<string | null>(null);
  const [diffPreviewText, setDiffPreviewText] = useState<string | null>(null);
  const [diffPreviewLoading, setDiffPreviewLoading] = useState(false);
  const skipNextBlurSaveRef = useRef(false);
  const detailsRef = useRef<HTMLElement | null>(null);
  const diffReqSeqRef = useRef(0);
  const previewReqSeqRef = useRef(0);

  const controlledExpand = typeof isExpanded === "boolean" && Boolean(onToggleExpand);
  const effectiveOpen = controlledExpand ? Boolean(isExpanded) : uncontrolledOpen;
  const shouldRenderDetail = useDelayedUnmount(effectiveOpen, 230);
  const shouldRenderSubagents = useDelayedUnmount(subagentsOpen, 230);

  const loadGitDiff = async (forceRefresh: boolean) => {
    if (!session.workspace_path) return;
    const seq = ++diffReqSeqRef.current;
    setDiffLoading(true);
    try {
      const snap = await invoke<GitDiffSnapshot>("cmd_get_workspace_git_diff", {
        sessionId: session.session_id,
        forceRefresh,
      });
      if (seq === diffReqSeqRef.current) {
        setGitDiff(snap);
      }
    } catch {
      // Non-git or inaccessible workspace fails silently with zero UI noise
    } finally {
      if (seq === diffReqSeqRef.current) {
        setDiffLoading(false);
      }
    }
  };

  useEffect(() => {
    setGitDiff(null);
    setLocalAnchor(null);
    setShowAllGitFiles(false);
    setActiveDiffFile(null);
    setDiffPreviewText(null);
    setDiffPreviewLoading(false);
  }, [session.session_id, session.workspace_path]);

  useEffect(() => {
    if (!effectiveOpen || !session.workspace_path) return;
    void loadGitDiff(false);
  }, [effectiveOpen, session.session_id, session.workspace_path, session.last_heartbeat_at_ms]);

  useEffect(() => {
    if (!effectiveOpen) {
      setActiveDiffFile(null);
      setDiffPreviewText(null);
      setDiffPreviewLoading(false);
    }
  }, [effectiveOpen]);

  const handleOpenFileInIde = async (relPath: string) => {
    try {
      const opened = await invoke<boolean>("cmd_open_workspace_file", {
        sessionId: session.session_id,
        relPath,
      });
      if (!opened) {
        setJumpFeedback(`未能调起 IDE 打开 ${relPath}`);
        setTimeout(() => setJumpFeedback(null), 2600);
      }
    } catch (err) {
      setJumpFeedback(`打开文件失败: ${String(err)}`);
      setTimeout(() => setJumpFeedback(null), 2600);
    }
  };

  const handleToggleFilePreview = async (relPath: string) => {
    if (activeDiffFile === relPath) {
      setActiveDiffFile(null);
      setDiffPreviewText(null);
      setDiffPreviewLoading(false);
      return;
    }
    const seq = ++previewReqSeqRef.current;
    setActiveDiffFile(relPath);
    setDiffPreviewText(null);
    setDiffPreviewLoading(true);
    try {
      const text = await invoke<string>("cmd_get_file_diff_preview", {
        sessionId: session.session_id,
        relPath,
      });
      if (seq === previewReqSeqRef.current) {
        setDiffPreviewText(text);
      }
    } catch (err) {
      if (seq === previewReqSeqRef.current) {
        setDiffPreviewText(`无法获取 Diff 预览: ${String(err)}`);
      }
    } finally {
      if (seq === previewReqSeqRef.current) {
        setDiffPreviewLoading(false);
      }
    }
  };

  useEffect(() => {
    if ((isSelected || isPulsed) && detailsRef.current) {
      detailsRef.current.scrollIntoView({ block: "nearest", behavior: "smooth" });
    }
  }, [isSelected, isPulsed]);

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

  const displayTitle = getSessionDisplayTitle(session);
  const showProjectBadge =
    !hideProjectBadge && hasDistinctProjectBadge(session, displayTitle);

  const summaryLine = (() => {
    if (isBlocker && session.status_reason) {
      return session.status_reason;
    }
    const candidates = [
      session.context.current_focus,
      session.context.last_agent_conclusion,
      session.context.goal,
      session.context.last_tool_call,
    ];
    if (session.session_title?.trim()) {
      return (
        session.context.goal ??
        session.context.current_focus ??
        session.context.last_agent_conclusion ??
        session.context.last_tool_call ??
        "等待任务输入..."
      );
    }
    for (const c of candidates) {
      if (c && c.trim() && c.trim() !== displayTitle) {
        return c;
      }
    }
    return (
      session.context.goal ??
      session.context.current_focus ??
      session.context.last_tool_call ??
      "等待任务输入..."
    );
  })();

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
      } else if (
        outcome === "focused_exact_window" ||
        outcome === "focused_fallback_process_window"
      ) {
        setJumpFeedback(`已切到 ${session.project_name} 窗口 · 目标会话：${displayTitle}`);
        setTimeout(() => setJumpFeedback(null), 3200);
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

  const handleSmartHandoff = async () => {
    setCompressingHandoff(true);
    try {
      const md = await invoke<string>("cmd_generate_smart_handoff", {
        sessionId: session.session_id,
      });
      const ok = await copyTextToClipboard(md);
      if (ok) {
        setCopiedSummary(true);
        setTimeout(() => setCopiedSummary(false), 2000);
      } else {
        setJumpFeedback("复制剪贴板失败");
        setTimeout(() => setJumpFeedback(null), 2500);
      }
    } catch (err) {
      setJumpFeedback(`接力压缩失败: ${String(err)}`);
      setTimeout(() => setJumpFeedback(null), 2800);
    } finally {
      setCompressingHandoff(false);
    }
  };

  const handleRefreshAnchor = async () => {
    if (refreshingAnchor) return;
    setRefreshingAnchor(true);
    try {
      const anchor = await invoke<MemoryAnchor>("cmd_refresh_memory_anchor", {
        sessionId: session.session_id,
      });
      if (anchor) setLocalAnchor(anchor);
    } catch (err) {
      setJumpFeedback(`锚点提炼失败: ${String(err)}`);
      setTimeout(() => setJumpFeedback(null), 3000);
    } finally {
      setRefreshingAnchor(false);
    }
  };

  const activeAnchor =
    localAnchor &&
    (!session.memory_anchor ||
      localAnchor.updated_at_ms >= session.memory_anchor.updated_at_ms)
      ? localAnchor
      : session.memory_anchor ?? null;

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

  const isRunning = session.status === "RUNNING";
  const runningChildCount = childSessions.filter((c) => isRunningSession(c)).length;
  const actionableChildCount = childSessions.filter((c) => isActionableSession(c)).length;
  const hasHighSeverityChild = childSessions.some(
    (c) =>
      c.status === "ERROR" ||
      (c.status === "WAITING_APPROVAL" && c.risk_level === "high"),
  );
  const liveSubagentRunning = Math.max(session.active_subagent_count, runningChildCount);
  const toggleOpen = () => {
    onSelect?.();
    if (controlledExpand && onToggleExpand) {
      onToggleExpand(!isExpanded);
    } else {
      setUncontrolledOpen((o) => !o);
    }
  };

  return (
    <article
      ref={detailsRef}
      data-session-selected={isSelected ? "true" : undefined}
      className={`session-details group/row relative ${enableViewTransition ? "session-vt-row" : ""} ${
        isPulsed ? "session-pulse-highlight" : ""
      }`}
      style={rowStyle}
    >
      {/* Semantic left accent rail: always visible for blockers, softly illuminates on hover for all rows */}
      <span
        aria-hidden="true"
        className={`pointer-events-none absolute inset-y-0 left-0 w-[2px] transition-opacity duration-150 ${
          meta.railColor
            ? "opacity-100"
            : isSelected || effectiveOpen
              ? "opacity-80"
              : "opacity-0 group-hover/row:opacity-75"
        }`}
        style={{ background: meta.railColor ?? (isRunning ? "var(--st-running)" : "var(--accent)") }}
      />

      {/* Subtle life-sign shimmer strip at bottom of header for RUNNING sessions */}
      {isRunning && (
        <span
          aria-hidden="true"
          className="running-shimmer-track pointer-events-none absolute inset-x-0 top-0 h-[1.5px]"
        />
      )}

      {/* Default Collapsed Row: 1-second scan (Status + Risk + Elapsed + Project/Branch + Official Logo + Jump) */}
      <div
        role="button"
        tabIndex={0}
        aria-expanded={effectiveOpen}
        onClick={(e) => {
          if ((e.target as HTMLElement).closest("button, a, input")) return;
          if ((selectable || e.shiftKey) && onToggleCheck) {
            onToggleCheck(session.session_id);
            return;
          }
          toggleOpen();
        }}
        onKeyDown={(e) => {
          if (e.target !== e.currentTarget) return;
          if (e.key === "Enter" || e.key === " ") {
            e.preventDefault();
            toggleOpen();
          }
        }}
        className="hud-row-interactive cursor-pointer px-4 py-3 focus:outline-none"
      >
        <div className="flex items-center justify-between gap-2">
          <div className="text-hud-sm flex min-w-0 items-center gap-1.5">
            {selectable && onToggleCheck && (
              <button
                type="button"
                aria-label={checked ? "取消选择会话" : "选择会话参与跨会话综合"}
                onClick={(e) => {
                  e.stopPropagation();
                  onToggleCheck(session.session_id);
                }}
                className="flex h-4 w-4 shrink-0 cursor-pointer items-center justify-center rounded transition-colors"
                style={{
                  background: checked ? "var(--accent)" : "var(--well)",
                  border: `1px solid ${checked ? "var(--accent)" : "var(--rim)"}`,
                  color: "var(--accent-fg)",
                }}
              >
                {checked && <CheckIcon size={10} />}
              </button>
            )}
            <span className={`led-dot ${meta.ledClass}`} />
            <span
              className="text-hud-xs shrink-0 font-medium"
              style={{ color: meta.textColor }}
            >
              {meta.label}
            </span>
            {riskBadge && (
              <HudTooltip content={riskBadge.title} placement="top">
                <span
                  className="text-hud-2xs shrink-0 rounded px-1.5 py-px font-semibold leading-tight"
                  style={{
                    background: riskBadge.bg,
                    border: `1px solid ${riskBadge.border}`,
                    color: riskBadge.color,
                  }}
                >
                  {riskBadge.label}
                </span>
              </HudTooltip>
            )}
            <span
              className="font-mono-tabular text-hud-xs shrink-0"
              style={{ color: "var(--ink-3)" }}
            >
              {elapsed}
            </span>
            <span style={{ color: "var(--ink-3)" }}>·</span>
            <HudTooltip content={displayTitle} placement="top" className="min-w-0">
              <span
                className="text-hud-md truncate font-semibold"
                style={{ color: "var(--ink)" }}
              >
                {displayTitle}
              </span>
            </HudTooltip>
            {showProjectBadge && (
              <HudTooltip
                content={
                  session.git_branch
                    ? `项目 ${session.project_name} · 分支 ${session.git_branch}`
                    : `项目 ${session.project_name}`
                }
                placement="top"
              >
                <span
                  className="font-mono-tabular text-hud-2xs shrink-0 truncate rounded px-1.5 py-px"
                  style={{
                    background: "var(--well)",
                    border: "1px solid var(--hairline)",
                    color: "var(--ink-3)",
                  }}
                >
                  {session.project_name}
                  {session.git_branch ? `:${session.git_branch}` : ""}
                </span>
              </HudTooltip>
            )}
            {!showProjectBadge && session.git_branch && (
              <span
                className="font-mono-tabular text-hud-xs truncate"
                style={{ color: "var(--ink-3)" }}
              >
                ({session.git_branch})
              </span>
            )}
            {session.flags.pinned && (
              <HudTooltip content="已置顶" placement="top">
                <span
                  className="shrink-0"
                  style={{ color: "var(--st-wait)" }}
                >
                  <PinIcon size={12} />
                </span>
              </HudTooltip>
            )}
          </div>

          <div className="flex shrink-0 items-center gap-1.5">
            {(isCtxCritical || isCtxWarn) && (
              <HudTooltip
                placement="top"
                content={
                  isCtxCritical
                    ? `当前会话上下文已达 ${ctxTokens.toLocaleString()} tok（高膨胀衰减区），建议展开复制接力摘要新开会话`
                    : `当前会话上下文已达 ${ctxTokens.toLocaleString()} tok，接近长上下文预警线`
                }
              >
                <span
                  className="font-mono-tabular text-hud-2xs rounded px-1.5 py-px font-medium"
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
                  {formatTokenCompact(ctxTokens)} ctx
                </span>
              </HudTooltip>
            )}
            {session.environment.type === "wsl" && (
              <span
                className="font-mono-tabular text-hud-2xs rounded px-1.5 py-px"
                style={{
                  border: "1px solid var(--hairline)",
                  background: "var(--well)",
                  color: "var(--ink-2)",
                }}
              >
                WSL:{session.environment.distro || "Linux"}
              </span>
            )}
            <HudTooltip content={formatAgentLabel(session.agent)} placement="top">
              <span className="inline-flex items-center">
                <AgentLogo agent={session.agent} size={15} />
              </span>
            </HudTooltip>
            {shortcutNumber !== null && shortcutNumber >= 1 && shortcutNumber <= 9 && (
              <HudTooltip content={`按数字键 ${shortcutNumber} 直接跳回此会话`} placement="top">
                <span
                  className={`font-mono-tabular text-hud-2xs rounded px-1.5 py-px transition-opacity ${
                    isSelected ? "opacity-90" : "opacity-0 group-hover/row:opacity-75"
                  }`}
                  style={{
                    background: "var(--well)",
                    border: "1px solid var(--hairline)",
                    color: "var(--ink-3)",
                  }}
                >
                  {shortcutNumber}
                </span>
              </HudTooltip>
            )}
            {/* Hover-revealed secondary quick actions (PRD v0.3 §8.3 + v0.4 Quick Reply) */}
            <div className="hidden translate-x-1 items-center gap-0.5 opacity-0 transition-all duration-150 group-hover/row:flex group-hover/row:translate-x-0 group-hover/row:opacity-100 group-focus-within/row:flex group-focus-within/row:translate-x-0 group-focus-within/row:opacity-100">
              <HudTooltip content="快捷回复" placement="top">
                <button
                  type="button"
                  onClick={(e) => {
                    e.stopPropagation();
                    setReplyOpen((v) => !v);
                  }}
                  className="hud-btn text-hud-2xs h-6 cursor-pointer rounded px-1.5 font-medium"
                  style={{
                    color: replyOpen ? "var(--accent)" : "var(--ink-2)",
                    background: replyOpen ? "var(--accent-soft)" : "var(--well)",
                    border: `1px solid ${replyOpen ? "var(--accent-border)" : "var(--hairline)"}`,
                  }}
                >
                  回复
                </button>
              </HudTooltip>
              <HudTooltip content="复制上下文摘要" placement="top">
                <button
                  type="button"
                  onClick={(e) => {
                    e.stopPropagation();
                    void handleCopySummary();
                  }}
                  className="hud-icon-btn flex h-6 w-6 cursor-pointer items-center justify-center rounded-md"
                  style={{ color: copiedSummary ? "var(--st-done)" : "var(--ink-3)" }}
                  aria-label="复制上下文摘要"
                >
                  {copiedSummary ? <CheckIcon size={12} /> : <CopyIcon size={12} />}
                </button>
              </HudTooltip>
              <HudTooltip content={session.flags.pinned ? "取消置顶" : "置顶"} placement="top">
                <button
                  type="button"
                  onClick={(e) => {
                    e.stopPropagation();
                    void invoke("cmd_set_pinned", {
                      sessionId: session.session_id,
                      pinned: !session.flags.pinned,
                    });
                  }}
                  className="hud-icon-btn flex h-6 w-6 cursor-pointer items-center justify-center rounded-md"
                  style={{ color: session.flags.pinned ? "var(--st-wait)" : "var(--ink-3)" }}
                  aria-label={session.flags.pinned ? "取消置顶" : "置顶"}
                >
                  <PinIcon size={12} />
                </button>
              </HudTooltip>
            </div>
            <HudTooltip content="跳回对应窗口" placement="top">
              <button
                type="button"
                onClick={(e) => void handleJump(e)}
                className="hud-icon-btn flex h-6.5 w-6.5 cursor-pointer items-center justify-center rounded-md hover:bg-[var(--accent-soft)] hover:text-[var(--accent)]"
                style={{ color: "var(--ink-3)" }}
                aria-label={`跳回 ${displayTitle} 窗口`}
              >
                <JumpIcon size={13} />
              </button>
            </HudTooltip>
            <span
              className="hud-chevron inline-flex h-4 w-4 items-center justify-center opacity-50 group-hover/row:opacity-90"
              data-open={effectiveOpen ? "true" : "false"}
              style={{ color: "var(--ink-3)" }}
              aria-hidden="true"
            >
              <ChevronDownIcon size={12} />
            </span>
          </div>
        </div>

        <p
          className="text-hud-sm mt-1.5 truncate"
          style={{ color: isBlocker ? "var(--ink)" : "var(--ink-2)" }}
        >
          {summaryLine}
        </p>

        {/* Inline Remote Approval Gate (Claude Code Low/Medium risk only, opt-in) */}
        {pendingApproval && pendingApproval.risk_level !== "high" && onResolveApproval && (
          <div
            onClick={(e) => e.stopPropagation()}
            className="mt-2 space-y-1.5 rounded-md p-2"
            style={{
              background: "var(--st-wait-soft)",
              border: "1px solid var(--st-wait-border)",
            }}
          >
            <div className="flex items-center justify-between gap-2">
              <span
                className="font-mono-tabular text-hud-xs truncate font-medium"
                style={{ color: "var(--ink)" }}
              >
                {pendingApproval.command_summary}
              </span>
              <span
                className="font-mono-tabular text-hud-2xs shrink-0"
                style={{ color: "var(--st-wait)" }}
              >
                {Math.max(0, Math.ceil((pendingApproval.expires_at_ms - nowMs) / 1000))}s
              </span>
            </div>
            {denyReasonOpen && (
              <div className="flex items-center gap-1.5">
                <input
                  type="text"
                  autoFocus
                  value={denyReason}
                  onChange={(e) => setDenyReason(e.target.value)}
                  onKeyDown={(e) => {
                    e.stopPropagation();
                    if (e.key === "Enter") {
                      e.preventDefault();
                      onResolveApproval(
                        pendingApproval.approval_id,
                        "deny",
                        denyReason.trim() || undefined,
                      );
                      setDenyReason("");
                      setDenyReasonOpen(false);
                    } else if (e.key === "Escape") {
                      e.preventDefault();
                      setDenyReasonOpen(false);
                    }
                  }}
                  placeholder="可选：填写拒绝纠偏理由，回车拒绝..."
                  className="text-hud-xs h-7 min-w-0 flex-1 rounded px-2 outline-none"
                  style={{
                    background: "var(--surface)",
                    border: "1px solid var(--st-error-border)",
                    color: "var(--ink)",
                  }}
                />
              </div>
            )}
            <div className="flex items-center gap-1.5">
              <button
                type="button"
                onClick={() =>
                  onResolveApproval(pendingApproval.approval_id, "allow")
                }
                className="hud-btn text-hud-xs h-6.5 cursor-pointer rounded px-2.5 font-medium"
                style={{
                  background: "var(--st-done-soft)",
                  border: "1px solid var(--st-done-border)",
                  color: "var(--st-done)",
                }}
              >
                批准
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
                    setDenyReason("");
                    setDenyReasonOpen(false);
                  }
                }}
                className="hud-btn text-hud-xs h-6.5 cursor-pointer rounded px-2.5 font-medium"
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
                onClick={(e) => {
                  onResolveApproval(pendingApproval.approval_id, "fallback");
                  void handleJump(e);
                }}
                className="hud-btn text-hud-xs h-6.5 cursor-pointer rounded px-2"
                style={{
                  background: "var(--surface)",
                  border: "1px solid var(--hairline)",
                  color: "var(--ink-2)",
                }}
              >
                前往终端
              </button>
            </div>
          </div>
        )}

        {/* Inline Quick Reply Bar (toggled from collapsed row or expanded actions) */}
        {replyOpen && (
          <QuickReplyBar
            sessionId={session.session_id}
            presets={quickReplyPresets}
            autoFocus
            onClose={() => setReplyOpen(false)}
          />
        )}

        {!effectiveOpen && jumpFeedback && (
          <p className="text-hud-2xs mt-1 truncate" style={{ color: "var(--st-wait)" }}>
            {jumpFeedback}
          </p>
        )}
      </div>

      {/* Click-to-Expand 60fps Grid Accordion Detail Well (3-Second Full Context Recovery) */}
      <div className="accordion-shell" data-open={effectiveOpen ? "true" : "false"}>
        <div className="accordion-inner">
          {shouldRenderDetail && (
            <div className="px-4 pb-3.5 pt-0.5">
        <div
          className="hud-well text-hud-sm space-y-3 rounded-lg p-3"
          style={{
            background: "var(--well)",
            border: "1px solid var(--hairline)",
          }}
        >
          {/* Structured 3-Line LLM Memory Anchor (PRD v0.2 M1 — zero empty box when off) */}
          {activeAnchor && (
            <div
              className="text-hud-xs space-y-1.5 rounded-md px-3 py-2.5"
              style={{
                background: "var(--shell-solid)",
                border: "1px solid var(--hairline)",
              }}
            >
              <div className="flex items-center justify-between gap-2 pb-0.5">
                <span
                  className="font-mono-tabular text-hud-2xs"
                  style={{ color: "var(--ink-3)" }}
                >
                  记忆锚点 · {activeAnchor.provider_label}
                </span>
                {llmEnabled && (
                  <HudTooltip content="重新提炼三行记忆锚点" placement="top">
                    <button
                      type="button"
                      disabled={refreshingAnchor}
                      onClick={() => void handleRefreshAnchor()}
                      aria-label="重新提炼三行记忆锚点"
                      className="inline-flex h-5.5 w-5.5 cursor-pointer items-center justify-center rounded transition-colors hover:bg-[var(--hover)] disabled:opacity-45"
                      style={{ color: "var(--ink-3)" }}
                    >
                      <span className={refreshingAnchor ? "animate-spin" : ""}>
                        <RefreshIcon size={11} />
                      </span>
                    </button>
                  </HudTooltip>
                )}
              </div>
              <div className="grid grid-cols-[44px_1fr] items-baseline gap-x-2 gap-y-1.5 leading-snug">
                <span className="text-hud-xs" style={{ color: "var(--ink-3)" }}>
                  意图
                </span>
                <span className="text-hud-sm" style={{ color: "var(--ink)" }}>{activeAnchor.intent}</span>
                <span className="text-hud-xs" style={{ color: "var(--ink-3)" }}>
                  进展
                </span>
                <span className="text-hud-sm" style={{ color: "var(--ink-2)" }}>{activeAnchor.progress}</span>
                <span
                  className="text-hud-xs font-medium"
                  style={{
                    color: isBlocker ? "var(--st-wait)" : "var(--accent)",
                  }}
                >
                  下一步
                </span>
                <span className="text-hud-sm" style={{ color: "var(--ink)" }}>
                  {activeAnchor.next_action}
                </span>
              </div>
            </div>
          )}

          {/* Full Goal if collapsed line showed blocker reason */}
          {isBlocker && session.status_reason && session.context.goal && (
            <div className="text-hud-sm leading-relaxed" style={{ color: "var(--ink-2)" }}>
              {session.context.goal}
            </div>
          )}

          {/* Context Bloat Warning Banner (>= 120K / >= 160K ctx) */}
          {(isCtxCritical || isCtxWarn) && (
            <div
              className="text-hud-xs flex items-center justify-between gap-2 rounded-md px-2.5 py-2"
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
                disabled={compressingHandoff}
                onClick={() => void handleSmartHandoff()}
                className="text-hud-xs shrink-0 cursor-pointer rounded px-2 py-0.5 font-medium transition-opacity hover:opacity-85 disabled:opacity-50"
                style={{
                  background: "var(--shell-solid)",
                  border: "1px solid var(--hairline)",
                  color: "var(--ink)",
                }}
              >
                {compressingHandoff
                  ? "压缩中..."
                  : copiedSummary
                    ? "已复制接力"
                    : llmEnabled
                      ? "压缩并复制接力"
                      : "复制新会话接力"}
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
                  className="font-mono-tabular text-hud-xs shrink-0"
                  style={{ color: "var(--ink-2)" }}
                >
                  {doneSteps}/{totalSteps}
                </span>
              </div>

              <ul className="space-y-1.5">
                {session.context.steps.map((st, idx) => (
                  <li key={idx} className="text-hud-sm flex items-start gap-2">
                    <span className="mt-1 shrink-0">
                      {st.status === "done" ? (
                        <CheckIcon
                          size={13}
                          className="text-[var(--st-done)]"
                        />
                      ) : st.status === "in_progress" ? (
                        <span
                          className={`led-dot mt-[2px] ${isBlocker ? "led-wait" : "led-running"}`}
                        />
                      ) : (
                        <CircleOutlineIcon
                          size={12}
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
              className="font-mono-tabular text-hud-xs flex items-center justify-between gap-2"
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
              {liveSubagentRunning > 0 && (
                <span
                  className="text-hud-2xs shrink-0 rounded px-1.5 py-0.5"
                  style={{
                    background: "var(--st-running-soft)",
                    color: "var(--st-running)",
                  }}
                >
                  +{liveSubagentRunning} sub
                </span>
              )}
            </div>
          )}

          {/* Workspace Git Diff Stats, File Chips & Inline 40-Line Scrubbed Diff Preview (Phase 9) */}
          {(() => {
            const liveFiles = gitDiff?.is_git_repo ? gitDiff.files : [];
            const livePathSet = new Set(
              liveFiles.map((f) => f.rel_path.replace(/\\/g, "/").toLowerCase()),
            );
            const liveBaseSet = new Set(
              liveFiles.map((f) => {
                const norm = f.rel_path.replace(/\\/g, "/");
                const parts = norm.split("/");
                return parts[parts.length - 1].toLowerCase();
              }),
            );
            const fallbackModified = session.context.modified_files
              .slice(-6)
              .filter((f) => {
                const norm = f.replace(/\\/g, "/").replace(/^\.\//, "").toLowerCase();
                const parts = norm.split("/");
                const base = parts[parts.length - 1];
                return !livePathSet.has(norm) && !liveBaseSet.has(base);
              });

            if (liveFiles.length === 0 && fallbackModified.length === 0) {
              return null;
            }

            const visibleGitFiles = showAllGitFiles
              ? liveFiles
              : liveFiles.slice(0, 8);

            return (
              <div className="space-y-1.5">
                {liveFiles.length > 0 && gitDiff && (
                  <div className="font-mono-tabular text-hud-xs flex items-center justify-between gap-2">
                    <div className="flex items-center gap-1.5">
                      <span style={{ color: "var(--ink-3)" }}>工作区变更</span>
                      <span style={{ color: "var(--ink-2)" }}>
                        {liveFiles.length}
                        {gitDiff.truncated ? "+" : ""} files
                      </span>
                      <span style={{ color: "var(--st-done)" }}>
                        +{gitDiff.total_insertions}
                      </span>
                      <span style={{ color: "var(--st-error)" }}>
                        -{gitDiff.total_deletions}
                      </span>
                    </div>
                    <HudTooltip content="刷新实时 Git Diff 统计" placement="top">
                      <button
                        type="button"
                        onClick={() => void loadGitDiff(true)}
                        disabled={diffLoading}
                        aria-label="刷新实时 Git Diff 统计"
                        className="inline-flex h-5.5 w-5.5 cursor-pointer items-center justify-center rounded transition-colors hover:bg-[var(--hover)] disabled:opacity-50"
                        style={{ color: "var(--ink-3)" }}
                      >
                        <span className={diffLoading ? "animate-spin" : ""}>
                          <RefreshIcon size={11} />
                        </span>
                      </button>
                    </HudTooltip>
                  </div>
                )}

                <div className="flex flex-wrap items-center gap-1.5">
                  {visibleGitFiles.map((f) => {
                    const isPreviewing = activeDiffFile === f.rel_path;
                    const segs = f.rel_path.split("/");
                    const shortLabel =
                      segs.length > 1
                        ? `${segs[segs.length - 2]}/${segs[segs.length - 1]}`
                        : f.rel_path;
                    return (
                      <div
                        key={f.rel_path}
                        className="font-mono-tabular text-hud-xs inline-flex max-w-full items-center overflow-hidden rounded"
                        style={{
                          background: "var(--shell-solid)",
                          border: `1px solid ${
                            isPreviewing ? "var(--accent-border)" : "var(--hairline)"
                          }`,
                        }}
                      >
                        <HudTooltip content={`在 IDE 中打开: ${f.rel_path}`} placement="top">
                          <button
                            type="button"
                            onClick={() => void handleOpenFileInIde(f.rel_path)}
                            className="max-w-[180px] cursor-pointer truncate px-2 py-0.5 text-left transition-colors hover:bg-[var(--hover)]"
                            style={{ color: "var(--ink-2)" }}
                          >
                            {shortLabel}
                          </button>
                        </HudTooltip>
                        <HudTooltip
                          content={
                            isPreviewing
                              ? "收起 Diff 预览"
                              : `内联预览前 40 行脱敏 Diff: ${f.rel_path}`
                          }
                          placement="top"
                        >
                          <button
                            type="button"
                            onClick={() => void handleToggleFilePreview(f.rel_path)}
                            className="inline-flex shrink-0 cursor-pointer items-center gap-1 px-1.5 py-0.5 transition-colors hover:bg-[var(--hover)]"
                            style={{
                              borderLeft: "1px solid var(--hairline)",
                              background: isPreviewing
                                ? "var(--accent-soft)"
                                : "transparent",
                            }}
                          >
                            {f.is_binary ? (
                              <span style={{ color: "var(--ink-3)" }}>bin</span>
                            ) : f.is_untracked ? (
                              <span style={{ color: "var(--st-done)" }}>
                                {f.insertions > 0 ? `+${f.insertions}` : "新"}
                              </span>
                            ) : (
                              <>
                                {f.insertions > 0 && (
                                  <span style={{ color: "var(--st-done)" }}>
                                    +{f.insertions}
                                  </span>
                                )}
                                {f.deletions > 0 && (
                                  <span style={{ color: "var(--st-error)" }}>
                                    -{f.deletions}
                                  </span>
                                )}
                                {f.insertions === 0 && f.deletions === 0 && (
                                  <span style={{ color: "var(--ink-3)" }}>0</span>
                                )}
                              </>
                            )}
                            <span
                              className="inline-flex transition-transform duration-150"
                              style={{
                                color: isPreviewing ? "var(--accent)" : "var(--ink-3)",
                                transform: isPreviewing
                                  ? "rotate(180deg)"
                                  : "rotate(0deg)",
                              }}
                            >
                              <ChevronDownIcon size={10} />
                            </span>
                          </button>
                        </HudTooltip>
                      </div>
                    );
                  })}

                  {liveFiles.length > 8 && (
                    <button
                      type="button"
                      onClick={() => setShowAllGitFiles((v) => !v)}
                      className="font-mono-tabular text-hud-xs cursor-pointer rounded px-2 py-0.5 transition-colors hover:bg-[var(--hover)]"
                      style={{
                        color: "var(--ink-3)",
                        border: "1px solid var(--hairline)",
                      }}
                    >
                      {showAllGitFiles ? "收起" : `+${liveFiles.length - 8}`}
                    </button>
                  )}

                  {fallbackModified.map((f) => {
                    const canOpen = Boolean(session.workspace_path);
                    return canOpen ? (
                      <HudTooltip key={f} content={`在 IDE 中打开: ${f}`} placement="top">
                        <button
                          type="button"
                          onClick={() => void handleOpenFileInIde(f)}
                          className="font-mono-tabular text-hud-xs max-w-[190px] cursor-pointer truncate rounded px-2 py-0.5 transition-colors hover:bg-[var(--hover)]"
                          style={{
                            background: "var(--shell-solid)",
                            border: "1px solid var(--hairline)",
                            color: "var(--ink-3)",
                          }}
                        >
                          {f}
                        </button>
                      </HudTooltip>
                    ) : (
                      <HudTooltip key={f} content={f} placement="top">
                        <span
                          className="font-mono-tabular text-hud-xs max-w-[190px] truncate rounded px-2 py-0.5"
                          style={{
                            background: "var(--shell-solid)",
                            border: "1px solid var(--hairline)",
                            color: "var(--ink-3)",
                          }}
                        >
                          {f}
                        </span>
                      </HudTooltip>
                    );
                  })}
                </div>

                {/* Inline Scrubbed 40-Line Unified Diff Viewer */}
                {activeDiffFile && (
                  <div
                    className="overflow-hidden rounded-md"
                    style={{
                      background: "var(--shell-solid)",
                      border: "1px solid var(--hairline)",
                    }}
                  >
                    <div
                      className="font-mono-tabular text-hud-2xs flex items-center justify-between gap-2 px-2.5 py-1.5"
                      style={{
                        background: "var(--well)",
                        borderBottom: "1px solid var(--hairline)",
                      }}
                    >
                      <HudTooltip content={activeDiffFile} placement="top" className="min-w-0">
                        <span
                          className="truncate"
                          style={{ color: "var(--ink-2)" }}
                        >
                          {activeDiffFile}
                        </span>
                      </HudTooltip>
                      <div className="flex shrink-0 items-center gap-2.5">
                        <button
                          type="button"
                          onClick={() => void handleOpenFileInIde(activeDiffFile)}
                          className="cursor-pointer transition-opacity hover:opacity-80"
                          style={{ color: "var(--accent)" }}
                        >
                          IDE 打开
                        </button>
                        <button
                          type="button"
                          onClick={() => {
                            setActiveDiffFile(null);
                            setDiffPreviewText(null);
                          }}
                          className="cursor-pointer transition-opacity hover:opacity-80"
                          style={{ color: "var(--ink-3)" }}
                        >
                          收起
                        </button>
                      </div>
                    </div>
                    <div className="hud-scroller max-h-[220px] overflow-x-auto p-2">
                      {diffPreviewLoading ? (
                        <p
                          className="font-mono-tabular text-hud-xs px-1 py-2"
                          style={{ color: "var(--ink-3)" }}
                        >
                          正在读取脱敏 Diff 预览...
                        </p>
                      ) : (
                        <pre className="font-mono-tabular text-hud-xs m-0 leading-[1.5] whitespace-pre">
                          {(diffPreviewText ?? "").split("\n").map((line, idx) => {
                            const isAdd =
                              line.startsWith("+") && !line.startsWith("+++");
                            const isDel =
                              line.startsWith("-") && !line.startsWith("---");
                            const isHunk = line.startsWith("@@");
                            const isMeta =
                              line.startsWith("diff ") ||
                              line.startsWith("index ") ||
                              line.startsWith("--- ") ||
                              line.startsWith("+++ ");
                            return (
                              <div
                                key={idx}
                                className="px-1"
                                style={{
                                  color: isAdd
                                    ? "var(--st-done)"
                                    : isDel
                                      ? "var(--st-error)"
                                      : isHunk
                                        ? "var(--accent)"
                                        : isMeta
                                          ? "var(--ink-3)"
                                          : "var(--ink-2)",
                                  background: isAdd
                                    ? "var(--st-done-soft)"
                                    : isDel
                                      ? "var(--st-error-soft)"
                                      : "transparent",
                                }}
                              >
                                {line || " "}
                              </div>
                            );
                          })}
                        </pre>
                      )}
                    </div>
                  </div>
                )}
              </div>
            );
          })()}

          {/* Latest Agent Conclusion */}
          {session.context.last_agent_conclusion && (
            <div
              className="text-hud-sm pl-3 leading-relaxed"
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
                className="text-hud-sm h-8 w-full rounded-md px-2.5 outline-none"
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
                className="text-hud-sm flex h-8 w-full cursor-pointer items-center gap-1.5 rounded-md px-2.5 text-left transition-colors hover:border-[var(--rim)]"
                style={{
                  background: "var(--shell-solid)",
                  border: "1px solid var(--hairline)",
                  color: session.context.user_note ? "var(--ink)" : "var(--ink-3)",
                }}
              >
                <NoteIcon size={12} className="shrink-0 opacity-70" />
                <span className="truncate">
                  {session.context.user_note || "添加个人备忘..."}
                </span>
              </button>
            )}
          </div>

          {jumpFeedback && (
            <p className="text-hud-xs" style={{ color: "var(--st-wait)" }}>
              {jumpFeedback}
            </p>
          )}

          {/* Quiet Utility Toolbar + Primary Jump CTA */}
          <div className="flex items-center justify-between gap-2 pt-0.5">
            <div className="flex items-center gap-1">
              <HudTooltip content={session.flags.pinned ? "取消置顶" : "置顶"} placement="top">
                <button
                  type="button"
                  onClick={() =>
                    void invoke("cmd_set_pinned", {
                      sessionId: session.session_id,
                      pinned: !session.flags.pinned,
                    })
                  }
                  className="hud-icon-btn flex h-7 w-7 cursor-pointer items-center justify-center rounded-md"
                  style={{
                    color: session.flags.pinned ? "var(--st-wait)" : "var(--ink-3)",
                    background: session.flags.pinned
                      ? "var(--st-wait-soft)"
                      : "transparent",
                  }}
                  aria-label={session.flags.pinned ? "取消置顶" : "置顶"}
                >
                  <PinIcon size={13} />
                </button>
              </HudTooltip>

              <HudTooltip content={session.flags.muted ? "取消静音" : "静音通知"} placement="top">
                <button
                  type="button"
                  onClick={() =>
                    void invoke("cmd_set_muted", {
                      sessionId: session.session_id,
                      muted: !session.flags.muted,
                    })
                  }
                  className="hud-icon-btn flex h-7 w-7 cursor-pointer items-center justify-center rounded-md"
                  style={{
                    color: session.flags.muted ? "var(--ink)" : "var(--ink-3)",
                    background: session.flags.muted ? "var(--hover)" : "transparent",
                  }}
                  aria-label={session.flags.muted ? "取消静音" : "静音通知"}
                >
                  <BellOffIcon size={13} />
                </button>
              </HudTooltip>

              {session.flags.unread && (
                <HudTooltip content="标记已读" placement="top">
                  <button
                    type="button"
                    onClick={() =>
                      void invoke("cmd_mark_read", {
                        sessionId: session.session_id,
                      })
                    }
                    className="hud-icon-btn flex h-7 w-7 cursor-pointer items-center justify-center rounded-md hover:bg-[var(--st-done-soft)]"
                    style={{ color: "var(--st-done)" }}
                    aria-label="标记已读"
                  >
                    <CheckIcon size={13} />
                  </button>
                </HudTooltip>
              )}

              {llmEnabled && !activeAnchor && (
                <HudTooltip content="调用智能摘要引擎提炼三行记忆锚点" placement="top">
                  <button
                    type="button"
                    disabled={refreshingAnchor}
                    onClick={() => void handleRefreshAnchor()}
                    className="hud-btn text-hud-xs inline-flex h-7 cursor-pointer items-center gap-1 rounded-md px-2.5 disabled:opacity-45"
                    style={{ color: "var(--ink-2)" }}
                  >
                    <span className={refreshingAnchor ? "animate-spin" : ""}>
                      <RefreshIcon size={11} />
                    </span>
                    <span>{refreshingAnchor ? "提炼中" : "提炼锚点"}</span>
                  </button>
                </HudTooltip>
              )}

              <HudTooltip
                content="复制脱敏 Markdown 上下文摘要，便于粘贴给其他 Agent 延续任务"
                placement="top"
              >
                <button
                  type="button"
                  onClick={() => void handleCopySummary()}
                  className="hud-btn text-hud-xs inline-flex h-7 cursor-pointer items-center gap-1 rounded-md px-2.5"
                  style={{
                    color: copiedSummary ? "var(--st-done)" : "var(--ink-2)",
                    background: copiedSummary
                      ? "var(--st-done-soft)"
                      : "transparent",
                  }}
                >
                  {copiedSummary ? <CheckIcon size={12} /> : <CopyIcon size={12} />}
                  <span>{copiedSummary ? "已复制" : "复制摘要"}</span>
                </button>
              </HudTooltip>

              {!session.flags.archived && (
                <HudTooltip content="归档会话" placement="top">
                  <button
                    type="button"
                    onClick={() =>
                      void invoke("cmd_archive_session", {
                        sessionId: session.session_id,
                      })
                    }
                    className="hud-icon-btn flex h-7 w-7 cursor-pointer items-center justify-center rounded-md"
                    style={{ color: "var(--ink-3)" }}
                    aria-label="归档会话"
                  >
                    <ArchiveIcon size={13} />
                  </button>
                </HudTooltip>
              )}
            </div>

            <div className="flex items-center gap-1.5">
              <button
                type="button"
                onClick={() => setReplyOpen((v) => !v)}
                className="hud-btn text-hud-xs inline-flex h-7 cursor-pointer items-center gap-1 rounded-md px-2.5 font-medium"
                style={{
                  background: replyOpen ? "var(--accent-soft)" : "var(--shell-solid)",
                  border: `1px solid ${replyOpen ? "var(--accent-border)" : "var(--hairline)"}`,
                  color: replyOpen ? "var(--accent)" : "var(--ink-2)",
                }}
              >
                <span>快捷回复</span>
              </button>
              <button
                type="button"
                onClick={(e) => void handleJump(e)}
                className="hud-btn text-hud-xs inline-flex h-7 cursor-pointer items-center gap-1.5 rounded-md px-3 font-medium hover:opacity-95"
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
          </div>
        </div>
            </div>
          )}
        </div>
      </div>

      {/* Collapsible Folded Subagents (collapsed by default, excluded from top-level counts) */}
      {childSessions.length > 0 && (
        <div className="px-4 pb-2.5">
          <button
            type="button"
            aria-expanded={subagentsOpen}
            onClick={(e) => {
              e.stopPropagation();
              setSubagentsOpen((v) => !v);
            }}
            className="hud-row-interactive text-hud-xs flex h-7 w-full cursor-pointer items-center justify-between gap-2 rounded-md px-2.5 text-left"
            style={{
              background: subagentsOpen ? "var(--well)" : "transparent",
              border: "1px solid var(--hairline)",
              color: "var(--ink-2)",
            }}
          >
            <span className="flex min-w-0 items-center gap-1.5">
              <SubagentBranchIcon size={12} className="shrink-0 text-[var(--ink-3)]" />
              <span className="font-mono-tabular">
                {childSessions.length} 个子代理
              </span>
              {actionableChildCount > 0 && (
                <span
                  className="font-mono-tabular text-hud-2xs inline-flex items-center gap-1 font-medium"
                  style={{
                    color: hasHighSeverityChild ? "var(--st-error)" : "var(--st-wait)",
                  }}
                >
                  <span
                    className={`led-dot ${hasHighSeverityChild ? "led-error" : "led-wait"}`}
                  />
                  <span>{actionableChildCount} 待处理</span>
                </span>
              )}
              {runningChildCount > 0 && (
                <span
                  className="font-mono-tabular text-hud-2xs inline-flex items-center gap-1"
                  style={{ color: "var(--st-running)" }}
                >
                  <span className="led-dot led-running" />
                  <span>{runningChildCount} 进行中</span>
                </span>
              )}
            </span>
            <span
              className="hud-chevron inline-flex shrink-0"
              data-open={subagentsOpen ? "true" : "false"}
              style={{ color: "var(--ink-3)" }}
              aria-hidden="true"
            >
              <ChevronDownIcon size={11} />
            </span>
          </button>

          <div className="accordion-shell" data-open={subagentsOpen ? "true" : "false"}>
            <div className="accordion-inner">
              {shouldRenderSubagents && (
                <div
                  className="mt-1.5 ml-2 space-y-1.5 pl-2.5"
                  style={{ borderLeft: "1.5px solid var(--hairline)" }}
                >
                  {childSessions.map((child) => {
                    const cMeta = getStatusMeta(child);
                    const cTitle =
                      child.session_title?.trim() ||
                      child.context.goal ||
                      child.context.current_focus ||
                      child.context.last_tool_call ||
                      "子代理任务";
                    const cSub =
                      child.context.last_agent_conclusion &&
                      child.context.last_agent_conclusion !== cTitle
                        ? child.context.last_agent_conclusion
                        : child.context.current_focus &&
                            child.context.current_focus !== cTitle
                          ? child.context.current_focus
                          : null;
                    return (
                      <div
                        key={child.session_id}
                        className="hud-row-interactive rounded-md px-2.5 py-2"
                        style={{
                          background: "var(--well)",
                          border: "1px solid var(--hairline)",
                        }}
                      >
                        <div className="text-hud-xs flex items-center justify-between gap-2">
                          <div className="flex min-w-0 items-center gap-1.5">
                            <span className={`led-dot ${cMeta.ledClass}`} />
                            <HudTooltip content={cTitle} placement="top" className="min-w-0">
                              <span
                                className="truncate font-medium"
                                style={{ color: "var(--ink)" }}
                              >
                                {cTitle}
                              </span>
                            </HudTooltip>
                          </div>
                          <div className="font-mono-tabular text-hud-2xs flex shrink-0 items-center gap-1.5">
                            <span style={{ color: cMeta.textColor }}>
                              {child.status === "COMPLETED" ? "已完成" : cMeta.label}
                            </span>
                            {child.context.tool_call_count > 0 && (
                              <span style={{ color: "var(--ink-3)" }}>
                                {child.context.tool_call_count} tools
                              </span>
                            )}
                            <span style={{ color: "var(--ink-3)" }}>
                              {formatElapsed(child.status_changed_at_ms, nowMs)}
                            </span>
                          </div>
                        </div>
                        {cSub && (
                          <p
                            className="text-hud-2xs mt-1 truncate pl-3"
                            style={{ color: "var(--ink-3)" }}
                          >
                            {cSub}
                          </p>
                        )}
                      </div>
                    );
                  })}
                </div>
              )}
            </div>
          </div>
        </div>
      )}
    </article>
  );
}
