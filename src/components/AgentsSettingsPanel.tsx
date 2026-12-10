import {
  useEffect,
  useRef,
  useState,
  type ChangeEvent,
  type KeyboardEvent as ReactKeyboardEvent,
} from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import {
  FONT_PRESETS,
  THEME_PRESETS,
  sanitizeFontPreset,
  sanitizeMotionLevel,
  sanitizeTheme,
} from "../theme";
import {
  agentKey,
  formatAgentLabel,
  type AppSettings,
  type CommunityPresetStatus,
  type DetectReport,
  type HookBackupRecord,
  type IngestStatsSnapshot,
  type LlmKeyStatus,
  type LlmTestResult,
  type MacosPermissionStatus,
  type MotionLevelId,
  type NotificationStyleId,
  type PillAvatarId,
  type PillDensityId,
  type PillDockInfo,
  type PillStyleId,
} from "../types";
import { AgentLogo, RefreshIcon } from "./Icons";
import {
  avatarMoodColor,
  avatarMoodGlow,
  IslandAvatar,
  type AvatarMood,
} from "./IslandAvatars";
import { SlidingSegmented } from "./SlidingTabs";
import {
  formatHotkeyDisplay,
  modifierKeysHint,
  traySurfaceLabel,
  vaultBackendLabel,
} from "../utils/platform";
import { playTrackaSound } from "../utils/sound";

function envParam(env: DetectReport["environment"]): string | null {
  if (env.type === "wsl" && env.distro) {
    return `wsl:${env.distro}`;
  }
  return null;
}

function reportRowKey(rep: DetectReport): string {
  return `${agentKey(rep.agent)}@${envParam(rep.environment) ?? "native"}`;
}

const DEFAULT_HOTKEYS = {
  hotkey_toggle_drawer: "Alt+Shift+A",
  hotkey_instant_jump: "Alt+Shift+J",
  hotkey_toggle_pill: "Alt+Shift+P",
} as const;

function mapDomCodeToCanonicalKey(code: string, key: string): string | null {
  if (code.startsWith("Key") && code.length === 4) {
    return code.slice(3).toUpperCase();
  }
  if (code.startsWith("Digit") && code.length === 6) {
    return code.slice(5);
  }
  if (/^F([1-9]|1[0-2])$/.test(code)) {
    return code;
  }
  const directMap: Record<string, string> = {
    Space: "Space",
    Tab: "Tab",
    Enter: "Enter",
    Home: "Home",
    End: "End",
    PageUp: "PageUp",
    PageDown: "PageDown",
    Insert: "Insert",
    ArrowUp: "ArrowUp",
    ArrowDown: "ArrowDown",
    ArrowLeft: "ArrowLeft",
    ArrowRight: "ArrowRight",
    Backquote: "Backquote",
    Minus: "Minus",
    Equal: "Equal",
    BracketLeft: "BracketLeft",
    BracketRight: "BracketRight",
    Backslash: "Backslash",
    Semicolon: "Semicolon",
    Quote: "Quote",
    Comma: "Comma",
    Period: "Period",
    Slash: "Slash",
  };
  if (directMap[code]) {
    return directMap[code];
  }
  if (key.length === 1 && /[a-zA-Z0-9]/.test(key)) {
    return key.toUpperCase();
  }
  return null;
}

function HotkeyRecorder({
  value,
  onCommit,
  onInvalidHint,
  label,
}: {
  value: string;
  onCommit: (next: string) => void;
  onInvalidHint: (msg: string) => void;
  label: string;
}) {
  const [recording, setRecording] = useState(false);
  const sentRecordingRef = useRef(false);

  // Suspend global hotkeys in OS while recording so existing bindings (e.g. Alt+Shift+A/J/P)
  // are captured cleanly instead of hiding the drawer or jumping windows (AUD-07).
  useEffect(() => {
    if (recording && !sentRecordingRef.current) {
      sentRecordingRef.current = true;
      void invoke("cmd_set_hotkey_recording", { recording: true }).catch(
        () => {},
      );
    } else if (!recording && sentRecordingRef.current) {
      sentRecordingRef.current = false;
      void invoke("cmd_set_hotkey_recording", { recording: false }).catch(
        () => {},
      );
    }
  }, [recording]);

  useEffect(() => {
    return () => {
      if (sentRecordingRef.current) {
        sentRecordingRef.current = false;
        void invoke("cmd_set_hotkey_recording", { recording: false }).catch(
          () => {},
        );
      }
    };
  }, []);

  const handleKeyDown = (e: ReactKeyboardEvent<HTMLButtonElement>) => {
    if (!recording) return;
    e.preventDefault();
    e.stopPropagation();

    if (e.key === "Escape") {
      setRecording(false);
      return;
    }

    if (
      (e.key === "Backspace" || e.key === "Delete") &&
      !e.ctrlKey &&
      !e.altKey &&
      !e.shiftKey &&
      !e.metaKey
    ) {
      setRecording(false);
      onCommit("");
      return;
    }

    if (
      e.key === "Control" ||
      e.key === "Shift" ||
      e.key === "Alt" ||
      e.key === "Meta"
    ) {
      return;
    }

    if (!e.ctrlKey && !e.altKey && !e.shiftKey && !e.metaKey) {
      onInvalidHint(`全局快捷键需至少配合一个修饰键 (${modifierKeysHint()})`);
      return;
    }

    const mainKey = mapDomCodeToCanonicalKey(e.code, e.key);
    if (!mainKey) {
      onInvalidHint(`暂不支持该按键 (${e.code || e.key})，请换用字母、数字或功能键`);
      return;
    }

    const mods: string[] = [];
    if (e.ctrlKey) mods.push("Ctrl");
    if (e.altKey) mods.push("Alt");
    if (e.shiftKey) mods.push("Shift");
    if (e.metaKey) mods.push("Super");

    const combo = `${mods.join("+")}+${mainKey}`;
    setRecording(false);
    onCommit(combo);
  };

  return (
    <button
      type="button"
      data-hotkey-recorder={recording ? "true" : undefined}
      onClick={() => setRecording((r) => !r)}
      onBlur={() => setRecording(false)}
      onKeyDown={handleKeyDown}
      aria-label={`录制快捷键: ${label}`}
      title={
        recording
          ? "按下组合键完成设置；按 Backspace 停用；按 Esc 取消"
          : "点击录制自定义快捷键（录制时按 Backspace 可停用）"
      }
      className="font-mono-tabular h-6 min-w-[104px] cursor-pointer rounded px-2 text-[11px] transition-colors outline-none"
      style={
        recording
          ? {
              background: "var(--accent-soft)",
              border: "1px solid var(--accent)",
              color: "var(--accent)",
            }
          : {
              background: "var(--well)",
              border: "1px solid var(--hairline)",
              color: value ? "var(--ink)" : "var(--ink-3)",
            }
      }
    >
      {recording ? "按下组合键..." : value ? formatHotkeyDisplay(value) : "已停用"}
    </button>
  );
}

function ToggleSwitch({
  checked,
  onChange,
  label,
}: {
  checked: boolean;
  onChange: (next: boolean) => void;
  label: string;
}) {
  return (
    <button
      type="button"
      role="switch"
      aria-checked={checked}
      aria-label={label}
      onClick={() => onChange(!checked)}
      className="relative h-4.5 w-8 shrink-0 cursor-pointer rounded-full transition-colors"
      style={{
        background: checked ? "var(--st-running)" : "var(--hover)",
        border: `1px solid ${checked ? "var(--st-running-border)" : "var(--hairline)"}`,
      }}
    >
      <span
        className="block h-3 w-3 rounded-full transition-transform duration-150"
        style={{
          background: "#ffffff",
          transform: checked ? "translateX(15px)" : "translateX(2px)",
        }}
      />
    </button>
  );
}

export function AgentsSettingsPanel({
  stats,
  settings,
  onSettingsChange,
}: {
  stats: IngestStatsSnapshot | null;
  settings: AppSettings;
  onSettingsChange: (next: AppSettings) => void;
}) {
  const [agents, setAgents] = useState<DetectReport[]>([]);
  const [backups, setBackups] = useState<HookBackupRecord[]>([]);
  const [presets, setPresets] = useState<CommunityPresetStatus[]>([]);
  const [adaptersDir, setAdaptersDir] = useState<string>("");
  const [autostart, setAutostart] = useState<boolean>(false);
  const [busyRow, setBusyRow] = useState<string | null>(null);
  const [notice, setNotice] = useState<{ text: string; isError?: boolean } | null>(
    null,
  );
  const [llmKeyStatus, setLlmKeyStatus] = useState<LlmKeyStatus>({
    configured: false,
    masked_hint: null,
    backend: "",
  });
  const [apiKeyDraft, setApiKeyDraft] = useState("");
  const [baseUrlDraft, setBaseUrlDraft] = useState(settings.llm_base_url || "");
  const [modelDraft, setModelDraft] = useState(settings.llm_model || "");
  const [testingLlm, setTestingLlm] = useState(false);
  const [llmTestResult, setLlmTestResult] = useState<LlmTestResult | null>(null);
  const [macPermissions, setMacPermissions] =
    useState<MacosPermissionStatus | null>(null);
  const [customAvatarUrl, setCustomAvatarUrl] = useState<string | null>(null);
  const [uploadingAvatar, setUploadingAvatar] = useState(false);
  const [previewMood, setPreviewMood] = useState<AvatarMood>("running");
  const [notchInfo, setNotchInfo] = useState<{ w: number; h: number }>({ w: 0, h: 0 });
  const avatarInputRef = useRef<HTMLInputElement | null>(null);
  const settingReqSeqRef = useRef(0);

  useEffect(() => {
    void invoke<PillDockInfo>("cmd_get_pill_dock_info")
      .then((info) => {
        if (info) {
          setNotchInfo({ w: info.notch_width ?? 0, h: info.notch_height ?? 0 });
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

  useEffect(() => {
    setBaseUrlDraft(settings.llm_base_url || "");
    setModelDraft(settings.llm_model || "");
  }, [settings.llm_base_url, settings.llm_model]);

  useEffect(() => {
    void invoke<LlmKeyStatus>("cmd_get_llm_key_status")
      .then((st) => {
        if (st) setLlmKeyStatus(st);
      })
      .catch(() => {});
  }, []);

  const handleSaveApiKey = async () => {
    const trimmed = apiKeyDraft.trim();
    if (!trimmed) return;
    try {
      const st = await invoke<LlmKeyStatus>("cmd_set_llm_api_key", {
        apiKey: trimmed,
      });
      setLlmKeyStatus(st);
      setApiKeyDraft("");
      setNotice({
        text: `API Key 已加密写入${vaultBackendLabel(st.backend)}（零明文落盘）`,
      });
    } catch (err) {
      setNotice({ text: `写入凭据库失败: ${String(err)}`, isError: true });
    }
  };

  const handleClearApiKey = async () => {
    try {
      const st = await invoke<LlmKeyStatus>("cmd_clear_llm_api_key");
      setLlmKeyStatus(st);
      setNotice({
        text: `已从${vaultBackendLabel(st.backend)}彻底抹除 API Key`,
      });
    } catch (err) {
      setNotice({ text: `清除失败: ${String(err)}`, isError: true });
    }
  };

  const handleTestLlm = async () => {
    if (testingLlm) return;
    setTestingLlm(true);
    setLlmTestResult(null);
    try {
      // Persist any pending URL/model text drafts first
      if (
        baseUrlDraft.trim() !== (settings.llm_base_url || "") ||
        modelDraft.trim() !== (settings.llm_model || "")
      ) {
        await updateSetting({
          llm_base_url: baseUrlDraft.trim(),
          llm_model: modelDraft.trim(),
        });
      }
      const res = await invoke<LlmTestResult>("cmd_test_llm_connection");
      setLlmTestResult(res);
    } catch (err) {
      setLlmTestResult({
        ok: false,
        latency_ms: 0,
        message: String(err),
        model: null,
      });
    } finally {
      setTestingLlm(false);
    }
  };

  const activeTheme = sanitizeTheme(settings.theme);
  const activeFont = sanitizeFontPreset(settings.font_preset);
  const activeMotion = sanitizeMotionLevel(settings.motion_level);
  const activePillStyle: PillStyleId = settings.pill_style || "capsule";
  const activeAvatar: PillAvatarId = settings.pill_avatar || "radar";
  const activeDensity: PillDensityId = settings.pill_density || "standard";
  const activeNotifStyle: NotificationStyleId =
    settings.notification_style || "island";

  const refresh = async () => {
    try {
      const [detected, bks, prs, dirPath, autoOn] = await Promise.all([
        invoke<DetectReport[]>("cmd_detect_agents"),
        invoke<HookBackupRecord[]>("cmd_list_hook_backups"),
        invoke<CommunityPresetStatus[]>("cmd_list_community_presets"),
        invoke<string>("cmd_get_custom_adapters_dir"),
        invoke<boolean>("cmd_get_autostart").catch(() => false),
      ]);
      setAgents(detected);
      setBackups(bks);
      setPresets(prs);
      setAdaptersDir(dirPath);
      setAutostart(Boolean(autoOn));
    } catch (err) {
      setNotice({ text: `扫描失败: ${String(err)}`, isError: true });
    }
  };

  useEffect(() => {
    void refresh();
  }, []);

  const handleToggleAgent = async (rep: DetectReport) => {
    const key = agentKey(rep.agent);
    const env = envParam(rep.environment);
    const rowId = reportRowKey(rep);
    setBusyRow(rowId);
    setNotice(null);
    try {
      if (rep.hooks_configured) {
        await invoke<DetectReport>("cmd_uninstall_agent_hooks", {
          agent: key,
          env,
        });
        setNotice({ text: `已卸载 ${formatAgentLabel(rep.agent)}` });
      } else {
        await invoke<DetectReport>("cmd_install_agent_hooks", {
          agent: key,
          env,
        });
        setNotice({ text: `已接入 ${formatAgentLabel(rep.agent)}` });
      }
      await refresh();
    } catch (err) {
      setNotice({ text: `操作失败: ${String(err)}`, isError: true });
    } finally {
      setBusyRow(null);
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

  const handleToggleAutostart = async (next: boolean) => {
    setAutostart(next);
    try {
      const saved = await invoke<boolean>("cmd_set_autostart", {
        enabled: next,
      });
      setAutostart(saved);
    } catch (err) {
      setAutostart(!next);
      setNotice({ text: `开机自启设置失败: ${String(err)}`, isError: true });
    }
  };

  const handleToggleCommunityPreset = async (preset: CommunityPresetStatus) => {
    const rowId = `preset:${preset.id}`;
    setBusyRow(rowId);
    setNotice(null);
    try {
      if (preset.enabled) {
        await invoke("cmd_remove_custom_adapter", { adapterId: preset.id });
        setNotice({ text: `已停用 ${preset.display_name}` });
      } else {
        await invoke<DetectReport>("cmd_enable_community_preset", {
          presetId: preset.id,
        });
        setNotice({ text: `已启用 ${preset.display_name}` });
      }
      await refresh();
    } catch (err) {
      setNotice({ text: `扩展操作失败: ${String(err)}`, isError: true });
    } finally {
      setBusyRow(null);
    }
  };

  const handleReloadCustomAdapters = async () => {
    setBusyRow("reload_custom");
    try {
      const count = await invoke<number>("cmd_reload_custom_adapters");
      await refresh();
      setNotice({ text: `已重载 ${count} 个 JSON 扩展` });
    } catch (err) {
      setNotice({ text: `重载失败: ${String(err)}`, isError: true });
    } finally {
      setBusyRow(null);
    }
  };

  const nativeAgents = agents.filter((a) => a.environment.type !== "wsl");
  const wslAgents = agents.filter((a) => a.environment.type === "wsl");

  const renderAgentRow = (rep: DetectReport) => {
    const rowId = reportRowKey(rep);
    const busy = busyRow === rowId;
    return (
      <div
        key={rowId}
        className="flex items-center justify-between gap-2 py-2"
        style={{ borderBottom: "1px solid var(--hairline)" }}
      >
        <div className="flex min-w-0 items-center gap-2">
          <AgentLogo agent={rep.agent} size={15} />
          <span
            className="shrink-0 text-[12px] font-medium"
            style={{ color: "var(--ink)" }}
          >
            {formatAgentLabel(rep.agent)}
          </span>
          <span
            className={`led-dot ${
              rep.hooks_configured
                ? "led-running"
                : rep.installed
                  ? "led-done"
                  : "led-idle"
            }`}
            title={
              rep.hooks_configured
                ? "已接入"
                : rep.installed
                  ? "已检测到"
                  : "未检测到目录"
            }
          />
          {rep.config_path && (
            <span
              className="font-mono-tabular min-w-0 truncate text-[10.5px]"
              style={{ color: "var(--ink-3)" }}
              title={rep.config_path}
            >
              {rep.config_path}
            </span>
          )}
        </div>

        <button
          type="button"
          disabled={busy}
          onClick={() => void handleToggleAgent(rep)}
          className="h-6 shrink-0 cursor-pointer rounded px-2.5 text-[11px] transition-colors disabled:opacity-50"
          style={
            rep.hooks_configured
              ? {
                  background: "var(--well)",
                  border: "1px solid var(--hairline)",
                  color: "var(--ink-2)",
                }
              : {
                  background: "var(--accent-soft)",
                  border: "1px solid var(--accent-border)",
                  color: "var(--accent)",
                }
          }
        >
          {busy ? "..." : rep.hooks_configured ? "卸载" : "接入"}
        </button>
      </div>
    );
  };

  return (
    <div className="text-[12px]">
      {notice && (
        <div
          className="px-3.5 py-1.5 text-[11px]"
          style={{
            background: notice.isError ? "var(--st-error-soft)" : "var(--well)",
            borderBottom: "1px solid var(--hairline)",
            color: notice.isError ? "var(--st-error)" : "var(--st-done)",
          }}
        >
          {notice.text}
        </div>
      )}

      {/* macOS Permissions Card (Shown strictly on macOS) */}
      {macPermissions?.is_macos && (
        <section
          className="space-y-2 px-3.5 py-2.5"
          style={{ borderBottom: "1px solid var(--hairline)" }}
        >
          <div className="flex items-center justify-between">
            <h2
              className="text-[11px] font-medium tracking-wide"
              style={{ color: "var(--ink-3)" }}
            >
              macOS 权限状态
            </h2>
            <span
              className="font-mono-tabular text-[10px]"
              style={{
                color: macPermissions.accessibility_trusted
                  ? "var(--st-done)"
                  : "var(--st-wait)",
              }}
            >
              {macPermissions.accessibility_trusted ? "辅助功能已授权" : "建议开启辅助功能"}
            </span>
          </div>
          <div className="flex items-center justify-between gap-2">
            <div className="flex min-w-0 items-center gap-2">
              <span
                className={`led-dot ${
                  macPermissions.accessibility_trusted ? "led-done" : "led-wait"
                }`}
              />
              <span className="text-[11px] leading-snug" style={{ color: "var(--ink-2)" }}>
                {macPermissions.accessibility_trusted
                  ? "可精准识别前台窗口并一键跳回对应 IDE / 终端窗口"
                  : "用于精准识别前台窗口标题、3 秒聚焦自动已读与秒跳指定窗口"}
              </span>
            </div>
            {!macPermissions.accessibility_trusted && (
              <div className="flex shrink-0 items-center gap-1">
                <button
                  type="button"
                  onClick={() => void handleRequestMacAccessibility()}
                  className="h-6 cursor-pointer rounded px-2 text-[10.5px] font-medium transition-opacity hover:opacity-90"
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
                  className="h-6 cursor-pointer rounded px-2 text-[10.5px] transition-colors hover:bg-[var(--hover)]"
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

      {/* Dynamic Island & Capsule Persona Studio (v0.3) */}
      <section
        className="space-y-3 px-3.5 py-3"
        style={{ borderBottom: "1px solid var(--hairline)" }}
      >
        <div className="flex items-center justify-between">
          <h2
            className="text-[11px] font-medium tracking-wide"
            style={{ color: "var(--ink-3)" }}
          >
            灵动岛与胶囊形态
          </h2>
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
            className="hud-btn h-5.5 cursor-pointer rounded px-2 text-[10.5px] font-medium"
            style={{
              background: "var(--accent-soft)",
              border: "1px solid var(--accent-border)",
              color: "var(--accent)",
            }}
            title="在桌面真实悬浮胶囊上立即演示灵动岛变形提醒"
          >
            试看灵动岛提醒
          </button>
        </div>

        {/* Interactive Live Preview Stage */}
        <div
          className="relative flex h-[78px] flex-col items-center justify-center overflow-hidden rounded-lg px-3"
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
                  className="hud-chip h-4.5 cursor-pointer rounded px-1.5 text-[9.5px]"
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
            className="font-mono-tabular absolute right-2 top-1.5 text-[9.5px]"
            style={{ color: "var(--ink-3)" }}
          >
            实时预览
          </span>

          {/* Live miniature of chosen pill style + avatar + glow + opacity */}
          <div className="mt-3 flex items-center justify-center">
            {activePillStyle === "edge_dock" ? (
              <div className="flex items-center gap-2">
                <span
                  className="text-[10px]"
                  style={{ color: "var(--ink-3)" }}
                >
                  贴边隐身条（悬停滑出）
                </span>
                <div
                  className="h-10 w-1.5 rounded-l-full"
                  style={{
                    background: avatarMoodColor(previewMood),
                    boxShadow: `0 0 12px ${avatarMoodGlow(previewMood)}`,
                  }}
                />
              </div>
            ) : activePillStyle === "orb" ? (
              <div
                className={`pill-shell relative flex h-9 w-9 items-center justify-center rounded-full ${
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
                    ? `0 0 14px ${avatarMoodGlow(previewMood)}`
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
                  size={20}
                  customAvatarUrl={customAvatarUrl}
                />
                <span
                  className="font-mono-tabular absolute -bottom-0.5 -right-0.5 flex h-3.5 min-w-[14px] items-center justify-center rounded-full px-0.5 text-[9px] font-bold"
                  style={{
                    background: avatarMoodColor(previewMood),
                    color:
                      previewMood === "idle"
                        ? "#ffffff"
                        : "#090a0d",
                  }}
                >
                  2
                </span>
              </div>
            ) : (
              <div
                className={`pill-shell flex items-center justify-between gap-2 px-2.5 ${
                  activePillStyle === "notch_island"
                    ? "h-7 rounded-b-2xl rounded-t-none border-t-0"
                    : "h-7.5 rounded-full"
                } ${settings.pill_border_glow ? "island-border-shimmer" : ""}`}
                style={{
                  background: "var(--shell-pill)",
                  minWidth: activeDensity === "compact" ? 68 : 138,
                  border: `1px solid ${
                    previewMood === "error"
                      ? "var(--st-error-border)"
                      : previewMood === "waiting"
                        ? "var(--st-wait-border)"
                        : "var(--rim)"
                  }`,
                  boxShadow: settings.pill_border_glow
                    ? `0 0 14px ${avatarMoodGlow(previewMood)}`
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
                      className="font-mono-tabular text-[11.5px] font-semibold"
                      style={{ color: "var(--ink)" }}
                    >
                      2
                    </span>
                  ) : (
                    <div className="flex items-center gap-1.5">
                      <span className="inline-flex items-center gap-0.5">
                        <AgentLogo agent="claude_code" size={12} />
                        <span
                          className="font-mono-tabular text-[11px] font-semibold"
                          style={{ color: "var(--ink)" }}
                        >
                          1
                        </span>
                      </span>
                      <span className="inline-flex items-center gap-0.5">
                        <AgentLogo agent="cursor" size={12} />
                        <span
                          className="font-mono-tabular text-[11px] font-semibold"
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
                    className="text-[10px] font-medium"
                    style={{ color: avatarMoodColor(previewMood) }}
                  >
                    {previewMood === "waiting"
                      ? "待审批"
                      : previewMood === "error"
                        ? "异常"
                        : previewMood === "completed"
                          ? "完成"
                          : "运行"}
                  </span>
                )}
              </div>
            )}
          </div>
        </div>

        {/* 4 Form Factors */}
        <div className="space-y-1.5">
          <span className="text-[11px]" style={{ color: "var(--ink-2)" }}>
            胶囊形态
          </span>
          <div className="grid grid-cols-4 gap-1">
            {(
              [
                ["capsule", "经典胶囊", "自由悬浮全功能胶囊"],
                ["orb", "迷你雷达球", "极简圆球 + 角标"],
                ["edge_dock", "侧边磁吸", "贴紧屏幕侧边发光条"],
                ["notch_island", "顶部灵动岛", "贴齐顶部居中对称绽放"],
              ] as [PillStyleId, string, string][]
            ).map(([styleId, label, hint]) => {
              const selected = activePillStyle === styleId;
              return (
                <button
                  key={styleId}
                  type="button"
                  onClick={() => void updateSetting({ pill_style: styleId })}
                  className="hud-chip h-6.5 cursor-pointer rounded px-1.5 text-[10.5px]"
                  style={{
                    background: selected ? "var(--accent-soft)" : "var(--well)",
                    border: `1px solid ${selected ? "var(--accent-border)" : "var(--hairline)"}`,
                    color: selected ? "var(--ink)" : "var(--ink-2)",
                    fontWeight: selected ? 600 : 400,
                  }}
                  title={hint}
                >
                  {label}
                </button>
              );
            })}
          </div>
          {activePillStyle === "notch_island" && (
            <p className="text-[10.5px]" style={{ color: "var(--ink-3)" }}>
              {notchInfo.w > 0 && notchInfo.h > 0
                ? `已识别本机刘海屏（${notchInfo.w}×${notchInfo.h}pt），左右翼将自动无缝包裹物理刘海，展开时自动避让摄像头区域。`
                : "当前主屏无物理刘海，灵动岛将居中贴齐顶部菜单栏下沿对称展开。"}
            </p>
          )}
        </div>

        {/* 4 Avatar Personas + Custom Upload */}
        <div className="space-y-1.5">
          <div className="flex items-center justify-between">
            <span className="text-[11px]" style={{ color: "var(--ink-2)" }}>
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
                className="hud-btn h-5.5 cursor-pointer rounded px-2 text-[10.5px] disabled:opacity-45"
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
                  className="cursor-pointer text-[10.5px] transition-opacity hover:opacity-80"
                  style={{ color: "var(--st-error)" }}
                >
                  清除
                </button>
              )}
            </div>
          </div>

          <div className="grid grid-cols-4 gap-1">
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
                  className="hud-chip flex h-8 cursor-pointer items-center justify-center gap-1.5 rounded px-1.5 text-[10.5px]"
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
                    size={15}
                    customAvatarUrl={customAvatarUrl}
                  />
                  <span className="truncate">{label}</span>
                </button>
              );
            })}
          </div>
        </div>

        {/* Density, Idle Opacity & Border Glow */}
        <div className="grid grid-cols-2 gap-2 pt-0.5">
          <div className="flex items-center justify-between gap-2">
            <span className="text-[11px]" style={{ color: "var(--ink-2)" }}>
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
            <span className="text-[11px]" style={{ color: "var(--ink-2)" }}>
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
          <span className="shrink-0 text-[11px]" style={{ color: "var(--ink-2)" }}>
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
            className="font-mono-tabular w-9 text-right text-[10.5px]"
            style={{ color: "var(--ink-2)" }}
          >
            {settings.pill_idle_opacity ?? 55}%
          </span>
        </div>
      </section>

      {/* Alerts, Hover Peek, Motion & Sound Cues (v0.3) */}
      <section
        className="space-y-2.5 px-3.5 py-3"
        style={{ borderBottom: "1px solid var(--hairline)" }}
      >
        <div className="flex items-center justify-between">
          <h2
            className="text-[11px] font-medium tracking-wide"
            style={{ color: "var(--ink-3)" }}
          >
            提醒方式与动效
          </h2>
          <span
            className="font-mono-tabular text-[10px]"
            style={{ color: "var(--ink-3)" }}
          >
            零抢焦点
          </span>
        </div>

        <div className="flex items-center justify-between gap-2">
          <span className="shrink-0 text-[11.5px]" style={{ color: "var(--ink-2)" }}>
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
          <span className="shrink-0 text-[11.5px]" style={{ color: "var(--ink-2)" }}>
            自动收起
          </span>
          <div className="flex items-center gap-1">
            {[4, 6, 10, 15].map((secs) => {
              const selected = (settings.island_auto_dismiss_secs || 6) === secs;
              return (
                <button
                  key={secs}
                  type="button"
                  onClick={() =>
                    void updateSetting({ island_auto_dismiss_secs: secs })
                  }
                  className="hud-chip font-mono-tabular h-6 cursor-pointer rounded px-2 text-[10.5px]"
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
          <span className="shrink-0 text-[11.5px]" style={{ color: "var(--ink-2)" }}>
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
          <span className="text-[11.5px]" style={{ color: "var(--ink)" }}>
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
            <span className="text-[11.5px]" style={{ color: "var(--ink)" }}>
              轻盈提示音效
            </span>
            <button
              type="button"
              onClick={() => playTrackaSound("completed")}
              className="hud-btn h-5 cursor-pointer rounded px-1.5 text-[10px]"
              style={{
                background: "var(--well)",
                border: "1px solid var(--hairline)",
                color: "var(--ink-3)",
              }}
              title="试听本地 Web Audio 合成提示音"
            >
              试听
            </button>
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

      {/* Compact Appearance Picker (6 Themes x 6 Local CJK/Latin Fonts) */}
      <section
        className="space-y-2.5 px-3.5 py-3"
        style={{ borderBottom: "1px solid var(--hairline)" }}
      >
        <div className="flex items-center justify-between">
          <h2
            className="text-[11px] font-medium tracking-wide"
            style={{ color: "var(--ink-3)" }}
          >
            外观与字体
          </h2>
          <span
            className="font-mono-tabular text-[10px]"
            style={{ color: "var(--ink-3)" }}
          >
            双窗实时同步
          </span>
        </div>

        <div className="flex items-center justify-between gap-2">
          <span className="shrink-0 text-[11.5px]" style={{ color: "var(--ink-2)" }}>
            配色
          </span>
          <div className="flex flex-wrap justify-end gap-1.5">
            {THEME_PRESETS.map((t) => {
              const selected = activeTheme === t.id;
              return (
                <button
                  key={t.id}
                  type="button"
                  onClick={() => void updateSetting({ theme: t.id })}
                  className="hud-chip inline-flex h-6 cursor-pointer items-center gap-1.5 rounded px-2 text-[11px]"
                  style={{
                    background: selected ? "var(--accent-soft)" : "var(--well)",
                    border: `1px solid ${selected ? "var(--accent-border)" : "var(--hairline)"}`,
                    color: selected ? "var(--ink)" : "var(--ink-2)",
                  }}
                  title={t.label}
                >
                  <span
                    className="inline-block h-2.5 w-2.5 rounded-full"
                    style={{
                      background: `linear-gradient(135deg, ${t.swatchBg} 50%, ${t.swatchAccent} 50%)`,
                      border: "1px solid rgba(128,128,128,0.4)",
                    }}
                  />
                  <span>{t.label}</span>
                </button>
              );
            })}
          </div>
        </div>

        <div className="flex items-center justify-between gap-2">
          <span className="shrink-0 text-[11.5px]" style={{ color: "var(--ink-2)" }}>
            字体
          </span>
          <div className="flex flex-wrap justify-end gap-1">
            {FONT_PRESETS.map((f) => {
              const selected = activeFont === f.id;
              return (
                <button
                  key={f.id}
                  type="button"
                  onClick={() => void updateSetting({ font_preset: f.id })}
                  className="hud-chip h-6 cursor-pointer rounded px-2 text-[11px]"
                  style={{
                    background: selected ? "var(--accent-soft)" : "var(--well)",
                    border: `1px solid ${selected ? "var(--accent-border)" : "var(--hairline)"}`,
                    color: selected ? "var(--ink)" : "var(--ink-2)",
                    fontWeight: selected ? 600 : 400,
                  }}
                  title={f.hint}
                >
                  {f.label}
                </button>
              );
            })}
          </div>
        </div>
      </section>

      {/* Global Keyboard Shortcuts (Instant Live Rebind) */}
      <section
        className="space-y-1.5 px-3.5 py-2.5"
        style={{ borderBottom: "1px solid var(--hairline)" }}
      >
        <div className="flex items-center justify-between">
          <h2
            className="text-[11px] font-medium tracking-wide"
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
              className="cursor-pointer text-[10.5px] transition-opacity hover:opacity-80"
              style={{ color: "var(--accent)" }}
            >
              恢复默认
            </button>
          )}
        </div>

        <div
          className="flex items-center justify-between gap-2 py-1"
          title="在任意桌面位置快速唤出或收起 TrackA 会话主抽屉"
        >
          <span className="text-[11.5px]" style={{ color: "var(--ink)" }}>
            呼出 / 收起主抽屉
          </span>
          <HotkeyRecorder
            value={settings.hotkey_toggle_drawer}
            label="呼出或收起主抽屉"
            onCommit={(next) =>
              void updateSetting({ hotkey_toggle_drawer: next })
            }
            onInvalidHint={(msg) => setNotice({ text: msg, isError: true })}
          />
        </div>

        <div
          className="flex items-center justify-between gap-2 py-1"
          title="零鼠标一键跳往最紧急待处理窗口；全部处理完毕再按一次自动弹回原工作窗"
        >
          <span className="text-[11.5px]" style={{ color: "var(--ink)" }}>
            秒跳紧急窗口 (往返)
          </span>
          <HotkeyRecorder
            value={settings.hotkey_instant_jump}
            label="秒跳紧急窗口"
            onCommit={(next) =>
              void updateSetting({ hotkey_instant_jump: next })
            }
            onInvalidHint={(msg) => setNotice({ text: msg, isError: true })}
          />
        </div>

        <div
          className="flex items-center justify-between gap-2 py-1"
          title={`胶囊被手动关闭后，免翻找${traySurfaceLabel()}直接一键召回桌面`}
        >
          <span className="text-[11.5px]" style={{ color: "var(--ink)" }}>
            显示 / 隐藏悬浮胶囊
          </span>
          <HotkeyRecorder
            value={settings.hotkey_toggle_pill}
            label="显示或隐藏悬浮胶囊"
            onCommit={(next) =>
              void updateSetting({ hotkey_toggle_pill: next })
            }
            onInvalidHint={(msg) => setNotice({ text: msg, isError: true })}
          />
        </div>
      </section>

      {/* Optional 3-Source LLM Summary Engine (Zero outbound by default; OS Credential Vault) */}
      <section
        className="space-y-2 px-3.5 py-2.5"
        style={{ borderBottom: "1px solid var(--hairline)" }}
      >
        <div className="flex items-center justify-between">
          <h2
            className="text-[11px] font-medium tracking-wide"
            style={{ color: "var(--ink-3)" }}
          >
            智能摘要引擎
          </h2>
          <span
            className="font-mono-tabular text-[10px]"
            style={{
              color:
                settings.llm_mode && settings.llm_mode !== "off"
                  ? "var(--st-done)"
                  : "var(--ink-3)",
            }}
          >
            {settings.llm_mode === "cloud_api"
              ? "BYOK HTTPS"
              : settings.llm_mode === "local_ollama"
                ? "127.0.0.1"
                : settings.llm_mode === "local_cli"
                  ? "CLI 复用"
                  : "零外网关闭"}
          </span>
        </div>

        {/* 4-Way Mode Selector */}
        <div
          className="grid grid-cols-4 gap-0.5 rounded-md p-0.5 text-[10.5px]"
          style={{
            background: "var(--well)",
            border: "1px solid var(--hairline)",
          }}
        >
          {(
            [
              ["off", "关闭"],
              ["cloud_api", "云端 API"],
              ["local_ollama", "Ollama"],
              ["local_cli", "本机 CLI"],
            ] as [string, string][]
          ).map(([modeKey, label]) => {
            const active = (settings.llm_mode || "off") === modeKey;
            return (
              <button
                key={modeKey}
                type="button"
                onClick={() => {
                  setLlmTestResult(null);
                  void updateSetting({ llm_mode: modeKey });
                }}
                className="h-6 cursor-pointer rounded px-1 transition-colors"
                style={{
                  background: active ? "var(--hover)" : "transparent",
                  color: active ? "var(--ink)" : "var(--ink-2)",
                  fontWeight: active ? 600 : 400,
                }}
              >
                {label}
              </button>
            );
          })}
        </div>

        {(settings.llm_mode || "off") === "off" && (
          <p className="text-[10.5px] leading-snug" style={{ color: "var(--ink-3)" }}>
            默认关闭（零外网请求）。开启后将在状态切换时自动脱敏提炼三行记忆锚点，并支持上下文接力压缩。
          </p>
        )}

        {settings.llm_mode === "cloud_api" && (
          <div className="space-y-2">
            <div className="flex items-center justify-between gap-2">
              <span className="shrink-0 text-[11px]" style={{ color: "var(--ink-2)" }}>
                协议格式
              </span>
              <div className="flex gap-1">
                {(
                  [
                    ["openai", "OpenAI 兼容"],
                    ["anthropic", "Anthropic"],
                    ["gemini", "Gemini"],
                  ] as [string, string][]
                ).map(([fmt, label]) => {
                  const active = (settings.llm_provider_format || "openai") === fmt;
                  return (
                    <button
                      key={fmt}
                      type="button"
                      onClick={() => void updateSetting({ llm_provider_format: fmt })}
                      className="h-5.5 cursor-pointer rounded px-2 text-[10.5px] transition-colors"
                      style={{
                        background: active ? "var(--accent-soft)" : "var(--well)",
                        border: `1px solid ${active ? "var(--accent-border)" : "var(--hairline)"}`,
                        color: active ? "var(--ink)" : "var(--ink-2)",
                      }}
                    >
                      {label}
                    </button>
                  );
                })}
              </div>
            </div>

            <div className="grid grid-cols-2 gap-1.5">
              <input
                type="text"
                value={baseUrlDraft}
                onChange={(e) => setBaseUrlDraft(e.target.value)}
                onBlur={() => {
                  if (baseUrlDraft.trim() !== (settings.llm_base_url || "")) {
                    void updateSetting({ llm_base_url: baseUrlDraft.trim() });
                  }
                }}
                placeholder="HTTPS Base URL（留空默认）"
                aria-label="模型 HTTPS Base URL"
                className="font-mono-tabular h-6.5 rounded px-2 text-[10.5px] outline-none"
                style={{
                  background: "var(--well)",
                  border: "1px solid var(--hairline)",
                  color: "var(--ink)",
                }}
              />
              <input
                type="text"
                value={modelDraft}
                onChange={(e) => setModelDraft(e.target.value)}
                onBlur={() => {
                  if (modelDraft.trim() !== (settings.llm_model || "")) {
                    void updateSetting({ llm_model: modelDraft.trim() });
                  }
                }}
                placeholder="模型名（如 gpt-4.1-mini）"
                aria-label="模型名称"
                className="font-mono-tabular h-6.5 rounded px-2 text-[10.5px] outline-none"
                style={{
                  background: "var(--well)",
                  border: "1px solid var(--hairline)",
                  color: "var(--ink)",
                }}
              />
            </div>

            {/* Write-only OS Credential Vault Key Row */}
            <div className="space-y-1">
              {llmKeyStatus.configured ? (
                <div
                  className="flex items-center justify-between gap-2 rounded px-2 py-1 text-[10.5px]"
                  style={{
                    background: "var(--well)",
                    border: "1px solid var(--hairline)",
                  }}
                >
                  <span className="font-mono-tabular truncate" style={{ color: "var(--st-done)" }}>
                    {vaultBackendLabel(llmKeyStatus.backend)}已存: {llmKeyStatus.masked_hint ?? "••••"}
                  </span>
                  <button
                    type="button"
                    onClick={() => void handleClearApiKey()}
                    className="shrink-0 cursor-pointer text-[10.5px] transition-opacity hover:opacity-80"
                    style={{ color: "var(--st-error)" }}
                  >
                    抹除 Key
                  </button>
                </div>
              ) : (
                <div className="flex items-center gap-1.5">
                  <input
                    type="password"
                    value={apiKeyDraft}
                    onChange={(e) => setApiKeyDraft(e.target.value)}
                    onKeyDown={(e) => {
                      if (e.key === "Enter") {
                        e.preventDefault();
                        void handleSaveApiKey();
                      }
                    }}
                    placeholder={`输入 API Key（直存${vaultBackendLabel(llmKeyStatus.backend)}）`}
                    aria-label="API Key"
                    className="font-mono-tabular h-6.5 min-w-0 flex-1 rounded px-2 text-[10.5px] outline-none"
                    style={{
                      background: "var(--well)",
                      border: "1px solid var(--hairline)",
                      color: "var(--ink)",
                    }}
                  />
                  <button
                    type="button"
                    disabled={!apiKeyDraft.trim()}
                    onClick={() => void handleSaveApiKey()}
                    className="h-6.5 shrink-0 cursor-pointer rounded px-2 text-[10.5px] font-medium transition-opacity hover:opacity-90 disabled:opacity-40"
                    style={{
                      background: "var(--accent-soft)",
                      border: "1px solid var(--accent-border)",
                      color: "var(--accent)",
                    }}
                  >
                    存入凭据库
                  </button>
                </div>
              )}
            </div>
          </div>
        )}

        {settings.llm_mode === "local_ollama" && (
          <div className="space-y-1.5">
            <div className="grid grid-cols-2 gap-1.5">
              <input
                type="text"
                value={baseUrlDraft}
                onChange={(e) => setBaseUrlDraft(e.target.value)}
                onBlur={() => {
                  if (baseUrlDraft.trim() !== (settings.llm_base_url || "")) {
                    void updateSetting({ llm_base_url: baseUrlDraft.trim() });
                  }
                }}
                placeholder="http://127.0.0.1:11434/v1"
                aria-label="本地 Ollama 地址"
                className="font-mono-tabular h-6.5 rounded px-2 text-[10.5px] outline-none"
                style={{
                  background: "var(--well)",
                  border: "1px solid var(--hairline)",
                  color: "var(--ink)",
                }}
              />
              <input
                type="text"
                value={modelDraft}
                onChange={(e) => setModelDraft(e.target.value)}
                onBlur={() => {
                  if (modelDraft.trim() !== (settings.llm_model || "")) {
                    void updateSetting({ llm_model: modelDraft.trim() });
                  }
                }}
                placeholder="qwen2.5:7b"
                aria-label="本地模型名"
                className="font-mono-tabular h-6.5 rounded px-2 text-[10.5px] outline-none"
                style={{
                  background: "var(--well)",
                  border: "1px solid var(--hairline)",
                  color: "var(--ink)",
                }}
              />
            </div>
            <p className="text-[10px]" style={{ color: "var(--ink-3)" }}>
              仅允许 127.0.0.1 / [::1] 回环 Socket，兼容 Ollama 与 LM Studio，数据绝不出机。
            </p>
          </div>
        )}

        {settings.llm_mode === "local_cli" && (
          <div className="space-y-1.5">
            <div className="flex items-center justify-between gap-2">
              <span className="text-[11px]" style={{ color: "var(--ink-2)" }}>
                复用本机 CLI
              </span>
              <div className="flex gap-1">
                {(
                  [
                    ["claude", "Claude Code"],
                    ["gemini", "Gemini CLI"],
                  ] as [string, string][]
                ).map(([toolKey, label]) => {
                  const active = (settings.llm_cli_tool || "claude") === toolKey;
                  return (
                    <button
                      key={toolKey}
                      type="button"
                      onClick={() => void updateSetting({ llm_cli_tool: toolKey })}
                      className="h-5.5 cursor-pointer rounded px-2 text-[10.5px] transition-colors"
                      style={{
                        background: active ? "var(--accent-soft)" : "var(--well)",
                        border: `1px solid ${active ? "var(--accent-border)" : "var(--hairline)"}`,
                        color: active ? "var(--ink)" : "var(--ink-2)",
                      }}
                    >
                      {label}
                    </button>
                  );
                })}
              </div>
            </div>
            <p className="text-[10px]" style={{ color: "var(--ink-3)" }}>
              零额外 API 费；子进程强制注入 TRACKA_INTERNAL=1 彻底隔绝 Hook 递归。
            </p>
          </div>
        )}

        {(settings.llm_mode || "off") !== "off" && (
          <div className="space-y-1.5 pt-0.5">
            <div className="flex items-center justify-between gap-2">
              <div className="flex items-center gap-2">
                <ToggleSwitch
                  checked={settings.llm_auto_summarize !== false}
                  onChange={(v) => void updateSetting({ llm_auto_summarize: v })}
                  label="状态切换自动提炼记忆锚点"
                />
                <span className="text-[11px]" style={{ color: "var(--ink-2)" }}>
                  状态切换自动提炼
                </span>
              </div>
              <button
                type="button"
                disabled={testingLlm}
                onClick={() => void handleTestLlm()}
                className="h-6 cursor-pointer rounded px-2 text-[10.5px] transition-colors hover:bg-[var(--hover)] disabled:opacity-45"
                style={{
                  background: "var(--well)",
                  border: "1px solid var(--hairline)",
                  color: "var(--ink)",
                }}
              >
                {testingLlm ? "探测中..." : "测试连接"}
              </button>
            </div>
            {llmTestResult && (
              <p
                className="font-mono-tabular text-[10.5px]"
                style={{
                  color: llmTestResult.ok ? "var(--st-done)" : "var(--st-error)",
                }}
              >
                {llmTestResult.ok
                  ? `${llmTestResult.message} · ${llmTestResult.latency_ms}ms`
                  : llmTestResult.message}
              </p>
            )}
          </div>
        )}
      </section>

      {/* Native Agents */}
      <section
        className="px-3.5 py-2.5"
        style={{ borderBottom: "1px solid var(--hairline)" }}
      >
        <div className="mb-1 flex items-center justify-between">
          <h2
            className="text-[11px] font-medium tracking-wide"
            style={{ color: "var(--ink-3)" }}
          >
            本机 Agent
          </h2>
          <button
            type="button"
            onClick={() => void refresh()}
            className="flex h-5.5 w-5.5 cursor-pointer items-center justify-center rounded transition-colors hover:bg-[var(--hover)]"
            style={{ color: "var(--ink-3)" }}
            title="重新扫描"
            aria-label="重新扫描本机 Agent"
          >
            <RefreshIcon size={12} />
          </button>
        </div>

        <div className="[&>div:last-child]:border-b-0">
          {nativeAgents.map(renderAgentRow)}
        </div>
      </section>

      {/* WSL2 Agents (Shown when detected) */}
      {wslAgents.length > 0 && (
        <section
          className="px-3.5 py-2.5"
          style={{ borderBottom: "1px solid var(--hairline)" }}
        >
          <div className="mb-1 flex items-center justify-between">
            <h2
              className="text-[11px] font-medium tracking-wide"
              style={{ color: "var(--ink-3)" }}
            >
              WSL2 · {wslAgents[0].environment.distro || "Linux"}
            </h2>
            <span
              className="font-mono-tabular text-[10px]"
              style={{ color: "var(--ink-3)" }}
            >
              Interop
            </span>
          </div>
          <div className="[&>div:last-child]:border-b-0">
            {wslAgents.map(renderAgentRow)}
          </div>
        </section>
      )}

      {/* Community JSON Extensions (Compact 2x2 Grid) */}
      <section
        className="space-y-2 px-3.5 py-2.5"
        style={{ borderBottom: "1px solid var(--hairline)" }}
      >
        <div className="flex items-center justify-between">
          <h2
            className="text-[11px] font-medium tracking-wide"
            style={{ color: "var(--ink-3)" }}
          >
            社区扩展 JSON
          </h2>
          <button
            type="button"
            disabled={busyRow === "reload_custom"}
            onClick={() => void handleReloadCustomAdapters()}
            className="flex h-5.5 w-5.5 cursor-pointer items-center justify-center rounded transition-colors hover:bg-[var(--hover)] disabled:opacity-40"
            style={{ color: "var(--ink-3)" }}
            title={adaptersDir ? `热重载 ${adaptersDir}/*.json` : "热重载自定义扩展"}
            aria-label="热重载 JSON 扩展"
          >
            <RefreshIcon size={12} />
          </button>
        </div>

        <div className="grid grid-cols-2 gap-1.5">
          {presets.map((p) => {
            const busy = busyRow === `preset:${p.id}`;
            return (
              <div
                key={p.id}
                className="flex items-center justify-between gap-2 rounded-md px-2.5 py-1.5"
                style={{
                  background: "var(--well)",
                  border: "1px solid var(--hairline)",
                }}
              >
                <div className="flex min-w-0 items-center gap-1.5">
                  <AgentLogo agent={p.id} size={14} />
                  <span
                    className="truncate text-[11.5px]"
                    style={{ color: "var(--ink)" }}
                    title={`~/${p.config_path}`}
                  >
                    {p.display_name}
                  </span>
                </div>
                <ToggleSwitch
                  checked={p.enabled}
                  onChange={() => {
                    if (!busy) void handleToggleCommunityPreset(p);
                  }}
                  label={`切换 ${p.display_name}`}
                />
              </div>
            );
          })}
        </div>
      </section>

      {/* Minimalist Single-Line Preferences */}
      <section className="px-3.5 py-2.5">
        <h2
          className="mb-1 text-[11px] font-medium tracking-wide"
          style={{ color: "var(--ink-3)" }}
        >
          启动与偏好
        </h2>

        <div
          className="flex items-center justify-between py-2"
          style={{ borderBottom: "1px solid var(--hairline)" }}
          title={`随系统登录静默进${traySurfaceLabel()}，无活跃 AI 会话时不露胶囊`}
        >
          <span style={{ color: "var(--ink)" }}>开机静默自启</span>
          <ToggleSwitch
            checked={autostart}
            onChange={(v) => void handleToggleAutostart(v)}
            label="开机静默自启"
          />
        </div>

        <div
          className="flex items-center justify-between py-2"
          style={{ borderBottom: "1px solid var(--hairline)" }}
          title="未运行时由 Claude / Cursor / Antigravity 等自动拉起并补吃首条事件"
        >
          <span style={{ color: "var(--ink)" }}>Agent 唤醒自启</span>
          <ToggleSwitch
            checked={settings.auto_wake_on_hook}
            onChange={(v) => void updateSetting({ auto_wake_on_hook: v })}
            label="Agent 唤醒自启"
          />
        </div>

        <div
          className="flex items-center justify-between py-2"
          style={{ borderBottom: "1px solid var(--hairline)" }}
        >
          <span style={{ color: "var(--ink)" }}>全局勿扰</span>
          <ToggleSwitch
            checked={settings.dnd}
            onChange={(v) => void updateSetting({ dnd: v })}
            label="全局勿扰"
          />
        </div>

        <div
          className="flex items-center justify-between py-2"
          style={{ borderBottom: "1px solid var(--hairline)" }}
        >
          <span style={{ color: "var(--ink)" }}>完成提醒</span>
          <ToggleSwitch
            checked={settings.notify_on_completed}
            onChange={(v) => void updateSetting({ notify_on_completed: v })}
            label="完成提醒"
          />
        </div>

        <div className="flex items-center justify-between py-2">
          <span style={{ color: "var(--ink)" }}>全屏隐藏胶囊</span>
          <ToggleSwitch
            checked={settings.hide_pill_in_fullscreen}
            onChange={(v) => void updateSetting({ hide_pill_in_fullscreen: v })}
            label="全屏隐藏胶囊"
          />
        </div>

        <div
          className="font-mono-tabular mt-1 flex items-center justify-between pt-2 text-[10px]"
          style={{
            borderTop: "1px solid var(--hairline)",
            color: "var(--ink-3)",
          }}
        >
          <span>{stats ? `PID ${stats.daemon_pid}` : "引擎初始化中"}</span>
          <span>{backups.length} backups</span>
        </div>
      </section>
    </div>
  );
}
