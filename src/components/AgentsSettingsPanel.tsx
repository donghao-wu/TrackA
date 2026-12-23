import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import type {
  AppSettings,
  IngestStatsSnapshot,
  MacosPermissionStatus,
} from "../types";
import { isMacOS } from "../utils/platform";
import type { SettingsNotice } from "./settings/SettingsPrimitives";
import { AppearanceSettingsSection } from "./settings/AppearanceSettingsSection";
import { IslandStudioSection } from "./settings/IslandStudioSection";
import { AlertsAndLifecycleSection } from "./settings/AlertsAndLifecycleSection";
import { QuickReplyAndApprovalSection } from "./settings/QuickReplyAndApprovalSection";
import { MobileBridgeSettingsSection } from "./settings/MobileBridgeSettingsSection";
import { ShortcutsSection } from "./settings/ShortcutsSection";
import { LlmEngineSection } from "./settings/LlmEngineSection";
import { AgentIntegrationsSection } from "./settings/AgentIntegrationsSection";
import { VersionAndUpdateSection } from "./settings/VersionAndUpdateSection";

export function AgentsSettingsPanel({
  stats,
  settings,
  onSettingsChange,
}: {
  stats: IngestStatsSnapshot | null;
  settings: AppSettings;
  onSettingsChange: (next: AppSettings) => void;
}) {
  const [notice, setNotice] = useState<SettingsNotice | null>(null);
  const [macPermissions, setMacPermissions] =
    useState<MacosPermissionStatus | null>(null);
  const settingReqSeqRef = useRef(0);

  const mac = isMacOS();

  const refreshMacPermissions = async () => {
    try {
      const status = await invoke<MacosPermissionStatus>(
        "cmd_get_macos_permissions",
      );
      if (status) setMacPermissions(status);
    } catch {
      // Ignore on non-macOS or older backends
    }
  };

  useEffect(() => {
    void refreshMacPermissions();
    const onFocus = () => {
      void refreshMacPermissions();
    };
    window.addEventListener("focus", onFocus);
    return () => window.removeEventListener("focus", onFocus);
  }, []);

  const handleRequestMacAccessibility = async () => {
    try {
      const status = await invoke<MacosPermissionStatus>(
        "cmd_request_macos_accessibility",
      );
      setMacPermissions(status);
      if (status.accessibility_trusted) {
        setNotice({ text: "macOS 辅助功能权限已就绪" });
      } else {
        setNotice({
          text: "请在系统设置 → 隐私与安全性 → 辅助功能 中勾选 TrackA",
        });
      }
    } catch (err) {
      setNotice({ text: `触发权限申请失败: ${String(err)}`, isError: true });
    }
  };

  const handleOpenMacAccessibilitySettings = async () => {
    try {
      await invoke("cmd_open_macos_accessibility_settings");
    } catch (err) {
      setNotice({ text: `打开系统设置失败: ${String(err)}`, isError: true });
    }
  };

  const updateSetting = async (patch: Partial<AppSettings>) => {
    const seq = ++settingReqSeqRef.current;
    const prev = settings;
    const next: AppSettings = { ...settings, ...patch };
    onSettingsChange(next);
    setNotice(null);
    try {
      const saved = await invoke<AppSettings>("cmd_update_settings", {
        settings: next,
      });
      if (seq === settingReqSeqRef.current) {
        onSettingsChange(saved);
      }
    } catch (err) {
      if (seq === settingReqSeqRef.current) {
        onSettingsChange(prev);
        void invoke<AppSettings>("cmd_get_settings")
          .then((authoritative) => {
            if (authoritative && seq === settingReqSeqRef.current) {
              onSettingsChange(authoritative);
            }
          })
          .catch(() => {});
        setNotice({ text: String(err), isError: true });
      }
    }
  };

  return (
    <div className="text-hud-sm">
      {notice && (
        <div
          className="text-hud-xs px-4 py-2"
          style={{
            background: notice.isError ? "var(--st-error-soft)" : "var(--well)",
            borderBottom: "1px solid var(--hairline)",
            color: notice.isError ? "var(--st-error)" : "var(--st-done)",
          }}
        >
          {notice.text}
        </div>
      )}

      <div className="settings-masonry">
        {/* macOS Permissions Card (Shown strictly on macOS) */}
        {macPermissions?.is_macos && (
          <section
            className="space-y-2.5 px-4 py-3"
            style={{ borderBottom: "1px solid var(--hairline)" }}
          >
            <div className="flex items-center justify-between">
              <h2
                className="text-hud-xs font-medium tracking-wide"
                style={{ color: "var(--ink-3)" }}
              >
                macOS 权限状态
              </h2>
              <span
                className="font-mono-tabular text-hud-2xs"
                style={{
                  color: macPermissions.accessibility_trusted
                    ? "var(--st-done)"
                    : "var(--st-wait)",
                }}
              >
                {macPermissions.accessibility_trusted
                  ? "辅助功能已授权"
                  : "建议开启辅助功能"}
              </span>
            </div>
            <div className="flex items-center justify-between gap-2">
              <div className="flex min-w-0 items-center gap-2">
                <span
                  className={`led-dot ${
                    macPermissions.accessibility_trusted
                      ? "led-done"
                      : "led-wait"
                  }`}
                />
                <span
                  className="text-hud-xs leading-snug"
                  style={{ color: "var(--ink-2)" }}
                >
                  {macPermissions.accessibility_trusted
                    ? "可精准识别前台窗口并一键跳回对应 IDE / 终端窗口"
                    : "用于精准识别前台窗口标题、3 秒聚焦自动已读与秒跳指定窗口"}
                </span>
              </div>
              {!macPermissions.accessibility_trusted && (
                <div className="flex shrink-0 items-center gap-1.5">
                  <button
                    type="button"
                    onClick={() => void handleRequestMacAccessibility()}
                    className="text-hud-xs h-7 cursor-pointer rounded px-2.5 font-medium transition-opacity hover:opacity-90"
                    style={{
                      background: "var(--accent-soft)",
                      border: "1px solid var(--accent-border)",
                      color: "var(--accent)",
                    }}
                  >
                    申请授权
                  </button>
                  <button
                    type="button"
                    onClick={() => void handleOpenMacAccessibilitySettings()}
                    className="text-hud-xs h-7 cursor-pointer rounded px-2.5 transition-colors hover:bg-[var(--hover)]"
                    style={{
                      background: "var(--well)",
                      border: "1px solid var(--hairline)",
                      color: "var(--ink-2)",
                    }}
                  >
                    打开设置
                  </button>
                </div>
              )}
            </div>
          </section>
        )}

        <AppearanceSettingsSection
          settings={settings}
          mac={mac}
          updateSetting={updateSetting}
        />
        <IslandStudioSection
          settings={settings}
          mac={mac}
          updateSetting={updateSetting}
          onSettingsChange={onSettingsChange}
          setNotice={setNotice}
        />
        <AlertsAndLifecycleSection
          settings={settings}
          updateSetting={updateSetting}
        />
        <QuickReplyAndApprovalSection
          settings={settings}
          updateSetting={updateSetting}
        />
        <MobileBridgeSettingsSection
          settings={settings}
          updateSetting={updateSetting}
          onSettingsChange={onSettingsChange}
          setNotice={setNotice}
        />
        <ShortcutsSection
          settings={settings}
          updateSetting={updateSetting}
          setNotice={setNotice}
        />
        <LlmEngineSection
          settings={settings}
          updateSetting={updateSetting}
          setNotice={setNotice}
        />
        <AgentIntegrationsSection
          stats={stats}
          settings={settings}
          updateSetting={updateSetting}
          setNotice={setNotice}
        />
        <VersionAndUpdateSection mac={mac} setNotice={setNotice} />
      </div>
    </div>
  );
}
