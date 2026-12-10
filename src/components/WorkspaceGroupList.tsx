import { useMemo, useState } from "react";
import {
  agentKey,
  isActionableSession,
  isRunningSession,
  type PendingApprovalView,
  type SessionRecord,
  type WorkspaceBriefSnapshot,
} from "../types";
import { AgentLogo, CheckIcon, ChevronDownIcon, SparklesIcon } from "./Icons";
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
    return `ws:${s.workspace_path
      .trim()
      .replace(/\\/g, "/")
      .replace(/\/+$/, "")
      .toLowerCase()}`;
  }
  return `proj:${s.project_name.trim().toLowerCase()}`;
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
  brief,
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
  selectable,
  selectedIds,
  onToggleCheck,
  onToggleGroupCheck,
  onSynthesizeWorkspace,
  onJumpSession,
  quickReplyPresets,
  approvalsBySession,
  onResolveApproval,
}: {
  grp: WorkspaceGroup;
  brief?: WorkspaceBriefSnapshot;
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
  selectable?: boolean;
  selectedIds?: Set<string>;
  onToggleCheck?: (sessionId: string) => void;
  onToggleGroupCheck?: (sessionIds: string[]) => void;
  onSynthesizeWorkspace?: (
    workspaceKey: string,
    sessionIds: string[],
    useLlm: boolean,
  ) => void;
  onJumpSession?: (sessionId: string) => void;
  quickReplyPresets?: string[];
  approvalsBySession?: Map<string, PendingApprovalView>;
  onResolveApproval?: (
    approvalId: string,
    decision: "allow" | "deny" | "fallback",
    reason?: string,
  ) => void;
}) {
  const isOpen = !collapsed;
  const shouldRenderBody = useDelayedUnmount(isOpen, 230);
  const [briefStripOpen, setBriefStripOpen] = useState(false);

  const collisions = brief?.file_collisions ?? [];
  const allGroupChecked =
    Boolean(selectable && selectedIds && grp.sessions.length > 0) &&
    grp.sessions.every((s) => selectedIds?.has(s.session_id));
  const someGroupChecked =
    Boolean(selectable && selectedIds) &&
    grp.sessions.some((s) => selectedIds?.has(s.session_id));

  return (
    <section>
      <div
        className="text-hud-sm flex w-full items-center justify-between gap-2 px-4 py-2 transition-colors hover:bg-[var(--hover)]"
        style={{
          background: "var(--well)",
          borderBottom: "1px solid var(--hairline)",
        }}
      >
        <div className="flex min-w-0 flex-1 items-center gap-1.5">
          {selectable && onToggleGroupCheck && (
            <HudTooltip
              content={allGroupChecked ? "取消勾选此项目全部会话" : "勾选此项目全部会话"}
              placement="top"
            >
              <button
                type="button"
                onClick={(e) => {
                  e.stopPropagation();
                  onToggleGroupCheck(grp.sessions.map((s) => s.session_id));
                }}
                className="flex h-4 w-4 shrink-0 cursor-pointer items-center justify-center rounded transition-colors"
                style={{
                  background: allGroupChecked
                    ? "var(--accent)"
                    : someGroupChecked
                      ? "var(--accent-soft)"
                      : "var(--surface)",
                  border: `1px solid ${
                    allGroupChecked || someGroupChecked ? "var(--accent)" : "var(--rim)"
                  }`,
                  color: allGroupChecked ? "var(--accent-fg)" : "var(--accent)",
                }}
              >
                {allGroupChecked ? (
                  <CheckIcon size={10} />
                ) : someGroupChecked ? (
                  <span className="block h-1.5 w-1.5 rounded-xs bg-[var(--accent)]" />
                ) : null}
              </button>
            </HudTooltip>
          )}
          <HudTooltip
            content={grp.workspacePath ?? grp.projectName}
            placement="top"
            className="min-w-0 flex-1"
          >
            <button
              type="button"
              onClick={() => onToggleGroup(grp.key)}
              className="flex w-full min-w-0 cursor-pointer items-center gap-1.5 text-left"
            >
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
              {brief && brief.git_dirty_files > 0 && (
                <span
                  className="font-mono-tabular text-hud-2xs hidden shrink-0 rounded px-1.5 py-px sm:inline-block"
                  style={{
                    background: "var(--surface)",
                    border: "1px solid var(--hairline)",
                    color: "var(--ink-3)",
                  }}
                >
                  +{brief.git_insertions}/-{brief.git_deletions}
                </span>
              )}
            </button>
          </HudTooltip>
        </div>

        <div className="flex shrink-0 items-center gap-1.5">
          {collisions.length > 0 && (
            <HudTooltip
              content={`检测到 ${collisions.length} 个文件被多个会话重复修改，点击查看碰撞雷达`}
              placement="top"
            >
              <button
                type="button"
                onClick={(e) => {
                  e.stopPropagation();
                  setBriefStripOpen((v) => !v);
                }}
                className="text-hud-2xs cursor-pointer rounded px-1.5 py-0.5 font-medium"
                style={{
                  background: "var(--st-wait-soft)",
                  border: "1px solid var(--st-wait-border)",
                  color: "var(--st-wait)",
                }}
              >
                碰撞 · {collisions.length}
              </button>
            </HudTooltip>
          )}

          {onSynthesizeWorkspace && grp.sessions.length >= 1 && (
            <HudTooltip
              content="查看该工作区跨会话态势（本地零消耗预览 + 按需 AI 综合）"
              placement="top"
            >
              <button
                type="button"
                onClick={(e) => {
                  e.stopPropagation();
                  setBriefStripOpen((v) => !v);
                }}
                className="hud-btn text-hud-2xs inline-flex h-6 cursor-pointer items-center gap-1 rounded px-2 font-medium"
                style={{
                  background: briefStripOpen ? "var(--accent-soft)" : "var(--surface)",
                  border: `1px solid ${briefStripOpen ? "var(--accent-border)" : "var(--hairline)"}`,
                  color: briefStripOpen ? "var(--accent)" : "var(--ink-2)",
                }}
              >
                <SparklesIcon size={10} />
                <span>态势</span>
              </button>
            </HudTooltip>
          )}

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
      </div>

      {/* Inline Zero-Token Workspace Situation Card Strip */}
      {briefStripOpen && (
        <div
          className="space-y-2 px-4 py-2.5"
          style={{
            background: "var(--bg)",
            borderBottom: "1px solid var(--hairline)",
          }}
        >
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div
              className="text-hud-xs flex flex-wrap items-center gap-2"
              style={{ color: "var(--ink-2)" }}
            >
              <span>跨会话汇总：{grp.sessions.length} 会话</span>
              {brief && brief.merged_files_count > 0 && (
                <span className="font-mono-tabular">
                  · 累计改动 {brief.merged_files_count} 文件
                </span>
              )}
              {brief && brief.git_dirty_files > 0 && (
                <span className="font-mono-tabular">
                  · Git 脏文件 {brief.git_dirty_files} (+{brief.git_insertions}/-{brief.git_deletions})
                </span>
              )}
            </div>
            {onSynthesizeWorkspace && (
              <div className="flex items-center gap-1.5">
                <button
                  type="button"
                  onClick={() =>
                    onSynthesizeWorkspace(
                      grp.key,
                      brief?.session_ids ?? grp.sessions.map((s) => s.session_id),
                      false,
                    )
                  }
                  className="hud-btn text-hud-2xs h-6 cursor-pointer rounded px-2 font-medium"
                  style={{
                    background: "var(--surface)",
                    border: "1px solid var(--hairline)",
                    color: "var(--ink)",
                  }}
                >
                  展开全景报告
                </button>
                {llmEnabled && (
                  <button
                    type="button"
                    onClick={() =>
                      onSynthesizeWorkspace(
                        grp.key,
                        brief?.session_ids ?? grp.sessions.map((s) => s.session_id),
                        true,
                      )
                    }
                    className="hud-btn text-hud-2xs inline-flex h-6 cursor-pointer items-center gap-1 rounded px-2 font-medium"
                    style={{
                      background: "var(--accent-soft)",
                      border: "1px solid var(--accent-border)",
                      color: "var(--accent)",
                    }}
                  >
                    <SparklesIcon size={10} />
                    AI 深度综合
                  </button>
                )}
              </div>
            )}
          </div>

          {brief?.cached_synthesis && (
            <p
              className="text-hud-xs leading-relaxed"
              style={{ color: "var(--ink)" }}
            >
              {brief.cached_synthesis.overview}
            </p>
          )}

          {collisions.length > 0 && (
            <div
              className="space-y-1 rounded p-2"
              style={{
                background: "var(--st-wait-soft)",
                border: "1px solid var(--st-wait-border)",
              }}
            >
              <div
                className="text-hud-2xs font-semibold"
                style={{ color: "var(--st-wait)" }}
              >
                文件碰撞预警 ({collisions.length})
              </div>
              {collisions.slice(0, 4).map((col) => (
                <div
                  key={col.rel_path}
                  className="text-hud-2xs flex flex-wrap items-center justify-between gap-1"
                >
                  <span
                    className="font-mono-tabular truncate"
                    style={{ color: "var(--ink)" }}
                  >
                    {col.rel_path}
                  </span>
                  <div className="flex items-center gap-1">
                    {col.sessions.map((r) => (
                      <button
                        key={r.session_id}
                        type="button"
                        onClick={() => onJumpSession?.(r.session_id)}
                        className="inline-flex cursor-pointer items-center gap-1 rounded px-1.5 py-px"
                        style={{
                          background: "var(--surface)",
                          border: "1px solid var(--hairline)",
                          color: "var(--ink-2)",
                        }}
                      >
                        <AgentLogo agent={r.agent} size={10} />
                        <span className="max-w-[84px] truncate">{r.title}</span>
                      </button>
                    ))}
                  </div>
                </div>
              ))}
            </div>
          )}

          {brief && brief.decision_queue.length > 0 && (
            <div className="flex flex-wrap items-center gap-1.5">
              <span
                className="text-hud-2xs font-medium"
                style={{ color: "var(--st-wait)" }}
              >
                待拍板:
              </span>
              {brief.decision_queue.slice(0, 3).map((d) => (
                <button
                  key={d.session_id}
                  type="button"
                  onClick={() => onJumpSession?.(d.session_id)}
                  className="text-hud-2xs inline-flex max-w-[190px] cursor-pointer items-center gap-1 truncate rounded px-2 py-0.5"
                  style={{
                    background: "var(--surface)",
                    border: "1px solid var(--st-wait-border)",
                    color: "var(--ink)",
                  }}
                >
                  <AgentLogo agent={d.agent} size={10} />
                  <span className="truncate">{d.title}</span>
                </button>
              ))}
            </div>
          )}
        </div>
      )}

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
                    selectable={selectable}
                    checked={Boolean(selectedIds?.has(s.session_id))}
                    onToggleCheck={onToggleCheck}
                    quickReplyPresets={quickReplyPresets}
                    pendingApproval={approvalsBySession?.get(s.session_id) ?? null}
                    onResolveApproval={onResolveApproval}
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
  workspaceBriefs,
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
  selectable = false,
  selectedIds,
  onToggleCheck,
  onToggleGroupCheck,
  onSynthesizeWorkspace,
  onJumpSession,
  quickReplyPresets,
  approvalsBySession,
  onResolveApproval,
}: {
  sessions: SessionRecord[];
  workspaceBriefs?: Map<string, WorkspaceBriefSnapshot>;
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
  selectable?: boolean;
  selectedIds?: Set<string>;
  onToggleCheck?: (sessionId: string) => void;
  onToggleGroupCheck?: (sessionIds: string[]) => void;
  onSynthesizeWorkspace?: (
    workspaceKey: string,
    sessionIds: string[],
    useLlm: boolean,
  ) => void;
  onJumpSession?: (sessionId: string) => void;
  quickReplyPresets?: string[];
  approvalsBySession?: Map<string, PendingApprovalView>;
  onResolveApproval?: (
    approvalId: string,
    decision: "allow" | "deny" | "fallback",
    reason?: string,
  ) => void;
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
          brief={workspaceBriefs?.get(grp.key)}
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
          selectable={selectable}
          selectedIds={selectedIds}
          onToggleCheck={onToggleCheck}
          onToggleGroupCheck={onToggleGroupCheck}
          onSynthesizeWorkspace={onSynthesizeWorkspace}
          onJumpSession={onJumpSession}
          quickReplyPresets={quickReplyPresets}
          approvalsBySession={approvalsBySession}
          onResolveApproval={onResolveApproval}
        />
      ))}
    </div>
  );
}
