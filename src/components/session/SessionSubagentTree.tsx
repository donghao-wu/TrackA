import { useState } from "react";
import {
  formatElapsed,
  isActionableSession,
  isRunningSession,
  type SessionRecord,
} from "../../types";
import { ChevronDownIcon, SubagentBranchIcon } from "../Icons";
import { HudTooltip } from "../HudTooltip";
import { useDelayedUnmount } from "../../utils/useDelayedUnmount";
import { getStatusMeta } from "./sessionHelpers";

export function SessionSubagentTree({
  childSessions,
  nowMs,
}: {
  childSessions: SessionRecord[];
  nowMs: number;
}) {
  const [subagentsOpen, setSubagentsOpen] = useState(false);
  const shouldRenderSubagents = useDelayedUnmount(subagentsOpen, 230);

  if (childSessions.length === 0) {
    return null;
  }

  const runningChildCount = childSessions.filter((c) =>
    isRunningSession(c),
  ).length;
  const actionableChildCount = childSessions.filter((c) =>
    isActionableSession(c),
  ).length;
  const hasHighSeverityChild = childSessions.some(
    (c) =>
      c.status === "ERROR" ||
      (c.status === "WAITING_APPROVAL" && c.risk_level === "high"),
  );

  return (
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
          <SubagentBranchIcon
            size={12}
            className="shrink-0 text-[var(--ink-3)]"
          />
          <span className="font-mono-tabular">
            {childSessions.length} 个子代理
          </span>
          {actionableChildCount > 0 && (
            <span
              className="font-mono-tabular text-hud-2xs inline-flex items-center gap-1 font-medium"
              style={{
                color: hasHighSeverityChild
                  ? "var(--st-error)"
                  : "var(--st-wait)",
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

      <div
        className="accordion-shell"
        data-open={subagentsOpen ? "true" : "false"}
      >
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
                        <HudTooltip
                          content={cTitle}
                          placement="top"
                          className="min-w-0"
                        >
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
  );
}
