import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import {
  agentKey,
  formatAgentLabel,
  type AppSettings,
  type CommunityPresetStatus,
  type DetectReport,
  type HookBackupRecord,
  type IngestStatsSnapshot,
} from "../../types";
import { AgentLogo, RefreshIcon } from "../Icons";
import { HudTooltip } from "../HudTooltip";
import { traySurfaceLabel } from "../../utils/platform";
import {
  envParam,
  reportRowKey,
  ToggleSwitch,
  type SettingsNotice,
  type UpdateSettingFn,
} from "./SettingsPrimitives";

export function AgentIntegrationsSection({
  stats,
  settings,
  updateSetting,
  setNotice,
}: {
  stats: IngestStatsSnapshot | null;
  settings: AppSettings;
  updateSetting: UpdateSettingFn;
  setNotice: (notice: SettingsNotice | null) => void;
}) {
  const [agents, setAgents] = useState<DetectReport[]>([]);
  const [backups, setBackups] = useState<HookBackupRecord[]>([]);
  const [presets, setPresets] = useState<CommunityPresetStatus[]>([]);
  const [adaptersDir, setAdaptersDir] = useState<string>("");
  const [autostart, setAutostart] = useState<boolean>(false);
  const [busyRow, setBusyRow] = useState<string | null>(null);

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
        className="flex items-center justify-between gap-2 py-2.5"
        style={{ borderBottom: "1px solid var(--hairline)" }}
      >
        <div className="flex min-w-0 items-center gap-2">
          <AgentLogo agent={rep.agent} size={16} />
          <span
            className="text-hud-sm shrink-0 font-medium"
            style={{ color: "var(--ink)" }}
          >
            {formatAgentLabel(rep.agent)}
          </span>
          <HudTooltip
            content={
              rep.hooks_configured
                ? "已接入"
                : rep.installed
                  ? "已检测到"
                  : "未检测到目录"
            }
            placement="top"
          >
            <span
              className={`led-dot ${
                rep.hooks_configured
                  ? "led-running"
                  : rep.installed
                    ? "led-done"
                    : "led-idle"
              }`}
            />
          </HudTooltip>
          {rep.config_path && (
            <HudTooltip
              content={rep.config_path}
              placement="top"
              className="min-w-0"
            >
              <span
                className="font-mono-tabular text-hud-xs truncate"
                style={{ color: "var(--ink-3)" }}
              >
                {rep.config_path}
              </span>
            </HudTooltip>
          )}
        </div>

        <button
          type="button"
          disabled={busy}
          onClick={() => void handleToggleAgent(rep)}
          className="hud-btn text-hud-xs h-7 shrink-0 cursor-pointer rounded px-3 disabled:opacity-50"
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
    <>
      {/* Native Agents */}
      <section
        className="px-4 py-3.5"
        style={{ borderBottom: "1px solid var(--hairline)" }}
      >
        <div className="mb-1.5 flex items-center justify-between">
          <h2
            className="text-hud-xs font-medium tracking-wide"
            style={{ color: "var(--ink-3)" }}
          >
            本机 Agent
          </h2>
          <HudTooltip content="重新扫描本机 Agent" placement="top">
            <button
              type="button"
              onClick={() => void refresh()}
              className="hud-icon-btn flex h-6 w-6 cursor-pointer items-center justify-center rounded"
              style={{ color: "var(--ink-3)" }}
              aria-label="重新扫描本机 Agent"
            >
              <RefreshIcon size={13} />
            </button>
          </HudTooltip>
        </div>

        <div className="[&>div:last-child]:border-b-0">
          {nativeAgents.map(renderAgentRow)}
        </div>
      </section>

      {/* WSL2 Agents (Shown when detected) */}
      {wslAgents.length > 0 && (
        <section
          className="px-4 py-3.5"
          style={{ borderBottom: "1px solid var(--hairline)" }}
        >
          <div className="mb-1.5 flex items-center justify-between">
            <h2
              className="text-hud-xs font-medium tracking-wide"
              style={{ color: "var(--ink-3)" }}
            >
              WSL2 · {wslAgents[0].environment.distro || "Linux"}
            </h2>
            <span
              className="font-mono-tabular text-hud-2xs"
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
        className="space-y-2.5 px-4 py-3.5"
        style={{ borderBottom: "1px solid var(--hairline)" }}
      >
        <div className="flex items-center justify-between">
          <h2
            className="text-hud-xs font-medium tracking-wide"
            style={{ color: "var(--ink-3)" }}
          >
            社区扩展 JSON
          </h2>
          <HudTooltip
            content={
              adaptersDir ? `热重载 ${adaptersDir}/*.json` : "热重载自定义扩展"
            }
            placement="top"
          >
            <button
              type="button"
              disabled={busyRow === "reload_custom"}
              onClick={() => void handleReloadCustomAdapters()}
              className="hud-icon-btn flex h-6 w-6 cursor-pointer items-center justify-center rounded disabled:opacity-40"
              style={{ color: "var(--ink-3)" }}
              aria-label="热重载 JSON 扩展"
            >
              <RefreshIcon size={13} />
            </button>
          </HudTooltip>
        </div>

        <div className="grid grid-cols-2 gap-2">
          {presets.map((p) => {
            const busy = busyRow === `preset:${p.id}`;
            return (
              <div
                key={p.id}
                className="flex items-center justify-between gap-2 rounded-md px-3 py-2"
                style={{
                  background: "var(--well)",
                  border: "1px solid var(--hairline)",
                }}
              >
                <div className="flex min-w-0 items-center gap-1.5">
                  <AgentLogo agent={p.id} size={15} />
                  <HudTooltip
                    content={`~/${p.config_path}`}
                    placement="top"
                    className="min-w-0"
                  >
                    <span
                      className="text-hud-xs truncate"
                      style={{ color: "var(--ink)" }}
                    >
                      {p.display_name}
                    </span>
                  </HudTooltip>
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
      <section className="px-4 py-3.5">
        <h2
          className="text-hud-xs mb-1.5 font-medium tracking-wide"
          style={{ color: "var(--ink-3)" }}
        >
          启动与偏好
        </h2>

        <div
          className="flex items-center justify-between py-2.5"
          style={{ borderBottom: "1px solid var(--hairline)" }}
        >
          <HudTooltip
            content={`随系统登录静默进${traySurfaceLabel()}，无活跃 AI 会话时不露胶囊`}
            placement="top"
          >
            <span className="text-hud-sm" style={{ color: "var(--ink)" }}>
              开机静默自启
            </span>
          </HudTooltip>
          <ToggleSwitch
            checked={autostart}
            onChange={(v) => void handleToggleAutostart(v)}
            label="开机静默自启"
          />
        </div>

        <div
          className="flex items-center justify-between py-2.5"
          style={{ borderBottom: "1px solid var(--hairline)" }}
        >
          <HudTooltip
            content="未运行时由 Claude / Cursor / Antigravity 等自动拉起并补吃首条事件"
            placement="top"
          >
            <span className="text-hud-sm" style={{ color: "var(--ink)" }}>
              Agent 唤醒自启
            </span>
          </HudTooltip>
          <ToggleSwitch
            checked={settings.auto_wake_on_hook}
            onChange={(v) => void updateSetting({ auto_wake_on_hook: v })}
            label="Agent 唤醒自启"
          />
        </div>

        <div
          className="flex items-center justify-between py-2.5"
          style={{ borderBottom: "1px solid var(--hairline)" }}
        >
          <span className="text-hud-sm" style={{ color: "var(--ink)" }}>
            全局勿扰
          </span>
          <ToggleSwitch
            checked={settings.dnd}
            onChange={(v) => void updateSetting({ dnd: v })}
            label="全局勿扰"
          />
        </div>

        <div
          className="flex items-center justify-between py-2.5"
          style={{ borderBottom: "1px solid var(--hairline)" }}
        >
          <span className="text-hud-sm" style={{ color: "var(--ink)" }}>
            完成提醒
          </span>
          <ToggleSwitch
            checked={settings.notify_on_completed}
            onChange={(v) => void updateSetting({ notify_on_completed: v })}
            label="完成提醒"
          />
        </div>

        <div
          className="flex items-center justify-between py-2.5"
          style={{ borderBottom: "1px solid var(--hairline)" }}
        >
          <HudTooltip
            content="检测到独占或无边框全屏游戏时自动隐藏胶囊、暂停弹窗与悬停预览并临时释放全局快捷键，防止打断显卡直出造成卡顿或按键失控；全屏看视频不受影响"
            placement="top"
          >
            <span className="text-hud-sm" style={{ color: "var(--ink)" }}>
              全屏游戏防卡顿免打扰
            </span>
          </HudTooltip>
          <ToggleSwitch
            checked={settings.fullscreen_game_guard !== false}
            onChange={(v) =>
              void updateSetting({ fullscreen_game_guard: v })
            }
            label="全屏游戏防卡顿免打扰"
          />
        </div>

        <div className="flex items-center justify-between py-2.5">
          <HudTooltip
            content="全屏浏览器/视频时隐藏静息胶囊，遇到待审批或异常仍临时浮出提醒并自动收隐"
            placement="top"
          >
            <span className="text-hud-sm" style={{ color: "var(--ink)" }}>
              全屏隐藏胶囊
            </span>
          </HudTooltip>
          <ToggleSwitch
            checked={settings.hide_pill_in_fullscreen}
            onChange={(v) =>
              void updateSetting({ hide_pill_in_fullscreen: v })
            }
            label="全屏隐藏胶囊"
          />
        </div>

        <div
          className="font-mono-tabular text-hud-2xs mt-1.5 flex items-center justify-between pt-2.5"
          style={{
            borderTop: "1px solid var(--hairline)",
            color: "var(--ink-3)",
          }}
        >
          <span>{stats ? `PID ${stats.daemon_pid}` : "引擎初始化中"}</span>
          <span>{backups.length} backups</span>
        </div>
      </section>
    </>
  );
}
