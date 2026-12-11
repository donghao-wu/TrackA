import {
  FONT_PRESETS,
  THEME_PRESETS,
  UI_SCALE_PRESETS,
  sanitizeFontPreset,
  sanitizeTheme,
  sanitizeUiScale,
} from "../../theme";
import type { AppSettings, UiScaleId } from "../../types";
import { HudTooltip } from "../HudTooltip";
import { SlidingSegmented } from "../SlidingTabs";
import type { UpdateSettingFn } from "./SettingsPrimitives";

export function AppearanceSettingsSection({
  settings,
  mac,
  updateSetting,
}: {
  settings: AppSettings;
  mac: boolean;
  updateSetting: UpdateSettingFn;
}) {
  const activeTheme = sanitizeTheme(settings.theme);
  const activeFont = sanitizeFontPreset(settings.font_preset);
  const activeUiScale: UiScaleId = sanitizeUiScale(settings.ui_scale);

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
          外观、字号与字体
        </h2>
        <span
          className="font-mono-tabular text-hud-2xs"
          style={{ color: "var(--ink-3)" }}
        >
          {mac ? "⌘+=/−/0 缩放 · 双窗同步" : "Ctrl+=/−/0 缩放 · 双窗同步"}
        </span>
      </div>

      <div className="flex items-center justify-between gap-2">
        <span className="text-hud-sm shrink-0" style={{ color: "var(--ink-2)" }}>
          界面字号
        </span>
        <SlidingSegmented<UiScaleId>
          value={activeUiScale}
          onChange={(v) => void updateSetting({ ui_scale: v })}
          items={UI_SCALE_PRESETS.map((p) => ({ id: p.id, label: p.label }))}
        />
      </div>

      <div className="flex items-center justify-between gap-2">
        <span className="text-hud-sm shrink-0" style={{ color: "var(--ink-2)" }}>
          配色
        </span>
        <div className="flex flex-wrap justify-end gap-1.5">
          {THEME_PRESETS.map((t) => {
            const selected = activeTheme === t.id;
            return (
              <HudTooltip key={t.id} content={t.label} placement="top">
                <button
                  type="button"
                  onClick={() => void updateSetting({ theme: t.id })}
                  className="hud-chip text-hud-xs inline-flex h-7 cursor-pointer items-center gap-1.5 rounded px-2.5 hover:scale-[1.02]"
                  style={{
                    background: selected ? "var(--accent-soft)" : "var(--well)",
                    border: `1px solid ${selected ? "var(--accent-border)" : "var(--hairline)"}`,
                    color: selected ? "var(--ink)" : "var(--ink-2)",
                    boxShadow: selected
                      ? "0 0 0 1px var(--accent-border)"
                      : undefined,
                  }}
                >
                  <span
                    className="inline-block h-3 w-3 rounded-full"
                    style={{
                      background: `linear-gradient(135deg, ${t.swatchBg} 50%, ${t.swatchAccent} 50%)`,
                      border: "1px solid rgba(128,128,128,0.4)",
                    }}
                  />
                  <span>{t.label}</span>
                </button>
              </HudTooltip>
            );
          })}
        </div>
      </div>

      <div className="flex items-center justify-between gap-2">
        <span className="text-hud-sm shrink-0" style={{ color: "var(--ink-2)" }}>
          字体
        </span>
        <div className="flex flex-wrap justify-end gap-1.5">
          {FONT_PRESETS.map((f) => {
            const selected = activeFont === f.id;
            return (
              <HudTooltip key={f.id} content={f.hint} placement="top">
                <button
                  type="button"
                  onClick={() => void updateSetting({ font_preset: f.id })}
                  className="hud-chip text-hud-xs h-7 cursor-pointer rounded px-2.5"
                  style={{
                    background: selected ? "var(--accent-soft)" : "var(--well)",
                    border: `1px solid ${selected ? "var(--accent-border)" : "var(--hairline)"}`,
                    color: selected ? "var(--ink)" : "var(--ink-2)",
                    fontWeight: selected ? 600 : 400,
                  }}
                >
                  {f.label}
                </button>
              </HudTooltip>
            );
          })}
        </div>
      </div>
    </section>
  );
}
