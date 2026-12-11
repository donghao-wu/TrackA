import type { AppSettings } from "../../types";
import { HudTooltip } from "../HudTooltip";
import { traySurfaceLabel } from "../../utils/platform";
import {
  DEFAULT_HOTKEYS,
  HotkeyRecorder,
  type SettingsNotice,
  type UpdateSettingFn,
} from "./SettingsPrimitives";

export function ShortcutsSection({
  settings,
  updateSetting,
  setNotice,
}: {
  settings: AppSettings;
  updateSetting: UpdateSettingFn;
  setNotice: (notice: SettingsNotice | null) => void;
}) {
  return (
    <section
      className="space-y-2 px-4 py-3.5"
      style={{ borderBottom: "1px solid var(--hairline)" }}
    >
      <div className="flex items-center justify-between">
        <h2
          className="text-hud-xs font-medium tracking-wide"
          style={{ color: "var(--ink-3)" }}
        >
          全局快捷键
        </h2>
        {(settings.hotkey_toggle_drawer !==
          DEFAULT_HOTKEYS.hotkey_toggle_drawer ||
          settings.hotkey_instant_jump !==
            DEFAULT_HOTKEYS.hotkey_instant_jump ||
          settings.hotkey_toggle_pill !==
            DEFAULT_HOTKEYS.hotkey_toggle_pill) && (
          <button
            type="button"
            onClick={() => void updateSetting({ ...DEFAULT_HOTKEYS })}
            className="text-hud-xs cursor-pointer transition-opacity hover:opacity-80"
            style={{ color: "var(--accent)" }}
          >
            恢复默认
          </button>
        )}
      </div>

      <div className="flex items-center justify-between gap-2 py-1">
        <HudTooltip
          content="在任意桌面位置快速唤出或收起 TrackA 会话主抽屉"
          placement="top"
        >
          <span className="text-hud-sm" style={{ color: "var(--ink)" }}>
            呼出 / 收起主抽屉
          </span>
        </HudTooltip>
        <HotkeyRecorder
          value={settings.hotkey_toggle_drawer}
          label="呼出或收起主抽屉"
          onCommit={(next) =>
            void updateSetting({ hotkey_toggle_drawer: next })
          }
          onInvalidHint={(msg) => setNotice({ text: msg, isError: true })}
        />
      </div>

      <div className="flex items-center justify-between gap-2 py-1">
        <HudTooltip
          content="零鼠标一键跳往最紧急待处理窗口；全部处理完毕再按一次自动弹回原工作窗"
          placement="top"
        >
          <span className="text-hud-sm" style={{ color: "var(--ink)" }}>
            秒跳紧急窗口 (往返)
          </span>
        </HudTooltip>
        <HotkeyRecorder
          value={settings.hotkey_instant_jump}
          label="秒跳紧急窗口"
          onCommit={(next) =>
            void updateSetting({ hotkey_instant_jump: next })
          }
          onInvalidHint={(msg) => setNotice({ text: msg, isError: true })}
        />
      </div>

      <div className="flex items-center justify-between gap-2 py-1">
        <HudTooltip
          content={`胶囊被手动关闭后，免翻找${traySurfaceLabel()}直接一键召回桌面`}
          placement="top"
        >
          <span className="text-hud-sm" style={{ color: "var(--ink)" }}>
            显示 / 隐藏悬浮胶囊
          </span>
        </HudTooltip>
        <HotkeyRecorder
          value={settings.hotkey_toggle_pill}
          label="显示或隐藏悬浮胶囊"
          onCommit={(next) => void updateSetting({ hotkey_toggle_pill: next })}
          onInvalidHint={(msg) => setNotice({ text: msg, isError: true })}
        />
      </div>
    </section>
  );
}
