import { useMemo } from "react";
import {
  agentKey,
  isActionableSession,
  isRunningSession,
  type SessionRecord,
} from "../types";
import { AgentLogo, ChevronDownIcon } from "./Icons";
import { HudTooltip } from "./HudTooltip";
import { SessionCard } from "./SessionCard";
import { useDelayedUnmount } from "../utils/useDelayedUnmount";

export interface WorkspaceGroup {
  key: string;
  projectName: string;
  workspacePath: string | null;
  branches: string[];
  uniqueAgents: Array<string | { custom: string }>;
  actionCount: number;
  runningCount: number;
  doneCount: number;
  sessions: SessionRecord[];
}

export function normalizeWorkspaceKey(s: SessionRecord): string {
  if (s.workspace_path && s.workspace_path.trim().length > 0) {
    return s.workspace_path
      .trim()
      .replace(/\\/g, "/")
      .replace(/\/+$/, "")
      .toLowerCase();
  }
  return `project:${s.project_name.trim().toLowerCase()}`;
}

export function buildWorkspaceGroups(sessions: SessionRecord[]): WorkspaceGroup[] {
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
        uniqueAgents: [],
        actionCount: 0,
        runningCount: 0,
        doneCount: 0,
        sessions: [],
      };
      byKey.set(key, grp);
    }
    grp.sessions.push(s);

    if (s.git_branch && !grp.branches.includes(s.git_branch)) {
      grp.branches.push(s.git_branch);
    }
    const agKey = agentKey(s.agent);
    if (!grp.uniqueAgents.some((a) => agentKey(a) === agKey)) {
      grp.uniqueAgents.push(s.agent);
    }

    if (isActionableSession(s)) grp.actionCount += 1;
    else if (isRunningSession(s)) grp.runningCount += 1;
    else if (s.status === "COMPLETED") grp.doneCount += 1;
  }
  return Array.from(byKey.values());
}

function WorkspaceGroupSection({
  grp,
  collapsed,
  childrenByParent,
  nowMs,
  selectedSessionId,
  pulsedSessionId,
  expandedMap,
  onToggleGroup,
  onToggleExpand,
  onSelectSession,
  indexById,
  contextWarnTokens,
  contextCriticalTokens,
  llmEnabled,
}: {
  grp: WorkspaceGroup;
  collapsed: boolean;
  childrenByParent?: Map<string, SessionRecord[]>;
  nowMs: number;
  selectedSessionId: string | null;
  pulsedSessionId: string | null;
  expandedMap: Record<string, boolean>;
  onToggleGroup: (key: string) => void;
  onToggleExpand?: (sessionId: string, open: boolean) => void;
  onSelectSession?: (sessionId: string) => void;
  indexById?: Map<string, number>;
  contextWarnTokens: number;
  contextCriticalTokens: number;
  llmEnabled: boolean;
}) {
  const isOpen = !collapsed;
  const shouldRenderBody = useDelayedUnmount(isOpen, 230);

  return (
    <section>
      <HudTooltip
        content={grp.workspacePath ?? grp.projectName}
        placement="top"
        className="w-full"
      >
        <button
          type="button"
          onClick={() => onToggleGroup(grp.key)}
          className="text-hud-sm flex w-full cursor-pointer items-center justify-between gap-2 px-4 py-2.5 text-left transition-colors hover:bg-[var(--hover)]"
          style={{
            background: "var(--well)",
            borderBottom: "1px solid var(--hairline)",
          }}
        >
          <div className="flex min-w-0 items-center gap-1.5">
            <span
              className="inline-flex shrink-0 transition-transform duration-150"
              style={{
                color: "var(--ink-3)",
                transform: collapsed ? "rotate(-90deg)" : "rotate(0deg)",
              }}
            >
              <ChevronDownIcon size={12} />
            </span>
            <span
              className="text-hud-md truncate font-semibold"
              style={{ color: "var(--ink)" }}
            >
              {grp.projectName}
            </span>
            {grp.branches.length > 0 && (
              <span
                className="font-mono-tabular text-hud-xs truncate"
                style={{ color: "var(--ink-3)" }}
              >
                ({grp.branches.join(", ")})
              </span>
            )}
            <span
              className="font-mono-tabular text-hud-xs shrink-0"
              style={{ color: "var(--ink-3)" }}
            >
              {grp.sessions.length}
            </span>
          </div>

          <div className="flex shrink-0 items-center gap-2">
            <div className="flex items-center gap-1">
              {grp.uniqueAgents.slice(0, 4).map((ag) => (
                <AgentLogo key={agentKey(ag)} agent={ag} size={14} />
              ))}
            </div>
            <div className="font-mono-tabular text-hud-xs flex items-center gap-1.5">
              {grp.actionCount > 0 && (
                <span
                  className="inline-flex items-center gap-1"
                  style={{ color: "var(--st-wait)" }}
                >
                  <span className="led-dot led-wait" />
                  {grp.actionCount}
                </span>
              )}
              {grp.runningCount > 0 && (
                <span
                  className="inline-flex items-center gap-1"
                  style={{ color: "var(--st-running)" }}
                >
                  <span className="led-dot led-running" />
                  {grp.runningCount}
                </span>
              )}
              {grp.doneCount > 0 && (
                <span
                  className="inline-flex items-center gap-1"
                  style={{ color: "var(--st-done)" }}
                >
                  <span className="led-dot led-done" />
                  {grp.doneCount}
                </span>
              )}
            </div>
          </div>
        </button>
      </HudTooltip>

      <div className="accordion-shell" data-open={isOpen ? "true" : "false"}>
        <div className="accordion-inner">
          {shouldRenderBody && (
            <div className="session-grid">
              {grp.sessions.map((s) => {
                const idx = indexById?.get(s.session_id);
                return (
                  <SessionCard
                    key={s.session_id}
                    session={s}
                    childSessions={childrenByParent?.get(s.session_id)}
                    nowMs={nowMs}
                    isSelected={selectedSessionId === s.session_id}
                    isPulsed={pulsedSessionId === s.session_id}
                    isExpanded={Boolean(expandedMap[s.session_id])}
                    onToggleExpand={
                      onToggleExpand
                        ? (open) => onToggleExpand(s.session_id, open)
                        : undefined
                    }
                    onSelect={
                      onSelectSession
                        ? () => onSelectSession(s.session_id)
                        : undefined
                    }
                    shortcutNumber={
                      typeof idx === "number" && idx < 9 ? idx + 1 : null
                    }
                    contextWarnTokens={contextWarnTokens}
                    contextCriticalTokens={contextCriticalTokens}
                    llmEnabled={llmEnabled}
                    hideProjectBadge
                  />
                );
              })}
            </div>
          )}
        </div>
      </div>
    </section>
  );
}

export function WorkspaceGroupList({
  sessions,
  childrenByParent,
  nowMs,
  selectedSessionId = null,
  pulsedSessionId = null,
  expandedMap = {},
  collapsedMap = {},
  onToggleGroup,
  onToggleExpand,
  onSelectSession,
  indexById,
  contextWarnTokens = 120_000,
  contextCriticalTokens = 160_000,
  llmEnabled = false,
}: {
  sessions: SessionRecord[];
  childrenByParent?: Map<string, SessionRecord[]>;
  nowMs: number;
  selectedSessionId?: string | null;
  pulsedSessionId?: string | null;
  expandedMap?: Record<string, boolean>;
  collapsedMap?: Record<string, boolean>;
  onToggleGroup?: (groupKey: string) => void;
  onToggleExpand?: (sessionId: string, open: boolean) => void;
  onSelectSession?: (sessionId: string) => void;
  indexById?: Map<string, number>;
  contextWarnTokens?: number;
  contextCriticalTokens?: number;
  llmEnabled?: boolean;
}) {
  const groups = useMemo<WorkspaceGroup[]>(
    () => buildWorkspaceGroups(sessions),
    [sessions],
  );

  const toggleGroup = (key: string) => {
    onToggleGroup?.(key);
  };

  return (
    <div>
      {groups.map((grp) => (
        <WorkspaceGroupSection
          key={grp.key}
          grp={grp}
          collapsed={Boolean(collapsedMap[grp.key])}
          childrenByParent={childrenByParent}
          nowMs={nowMs}
          selectedSessionId={selectedSessionId}
          pulsedSessionId={pulsedSessionId}
          expandedMap={expandedMap}
          onToggleGroup={toggleGroup}
          onToggleExpand={onToggleExpand}
          onSelectSession={onSelectSession}
          indexById={indexById}
          contextWarnTokens={contextWarnTokens}
          contextCriticalTokens={contextCriticalTokens}
          llmEnabled={llmEnabled}
        />
      ))}
    </div>
  );
}
