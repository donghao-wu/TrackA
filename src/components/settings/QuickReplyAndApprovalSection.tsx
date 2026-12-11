import { useState } from "react";
import type { AppSettings } from "../../types";
import { HudTooltip } from "../HudTooltip";
import { ToggleSwitch, type UpdateSettingFn } from "./SettingsPrimitives";

export function QuickReplyAndApprovalSection({
  settings,
  updateSetting,
}: {
  settings: AppSettings;
  updateSetting: UpdateSettingFn;
}) {
  const [presetDraft, setPresetDraft] = useState("");

  return (
    <section
      className="space-y-3 px-4 py-3.5"
      style={{ borderBottom: "1px solid var(--hairline)" }}
    >
      <div className="flex items-center justify-between">
        <h2
          className="text-hud-xs font-medium tracking-wide"
          style={{ color: "var(--ink-3)" }}
        >
          快捷回复与远程审批
        </h2>
        <span
          className="font-mono-tabular text-hud-2xs"
          style={{
            color: settings.remote_approval_enabled
              ? "var(--st-wait)"
              : "var(--ink-3)",
          }}
        >
          {settings.remote_approval_enabled ? "远程审批已开" : "仅安全跳转"}
        </span>
      </div>

      <div className="flex items-center justify-between gap-2">
        <HudTooltip
          content="开启后，Claude Code 的 PermissionRequest 可在灵动岛、决策队列或飞书卡片直接确认；55 秒未操作自动回退原终端"
          placement="top"
        >
          <div className="min-w-0">
            <span className="text-hud-sm block" style={{ color: "var(--ink)" }}>
              灵动岛 / 移动端远程审批（Claude Code）
            </span>
            <span
              className="text-hud-2xs block"
              style={{ color: "var(--ink-3)" }}
            >
              55s 超时自动回退原终端 · 默认仅放行低/中危
            </span>
          </div>
        </HudTooltip>
        <ToggleSwitch
          checked={Boolean(settings.remote_approval_enabled)}
          onChange={(v) => void updateSetting({ remote_approval_enabled: v })}
          label="灵动岛与移动端远程审批"
        />
      </div>

      {settings.remote_approval_enabled && (
        <div className="flex items-center justify-between gap-2 pl-2.5" style={{ borderLeft: "2px solid var(--st-error-border)" }}>
          <HudTooltip
            content="允许在桌面二次确认或飞书弹窗二次确认后远程放行高危命令；关闭时高危命令强制跳回原终端"
            placement="top"
          >
            <div className="min-w-0">
              <span className="text-hud-xs block" style={{ color: "var(--ink)" }}>
                允许远程确认高危命令（二次弹窗防误触）
              </span>
              <span
                className="text-hud-2xs block"
                style={{ color: "var(--st-error)" }}
              >
                桌面需双击确认 · 飞书需原生弹窗确认
              </span>
            </div>
          </HudTooltip>
          <ToggleSwitch
            checked={Boolean(settings.remote_approval_allow_high_risk)}
            onChange={(v) =>
              void updateSetting({ remote_approval_allow_high_risk: v })
            }
            label="允许远程确认高危命令"
          />
        </div>
      )}

      <div className="flex items-center justify-between gap-2">
        <HudTooltip
          content="当 Claude / Codex / Gemini 会话已完成且终端进程已退出时，快捷回复优先后台 --resume 无感续聊不切窗"
          placement="top"
        >
          <span className="text-hud-sm" style={{ color: "var(--ink)" }}>
            空闲 CLI 优先后台直发 (--resume)
          </span>
        </HudTooltip>
        <ToggleSwitch
          checked={settings.quick_reply_headless_cli !== false}
          onChange={(v) => void updateSetting({ quick_reply_headless_cli: v })}
          label="空闲 CLI 优先后台直发"
        />
      </div>

      <div className="flex items-center justify-between gap-2">
        <HudTooltip
          content="聚焦粘贴模式下校验前台已切换为目标窗口后发送 Ctrl+V / Cmd+V，绝不自动按回车"
          placement="top"
        >
          <div className="min-w-0">
            <span className="text-hud-sm block" style={{ color: "var(--ink)" }}>
              聚焦目标窗口后自动粘贴
            </span>
            <span
              className="text-hud-2xs block"
              style={{ color: "var(--ink-3)" }}
            >
              前台二次核验后粘贴 · 绝不盲按回车
            </span>
          </div>
        </HudTooltip>
        <ToggleSwitch
          checked={Boolean(settings.quick_reply_auto_paste)}
          onChange={(v) => void updateSetting({ quick_reply_auto_paste: v })}
          label="聚焦目标窗口后自动粘贴"
        />
      </div>

      {/* Editable Quick Reply Preset Phrases */}
      <div className="space-y-2 pt-1">
        <div className="flex items-center justify-between">
          <span className="text-hud-xs" style={{ color: "var(--ink-2)" }}>
            快捷短语 ({(settings.quick_reply_presets ?? []).length}/6)
          </span>
          <button
            type="button"
            onClick={() =>
              void updateSetting({
                quick_reply_presets: [
                  "继续推进",
                  "跑测试并修复报错",
                  "先解释方案，暂不修改",
                  "总结改动并准备提交",
                ],
              })
            }
            className="text-hud-xs cursor-pointer transition-opacity hover:opacity-80"
            style={{ color: "var(--accent)" }}
          >
            恢复默认
          </button>
        </div>
        <div className="flex flex-wrap gap-1.5">
          {(settings.quick_reply_presets ?? []).map((phrase) => (
            <span
              key={phrase}
              className="text-hud-xs inline-flex items-center gap-1 rounded px-2 py-0.5"
              style={{
                background: "var(--well)",
                border: "1px solid var(--hairline)",
                color: "var(--ink)",
              }}
            >
              <span className="max-w-[160px] truncate">{phrase}</span>
              <button
                type="button"
                aria-label={`删除短语 ${phrase}`}
                onClick={() => {
                  const next = (settings.quick_reply_presets ?? []).filter(
                    (p) => p !== phrase,
                  );
                  void updateSetting({ quick_reply_presets: next });
                }}
                className="cursor-pointer opacity-60 hover:opacity-100"
                style={{ color: "var(--ink-3)" }}
              >
                ×
              </button>
            </span>
          ))}
        </div>
        {(settings.quick_reply_presets ?? []).length < 6 && (
          <div className="flex items-center gap-1.5">
            <input
              type="text"
              value={presetDraft}
              maxLength={60}
              onChange={(e) => setPresetDraft(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter") {
                  e.preventDefault();
                  const clean = presetDraft.trim();
                  if (!clean) return;
                  const cur = settings.quick_reply_presets ?? [];
                  if (!cur.includes(clean) && cur.length < 6) {
                    void updateSetting({
                      quick_reply_presets: [...cur, clean],
                    });
                  }
                  setPresetDraft("");
                }
              }}
              placeholder="新增快捷短语（回车添加，最多 6 条）..."
              className="text-hud-xs h-7.5 min-w-0 flex-1 rounded px-2.5 outline-none"
              style={{
                background: "var(--well)",
                border: "1px solid var(--hairline)",
                color: "var(--ink)",
              }}
            />
            <button
              type="button"
              disabled={!presetDraft.trim()}
              onClick={() => {
                const clean = presetDraft.trim();
                if (!clean) return;
                const cur = settings.quick_reply_presets ?? [];
                if (!cur.includes(clean) && cur.length < 6) {
                  void updateSetting({
                    quick_reply_presets: [...cur, clean],
                  });
                }
                setPresetDraft("");
              }}
              className="hud-btn text-hud-xs h-7.5 shrink-0 cursor-pointer rounded px-2.5 disabled:opacity-45"
              style={{
                background: "var(--accent-soft)",
                border: "1px solid var(--accent-border)",
                color: "var(--accent)",
              }}
            >
              添加
            </button>
          </div>
        )}
      </div>
    </section>
  );
}
