import { useEffect, useRef, useState, type ChangeEvent } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type {
  AppSettings,
  PillAvatarId,
  PillDensityId,
  PillDockInfo,
  PillStyleId,
} from "../../types";
import { AgentLogo } from "../Icons";
import { HudTooltip } from "../HudTooltip";
import {
  avatarMoodColor,
  avatarMoodGlow,
  IslandAvatar,
  type AvatarMood,
} from "../IslandAvatars";
import { SlidingSegmented } from "../SlidingTabs";
import {
  ToggleSwitch,
  type SettingsNotice,
  type UpdateSettingFn,
} from "./SettingsPrimitives";

export function IslandStudioSection({
  settings,
  mac,
  updateSetting,
  onSettingsChange,
  setNotice,
}: {
  settings: AppSettings;
  mac: boolean;
  updateSetting: UpdateSettingFn;
  onSettingsChange: (next: AppSettings) => void;
  setNotice: (notice: SettingsNotice | null) => void;
}) {
  const [customAvatarUrl, setCustomAvatarUrl] = useState<string | null>(null);
  const [uploadingAvatar, setUploadingAvatar] = useState(false);
  const [previewMood, setPreviewMood] = useState<AvatarMood>("running");
  const [notchInfo, setNotchInfo] = useState<{ w: number; h: number }>({
    w: 0,
    h: 0,
  });
  const avatarInputRef = useRef<HTMLInputElement | null>(null);

  useEffect(() => {
    void invoke<PillDockInfo>("cmd_get_pill_dock_info")
      .then((info) => {
        if (info) {
          setNotchInfo({
            w: info.notch_width ?? 0,
            h: info.notch_height ?? 0,
          });
        }
      })
      .catch(() => {});
    let unlisten: (() => void) | null = null;
    void listen<PillDockInfo>("pill:dock_changed", (ev) => {
      if (ev.payload) {
        setNotchInfo({
          w: ev.payload.notch_width ?? 0,
          h: ev.payload.notch_height ?? 0,
        });
      }
    }).then((fn) => {
      unlisten = fn;
    });
    return () => {
      if (unlisten) unlisten();
    };
  }, [settings.pill_style]);

  useEffect(() => {
    void invoke<string | null>("cmd_load_pill_avatar")
      .then((url) => setCustomAvatarUrl(url))
      .catch(() => {});
    let unlisten: (() => void) | null = null;
    void listen<string | null>("pill:avatar_updated", (ev) => {
      setCustomAvatarUrl(ev.payload);
    }).then((fn) => {
      unlisten = fn;
    });
    return () => {
      if (unlisten) unlisten();
    };
  }, []);

  const handleAvatarFileChange = async (e: ChangeEvent<HTMLInputElement>) => {
    const file = e.target.files?.[0];
    e.target.value = "";
    if (!file) return;
    if (file.size > 2 * 1024 * 1024) {
      setNotice({
        text: "自定义头像不能超过 2 MB，请选用更小的 PNG / JPG / WebP / GIF 图片",
        isError: true,
      });
      return;
    }
    setUploadingAvatar(true);
    setNotice(null);
    try {
      const dataUrl = await new Promise<string>((resolve, reject) => {
        const reader = new FileReader();
        reader.onload = () => resolve(String(reader.result ?? ""));
        reader.onerror = () => reject(new Error("读取本地图片失败"));
        reader.readAsDataURL(file);
      });
      const savedUrl = await invoke<string>("cmd_save_pill_avatar", {
        dataBase64: dataUrl,
      });
      setCustomAvatarUrl(savedUrl);
      const latest = await invoke<AppSettings>("cmd_get_settings");
      if (latest) onSettingsChange(latest);
      setNotice({ text: "自定义胶囊头像已生效（仅本机存储）" });
    } catch (err) {
      setNotice({ text: `上传头像失败: ${String(err)}`, isError: true });
    } finally {
      setUploadingAvatar(false);
    }
  };

  const handleClearCustomAvatar = async () => {
    try {
      const saved = await invoke<AppSettings>("cmd_clear_pill_avatar");
      setCustomAvatarUrl(null);
      if (saved) onSettingsChange(saved);
      setNotice({ text: "已清除自定义头像并恢复精工雷达" });
    } catch (err) {
      setNotice({ text: `清除头像失败: ${String(err)}`, isError: true });
    }
  };

  const handleSimulateIsland = async (kind: string) => {
    try {
      await invoke("cmd_simulate_island_alert", { kind });
      setNotice({ text: "已向桌面胶囊发送灵动岛演练提醒（悬停可暂停倒计时）" });
    } catch (err) {
      setNotice({ text: `演练触发失败: ${String(err)}`, isError: true });
    }
  };

  const activePillStyle: PillStyleId =
    !mac && settings.pill_style === "notch_island"
      ? "capsule"
      : settings.pill_style || "capsule";
  const activeAvatar: PillAvatarId = settings.pill_avatar || "radar";
  const activeDensity: PillDensityId = settings.pill_density || "standard";

  const pillStyleOptions: [PillStyleId, string, string][] = mac
    ? [
        ["capsule", "经典胶囊", "自由悬浮全功能胶囊"],
        ["orb", "迷你雷达球", "极简圆球 + 角标"],
        ["edge_dock", "侧边磁吸", "贴紧屏幕侧边发光条"],
        ["notch_island", "顶部灵动岛", "贴齐顶部居中对称绽放"],
      ]
    : [
        ["capsule", "经典胶囊", "自由悬浮全功能胶囊"],
        ["orb", "迷你雷达球", "极简圆球 + 角标"],
        ["edge_dock", "侧边磁吸", "贴紧屏幕侧边发光条"],
      ];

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
          灵动岛与胶囊形态
        </h2>
        <HudTooltip
          content="在桌面真实悬浮胶囊上立即演示灵动岛变形提醒"
          placement="top"
        >
          <button
            type="button"
            onClick={() => {
              const simKind =
                previewMood === "completed"
                  ? "completed"
                  : previewMood === "error"
                    ? "high_risk"
                    : "approval";
              void handleSimulateIsland(simKind);
            }}
            className="hud-btn text-hud-xs h-6.5 cursor-pointer rounded px-2.5 font-medium"
            style={{
              background: "var(--accent-soft)",
              border: "1px solid var(--accent-border)",
              color: "var(--accent)",
            }}
          >
            试看灵动岛提醒
          </button>
        </HudTooltip>
      </div>

      {/* Interactive Live Preview Stage */}
      <div
        className="relative flex h-[86px] flex-col items-center justify-center overflow-hidden rounded-lg px-3"
        style={{
          background: "var(--well)",
          border: "1px solid var(--hairline)",
        }}
      >
        {/* Preview mood switcher */}
        <div className="absolute left-2 top-1.5 flex items-center gap-1">
          {(
            [
              ["idle", "待命"],
              ["running", "运行"],
              ["waiting", "待审"],
              ["completed", "完成"],
              ["error", "异常"],
            ] as [AvatarMood, string][]
          ).map(([m, label]) => {
            const selected = previewMood === m;
            return (
              <button
                key={m}
                type="button"
                onClick={() => setPreviewMood(m)}
                className="hud-chip text-hud-2xs h-5.5 cursor-pointer rounded px-1.5"
                style={{
                  background: selected ? "var(--hover)" : "transparent",
                  color: selected ? avatarMoodColor(m) : "var(--ink-3)",
                  border: `1px solid ${selected ? "var(--rim)" : "transparent"}`,
                  fontWeight: selected ? 600 : 400,
                }}
              >
                {label}
              </button>
            );
          })}
        </div>

        <span
          className="font-mono-tabular text-hud-2xs absolute right-2.5 top-2"
          style={{ color: "var(--ink-3)" }}
        >
          实时预览
        </span>

        {/* Live miniature of chosen pill style + avatar + glow + opacity */}
        <div className="mt-4 flex items-center justify-center">
          {activePillStyle === "edge_dock" ? (
            <div className="flex items-center gap-2">
              <span className="text-hud-xs" style={{ color: "var(--ink-3)" }}>
                贴边隐身条（悬停滑出）
              </span>
              <div
                className="h-10 w-1.5 rounded-l-full"
                style={{
                  background: avatarMoodColor(previewMood),
                  boxShadow: `0 0 8px ${avatarMoodGlow(previewMood)}`,
                }}
              />
            </div>
          ) : activePillStyle === "orb" ? (
            <div className="relative inline-flex">
              <div
                className={`pill-shell relative flex h-10 w-10 items-center justify-center overflow-hidden rounded-full ${
                  settings.pill_border_glow ? "island-border-shimmer" : ""
                }`}
                style={{
                  background: "var(--shell-pill)",
                  border: `1px solid ${
                    previewMood === "error"
                      ? "var(--st-error-border)"
                      : previewMood === "waiting"
                        ? "var(--st-wait-border)"
                        : "var(--rim)"
                  }`,
                  boxShadow: settings.pill_border_glow
                    ? `0 0 12px ${avatarMoodGlow(previewMood)}`
                    : "var(--pill-shadow)",
                  opacity:
                    previewMood === "idle"
                      ? settings.pill_idle_opacity / 100
                      : 1,
                }}
              >
                <IslandAvatar
                  avatar={activeAvatar}
                  mood={previewMood}
                  size={22}
                  customAvatarUrl={customAvatarUrl}
                />
              </div>
              <span
                className="font-mono-tabular absolute -bottom-0.5 -right-0.5 flex h-4 min-w-[16px] items-center justify-center rounded-full px-1 text-[10px] font-bold"
                style={{
                  background: avatarMoodColor(previewMood),
                  color: previewMood === "idle" ? "#ffffff" : "#090a0d",
                  boxShadow: "0 0 0 1.5px var(--shell-solid)",
                }}
              >
                2
              </span>
            </div>
          ) : (
            <div
              className={`pill-shell relative flex items-center justify-between gap-2 overflow-hidden px-3 ${
                activePillStyle === "notch_island"
                  ? "h-7.5 rounded-b-2xl rounded-t-none border-t-0"
                  : "h-8 rounded-full"
              } ${settings.pill_border_glow ? "island-border-shimmer" : ""}`}
              style={{
                background: "var(--shell-pill)",
                minWidth: activeDensity === "compact" ? 72 : 148,
                border: `1px solid ${
                  previewMood === "error"
                    ? "var(--st-error-border)"
                    : previewMood === "waiting"
                      ? "var(--st-wait-border)"
                      : "var(--rim)"
                }`,
                boxShadow: settings.pill_border_glow
                  ? `0 0 12px ${avatarMoodGlow(previewMood)}`
                  : "var(--pill-shadow)",
                opacity:
                  previewMood === "idle"
                    ? settings.pill_idle_opacity / 100
                    : 1,
              }}
            >
              <div className="flex items-center gap-1.5">
                <IslandAvatar
                  avatar={activeAvatar}
                  mood={previewMood}
                  size={16}
                  customAvatarUrl={customAvatarUrl}
                />
                {activeDensity === "compact" ? (
                  <span
                    className="font-mono-tabular text-hud-xs font-semibold"
                    style={{ color: "var(--ink)" }}
                  >
                    2
                  </span>
                ) : (
                  <div className="flex items-center gap-1.5">
                    <span className="inline-flex items-center gap-0.5">
                      <AgentLogo agent="claude_code" size={13} />
                      <span
                        className="font-mono-tabular text-hud-xs font-semibold"
                        style={{ color: "var(--ink)" }}
                      >
                        1
                      </span>
                    </span>
                    <span className="inline-flex items-center gap-0.5">
                      <AgentLogo agent="cursor" size={13} />
                      <span
                        className="font-mono-tabular text-hud-xs font-semibold"
                        style={{ color: "var(--ink)" }}
                      >
                        1
                      </span>
                    </span>
                  </div>
                )}
              </div>
              {activeDensity !== "compact" && (
                <span
                  className="text-hud-2xs font-medium"
                  style={{ color: avatarMoodColor(previewMood) }}
                >
                  {previewMood === "waiting"
                    ? "待审批"
                    : previewMood === "error"
                      ? "异常"
                      : previewMood === "completed"
                        ? "完成"
                        : previewMood === "idle"
                          ? "待命"
                          : "运行"}
                </span>
              )}
            </div>
          )}
        </div>
      </div>

      {/* Form Factors (Windows: 3 options without notch_island; macOS: 4 options) */}
      <div className="space-y-1.5">
        <span className="text-hud-xs" style={{ color: "var(--ink-2)" }}>
          胶囊形态
        </span>
        <div className={`grid gap-1.5 ${mac ? "grid-cols-4" : "grid-cols-3"}`}>
          {pillStyleOptions.map(([styleId, label, hint]) => {
            const selected = activePillStyle === styleId;
            return (
              <HudTooltip
                key={styleId}
                content={hint}
                placement="top"
                className="w-full"
              >
                <button
                  type="button"
                  onClick={() => void updateSetting({ pill_style: styleId })}
                  className="hud-chip text-hud-xs h-7.5 w-full cursor-pointer rounded px-2"
                  style={{
                    background: selected ? "var(--accent-soft)" : "var(--well)",
                    border: `1px solid ${selected ? "var(--accent-border)" : "var(--hairline)"}`,
                    color: selected ? "var(--ink)" : "var(--ink-2)",
                    fontWeight: selected ? 600 : 400,
                  }}
                >
                  {label}
                </button>
              </HudTooltip>
            );
          })}
        </div>
        {mac && activePillStyle === "notch_island" && (
          <p className="text-hud-xs" style={{ color: "var(--ink-3)" }}>
            {notchInfo.w > 0 && notchInfo.h > 0
              ? `已识别本机刘海屏（${notchInfo.w}×${notchInfo.h}pt），左右翼将自动无缝包裹物理刘海，展开时自动避让摄像头区域。`
              : "当前主屏无物理刘海，灵动岛将居中贴齐顶部菜单栏下沿对称展开。"}
          </p>
        )}
      </div>

      {/* 4 Avatar Personas + Custom Upload */}
      <div className="space-y-1.5">
        <div className="flex items-center justify-between">
          <span className="text-hud-xs" style={{ color: "var(--ink-2)" }}>
            胶囊形象
          </span>
          <div className="flex items-center gap-1.5">
            <input
              ref={avatarInputRef}
              type="file"
              accept="image/png,image/jpeg,image/webp,image/gif"
              onChange={(e) => void handleAvatarFileChange(e)}
              className="hidden"
            />
            <button
              type="button"
              disabled={uploadingAvatar}
              onClick={() => avatarInputRef.current?.click()}
              className="hud-btn text-hud-xs h-6.5 cursor-pointer rounded px-2.5 disabled:opacity-45"
              style={{
                background: "var(--well)",
                border: "1px solid var(--hairline)",
                color: "var(--ink-2)",
              }}
            >
              {uploadingAvatar
                ? "处理中..."
                : customAvatarUrl
                  ? "更换图片"
                  : "上传图片"}
            </button>
            {customAvatarUrl && (
              <button
                type="button"
                onClick={() => void handleClearCustomAvatar()}
                className="text-hud-xs cursor-pointer transition-opacity hover:opacity-80"
                style={{ color: "var(--st-error)" }}
              >
                清除
              </button>
            )}
          </div>
        </div>

        <div className="grid grid-cols-4 gap-1.5">
          {(
            [
              ["radar", "精工雷达"],
              ["companion_eye", "机甲微眼"],
              ["companion_cat", "像素猫"],
              ["custom_image", "自定义图"],
            ] as [PillAvatarId, string][]
          ).map(([avId, label]) => {
            const selected = activeAvatar === avId;
            return (
              <button
                key={avId}
                type="button"
                onClick={() => {
                  if (avId === "custom_image" && !customAvatarUrl) {
                    avatarInputRef.current?.click();
                    return;
                  }
                  void updateSetting({ pill_avatar: avId });
                }}
                className="hud-chip text-hud-xs flex h-8.5 cursor-pointer items-center justify-center gap-1.5 rounded px-1.5"
                style={{
                  background: selected ? "var(--accent-soft)" : "var(--well)",
                  border: `1px solid ${selected ? "var(--accent-border)" : "var(--hairline)"}`,
                  color: selected ? "var(--ink)" : "var(--ink-2)",
                  fontWeight: selected ? 600 : 400,
                }}
              >
                <IslandAvatar
                  avatar={avId}
                  mood={previewMood}
                  size={16}
                  customAvatarUrl={customAvatarUrl}
                />
                <span className="truncate">{label}</span>
              </button>
            );
          })}
        </div>
      </div>

      {/* Density, Idle Opacity & Border Glow */}
      <div className="grid grid-cols-2 gap-2.5 pt-0.5">
        <div className="flex items-center justify-between gap-2">
          <span className="text-hud-xs" style={{ color: "var(--ink-2)" }}>
            信息密度
          </span>
          <SlidingSegmented<PillDensityId>
            value={activeDensity}
            onChange={(v) => void updateSetting({ pill_density: v })}
            items={[
              { id: "standard", label: "标准" },
              { id: "compact", label: "极简" },
            ]}
          />
        </div>

        <div className="flex items-center justify-between gap-2">
          <span className="text-hud-xs" style={{ color: "var(--ink-2)" }}>
            流光光环
          </span>
          <ToggleSwitch
            checked={settings.pill_border_glow !== false}
            onChange={(v) => void updateSetting({ pill_border_glow: v })}
            label="胶囊状态流光光环"
          />
        </div>
      </div>

      <div className="flex items-center justify-between gap-3">
        <span className="text-hud-xs shrink-0" style={{ color: "var(--ink-2)" }}>
          闲置透明度
        </span>
        <input
          type="range"
          min={35}
          max={100}
          step={5}
          value={settings.pill_idle_opacity ?? 55}
          onChange={(e) =>
            void updateSetting({ pill_idle_opacity: Number(e.target.value) })
          }
          aria-label="闲置透明度"
          className="h-1.5 flex-1 cursor-pointer accent-[var(--accent)]"
        />
        <span
          className="font-mono-tabular text-hud-xs w-10 text-right"
          style={{ color: "var(--ink-2)" }}
        >
          {settings.pill_idle_opacity ?? 55}%
        </span>
      </div>
    </section>
  );
}
