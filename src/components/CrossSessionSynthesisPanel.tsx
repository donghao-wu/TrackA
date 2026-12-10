import { useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import {
  formatAgentLabel,
  formatElapsed,
  type CrossSessionSynthesis,
} from "../types";
import { AgentLogo, CloseIcon, CopyIcon, JumpIcon, SparklesIcon } from "./Icons";
import { HudTooltip } from "./HudTooltip";

interface CrossSessionSynthesisPanelProps {
  synthesis: CrossSessionSynthesis;
  loading: boolean;
  llmEnabled: boolean;
  nowMs: number;
  recentList: CrossSessionSynthesis[];
  onSelectRecent: (item: CrossSessionSynthesis) => void;
  onRefresh: (useLlm: boolean, forceRefresh: boolean) => void;
  onJumpSession: (sessionId: string) => void;
  onClose: () => void;
}

function buildSynthesisCopyMarkdown(syn: CrossSessionSynthesis): string {
  const lines: string[] = [];
  lines.push(`# ${syn.title}`);
  lines.push("");
  lines.push(`## 全局主线`);
  lines.push(syn.overview);
  lines.push("");
  if (syn.file_collisions.length > 0) {
    lines.push("## 跨会话文件碰撞预警");
    for (const c of syn.file_collisions) {
      const owners = c.sessions
        .map((s) => `${s.title} (${formatAgentLabel(s.agent)})`)
        .join(" / ");
      lines.push(`- \`${c.rel_path}\`: ${owners}`);
    }
    lines.push("");
  }
  lines.push("## 已完成交付");
  for (const item of syn.completed_items) {
    lines.push(`- ${item}`);
  }
  lines.push("");
  lines.push("## 未完与待拍板");
  for (const item of syn.open_risks) {
    lines.push(`- ${item}`);
  }
  lines.push("");
  lines.push("## 推荐下一步");
  for (const item of syn.next_steps) {
    lines.push(`- ${item}`);
  }
  return lines.join("\n");
}

export function CrossSessionSynthesisPanel({
  synthesis,
  loading,
  llmEnabled,
  nowMs,
  recentList,
  onSelectRecent,
  onRefresh,
  onJumpSession,
  onClose,
}: CrossSessionSynthesisPanelProps) {
  const [notice, setNotice] = useState<string | null>(null);
  const [busyHandoff, setBusyHandoff] = useState(false);
  const [showRecent, setShowRecent] = useState(false);

  const handleCopySummary = async () => {
    const md = buildSynthesisCopyMarkdown(synthesis);
    try {
      await invoke("cmd_copy_to_clipboard", { text: md });
      setNotice("全景摘要已复制到剪贴板");
    } catch {
      try {
        await navigator.clipboard.writeText(md);
        setNotice("全景摘要已复制到剪贴板");
      } catch {
        setNotice("复制失败，请重试");
      }
    }
  };

  const handleCopyHandoff = async (useLlmCompress: boolean) => {
    if (busyHandoff) return;
    setBusyHandoff(true);
    setNotice(null);
    try {
      await invoke<string>("cmd_export_multi_session_handoff", {
        sessionIds: synthesis.session_ids,
        useLlm: useLlmCompress,
      });
      setNotice(
        useLlmCompress
          ? "AI 压缩合并接力 Prompt 已复制，可直接粘贴到新会话"
          : "跨会话合并接力 Prompt 已复制到剪贴板",
      );
    } catch (err) {
      setNotice(`生成接力失败: ${String(err)}`);
    } finally {
      setBusyHandoff(false);
    }
  };

  const isLocal = synthesis.provider_label === "local";

  return (
    <section
      className="mx-3 my-2.5 overflow-hidden rounded-lg"
      style={{
        background: "var(--surface)",
        border: "1px solid var(--accent-border)",
        boxShadow: "0 4px 18px rgba(0,0,0,0.16)",
      }}
    >
      {/* Header */}
      <div
        className="flex items-center justify-between gap-2 px-3.5 py-2.5"
        style={{
          background: "var(--well)",
          borderBottom: "1px solid var(--hairline)",
        }}
      >
        <div className="flex min-w-0 items-center gap-2">
          <SparklesIcon size={14} />
          <span
            className="text-hud-md truncate font-semibold"
            style={{ color: "var(--ink)" }}
          >
            {synthesis.title}
          </span>
          <span
            className="font-mono-tabular text-hud-2xs shrink-0 rounded px-1.5 py-0.5"
            style={{
              background: isLocal ? "var(--surface)" : "var(--accent-soft)",
              border: `1px solid ${isLocal ? "var(--hairline)" : "var(--accent-border)"}`,
              color: isLocal ? "var(--ink-2)" : "var(--accent)",
            }}
          >
            {isLocal ? "本地零消耗" : `AI · ${synthesis.provider_label}`}
          </span>
        </div>

        <div className="flex shrink-0 items-center gap-1">
          {recentList.length > 1 && (
            <button
              type="button"
              onClick={() => setShowRecent((v) => !v)}
              className="hud-btn text-hud-2xs h-6 cursor-pointer rounded px-2"
              style={{
                background: showRecent ? "var(--accent-soft)" : "var(--surface)",
                border: "1px solid var(--hairline)",
                color: showRecent ? "var(--accent)" : "var(--ink-2)",
              }}
            >
              历史 ({recentList.length})
            </button>
          )}
          <HudTooltip content="关闭综合面板 (Esc)" placement="bottom">
            <button
              type="button"
              onClick={onClose}
              className="hud-icon-btn flex h-6 w-6 cursor-pointer items-center justify-center rounded"
              style={{ color: "var(--ink-3)" }}
              aria-label="关闭综合面板"
            >
              <CloseIcon size={12} />
            </button>
          </HudTooltip>
        </div>
      </div>

      {/* Recent history switcher */}
      {showRecent && recentList.length > 1 && (
        <div
          className="flex flex-wrap gap-1 px-3.5 py-2"
          style={{
            background: "var(--bg)",
            borderBottom: "1px solid var(--hairline)",
          }}
        >
          {recentList.slice(0, 8).map((item) => {
            const active = item.synthesis_id === synthesis.synthesis_id;
            return (
              <button
                key={item.synthesis_id}
                type="button"
                onClick={() => {
                  onSelectRecent(item);
                  setShowRecent(false);
                }}
                className="text-hud-2xs max-w-[180px] cursor-pointer truncate rounded px-2 py-0.5"
                style={{
                  background: active ? "var(--accent-soft)" : "var(--surface)",
                  border: `1px solid ${active ? "var(--accent-border)" : "var(--hairline)"}`,
                  color: active ? "var(--accent)" : "var(--ink-2)",
                }}
              >
                {item.title}
              </button>
            );
          })}
        </div>
      )}

      {/* Body */}
      <div className="space-y-3 px-3.5 py-3">
        {/* Global Overview */}
        <p
          className="text-hud-sm leading-relaxed font-medium"
          style={{ color: "var(--ink)" }}
        >
          {synthesis.overview}
        </p>

        {/* File Collision Radar */}
        {synthesis.file_collisions.length > 0 && (
          <div
            className="space-y-1.5 rounded-md p-2.5"
            style={{
              background: "var(--st-wait-soft)",
              border: "1px solid var(--st-wait-border)",
            }}
          >
            <div
              className="text-hud-xs font-semibold"
              style={{ color: "var(--st-wait)" }}
            >
              多会话文件碰撞雷达 ({synthesis.file_collisions.length} 个文件被重复修改)
            </div>
            <div className="space-y-1">
              {synthesis.file_collisions.slice(0, 5).map((col) => (
                <div
                  key={col.rel_path}
                  className="flex flex-wrap items-center justify-between gap-1.5"
                >
                  <span
                    className="font-mono-tabular text-hud-xs truncate"
                    style={{ color: "var(--ink)" }}
                  >
                    {col.rel_path}
                  </span>
                  <div className="flex flex-wrap items-center gap-1">
                    {col.sessions.map((ref) => (
                      <HudTooltip
                        key={ref.session_id}
                        content={`跳回「${ref.title}」`}
                        placement="top"
                      >
                        <button
                          type="button"
                          onClick={() => onJumpSession(ref.session_id)}
                          className="text-hud-2xs inline-flex cursor-pointer items-center gap-1 rounded px-1.5 py-0.5"
                          style={{
                            background: "var(--surface)",
                            border: "1px solid var(--hairline)",
                            color: "var(--ink-2)",
                          }}
                        >
                          <AgentLogo agent={ref.agent} size={11} />
                          <span className="max-w-[92px] truncate">{ref.title}</span>
                          <JumpIcon size={9} />
                        </button>
                      </HudTooltip>
                    ))}
                  </div>
                </div>
              ))}
            </div>
          </div>
        )}

        {/* 3 Structured Columns / Blocks */}
        <div className="grid grid-cols-1 gap-2.5 md:grid-cols-3">
          <div
            className="space-y-1 rounded-md p-2.5"
            style={{
              background: "var(--well)",
              border: "1px solid var(--hairline)",
            }}
          >
            <div
              className="text-hud-xs font-semibold"
              style={{ color: "var(--st-done)" }}
            >
              已完成交付
            </div>
            <ul className="space-y-1">
              {synthesis.completed_items.map((item, idx) => (
                <li
                  key={idx}
                  className="text-hud-xs leading-snug"
                  style={{ color: "var(--ink-2)" }}
                >
                  · {item}
                </li>
              ))}
            </ul>
          </div>

          <div
            className="space-y-1 rounded-md p-2.5"
            style={{
              background: "var(--well)",
              border: "1px solid var(--hairline)",
            }}
          >
            <div
              className="text-hud-xs font-semibold"
              style={{ color: "var(--st-wait)" }}
            >
              未完 / 碰撞与待拍板
            </div>
            <ul className="space-y-1">
              {synthesis.open_risks.map((item, idx) => (
                <li
                  key={idx}
                  className="text-hud-xs leading-snug"
                  style={{ color: "var(--ink-2)" }}
                >
                  · {item}
                </li>
              ))}
            </ul>
          </div>

          <div
            className="space-y-1 rounded-md p-2.5"
            style={{
              background: "var(--well)",
              border: "1px solid var(--hairline)",
            }}
          >
            <div
              className="text-hud-xs font-semibold"
              style={{ color: "var(--accent)" }}
            >
              推荐下一步
            </div>
            <ul className="space-y-1">
              {synthesis.next_steps.map((item, idx) => (
                <li
                  key={idx}
                  className="text-hud-xs leading-snug"
                  style={{ color: "var(--ink)" }}
                >
                  {idx + 1}. {item}
                </li>
              ))}
            </ul>
          </div>
        </div>

        {/* Action Footer */}
        <div
          className="flex flex-wrap items-center justify-between gap-2 pt-2"
          style={{ borderTop: "1px solid var(--hairline)" }}
        >
          <span
            className="font-mono-tabular text-hud-2xs"
            style={{ color: "var(--ink-3)" }}
          >
            覆盖 {synthesis.session_ids.length} 个会话 · 更新于{" "}
            {formatElapsed(synthesis.generated_at_ms, nowMs)} 前
          </span>

          <div className="flex flex-wrap items-center gap-1.5">
            {llmEnabled && (
              <button
                type="button"
                disabled={loading}
                onClick={() => onRefresh(true, !isLocal)}
                className="hud-btn text-hud-xs inline-flex h-7 cursor-pointer items-center gap-1 rounded px-2.5 font-medium disabled:opacity-50"
                style={{
                  background: "var(--accent-soft)",
                  border: "1px solid var(--accent-border)",
                  color: "var(--accent)",
                }}
              >
                <SparklesIcon size={12} />
                {loading
                  ? "AI 综合中..."
                  : isLocal
                    ? "AI 深度综合"
                    : "重新 AI 综合"}
              </button>
            )}

            <button
              type="button"
              onClick={() => void handleCopySummary()}
              className="hud-btn text-hud-xs inline-flex h-7 cursor-pointer items-center gap-1 rounded px-2.5"
              style={{
                background: "var(--well)",
                border: "1px solid var(--hairline)",
                color: "var(--ink-2)",
              }}
            >
              <CopyIcon size={12} />
              复制摘要
            </button>

            <button
              type="button"
              disabled={busyHandoff}
              onClick={() => void handleCopyHandoff(false)}
              className="hud-btn text-hud-xs inline-flex h-7 cursor-pointer items-center gap-1 rounded px-2.5 font-medium disabled:opacity-50"
              style={{
                background: "var(--accent)",
                color: "var(--accent-fg)",
              }}
            >
              {busyHandoff ? "生成中..." : "复制合并接力"}
            </button>

            {llmEnabled && (
              <HudTooltip
                content="使用已配置 LLM 压缩为 600 字内高密度跨会话接力 Prompt"
                placement="top"
              >
                <button
                  type="button"
                  disabled={busyHandoff}
                  onClick={() => void handleCopyHandoff(true)}
                  className="hud-btn text-hud-xs inline-flex h-7 cursor-pointer items-center gap-1 rounded px-2.5 disabled:opacity-50"
                  style={{
                    background: "var(--well)",
                    border: "1px solid var(--hairline)",
                    color: "var(--ink)",
                  }}
                >
                  AI 压缩接力
                </button>
              </HudTooltip>
            )}
          </div>
        </div>

        {notice && (
          <div className="text-hud-xs" style={{ color: "var(--st-done)" }}>
            {notice}
          </div>
        )}
      </div>
    </section>
  );
}
