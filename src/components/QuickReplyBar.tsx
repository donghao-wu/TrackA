import { useEffect, useRef, useState, type KeyboardEvent } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type {
  QuickReplyCapability,
  QuickReplyOutcome,
  QuickReplyRoute,
  QuickReplyStatusEvent,
} from "../types";
import { HudTooltip } from "./HudTooltip";

const DEFAULT_PRESETS = [
  "继续推进",
  "跑测试并修复报错",
  "先解释方案，暂不修改",
  "总结改动并准备提交",
];

interface QuickReplyBarProps {
  sessionId: string;
  presets?: string[];
  compact?: boolean;
  autoFocus?: boolean;
  onSent?: (outcome: QuickReplyOutcome) => void;
  onClose?: () => void;
  onFocusChange?: (focused: boolean) => void;
}

export function QuickReplyBar({
  sessionId,
  presets,
  compact = false,
  autoFocus = false,
  onSent,
  onClose,
  onFocusChange,
}: QuickReplyBarProps) {
  const [draft, setDraft] = useState("");
  const [cap, setCap] = useState<QuickReplyCapability | null>(null);
  const [routeOverride, setRouteOverride] = useState<QuickReplyRoute | null>(null);
  const [sending, setSending] = useState(false);
  const [headlessRunning, setHeadlessRunning] = useState(false);
  const [feedback, setFeedback] = useState<{ text: string; isError?: boolean } | null>(
    null,
  );
  const inputRef = useRef<HTMLInputElement | null>(null);

  const chipList = (
    presets && presets.length > 0 ? presets : DEFAULT_PRESETS
  ).slice(0, compact ? 3 : 5);

  useEffect(() => {
    let active = true;
    setRouteOverride(null);
    setFeedback(null);
    void invoke<QuickReplyCapability>("cmd_get_quick_reply_capabilities", {
      sessionId,
    })
      .then((res) => {
        if (!active || !res) return;
        setCap(res);
        setHeadlessRunning(Boolean(res.is_headless_running));
      })
      .catch(() => {});

    let unlisten: (() => void) | null = null;
    void listen<QuickReplyStatusEvent>("quick_reply:status", (ev) => {
      if (!ev.payload || ev.payload.session_id !== sessionId) return;
      const st = ev.payload.state;
      setHeadlessRunning(st === "running");
      setFeedback({
        text: ev.payload.message,
        isError: st === "error",
      });
    }).then((fn) => {
      unlisten = fn;
    });

    return () => {
      active = false;
      if (unlisten) unlisten();
    };
  }, [sessionId]);

  useEffect(() => {
    if (autoFocus) {
      const id = window.setTimeout(() => inputRef.current?.focus(), 40);
      return () => window.clearTimeout(id);
    }
  }, [autoFocus, sessionId]);

  const effectiveRoute: QuickReplyRoute =
    routeOverride ?? cap?.default_route ?? "focus_and_stage";
  const canToggleRoute =
    Boolean(cap?.supports_headless_resume) &&
    cap?.default_route !== "high_risk_jump_only";

  const sendMessage = async (textToSend: string) => {
    const clean = textToSend.trim();
    if (!clean || sending) return;
    setSending(true);
    setFeedback(null);
    try {
      const outcome = await invoke<QuickReplyOutcome>("cmd_send_quick_reply", {
        sessionId,
        text: clean,
        routeOverride: routeOverride ?? null,
      });
      setDraft("");
      if (outcome.headless_started) {
        setHeadlessRunning(true);
      }
      setFeedback({ text: outcome.message, isError: !outcome.ok });
      onSent?.(outcome);
    } catch (err) {
      setFeedback({ text: String(err), isError: true });
    } finally {
      setSending(false);
    }
  };

  const handleCancelHeadless = async () => {
    try {
      await invoke("cmd_cancel_quick_reply", { sessionId });
      setHeadlessRunning(false);
      setFeedback({ text: "已发送停止信号给后台续聊进程" });
    } catch (err) {
      setFeedback({ text: String(err), isError: true });
    }
  };

  const handleKeyDown = (e: KeyboardEvent<HTMLInputElement>) => {
    e.stopPropagation();
    if (e.key === "Escape") {
      e.preventDefault();
      onClose?.();
      return;
    }
    if (e.key === "Enter" && !e.shiftKey) {
      e.preventDefault();
      void sendMessage(draft);
    }
  };

  const routeLabel =
    effectiveRoute === "headless_resume"
      ? "后台直发"
      : effectiveRoute === "high_risk_jump_only"
        ? "高危跳转"
        : "聚焦粘贴";

  return (
    <div
      data-pill-no-drag
      onClick={(e) => e.stopPropagation()}
      className={compact ? "space-y-1.5 pt-1" : "mt-2 space-y-1.5 rounded-md p-2"}
      style={
        compact
          ? undefined
          : {
              background: "var(--well)",
              border: "1px solid var(--hairline)",
            }
      }
    >
      {/* Quick preset chips */}
      <div className="flex flex-wrap items-center gap-1">
        {chipList.map((phrase) => (
          <HudTooltip
            key={phrase}
            content="点击立即发送；Shift+点击填入输入框编辑"
            placement="top"
          >
            <button
              type="button"
              disabled={sending}
              onClick={(e) => {
                e.stopPropagation();
                if (e.shiftKey) {
                  setDraft(phrase);
                  inputRef.current?.focus();
                } else {
                  void sendMessage(phrase);
                }
              }}
              className="hud-btn text-hud-2xs max-w-[144px] cursor-pointer truncate rounded px-2 py-0.5 disabled:opacity-50"
              style={{
                background: "var(--surface)",
                border: "1px solid var(--hairline)",
                color: "var(--ink-2)",
              }}
            >
              {phrase}
            </button>
          </HudTooltip>
        ))}

        {headlessRunning && (
          <button
            type="button"
            onClick={() => void handleCancelHeadless()}
            className="hud-btn text-hud-2xs ml-auto cursor-pointer rounded px-2 py-0.5 font-medium"
            style={{
              background: "var(--st-error-soft)",
              border: "1px solid var(--st-error-border)",
              color: "var(--st-error)",
            }}
          >
            停止续聊
          </button>
        )}
      </div>

      {/* Input + route pill + send */}
      <div className="flex items-center gap-1.5">
        <input
          ref={inputRef}
          type="text"
          value={draft}
          onChange={(e) => setDraft(e.target.value)}
          onKeyDown={handleKeyDown}
          onFocus={() => onFocusChange?.(true)}
          onBlur={() => onFocusChange?.(false)}
          placeholder={
            effectiveRoute === "headless_resume"
              ? "输入指令，后台 --resume 无感续聊..."
              : "输入回复，聚焦目标窗口并备好剪贴板..."
          }
          className="text-hud-xs h-7 min-w-0 flex-1 rounded px-2 outline-none"
          style={{
            background: "var(--surface)",
            border: "1px solid var(--hairline)",
            color: "var(--ink)",
          }}
        />

        <HudTooltip
          content={
            canToggleRoute
              ? `${cap?.reason_hint ?? ""}（点击切换 后台直发 / 聚焦粘贴）`
              : (cap?.reason_hint ?? "聚焦目标窗口并备好剪贴板")
          }
          placement="top"
        >
          <button
            type="button"
            disabled={!canToggleRoute}
            onClick={() => {
              if (!canToggleRoute) return;
              setRouteOverride(
                effectiveRoute === "headless_resume"
                  ? "focus_and_stage"
                  : "headless_resume",
              );
            }}
            className="text-hud-2xs h-7 shrink-0 rounded px-2 font-medium disabled:cursor-default"
            style={{
              background:
                effectiveRoute === "headless_resume"
                  ? "var(--st-running-soft)"
                  : "var(--surface)",
              border: `1px solid ${
                effectiveRoute === "headless_resume"
                  ? "var(--st-running-border)"
                  : "var(--hairline)"
              }`,
              color:
                effectiveRoute === "headless_resume"
                  ? "var(--st-running)"
                  : "var(--ink-2)",
            }}
          >
            {routeLabel}
          </button>
        </HudTooltip>

        <button
          type="button"
          disabled={sending || !draft.trim()}
          onClick={() => void sendMessage(draft)}
          className="hud-btn text-hud-xs h-7 shrink-0 cursor-pointer rounded px-2.5 font-medium disabled:opacity-45"
          style={{
            background: "var(--accent)",
            color: "var(--accent-fg)",
          }}
        >
          {sending ? "发送中" : "发送"}
        </button>
      </div>

      {feedback && (
        <div
          className="text-hud-2xs truncate"
          style={{
            color: feedback.isError ? "var(--st-error)" : "var(--st-done)",
          }}
        >
          {feedback.text}
        </div>
      )}
    </div>
  );
}
