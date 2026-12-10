import { isMacOS } from "./utils/platform";

export type ThemeId =
  | "mono"
  | "obsidian"
  | "graphite"
  | "titanium"
  | "nord"
  | "light";

export type FontPresetId =
  | "editorial"
  | "modern"
  | "industrial"
  | "terminal"
  | "cyber"
  | "native";

export interface ThemePreset {
  id: ThemeId;
  label: string;
  isLight: boolean;
  swatchBg: string;
  swatchAccent: string;
}

export interface FontPreset {
  id: FontPresetId;
  label: string;
  hint: string;
}

export type MotionLevelId = "full" | "subtle" | "off";
export type UiScaleId = "compact" | "comfortable" | "large";

export const DEFAULT_THEME: ThemeId = "mono";
export const DEFAULT_FONT_PRESET: FontPresetId = "editorial";
export const DEFAULT_MOTION_LEVEL: MotionLevelId = "full";
export const DEFAULT_UI_SCALE: UiScaleId = "comfortable";

export const UI_SCALE_PRESETS: readonly { id: UiScaleId; label: string; hint: string }[] = [
  { id: "compact", label: "紧凑", hint: "偏密高信息量" },
  { id: "comfortable", label: "舒适", hint: "推荐桌面阅读" },
  { id: "large", label: "大字", hint: "高分屏护眼放大" },
] as const;

export const THEME_PRESETS: readonly ThemePreset[] = [
  {
    id: "mono",
    label: "极简灰阶",
    isLight: false,
    swatchBg: "#111113",
    swatchAccent: "#E4E4E7",
  },
  {
    id: "obsidian",
    label: "黑曜蓝青",
    isLight: false,
    swatchBg: "#0D0F12",
    swatchAccent: "#38BDF8",
  },
  {
    id: "graphite",
    label: "工业碳黑",
    isLight: false,
    swatchBg: "#0A0C0F",
    swatchAccent: "#3B82F6",
  },
  {
    id: "titanium",
    label: "暖钛石墨",
    isLight: false,
    swatchBg: "#141312",
    swatchAccent: "#D9B99B",
  },
  {
    id: "nord",
    label: "午夜深海",
    isLight: false,
    swatchBg: "#0B121F",
    swatchAccent: "#22D3EE",
  },
  {
    id: "light",
    label: "晨光实验",
    isLight: true,
    swatchBg: "#FFFFFF",
    swatchAccent: "#2563EB",
  },
] as const;

const MAC = isMacOS();

export const FONT_PRESETS: readonly FontPreset[] = [
  {
    id: "editorial",
    label: "人文宋体",
    hint: MAC ? "Georgia + 宋体-简 + SF Mono" : "Georgia + 思源宋体 + Consolas",
  },
  {
    id: "modern",
    label: "思源黑体",
    hint: MAC ? "Inter + 苹方 + SF Mono" : "Inter + Noto Sans SC + Cascadia",
  },
  {
    id: "industrial",
    label: "工业等线",
    hint: MAC ? "DIN Alternate + 冬青黑体" : "Bahnschrift DIN + 等线",
  },
  {
    id: "terminal",
    label: "全等宽",
    hint: MAC ? "SF Mono / Menlo + 华文细黑" : "Cascadia Code + 华文细黑",
  },
  {
    id: "cyber",
    label: "圆等宽",
    hint: MAC ? "SF Mono + 苹方繁/简" : "Ubuntu Mono + 微软正黑",
  },
  {
    id: "native",
    label: MAC ? "原生系统" : "原生雅黑",
    hint: MAC ? "SF Pro + 苹方 + SF Mono" : "Segoe UI / SF Pro + 雅黑",
  },
] as const;

const THEME_IDS = new Set<string>(THEME_PRESETS.map((t) => t.id));
const FONT_IDS = new Set<string>(FONT_PRESETS.map((f) => f.id));
const MOTION_IDS = new Set<string>(["full", "subtle", "off"]);
const UI_SCALE_IDS = new Set<string>(["compact", "comfortable", "large"]);

const STORAGE_THEME_KEY = "tracka.appearance.theme";
const STORAGE_FONT_KEY = "tracka.appearance.font";
const STORAGE_MOTION_KEY = "tracka.appearance.motion";
const STORAGE_UI_SCALE_KEY = "tracka.appearance.ui_scale";

export function sanitizeTheme(raw?: string | null): ThemeId {
  if (raw && THEME_IDS.has(raw)) return raw as ThemeId;
  return DEFAULT_THEME;
}

export function sanitizeFontPreset(raw?: string | null): FontPresetId {
  if (raw && FONT_IDS.has(raw)) return raw as FontPresetId;
  return DEFAULT_FONT_PRESET;
}

export function sanitizeMotionLevel(raw?: string | null): MotionLevelId {
  if (raw && MOTION_IDS.has(raw)) return raw as MotionLevelId;
  return DEFAULT_MOTION_LEVEL;
}

export function sanitizeUiScale(raw?: string | null): UiScaleId {
  if (raw && UI_SCALE_IDS.has(raw)) return raw as UiScaleId;
  return DEFAULT_UI_SCALE;
}

export function applyAppearance(
  themeRaw?: string | null,
  fontRaw?: string | null,
  motionRaw?: string | null,
  uiScaleRaw?: string | null,
): void {
  const theme = sanitizeTheme(themeRaw);
  const font = sanitizeFontPreset(fontRaw);
  const motion = sanitizeMotionLevel(motionRaw);
  const uiScale = sanitizeUiScale(uiScaleRaw);
  const preset = THEME_PRESETS.find((t) => t.id === theme) ?? THEME_PRESETS[0];

  const root = document.documentElement;
  root.dataset.theme = theme;
  root.dataset.font = font;
  root.dataset.motion = motion;
  root.dataset.uiScale = uiScale;
  // IMPORTANT: Never set `color-scheme: dark` on `:root` (`<html>`) in WebView2/Chromium!
  // Blink paints an opaque `#121212` rectangular root canvas when `:root` has `color-scheme: dark`,
  // breaking window transparency behind the rounded capsule. Keep `:root` `normal` and scope
  // `color-scheme` strictly inside `.hud-shell` via `--hud-color-scheme` (`styles.css`).
  root.style.removeProperty("color-scheme");
  root.dataset.scheme = preset.isLight ? "light" : "dark";

  try {
    localStorage.setItem(STORAGE_THEME_KEY, theme);
    localStorage.setItem(STORAGE_FONT_KEY, font);
    localStorage.setItem(STORAGE_MOTION_KEY, motion);
    localStorage.setItem(STORAGE_UI_SCALE_KEY, uiScale);
  } catch {
    // Ignore storage quota/privacy errors
  }
}

export function getCachedAppearance(): {
  theme: ThemeId;
  font_preset: FontPresetId;
  motion_level: MotionLevelId;
  ui_scale: UiScaleId;
} {
  try {
    return {
      theme: sanitizeTheme(localStorage.getItem(STORAGE_THEME_KEY)),
      font_preset: sanitizeFontPreset(localStorage.getItem(STORAGE_FONT_KEY)),
      motion_level: sanitizeMotionLevel(localStorage.getItem(STORAGE_MOTION_KEY)),
      ui_scale: sanitizeUiScale(localStorage.getItem(STORAGE_UI_SCALE_KEY)),
    };
  } catch {
    return {
      theme: DEFAULT_THEME,
      font_preset: DEFAULT_FONT_PRESET,
      motion_level: DEFAULT_MOTION_LEVEL,
      ui_scale: DEFAULT_UI_SCALE,
    };
  }
}

export function initAppearanceFromCache(): void {
  const cached = getCachedAppearance();
  applyAppearance(cached.theme, cached.font_preset, cached.motion_level, cached.ui_scale);
}
