import { useEffect, useMemo, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import {
  formatAgentLabel,
  getSessionDisplayTitle,
  hasDistinctProjectBadge,
  type FocusOutcome,
  type SessionRecord,
} from "../types";
import { copyTextToClipboard } from "../utils/clipboard";
import {
  AgentLogo,
  CheckIcon,
  ChevronDownIcon,
  CopyIcon,
  JumpIcon,
  NoteIcon,
  SearchIcon,
  TrashIcon,
} from "./Icons";
import { HudTooltip } from "./HudTooltip";
import { useDelayedUnmount } from "../utils/useDelayedUnmount";

function formatDayBucket(epochMs: number): string {
  const d = new Date(epochMs);
  const now = new Date();
  const todayStart = new Date(
    now.getFullYear(),
    now.getMonth(),
    now.getDate(),
  ).getTime();
  const itemStart = new Date(
    d.getFullYear(),
    d.getMonth(),
    d.getDate(),
  ).getTime();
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

function historyStatusVisual(s: SessionRecord): {
  label: string;
  ledClass: string;
} {
  if (s.flags.archived || s.status === "ARCHIVED") {
    return { label: "已归档", ledClass: "led-idle" };
  }
  switch (s.status) {
    case "WAITING_APPROVAL":
      return { label: "待审批", ledClass: "led-wait" };
    case "WAITING_INPUT":
      return { label: "待回复", ledClass: "led-wait" };
    case "ERROR":
      return { label: "异常", ledClass: "led-error" };
    case "RUNNING":
      return { label: "进行中", ledClass: "led-running" };
    case "STALLED":
      return { label: "疑似卡死", ledClass: "led-wait" };
    case "COMPLETED":
      return { label: "已完成", ledClass: "led-done" };
    default:
      return { label: "待命", ledClass: "led-idle" };
  }
}

const INITIAL_FOLD_COUNT = 8;

function HistoryDayBucket({
  day,
  items,
  isCollapsed,
  onToggle,
  projectFilter,
  onToggleProjectFilter,
  subagentCountByParent,
  copiedId,
  onCopySummary,
  onJump,
  onDelete,
  selectable = false,
  selectedIds,
  onToggleCheck,
}: {
  day: string;
  items: { rec: SessionRecord; flatIdx: number }[];
  isCollapsed: boolean;
  onToggle: () => void;
  projectFilter: string;
  onToggleProjectFilter: (projectName: string) => void;
  subagentCountByParent: Map<string, number>;
  copiedId: string | null;
  onCopySummary: (sessionId: string) => void;
  onJump: (sessionId: string) => void;
  onDelete: (sessionId: string) => void;
  selectable?: boolean;
  selectedIds?: Set<string>;
  onToggleCheck?: (sessionId: string) => void;
}) {
  const isOpen = !isCollapsed;
  const shouldRenderBody = useDelayedUnmount(isOpen, 230);

  return (
    <section>
      <button
        type="button"
        onClick={onToggle}
        className="hud-row-interactive text-hud-xs sticky top-0 z-10 flex w-full cursor-pointer items-center justify-between px-4 py-2 text-left font-medium backdrop-blur-md"
        style={{
          background: "var(--well)",
          borderBottom: "1px solid var(--hairline)",
          color: "var(--ink-3)",
        }}
      >
        <span className="inline-flex items-center gap-1.5">
          <span
            className="hud-chevron inline-flex"
            data-open={isOpen ? "true" : "false"}
          >
            <ChevronDownIcon size={11} />
          </span>
          <span>{day}</span>
        </span>
        <span className="font-mono-tabular">{items.length}</span>
      </button>

      <div className="accordion-shell" data-open={isOpen ? "true" : "false"}>
        <div className="accordion-inner">
          {shouldRenderBody && (
            <div className="history-grid">
              {items.map(({ rec: s, flatIdx }) => {
                const vis = historyStatusVisual(s);
                const isActive = !s.flags.archived && s.status !== "ARCHIVED";
                const deferredClass =
                  flatIdx >= INITIAL_FOLD_COUNT ? "history-deferred" : "";
                const displayTitle = getSessionDisplayTitle(s);
                const distinctProject = hasDistinctProjectBadge(s, displayTitle);
                const isProjFiltered = projectFilter === s.project_name;
                const goalDiffersFromTitle =
                  Boolean(s.context.goal) &&
                  s.context.goal!.trim().toLowerCase() !==
                    displayTitle.trim().toLowerCase();

                const isChecked = Boolean(selectedIds?.has(s.session_id));

                return (
                  <article
                    key={s.session_id}
                    onClick={(e) => {
                      if ((e.target as HTMLElement).closest("button, a, input")) return;
                      if ((selectable || e.shiftKey) && onToggleCheck) {
                        onToggleCheck(s.session_id);
                      }
                    }}
                    className={`hud-row-interactive group px-4 py-3 ${deferredClass} ${selectable ? "cursor-pointer" : ""}`}
                    style={{
                      borderBottom: "1px solid var(--hairline)",
                      background: isChecked ? "var(--accent-soft)" : undefined,
                    }}
                  >
                    <div className="flex items-center justify-between gap-2">
                      <div className="flex min-w-0 items-center gap-1.5">
                        {selectable && onToggleCheck && (
                          <button
                            type="button"
                            aria-label={isChecked ? "取消选择会话" : "选择会话参与跨会话综合"}
                            onClick={(e) => {
                              e.stopPropagation();
                              onToggleCheck(s.session_id);
                            }}
                            className="flex h-4 w-4 shrink-0 cursor-pointer items-center justify-center rounded transition-colors"
                            style={{
                              background: isChecked ? "var(--accent)" : "var(--well)",
                              border: `1px solid ${isChecked ? "var(--accent)" : "var(--rim)"}`,
                              color: "var(--accent-fg)",
                            }}
                          >
                            {isChecked && <CheckIcon size={10} />}
                          </button>
                        )}
                        <span
                          className="font-mono-tabular text-hud-xs shrink-0"
                          style={{ color: "var(--ink-3)" }}
                        >
                          {formatClock(s.status_changed_at_ms)}
                        </span>
                        <HudTooltip content={vis.label} placement="top">
                          <span className={`led-dot ${vis.ledClass}`} />
                        </HudTooltip>
                        {distinctProject ? (
                          <span
                            className="text-hud-md truncate font-semibold"
                            style={{ color: "var(--ink)" }}
                          >
                            {displayTitle}
                          </span>
                        ) : (
                          <HudTooltip
                            content={
                              isProjFiltered
                                ? "点击清除项目筛选"
                                : `点击按项目「${s.project_name}」筛选历史`
                            }
                            placement="top"
                          >
                            <button
                              type="button"
                              onClick={() => onToggleProjectFilter(s.project_name)}
                              className="text-hud-md cursor-pointer truncate text-left font-semibold transition-colors hover:text-[var(--accent)]"
                              style={{
                                color: isProjFiltered ? "var(--accent)" : "var(--ink)",
                              }}
                            >
                              {displayTitle}
                            </button>
                          </HudTooltip>
                        )}
                        {(distinctProject || isProjFiltered) && (
                          <HudTooltip
                            content={
                              isProjFiltered
                                ? "点击清除项目筛选"
                                : `点击按项目「${s.project_name}」筛选历史`
                            }
                            placement="top"
                          >
                            <button
                              type="button"
                              onClick={() => onToggleProjectFilter(s.project_name)}
                              className="font-mono-tabular text-hud-2xs shrink-0 cursor-pointer truncate rounded px-1.5 py-px transition-colors hover:text-[var(--accent)]"
                              style={{
                                background: isProjFiltered
                                  ? "var(--accent-soft)"
                                  : "var(--well)",
                                border: `1px solid ${
                                  isProjFiltered
                                    ? "var(--accent-border)"
                                    : "var(--hairline)"
                                }`,
                                color: isProjFiltered
                                  ? "var(--accent)"
                                  : "var(--ink-3)",
                              }}
                            >
                              {s.project_name}
                            </button>
                          </HudTooltip>
                        )}
                        {s.git_branch && (
                          <span
                            className="font-mono-tabular text-hud-xs truncate"
                            style={{ color: "var(--ink-3)" }}
                          >
                            ({s.git_branch})
                          </span>
                        )}
                      </div>

                      <div className="flex shrink-0 items-center gap-1.5">
                        {s.environment.type === "wsl" && (
                          <span
                            className="font-mono-tabular text-hud-2xs rounded px-1.5 py-px"
                            style={{
                              background: "var(--well)",
                              border: "1px solid var(--hairline)",
                              color: "var(--ink-2)",
                            }}
                          >
                            WSL:{s.environment.distro || "Linux"}
                          </span>
                        )}
                        <HudTooltip content={formatAgentLabel(s.agent)} placement="top">
                          <span className="inline-flex items-center">
                            <AgentLogo agent={s.agent} size={15} />
                          </span>
                        </HudTooltip>
                      </div>
                    </div>

                    {goalDiffersFromTitle && s.context.goal && (
                      <p
                        className="text-hud-sm mt-1.5 line-clamp-2"
                        style={{ color: "var(--ink-2)" }}
                      >
                        {s.context.goal}
                      </p>
                    )}

                    {s.context.user_note && (
                      <div
                        className="text-hud-xs mt-1.5 flex items-center gap-1.5"
                        style={{ color: "var(--ink)" }}
                      >
                        <NoteIcon size={12} className="shrink-0 opacity-70" />
                        <span className="truncate">{s.context.user_note}</span>
                      </div>
                    )}

                    {s.context.last_agent_conclusion && (
                      <p
                        className="text-hud-xs mt-1.5 line-clamp-2 pl-2.5"
                        style={{
                          borderLeft: "2px solid var(--hairline)",
                          color: "var(--ink-3)",
                        }}
                      >
                        {s.context.last_agent_conclusion}
                      </p>
                    )}

                    <div className="text-hud-xs mt-2 flex items-center justify-between gap-2">
                      <span
                        className="font-mono-tabular"
                        style={{ color: "var(--ink-3)" }}
                      >
                        {s.context.tool_call_count} tools ·{" "}
                        {s.context.modified_files.length} files
                        {(subagentCountByParent.get(s.session_id) ?? 0) > 0
                          ? ` · ${subagentCountByParent.get(s.session_id)} 子代理`
                          : ""}
                      </span>

                      <div className="flex items-center gap-1 opacity-80 transition-opacity group-hover:opacity-100">
                        <button
                          type="button"
                          onClick={() => onCopySummary(s.session_id)}
                          className="hud-btn inline-flex h-6.5 cursor-pointer items-center gap-1 rounded px-2"
                          style={{
                            color:
                              copiedId === s.session_id
                                ? "var(--st-done)"
                                : "var(--ink-2)",
                          }}
                        >
                          {copiedId === s.session_id ? (
                            <CheckIcon size={12} />
                          ) : (
                            <CopyIcon size={12} />
                          )}
                          <span>
                            {copiedId === s.session_id ? "已复制" : "复制摘要"}
                          </span>
                        </button>

                        {isActive && (
                          <button
                            type="button"
                            onClick={() => onJump(s.session_id)}
                            className="hud-btn inline-flex h-6.5 cursor-pointer items-center gap-0.5 rounded px-2 hover:bg-[var(--accent-soft)]"
                            style={{ color: "var(--accent)" }}
                          >
                            <span>跳回</span>
                            <JumpIcon size={11} />
                          </button>
                        )}

                        <HudTooltip content="删除记录" placement="top">
                          <button
                            type="button"
                            onClick={() => onDelete(s.session_id)}
                            className="hud-icon-btn flex h-6.5 w-6.5 cursor-pointer items-center justify-center rounded hover:bg-[var(--st-error-soft)] hover:text-[var(--st-error)]"
                            style={{ color: "var(--ink-3)" }}
                            aria-label="删除历史记录"
                          >
                            <TrashIcon size={12} />
                          </button>
                        </HudTooltip>
                      </div>
                    </div>
                  </article>
                );
              })}
            </div>
          )}
        </div>
      </div>
    </section>
  );
}

export function HistoryTimelineView({
  liveSignal,
  llmEnabled = false,
  externalProjectFilter = null,
  onConsumeExternalProject,
  selectable = false,
  selectedIds,
  onToggleCheck,
  onToggleMultiSelect,
}: {
  liveSignal: number;
  llmEnabled?: boolean;
  externalProjectFilter?: string | null;
  onConsumeExternalProject?: () => void;
  selectable?: boolean;
  selectedIds?: Set<string>;
  onToggleCheck?: (sessionId: string) => void;
  onToggleMultiSelect?: () => void;
}) {
  const [query, setQuery] = useState("");
  const [projectFilter, setProjectFilter] = useState("");
  const [allProjects, setAllProjects] = useState<string[]>([]);
  const [records, setRecords] = useState<SessionRecord[]>([]);
  const [copiedId, setCopiedId] = useState<string | null>(null);
  const [feedback, setFeedback] = useState<string | null>(null);
  const [digestRange, setDigestRange] = useState<"today" | "yesterday" | "7d">(
    "today",
  );
  const [exportingDigest, setExportingDigest] = useState(false);
  const [collapsedDays, setCollapsedDays] = useState<Record<string, boolean>>({});

  useEffect(() => {
    if (externalProjectFilter) {
      setProjectFilter(externalProjectFilter);
      onConsumeExternalProject?.();
    }
  }, [externalProjectFilter, onConsumeExternalProject]);

  useEffect(() => {
    void invoke<SessionRecord[]>("cmd_search_history", {
      days: 30,
      query: null,
      project: null,
    })
      .then((all) => {
        const names = Array.from(
          new Set(all.filter((r) => !r.parent_session_id).map((r) => r.project_name)),
        ).sort((a, b) => a.localeCompare(b));
        setAllProjects(names);
      })
      .catch(() => {});
  }, [liveSignal]);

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

  const { rootRecords, subagentCountByParent } = useMemo(() => {
    const idSet = new Set(records.map((r) => r.session_id));
    const roots: SessionRecord[] = [];
    const childCounts = new Map<string, number>();
    for (const r of records) {
      if (r.parent_session_id && idSet.has(r.parent_session_id)) {
        childCounts.set(
          r.parent_session_id,
          (childCounts.get(r.parent_session_id) ?? 0) + 1,
        );
      } else {
        roots.push(r);
      }
    }
    return { rootRecords: roots, subagentCountByParent: childCounts };
  }, [records]);

  const groupedByDay = useMemo(() => {
    const buckets: {
      day: string;
      items: { rec: SessionRecord; flatIdx: number }[];
    }[] = [];
    rootRecords.forEach((rec, flatIdx) => {
      const day = formatDayBucket(rec.status_changed_at_ms);
      const last = buckets[buckets.length - 1];
      if (last && last.day === day) {
        last.items.push({ rec, flatIdx });
      } else {
        buckets.push({ day, items: [{ rec, flatIdx }] });
      }
    });
    return buckets;
  }, [rootRecords]);

  const handleCopySummary = async (sessionId: string) => {
    try {
      const md = await invoke<string>("cmd_export_handoff_markdown", {
        sessionId,
      });
      if (await copyTextToClipboard(md)) {
        setCopiedId(sessionId);
        setTimeout(() => {
          setCopiedId((cur) => (cur === sessionId ? null : cur));
        }, 1800);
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
        setFeedback("原窗口已关闭，可点击「复制摘要」在新会话延续");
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

  const handleExportDigest = async () => {
    if (exportingDigest) return;
    setExportingDigest(true);
    try {
      const md = await invoke<string>("cmd_export_daily_digest", {
        range: digestRange,
        useLlm: llmEnabled,
      });
      const ok = await copyTextToClipboard(md);
      const label =
        digestRange === "today"
          ? "今日日报"
          : digestRange === "yesterday"
            ? "昨日日报"
            : "近 7 天周报";
      setFeedback(ok ? `已复制${label} Markdown` : "复制剪贴板失败");
      setTimeout(() => setFeedback(null), 2600);
    } catch (err) {
      setFeedback(`导出日报失败: ${String(err)}`);
      setTimeout(() => setFeedback(null), 2800);
    } finally {
      setExportingDigest(false);
    }
  };

  return (
    <div className="flex h-full flex-col">
      {/* Compact Search & Project Filter Bar */}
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
              type="text"
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              placeholder="检索会话名、目标、改动文件、结论或备忘..."
              className="text-hud-sm h-8 w-full rounded-md pl-8 pr-2.5 outline-none transition-colors focus:border-[var(--accent-border)]"
              style={{
                background: "var(--well)",
                border: "1px solid var(--hairline)",
                color: "var(--ink)",
              }}
            />
          </div>

          <select
            value={projectFilter}
            onChange={(e) => setProjectFilter(e.target.value)}
            aria-label="按项目筛选历史"
            className="text-hud-xs h-8 max-w-[144px] shrink-0 cursor-pointer rounded-md px-2.5 outline-none"
            style={{
              background: "var(--well)",
              border: "1px solid var(--hairline)",
              color: "var(--ink-2)",
            }}
          >
            <option value="">全部项目 ({allProjects.length})</option>
            {projectFilter && !allProjects.includes(projectFilter) && (
              <option value={projectFilter}>{projectFilter}</option>
            )}
            {allProjects.map((p) => (
              <option key={p} value={p}>
                {p}
              </option>
            ))}
          </select>
        </div>

        <div
          className="font-mono-tabular text-hud-xs flex items-center justify-between gap-2"
          style={{ color: "var(--ink-3)" }}
        >
          <span className="truncate">
            {feedback ? (
              <span style={{ color: "var(--st-done)" }}>{feedback}</span>
            ) : (
              `近 30 天 · ${rootRecords.length} 条`
            )}
          </span>
          <div className="flex shrink-0 items-center gap-1.5">
            {onToggleMultiSelect && (
              <HudTooltip content="多选历史会话合成全景摘要或合并接力 Prompt" placement="top">
                <button
                  type="button"
                  onClick={onToggleMultiSelect}
                  className="hud-btn text-hud-xs h-6.5 cursor-pointer rounded px-2 font-medium"
                  style={{
                    background: selectable ? "var(--accent-soft)" : "var(--well)",
                    border: `1px solid ${selectable ? "var(--accent-border)" : "var(--hairline)"}`,
                    color: selectable ? "var(--accent)" : "var(--ink-2)",
                  }}
                >
                  {selectable ? "退出多选" : "多选合成"}
                </button>
              </HudTooltip>
            )}
            <select
              value={digestRange}
              onChange={(e) =>
                setDigestRange(e.target.value as "today" | "yesterday" | "7d")
              }
              aria-label="选择复盘日报时间范围"
              className="text-hud-xs h-6.5 cursor-pointer rounded px-2 outline-none"
              style={{
                background: "var(--well)",
                border: "1px solid var(--hairline)",
                color: "var(--ink-2)",
              }}
            >
              <option value="today">今日</option>
              <option value="yesterday">昨日</option>
              <option value="7d">近 7 天</option>
            </select>
            <HudTooltip
              content={
                llmEnabled
                  ? "导出复盘日报 Markdown 并自动提炼站会要点"
                  : "导出结构化复盘日报 Markdown 到剪贴板"
              }
              placement="bottom"
            >
              <button
                type="button"
                disabled={exportingDigest}
                onClick={() => void handleExportDigest()}
                className="text-hud-xs inline-flex h-6.5 cursor-pointer items-center gap-1.5 rounded px-2.5 transition-colors hover:bg-[var(--hover)] disabled:opacity-45"
                style={{
                  background: "var(--well)",
                  border: "1px solid var(--hairline)",
                  color: "var(--ink-2)",
                }}
              >
                <CopyIcon size={11} />
                <span>{exportingDigest ? "生成中..." : "导出日报"}</span>
              </button>
            </HudTooltip>
          </div>
        </div>
      </div>

      {/* Chronological Hairline Timeline */}
      <div className="hud-scroller text-hud-sm min-h-0 flex-1">
        {groupedByDay.length === 0 ? (
          <div
            className="text-hud-sm flex h-full items-center justify-center px-6 text-center"
            style={{ color: "var(--ink-3)" }}
          >
            暂无匹配的 30 天记录
          </div>
        ) : (
          groupedByDay.map((bucket) => (
            <HistoryDayBucket
              key={bucket.day}
              day={bucket.day}
              items={bucket.items}
              isCollapsed={Boolean(collapsedDays[bucket.day])}
              onToggle={() =>
                setCollapsedDays((prev) => ({
                  ...prev,
                  [bucket.day]: !prev[bucket.day],
                }))
              }
              projectFilter={projectFilter}
              onToggleProjectFilter={(name) =>
                setProjectFilter((cur) => (cur === name ? "" : name))
              }
              subagentCountByParent={subagentCountByParent}
              copiedId={copiedId}
              onCopySummary={(sid) => void handleCopySummary(sid)}
              onJump={(sid) => void handleJump(sid)}
              onDelete={(sid) => void handleDelete(sid)}
              selectable={selectable}
              selectedIds={selectedIds}
              onToggleCheck={onToggleCheck}
            />
          ))
        )}
      </div>
    </div>
  );
}
