import { useEffect, useMemo, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import {
  formatAgentLabel,
  type FocusOutcome,
  type SessionRecord,
} from "../types";
import { copyTextToClipboard } from "../utils/clipboard";

function formatDayBucket(epochMs: number): string {
  const d = new Date(epochMs);
  const now = new Date();
  const todayStart = new Date(now.getFullYear(), now.getMonth(), now.getDate()).getTime();
  const itemStart = new Date(d.getFullYear(), d.getMonth(), d.getDate()).getTime();
  const diffDays = Math.round((todayStart - itemStart) / 86_400_000);
  if (diffDays === 0) return "今天";
  if (diffDays === 1) return "昨天";
  const yyyy = d.getFullYear();
  const mm = String(d.getMonth() + 1).padStart(2, "0");
  const dd = String(d.getDate()).padStart(2, "0");
  return `${yyyy}-${mm}-${dd}`;
}

function formatClock(epochMs: number): string {
  const d = new Date(epochMs);
  const hh = String(d.getHours()).padStart(2, "0");
  const mm = String(d.getMinutes()).padStart(2, "0");
  return `${hh}:${mm}`;
}

function statusShortLabel(s: SessionRecord): { text: string; cls: string } {
  if (s.flags.archived || s.status === "ARCHIVED") {
    return { text: "已归档", cls: "bg-slate-800 text-slate-400 border-slate-700" };
  }
  switch (s.status) {
    case "WAITING_APPROVAL":
      return { text: "待审批", cls: "bg-amber-500/20 text-amber-300 border-amber-500/40" };
    case "WAITING_INPUT":
      return { text: "待回复", cls: "bg-yellow-500/20 text-yellow-200 border-yellow-500/40" };
    case "ERROR":
      return { text: "异常", cls: "bg-rose-500/20 text-rose-300 border-rose-500/40" };
    case "RUNNING":
      return { text: "运行中", cls: "bg-emerald-500/20 text-emerald-300 border-emerald-500/40" };
    case "STALLED":
      return { text: "疑似卡死", cls: "bg-purple-500/20 text-purple-300 border-purple-500/40" };
    case "COMPLETED":
      return { text: "已完成", cls: "bg-sky-500/20 text-sky-300 border-sky-500/40" };
    default:
      return { text: "待命", cls: "bg-slate-800 text-slate-400 border-slate-700" };
  }
}

export function HistoryTimelineView({
  liveSignal,
}: {
  liveSignal: number;
}) {
  const [query, setQuery] = useState("");
  const [projectFilter, setProjectFilter] = useState("");
  const [allProjects, setAllProjects] = useState<string[]>([]);
  const [records, setRecords] = useState<SessionRecord[]>([]);
  const [copiedId, setCopiedId] = useState<string | null>(null);
  const [feedback, setFeedback] = useState<string | null>(null);

  // Load distinct 30-day project list whenever live sessions change
  useEffect(() => {
    void invoke<SessionRecord[]>("cmd_search_history", {
      days: 30,
      query: null,
      project: null,
    })
      .then((all) => {
        const names = Array.from(new Set(all.map((r) => r.project_name))).sort((a, b) =>
          a.localeCompare(b),
        );
        setAllProjects(names);
      })
      .catch(() => {});
  }, [liveSignal]);

  // Query filtered 30-day history
  useEffect(() => {
    const timer = window.setTimeout(() => {
      void invoke<SessionRecord[]>("cmd_search_history", {
        days: 30,
        query: query.trim() || null,
        project: projectFilter || null,
      })
        .then((res) => setRecords(res))
        .catch(() => {});
    }, 120);
    return () => window.clearTimeout(timer);
  }, [query, projectFilter, liveSignal]);

  const groupedByDay = useMemo(() => {
    const buckets: { day: string; items: SessionRecord[] }[] = [];
    for (const rec of records) {
      const day = formatDayBucket(rec.status_changed_at_ms);
      const last = buckets[buckets.length - 1];
      if (last && last.day === day) {
        last.items.push(rec);
      } else {
        buckets.push({ day, items: [rec] });
      }
    }
    return buckets;
  }, [records]);

  const handleCopyHandoff = async (sessionId: string) => {
    try {
      const md = await invoke<string>("cmd_export_handoff_markdown", {
        sessionId,
      });
      if (await copyTextToClipboard(md)) {
        setCopiedId(sessionId);
        setTimeout(() => {
          setCopiedId((cur) => (cur === sessionId ? null : cur));
        }, 2000);
      }
    } catch (err) {
      setFeedback(`导出失败: ${String(err)}`);
      setTimeout(() => setFeedback(null), 2500);
    }
  };

  const handleJump = async (sessionId: string) => {
    try {
      const outcome = await invoke<FocusOutcome>("cmd_jump_to_session", {
        sessionId,
      });
      if (outcome === "not_found") {
        setFeedback("原窗口已关闭，可点击「复制接力 MD」在新会话继续");
        setTimeout(() => setFeedback(null), 3000);
      }
    } catch {
      setFeedback("切窗失败");
      setTimeout(() => setFeedback(null), 2500);
    }
  };

  const handleDelete = async (sessionId: string) => {
    try {
      await invoke("cmd_delete_session", { sessionId });
      setRecords((prev) => prev.filter((r) => r.session_id !== sessionId));
    } catch (err) {
      setFeedback(`删除失败: ${String(err)}`);
      setTimeout(() => setFeedback(null), 2500);
    }
  };

  return (
    <div className="flex h-full flex-col">
      {/* Search & Project Filter Bar */}
      <div className="space-y-2 border-b border-slate-800/60 px-3 py-2">
        <input
          type="text"
          value={query}
          onChange={(e) => setQuery(e.target.value)}
          placeholder="全文检索 30 天目标、改动文件名、结论、分支或备忘..."
          className="w-full rounded-lg border border-slate-800 bg-slate-950/70 px-2.5 py-1.5 text-xs text-slate-100 placeholder-slate-500 outline-none focus:border-slate-600"
        />
        <div className="flex items-center justify-between gap-2 text-[11px]">
          <select
            value={projectFilter}
            onChange={(e) => setProjectFilter(e.target.value)}
            className="max-w-[220px] cursor-pointer rounded-lg border border-slate-800 bg-slate-950/80 px-2 py-1 text-[11px] text-slate-200 outline-none focus:border-slate-600"
          >
            <option value="">全部项目 ({allProjects.length})</option>
            {allProjects.map((p) => (
              <option key={p} value={p}>
                {p}
              </option>
            ))}
          </select>
          <span className="text-[10px] text-slate-500">
            近 30 天共 {records.length} 条记录（超期归档自动清理）
          </span>
        </div>
        {feedback && (
          <p className="text-[10px] text-amber-300">{feedback}</p>
        )}
      </div>

      {/* Timeline Body */}
      <div className="flex-1 space-y-3 overflow-y-auto p-3 text-xs">
        {groupedByDay.length === 0 ? (
          <div className="flex h-full flex-col items-center justify-center px-4 text-center text-xs text-slate-400">
            <p className="font-medium text-slate-300">未检索到匹配的 30 天会话历史</p>
            <p className="mt-1 text-[11px] text-slate-500">
              支持按项目名、Git 分支、任务目标、改动文件路径或个人备忘检索
            </p>
          </div>
        ) : (
          groupedByDay.map((bucket) => (
            <section key={bucket.day} className="space-y-2">
              <div className="sticky top-0 z-10 flex items-center gap-2 bg-slate-900/95 py-0.5 text-[10px] font-semibold text-slate-400 backdrop-blur">
                <span>{bucket.day}</span>
                <span className="h-px flex-1 bg-slate-800" />
                <span>{bucket.items.length} 条</span>
              </div>

              {bucket.items.map((s) => {
                const st = statusShortLabel(s);
                const isActive = !s.flags.archived && s.status !== "ARCHIVED";
                return (
                  <div
                    key={s.session_id}
                    className="rounded-xl border border-slate-800 bg-slate-800/45 p-2.5 transition hover:border-slate-700"
                  >
                    <div className="flex items-center justify-between gap-2">
                      <div className="flex min-w-0 items-center gap-1.5">
                        <span className="shrink-0 font-mono text-[10px] text-slate-500">
                          {formatClock(s.status_changed_at_ms)}
                        </span>
                        <span
                          className={`shrink-0 rounded border px-1.5 py-0.5 text-[9px] font-semibold ${st.cls}`}
                        >
                          {st.text}
                        </span>
                        <span className="truncate font-semibold text-slate-100">
                          {s.project_name}
                        </span>
                        {s.git_branch && (
                          <span className="truncate font-mono text-[10px] text-slate-400">
                            ({s.git_branch})
                          </span>
                        )}
                      </div>

                      <div className="flex shrink-0 items-center gap-1">
                        {s.environment.type === "wsl" && (
                          <span className="rounded bg-indigo-500/20 px-1.5 py-0.5 font-mono text-[9px] text-indigo-300">
                            WSL:{s.environment.distro || "Linux"}
                          </span>
                        )}
                        <span className="rounded bg-slate-900/90 px-1.5 py-0.5 font-mono text-[10px] text-slate-300">
                          {formatAgentLabel(s.agent)}
                        </span>
                      </div>
                    </div>

                    {s.context.goal && (
                      <p className="mt-1.5 line-clamp-2 text-[11px] leading-relaxed text-slate-200">
                        {s.context.goal}
                      </p>
                    )}

                    {s.context.user_note && (
                      <p className="mt-1 text-[11px] text-amber-200/90">
                        📝 {s.context.user_note}
                      </p>
                    )}

                    {s.context.last_agent_conclusion && (
                      <div className="mt-1.5 line-clamp-2 rounded bg-slate-900/70 px-2 py-1 text-[10px] text-slate-300">
                        <span className="mr-1 font-semibold text-sky-400">结论:</span>
                        {s.context.last_agent_conclusion}
                      </div>
                    )}

                    {s.context.modified_files.length > 0 && (
                      <div className="mt-1.5 flex flex-wrap gap-1">
                        {s.context.modified_files.slice(-5).map((f) => (
                          <span
                            key={f}
                            title={f}
                            className="max-w-[180px] truncate rounded bg-slate-900/80 px-1.5 py-0.5 font-mono text-[9px] text-slate-400"
                          >
                            {f}
                          </span>
                        ))}
                        {s.context.modified_files.length > 5 && (
                          <span className="px-1 text-[9px] text-slate-500">
                            +{s.context.modified_files.length - 5}
                          </span>
                        )}
                      </div>
                    )}

                    <div className="mt-2 flex items-center justify-between border-t border-slate-800/80 pt-1.5 text-[10px]">
                      <div className="flex items-center gap-1.5">
                        <button
                          type="button"
                          onClick={() => void handleCopyHandoff(s.session_id)}
                          className={`cursor-pointer rounded px-1.5 py-0.5 transition ${
                            copiedId === s.session_id
                              ? "bg-emerald-500/20 font-semibold text-emerald-300"
                              : "bg-slate-900/70 text-slate-300 hover:bg-slate-700/70"
                          }`}
                        >
                          {copiedId === s.session_id ? "已复制接力卡片 ✓" : "复制接力 MD"}
                        </button>
                        <span className="text-slate-500">
                          工具 {s.context.tool_call_count} 次 · 文件{" "}
                          {s.context.modified_files.length} 个
                        </span>
                      </div>

                      <div className="flex items-center gap-1">
                        {isActive && (
                          <button
                            type="button"
                            onClick={() => void handleJump(s.session_id)}
                            className="cursor-pointer rounded bg-emerald-500/20 px-2 py-0.5 font-semibold text-emerald-300 hover:bg-emerald-500/30"
                          >
                            跳回 ↗
                          </button>
                        )}
                        <button
                          type="button"
                          onClick={() => void handleDelete(s.session_id)}
                          className="cursor-pointer rounded px-1.5 py-0.5 text-slate-500 hover:bg-rose-500/15 hover:text-rose-300"
                        >
                          删除
                        </button>
                      </div>
                    </div>
                  </div>
                );
              })}
            </section>
          ))
        )}
      </div>
    </div>
  );
}
