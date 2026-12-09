import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import {
  FONT_PRESETS,
  THEME_PRESETS,
  sanitizeFontPreset,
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
} from "../types";
import { AgentLogo, RefreshIcon } from "./Icons";

function envParam(env: DetectReport["environment"]): string | null {
  if (env.type === "wsl" && env.distro) {
    return `wsl:${env.distro}`;
  }
  return null;
}

function reportRowKey(rep: DetectReport): string {
  return `${agentKey(rep.agent)}@${envParam(rep.environment) ?? "native"}`;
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
  const [notice, setNotice] = useState<string | null>(null);

  const activeTheme = sanitizeTheme(settings.theme);
  const activeFont = sanitizeFontPreset(settings.font_preset);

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
      setNotice(`扫描失败: ${String(err)}`);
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
        setNotice(`已卸载 ${formatAgentLabel(rep.agent)}`);
      } else {
        await invoke<DetectReport>("cmd_install_agent_hooks", {
          agent: key,
          env,
        });
        setNotice(`已接入 ${formatAgentLabel(rep.agent)}`);
      }
      await refresh();
    } catch (err) {
      setNotice(`操作失败: ${String(err)}`);
    } finally {
      setBusyRow(null);
    }
  };

  const updateSetting = async (patch: Partial<AppSettings>) => {
    const next: AppSettings = { ...settings, ...patch };
    onSettingsChange(next);
    try {
      const saved = await invoke<AppSettings>("cmd_update_settings", {
        settings: next,
      });
      onSettingsChange(saved);
    } catch (err) {
      setNotice(`保存设置失败: ${String(err)}`);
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
      setNotice(`开机自启设置失败: ${String(err)}`);
    }
  };

  const handleToggleCommunityPreset = async (preset: CommunityPresetStatus) => {
    const rowId = `preset:${preset.id}`;
    setBusyRow(rowId);
    setNotice(null);
    try {
      if (preset.enabled) {
        await invoke("cmd_remove_custom_adapter", { adapterId: preset.id });
        setNotice(`已停用 ${preset.display_name}`);
      } else {
        await invoke<DetectReport>("cmd_enable_community_preset", {
          presetId: preset.id,
        });
        setNotice(`已启用 ${preset.display_name}`);
      }
      await refresh();
    } catch (err) {
      setNotice(`扩展操作失败: ${String(err)}`);
    } finally {
      setBusyRow(null);
    }
  };

  const handleReloadCustomAdapters = async () => {
    setBusyRow("reload_custom");
    try {
      const count = await invoke<number>("cmd_reload_custom_adapters");
      await refresh();
      setNotice(`已重载 ${count} 个 JSON 扩展`);
    } catch (err) {
      setNotice(`重载失败: ${String(err)}`);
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
            background: "var(--well)",
            borderBottom: "1px solid var(--hairline)",
            color: "var(--st-done)",
          }}
        >
          {notice}
        </div>
      )}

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
                  className="inline-flex h-6 cursor-pointer items-center gap-1.5 rounded px-2 text-[11px] transition-colors"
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
                  className="h-6 cursor-pointer rounded px-2 text-[11px] transition-colors"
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
          title="随系统登录静默进托盘，无活跃 AI 会话时不露胶囊"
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
