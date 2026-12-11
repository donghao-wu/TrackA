import { sanitizeMotionLevel } from "../../theme";
import type {
  AppSettings,
  MotionLevelId,
  NotificationStyleId,
} from "../../types";
import { HudTooltip } from "../HudTooltip";
import { SlidingSegmented } from "../SlidingTabs";
import { playTrackaSound } from "../../utils/sound";
import { ToggleSwitch, type UpdateSettingFn } from "./SettingsPrimitives";

export function AlertsAndLifecycleSection({
  settings,
  updateSetting,
}: {
  settings: AppSettings;
  updateSetting: UpdateSettingFn;
}) {
  const activeMotion = sanitizeMotionLevel(settings.motion_level);
  const activeNotifStyle: NotificationStyleId =
    settings.notification_style || "island";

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
          提醒方式与动效
        </h2>
        <span
          className="font-mono-tabular text-hud-2xs"
          style={{ color: "var(--ink-3)" }}
        >
          零抢焦点 · 隐身时临时浮出
        </span>
      </div>

      <div className="flex items-center justify-between gap-2">
        <span className="text-hud-sm shrink-0" style={{ color: "var(--ink-2)" }}>
          提醒载体
        </span>
        <SlidingSegmented<NotificationStyleId>
          value={activeNotifStyle}
          onChange={(v) => void updateSetting({ notification_style: v })}
          items={[
            { id: "island", label: "灵动岛" },
            { id: "both", label: "岛 + 系统" },
            { id: "native", label: "仅系统" },
          ]}
        />
      </div>

      <div className="flex items-center justify-between gap-2">
        <span className="text-hud-sm shrink-0" style={{ color: "var(--ink-2)" }}>
          自动收起
        </span>
        <div className="flex items-center gap-1.5">
          {[4, 6, 10, 15].map((secs) => {
            const selected = (settings.island_auto_dismiss_secs || 6) === secs;
            return (
              <button
                key={secs}
                type="button"
                onClick={() =>
                  void updateSetting({ island_auto_dismiss_secs: secs })
                }
                className="hud-chip font-mono-tabular text-hud-xs h-7 cursor-pointer rounded px-2.5"
                style={{
                  background: selected ? "var(--accent-soft)" : "var(--well)",
                  border: `1px solid ${selected ? "var(--accent-border)" : "var(--hairline)"}`,
                  color: selected ? "var(--ink)" : "var(--ink-2)",
                }}
              >
                {secs}s
              </button>
            );
          })}
        </div>
      </div>

      <div className="flex items-center justify-between gap-2">
        <HudTooltip
          content="超时未活跃的已完成/静默会话自动移入历史（置顶或进行中不受影响；后续续聊会自动恢复）"
          placement="top"
        >
          <span
            className="text-hud-sm shrink-0"
            style={{ color: "var(--ink-2)" }}
          >
            活跃自动归档
          </span>
        </HudTooltip>
        <div className="flex items-center gap-1.5">
          {[
            { hrs: 2, label: "2h" },
            { hrs: 6, label: "6h" },
            { hrs: 12, label: "12h" },
            { hrs: 24, label: "24h" },
            { hrs: 0, label: "关闭" },
          ].map(({ hrs, label }) => {
            const curTtl =
              typeof settings.active_session_ttl_hours === "number"
                ? settings.active_session_ttl_hours
                : 12;
            const selected = curTtl === hrs;
            return (
              <button
                key={hrs}
                type="button"
                onClick={() =>
                  void updateSetting({ active_session_ttl_hours: hrs })
                }
                className="hud-chip font-mono-tabular text-hud-xs h-7 cursor-pointer rounded px-2.5"
                style={{
                  background: selected ? "var(--accent-soft)" : "var(--well)",
                  border: `1px solid ${selected ? "var(--accent-border)" : "var(--hairline)"}`,
                  color: selected ? "var(--ink)" : "var(--ink-2)",
                }}
              >
                {label}
              </button>
            );
          })}
        </div>
      </div>

      <div className="flex items-center justify-between gap-2">
        <span className="text-hud-sm shrink-0" style={{ color: "var(--ink-2)" }}>
          动效强度
        </span>
        <SlidingSegmented<MotionLevelId>
          value={activeMotion}
          onChange={(v) => void updateSetting({ motion_level: v })}
          items={[
            { id: "full", label: "灵动" },
            { id: "subtle", label: "精简" },
            { id: "off", label: "关闭" },
          ]}
        />
      </div>

      <div className="flex items-center justify-between gap-2 pt-0.5">
        <span className="text-hud-sm" style={{ color: "var(--ink)" }}>
          待审批保持展开直到处理
        </span>
        <ToggleSwitch
          checked={Boolean(settings.island_persist_approval)}
          onChange={(v) => void updateSetting({ island_persist_approval: v })}
          label="待审批保持展开直到处理"
        />
      </div>

      <div className="flex items-center justify-between gap-2">
        <span className="text-hud-sm" style={{ color: "var(--ink)" }}>
          悬停胶囊速览活跃会话
        </span>
        <ToggleSwitch
          checked={settings.island_hover_peek !== false}
          onChange={(v) => void updateSetting({ island_hover_peek: v })}
          label="悬停胶囊速览活跃会话"
        />
      </div>

      <div className="flex items-center justify-between gap-2">
        <div className="flex items-center gap-2">
          <span className="text-hud-sm" style={{ color: "var(--ink)" }}>
            轻盈提示音效
          </span>
          <HudTooltip content="试听本地 Web Audio 合成提示音" placement="top">
            <button
              type="button"
              onClick={() => playTrackaSound("completed")}
              className="hud-btn text-hud-2xs h-6 cursor-pointer rounded px-2"
              style={{
                background: "var(--well)",
                border: "1px solid var(--hairline)",
                color: "var(--ink-3)",
              }}
            >
              试听
            </button>
          </HudTooltip>
        </div>
        <ToggleSwitch
          checked={Boolean(settings.sound_cues)}
          onChange={(v) => {
            void updateSetting({ sound_cues: v });
            if (v) playTrackaSound("completed");
          }}
          label="轻盈提示音效"
        />
      </div>
    </section>
  );
}
