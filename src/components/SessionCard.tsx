import { useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import {
  formatAgentLabel,
  formatElapsed,
  type FocusOutcome,
  type SessionRecord,
} from "../types";
import { copyTextToClipboard } from "../utils/clipboard";

interface StatusMeta {
  label: string;
  badgeClass: string;
  borderAccent: string;
}

function getStatusMeta(s: SessionRecord): StatusMeta {
  if (s.status === "WAITING_APPROVAL") {
    if (s.approval_confidence === "confirmed") {
      return {
        label: "待审批",
        badgeClass: "bg-amber-500/20 text-amber-300 border-amber-500/50",
        borderAccent: "border-l-amber-400",
      };
    }
    return {
      label: "疑似等待",
      badgeClass: "bg-amber-500/10 text-amber-200/80 border-amber-500/30",
      borderAccent: "border-l-amber-300/60",
    };
  }
  switch (s.status) {
    case "WAITING_INPUT":
      return {
        label: "待回复",
        badgeClass: "bg-yellow-500/20 text-yellow-200 border-yellow-500/45",
        borderAccent: "border-l-yellow-400",
      };
    case "ERROR":
      return {
        label: "异常",
        badgeClass: "bg-rose-500/20 text-rose-300 border-rose-500/50",
        borderAccent: "border-l-rose-500",
      };
    case "RUNNING":
      return {
        label: "运行中",
        badgeClass: "bg-emerald-500/20 text-emerald-300 border-emerald-500/40",
        borderAccent: "border-l-emerald-400",
      };
    case "STALLED":
      return {
        label: "疑似卡死",
        badgeClass: "bg-purple-500/20 text-purple-300 border-purple-500/45",
        borderAccent: "border-l-purple-400",
      };
    case "COMPLETED":
      return {
        label: s.flags.unread ? "已完成" : "已阅",
        badgeClass: s.flags.unread
          ? "bg-sky-500/20 text-sky-300 border-sky-500/45"
          : "bg-slate-700/50 text-slate-300 border-slate-600/40",
        borderAccent: s.flags.unread ? "border-l-sky-400" : "border-l-slate-600",
      };
    default:
      return {
        label: "待命",
        badgeClass: "bg-slate-700/40 text-slate-400 border-slate-600/40",
        borderAccent: "border-l-slate-700",
      };
  }
}

export function SessionCard({
  session,
  nowMs,
}: {
  session: SessionRecord;
  nowMs: number;
}) {
  const [expanded, setExpanded] = useState(
    session.status === "WAITING_APPROVAL" ||
      session.status === "WAITING_INPUT" ||
      session.status === "ERROR",
  );
  const [editingNote, setEditingNote] = useState(false);
  const [noteDraft, setNoteDraft] = useState(session.context.user_note ?? "");
  const [jumpFeedback, setJumpFeedback] = useState<string | null>(null);
  const [copiedHandoff, setCopiedHandoff] = useState(false);

  const meta = getStatusMeta(session);
  const elapsed = formatElapsed(session.status_changed_at_ms, nowMs);
  const doneSteps = session.context.steps.filter(
    (st) => st.status === "done",
  ).length;
  const totalSteps = session.context.steps.length;
  const pct = totalSteps > 0 ? Math.round((doneSteps / totalSteps) * 100) : 0;

  const saveNote = async () => {
    setEditingNote(false);
    const trimmed = noteDraft.trim();
    if (trimmed === (session.context.user_note ?? "")) return;
    await invoke("cmd_update_user_note", {
      sessionId: session.session_id,
      note: trimmed.length > 0 ? trimmed : null,
    });
  };

  const handleJump = async () => {
    try {
      const outcome = await invoke<FocusOutcome>("cmd_jump_to_session", {
        sessionId: session.session_id,
      });
      if (outcome === "not_found") {
        setJumpFeedback("未找到原窗口，请手动切回对应终端/IDE");
        setTimeout(() => setJumpFeedback(null), 3000);
      }
    } catch {
      setJumpFeedback("切窗失败");
      setTimeout(() => setJumpFeedback(null), 2500);
    }
  };

  const handleCopyHandoff = async () => {
    try {
      const md = await invoke<string>("cmd_export_handoff_markdown", {
        sessionId: session.session_id,
      });
      const ok = await copyTextToClipboard(md);
      if (ok) {
        setCopiedHandoff(true);
        setTimeout(() => setCopiedHandoff(false), 2000);
      } else {
        setJumpFeedback("复制剪贴板失败");
        setTimeout(() => setJumpFeedback(null), 2500);
      }
    } catch (err) {
      setJumpFeedback(`导出失败: ${String(err)}`);
      setTimeout(() => setJumpFeedback(null), 2500);
    }
  };

  return (
    <div
      className={`rounded-xl border border-slate-800 border-l-[3px] ${meta.borderAccent} bg-slate-800/55 p-3 text-xs transition hover:border-slate-700`}
    >
      {/* Top Row: Status + Elapsed + Project + Branch + Agent */}
      <div
        className="flex cursor-pointer items-center justify-between gap-2"
        onClick={() => setExpanded((v) => !v)}
      >
        <div className="flex min-w-0 items-center gap-1.5">
          <span
            className={`shrink-0 rounded border px-1.5 py-0.5 text-[10px] font-semibold ${meta.badgeClass}`}
          >
            {meta.label} · {elapsed}
          </span>
          <span className="truncate font-semibold text-slate-100">
            {session.project_name}
            {session.disambiguation_index > 0
              ? ` #${session.disambiguation_index}`
              : ""}
          </span>
          {session.git_branch && (
            <span className="truncate font-mono text-[10px] text-slate-400">
              ({session.git_branch})
            </span>
          )}
          {session.flags.pinned && (
            <span className="text-[10px] text-amber-300" title="已置顶">
              📌
            </span>
          )}
        </div>

        <div className="flex shrink-0 items-center gap-1">
          {session.environment.type === "wsl" && (
            <span className="rounded bg-indigo-500/20 px-1.5 py-0.5 font-mono text-[9px] text-indigo-300">
              WSL:{session.environment.distro || "Linux"}
            </span>
          )}
          <span className="rounded bg-slate-900/90 px-1.5 py-0.5 font-mono text-[10px] text-slate-300">
            {formatAgentLabel(session.agent)}
          </span>
        </div>
      </div>

      {/* Goal Line */}
      {session.context.goal && (
        <p
          onClick={() => setExpanded((v) => !v)}
          className="mt-1.5 cursor-pointer line-clamp-2 text-[11px] leading-relaxed text-slate-200"
        >
          {session.context.goal}
        </p>
      )}

      {/* Blocker / Status Reason */}
      {session.status_reason &&
        session.status !== "RUNNING" &&
        session.status !== "IDLE" && (
          <div className="mt-1.5 rounded-lg border border-amber-500/25 bg-amber-500/10 px-2 py-1 text-[11px] text-amber-200">
            {session.status_reason}
          </div>
        )}

      {/* Dual-Mode Progress Row (Structured Steps Bar OR Tool/File Stats Fallback) */}
      <div
        className="mt-2 flex cursor-pointer items-center justify-between gap-2 text-[10px] text-slate-400"
        onClick={() => setExpanded((v) => !v)}
      >
        {totalSteps > 0 ? (
          <div className="flex min-w-0 flex-1 items-center gap-2">
            <div className="h-1.5 w-16 shrink-0 overflow-hidden rounded-full bg-slate-700">
              <div
                className="h-full rounded-full bg-emerald-400 transition-all"
                style={{ width: `${pct}%` }}
              />
            </div>
            <span className="shrink-0 font-mono text-slate-300">
              {doneSteps}/{totalSteps}
            </span>
            {session.context.current_focus && (
              <span className="truncate text-slate-400">
                · {session.context.current_focus}
              </span>
            )}
          </div>
        ) : (
          <div className="flex min-w-0 flex-1 items-center gap-1.5 truncate">
            <span>
              已执行 {session.context.tool_call_count} 次工具 · 改动{" "}
              {session.context.modified_files.length} 个文件
            </span>
            {session.context.last_tool_call && (
              <span className="truncate text-slate-500">
                · {session.context.last_tool_call}
              </span>
            )}
          </div>
        )}

        <div className="flex shrink-0 items-center gap-1.5">
          {session.active_subagent_count > 0 && (
            <span className="rounded bg-emerald-500/15 px-1.5 py-0.5 text-[9px] text-emerald-300">
              +{session.active_subagent_count} 子代理
            </span>
          )}
          <span className="text-slate-500">{expanded ? "▲" : "▼"}</span>
        </div>
      </div>

      {/* Expandable 3-Second Context Recovery Details */}
      {expanded && (
        <div className="mt-2.5 space-y-2 border-t border-slate-700/60 pt-2">
          {totalSteps > 0 && (
            <ul className="space-y-1 text-[11px]">
              {session.context.steps.map((st, idx) => (
                <li key={idx} className="flex items-start gap-1.5">
                  <span className="mt-0.5 shrink-0 font-mono text-[10px]">
                    {st.status === "done" ? (
                      <span className="text-emerald-400">☑</span>
                    ) : st.status === "in_progress" ? (
                      <span className="text-amber-300">◉</span>
                    ) : (
                      <span className="text-slate-500">☐</span>
                    )}
                  </span>
                  <span
                    className={
                      st.status === "done"
                        ? "text-slate-400 line-through"
                        : st.status === "in_progress"
                          ? "font-medium text-slate-100"
                          : "text-slate-300"
                    }
                  >
                    {st.title}
                  </span>
                </li>
              ))}
            </ul>
          )}

          {session.context.last_agent_conclusion && (
            <div className="rounded-lg bg-slate-900/75 px-2.5 py-1.5 text-[11px] leading-relaxed text-slate-300">
              <span className="mr-1 text-[10px] font-semibold text-sky-400">
                最新结论:
              </span>
              {session.context.last_agent_conclusion}
            </div>
          )}

          {session.context.modified_files.length > 0 && (
            <div className="flex flex-wrap gap-1">
              {session.context.modified_files.slice(-8).map((f) => (
                <span
                  key={f}
                  className="max-w-[190px] truncate rounded bg-slate-900/80 px-1.5 py-0.5 font-mono text-[10px] text-slate-300"
                  title={f}
                >
                  {f}
                </span>
              ))}
              {session.context.modified_files.length > 8 && (
                <span className="px-1 text-[10px] text-slate-500">
                  +{session.context.modified_files.length - 8}
                </span>
              )}
            </div>
          )}

          {/* Inline Editable Personal Context Note */}
          <div className="text-[11px]">
            {editingNote ? (
              <input
                type="text"
                autoFocus
                value={noteDraft}
                onChange={(e) => setNoteDraft(e.target.value)}
                onBlur={() => void saveNote()}
                onKeyDown={(e) => {
                  if (e.key === "Enter") void saveNote();
                  if (e.key === "Escape") {
                    setNoteDraft(session.context.user_note ?? "");
                    setEditingNote(false);
                  }
                }}
                placeholder="输入一句个人备忘（回车保存）..."
                className="w-full rounded-md border border-sky-500/60 bg-slate-950 px-2 py-1 text-[11px] text-slate-100 outline-none"
              />
            ) : (
              <button
                type="button"
                onClick={() => {
                  setNoteDraft(session.context.user_note ?? "");
                  setEditingNote(true);
                }}
                className="w-full cursor-pointer rounded-md border border-dashed border-slate-700/80 bg-slate-900/40 px-2 py-1 text-left text-[11px] text-slate-400 transition hover:border-slate-500 hover:text-slate-200"
              >
                {session.context.user_note ? (
                  <span className="text-amber-200/90">
                    📝 {session.context.user_note}
                  </span>
                ) : (
                  "+ 添加个人备忘..."
                )}
              </button>
            )}
          </div>

          {session.host_window.host_app && (
            <div className="text-[10px] text-slate-500">
              宿主窗口: {session.host_window.host_app} · 目录:{" "}
              {session.project_name}
            </div>
          )}
        </div>
      )}

      {/* Jump feedback & Action Footer */}
      {jumpFeedback && (
        <p className="mt-1.5 text-[10px] text-amber-300">{jumpFeedback}</p>
      )}

      <div className="mt-2.5 flex items-center justify-between gap-1 border-t border-slate-800/80 pt-2">
        <div className="flex items-center gap-1">
          <button
            type="button"
            onClick={() =>
              void invoke("cmd_set_pinned", {
                sessionId: session.session_id,
                pinned: !session.flags.pinned,
              })
            }
            className={`cursor-pointer rounded px-1.5 py-0.5 text-[10px] transition ${
              session.flags.pinned
                ? "bg-amber-500/20 text-amber-300"
                : "text-slate-400 hover:bg-slate-700/60 hover:text-slate-200"
            }`}
          >
            {session.flags.pinned ? "取消置顶" : "置顶"}
          </button>
          <button
            type="button"
            onClick={() =>
              void invoke("cmd_set_muted", {
                sessionId: session.session_id,
                muted: !session.flags.muted,
              })
            }
            className={`cursor-pointer rounded px-1.5 py-0.5 text-[10px] transition ${
              session.flags.muted
                ? "bg-slate-700 text-slate-200"
                : "text-slate-400 hover:bg-slate-700/60 hover:text-slate-200"
            }`}
          >
            {session.flags.muted ? "已静音" : "静音"}
          </button>
          {session.flags.unread && (
            <button
              type="button"
              onClick={() =>
                void invoke("cmd_mark_read", { sessionId: session.session_id })
              }
              className="cursor-pointer rounded px-1.5 py-0.5 text-[10px] text-sky-300 hover:bg-sky-500/20"
            >
              已读
            </button>
          )}
          <button
            type="button"
            onClick={() => void handleCopyHandoff()}
            title="一键复制脱敏 Markdown 会话接力卡片，粘贴给另一个 Agent 继续推进"
            className={`cursor-pointer rounded px-1.5 py-0.5 text-[10px] transition ${
              copiedHandoff
                ? "bg-emerald-500/20 font-semibold text-emerald-300"
                : "text-slate-400 hover:bg-slate-700/60 hover:text-slate-200"
            }`}
          >
            {copiedHandoff ? "已复制 ✓" : "接力 MD"}
          </button>
          {session.flags.archived ? (
            <span className="rounded bg-slate-800 px-1.5 py-0.5 text-[10px] text-slate-500">
              已归档
            </span>
          ) : (
            <button
              type="button"
              onClick={() =>
                void invoke("cmd_archive_session", {
                  sessionId: session.session_id,
                })
              }
              className="cursor-pointer rounded px-1.5 py-0.5 text-[10px] text-slate-400 hover:bg-slate-700/60 hover:text-slate-200"
            >
              归档
            </button>
          )}
        </div>

        <button
          type="button"
          onClick={() => void handleJump()}
          className="cursor-pointer rounded-lg bg-emerald-500/20 px-2.5 py-1 text-[11px] font-semibold text-emerald-300 transition hover:bg-emerald-500/30"
        >
          跳回窗口 ↗
        </button>
      </div>
    </div>
  );
}
