import { useMemo, useState } from "react";
import { formatAgentLabel, type SessionRecord } from "../types";
import { SessionCard } from "./SessionCard";

interface WorkspaceGroup {
  key: string;
  projectName: string;
  workspacePath: string | null;
  branches: string[];
  agentLabels: string[];
  actionCount: number;
  runningCount: number;
  unreadDoneCount: number;
  sessions: SessionRecord[];
}

function normalizeWorkspaceKey(s: SessionRecord): string {
  if (s.workspace_path && s.workspace_path.trim().length > 0) {
    return s.workspace_path.trim().replace(/\\/g, "/").replace(/\/+$/, "").toLowerCase();
  }
  return `project:${s.project_name.trim().toLowerCase()}`;
}

export function WorkspaceGroupList({
  sessions,
  nowMs,
}: {
  sessions: SessionRecord[];
  nowMs: number;
}) {
  const [collapsedMap, setCollapsedMap] = useState<Record<string, boolean>>({});

  // Preserve the incoming urgency sort order: the first session seen for a workspace
  // determines that workspace group's position in the radar!
  const groups = useMemo<WorkspaceGroup[]>(() => {
    const byKey = new Map<string, WorkspaceGroup>();
    for (const s of sessions) {
      const key = normalizeWorkspaceKey(s);
      let grp = byKey.get(key);
      if (!grp) {
        grp = {
          key,
          projectName: s.project_name,
          workspacePath: s.workspace_path,
          branches: [],
          agentLabels: [],
          actionCount: 0,
          runningCount: 0,
          unreadDoneCount: 0,
          sessions: [],
        };
        byKey.set(key, grp);
      }
      grp.sessions.push(s);

      if (s.git_branch && !grp.branches.includes(s.git_branch)) {
        grp.branches.push(s.git_branch);
      }
      const ag = formatAgentLabel(s.agent);
      if (!grp.agentLabels.includes(ag)) {
        grp.agentLabels.push(ag);
      }

      const isAction =
        (s.status === "WAITING_APPROVAL" && s.approval_confidence === "confirmed") ||
        s.status === "WAITING_INPUT" ||
        s.status === "ERROR";
      const isRunning =
        s.status === "RUNNING" ||
        s.status === "STALLED" ||
        (s.status === "WAITING_APPROVAL" && s.approval_confidence === "suspected");

      if (isAction) grp.actionCount += 1;
      else if (isRunning) grp.runningCount += 1;
      else if (s.status === "COMPLETED" && s.flags.unread) grp.unreadDoneCount += 1;
    }
    return Array.from(byKey.values());
  }, [sessions]);

  const toggleGroup = (key: string) => {
    setCollapsedMap((prev) => ({ ...prev, [key]: !prev[key] }));
  };

  return (
    <div className="space-y-3">
      {groups.map((grp) => {
        const collapsed = Boolean(collapsedMap[grp.key]);
        const headerBorder =
          grp.actionCount > 0
            ? "border-amber-500/40 bg-slate-800/75"
            : grp.runningCount > 0
              ? "border-emerald-500/30 bg-slate-800/55"
              : "border-slate-800 bg-slate-800/35";

        return (
          <section
            key={grp.key}
            className={`overflow-hidden rounded-xl border ${headerBorder}`}
          >
            <button
              type="button"
              onClick={() => toggleGroup(grp.key)}
              title={grp.workspacePath ?? grp.projectName}
              className="flex w-full cursor-pointer items-center justify-between gap-2 px-3 py-2 text-left text-xs transition hover:bg-slate-800/80"
            >
              <div className="flex min-w-0 items-center gap-1.5">
                <span className="text-[10px] text-slate-400">
                  {collapsed ? "▸" : "▾"}
                </span>
                <span className="truncate font-semibold text-slate-100">
                  {grp.projectName}
                </span>
                {grp.branches.length > 0 && (
                  <span className="truncate font-mono text-[10px] text-slate-400">
                    ({grp.branches.join(", ")})
                  </span>
                )}
                <span className="shrink-0 rounded bg-slate-900/80 px-1.5 py-0.5 text-[10px] text-slate-400">
                  {grp.sessions.length} 会话
                </span>
              </div>

              <div className="flex shrink-0 items-center gap-1">
                {grp.actionCount > 0 && (
                  <span className="rounded bg-amber-500/20 px-1.5 py-0.5 font-mono text-[10px] font-semibold text-amber-300">
                    ▲ {grp.actionCount}
                  </span>
                )}
                {grp.runningCount > 0 && (
                  <span className="rounded bg-emerald-500/20 px-1.5 py-0.5 font-mono text-[10px] font-semibold text-emerald-300">
                    ● {grp.runningCount}
                  </span>
                )}
                {grp.unreadDoneCount > 0 && (
                  <span className="rounded bg-sky-500/20 px-1.5 py-0.5 font-mono text-[10px] font-semibold text-sky-300">
                    ✓ {grp.unreadDoneCount}
                  </span>
                )}
                <span className="hidden max-w-[120px] truncate rounded bg-slate-900/90 px-1.5 py-0.5 font-mono text-[9px] text-slate-300 sm:inline">
                  {grp.agentLabels.join(" + ")}
                </span>
              </div>
            </button>

            {/* Agent matrix sub-bar when multiple agents collaborate on the same repo */}
            {grp.agentLabels.length > 1 && (
              <div className="flex flex-wrap items-center gap-1 border-t border-slate-800/70 bg-slate-900/40 px-3 py-1 text-[10px] text-slate-400">
                <span>并行协作:</span>
                {grp.agentLabels.map((ag) => (
                  <span
                    key={ag}
                    className="rounded bg-slate-800 px-1.5 py-0.5 font-mono text-[9px] text-slate-200"
                  >
                    {ag}
                  </span>
                ))}
              </div>
            )}

            {!collapsed && (
              <div className="space-y-2 border-t border-slate-800/80 bg-slate-950/35 p-2">
                {grp.sessions.map((s) => (
                  <SessionCard key={s.session_id} session={s} nowMs={nowMs} />
                ))}
              </div>
            )}
          </section>
        );
      })}
    </div>
  );
}
