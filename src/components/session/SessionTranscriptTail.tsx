import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { TranscriptTailSnapshot, TranscriptTurn } from "../../types";
import { RefreshIcon } from "../Icons";
import { HudTooltip } from "../HudTooltip";

function roleMeta(role: string): { label: string; color: string } {
  switch (role) {
    case "user":
      return { label: "你", color: "var(--ink-3)" };
    case "tool":
      return { label: "工具", color: "var(--st-running)" };
    case "error":
      return { label: "异常", color: "var(--st-error)" };
    default:
      return { label: "Agent", color: "var(--accent)" };
  }
}

export function SessionTranscriptTail({
  sessionId,
  refreshKey,
  isOpen,
  defaultExpanded = false,
  maxTurns = 4,
}: {
  sessionId: string;
  refreshKey: number;
  isOpen: boolean;
  defaultExpanded?: boolean;
  maxTurns?: number;
}) {
  const [tail, setTail] = useState<TranscriptTailSnapshot | null>(null);
  const [loading, setLoading] = useState(false);
  const [expanded, setExpanded] = useState(defaultExpanded);
  const reqSeqRef = useRef(0);

  const loadTail = async () => {
    const seq = ++reqSeqRef.current;
    setLoading(true);
    try {
      const snap = await invoke<TranscriptTailSnapshot>(
        "cmd_get_session_transcript_tail",
        { sessionId, maxTurns },
      );
      if (seq === reqSeqRef.current) {
        setTail(snap);
      }
    } catch {
      // Silently tolerate missing/unreadable transcripts
    } finally {
      if (seq === reqSeqRef.current) {
        setLoading(false);
      }
    }
  };

  useEffect(() => {
    setTail(null);
    setExpanded(defaultExpanded);
  }, [sessionId, defaultExpanded]);

  useEffect(() => {
    if (!isOpen) return;
    void loadTail();
  }, [isOpen, sessionId, refreshKey, maxTurns]);

  if (!tail || tail.turns.length === 0) {
    return null;
  }

  const visibleTurns: TranscriptTurn[] = expanded
    ? tail.turns
    : tail.turns.slice(-2);

  return (
    <div
      className="space-y-1.5 rounded-md px-3 py-2"
      style={{
        background: "var(--shell-solid)",
        border: "1px solid var(--hairline)",
      }}
    >
      <div className="flex items-center justify-between gap-2">
        <span
          className="font-mono-tabular text-hud-2xs"
          style={{ color: "var(--ink-3)" }}
        >
          近期对话尾流 ·{" "}
          {tail.source === "session_context" ? "本地快照" : "原始日志脱敏"}
        </span>
        <div className="flex items-center gap-1.5">
          {tail.turns.length > 2 && (
            <button
              type="button"
              onClick={() => setExpanded((v) => !v)}
              className="text-hud-2xs cursor-pointer transition-opacity hover:opacity-80"
              style={{ color: "var(--accent)" }}
            >
              {expanded ? "仅看末 2 条" : `展开全部 ${tail.turns.length} 条`}
            </button>
          )}
          <HudTooltip content="重新读取最新对话尾部" placement="top">
            <button
              type="button"
              disabled={loading}
              onClick={() => void loadTail()}
              aria-label="重新读取最新对话尾部"
              className="inline-flex h-5 w-5 cursor-pointer items-center justify-center rounded transition-colors hover:bg-[var(--hover)] disabled:opacity-45"
              style={{ color: "var(--ink-3)" }}
            >
              <span className={loading ? "animate-spin" : ""}>
                <RefreshIcon size={10} />
              </span>
            </button>
          </HudTooltip>
        </div>
      </div>

      <div className="space-y-1.5">
        {visibleTurns.map((turn, idx) => {
          const meta = roleMeta(turn.role);
          return (
            <div
              key={`${idx}-${turn.role}`}
              className="text-hud-xs grid grid-cols-[40px_1fr] items-baseline gap-2 leading-relaxed"
            >
              <span
                className="font-mono-tabular text-hud-2xs shrink-0 font-medium"
                style={{ color: meta.color }}
              >
                {meta.label}
              </span>
              <p
                className={`m-0 break-words whitespace-pre-wrap ${
                  expanded ? "line-clamp-12" : "line-clamp-4"
                }`}
                style={{
                  color:
                    turn.role === "error"
                      ? "var(--st-error)"
                      : turn.role === "user"
                        ? "var(--ink-3)"
                        : "var(--ink)",
                }}
              >
                {turn.text}
              </p>
            </div>
          );
        })}
      </div>
    </div>
  );
}
