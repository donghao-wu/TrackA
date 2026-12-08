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
} from "../types";

function envParam(env: DetectReport["environment"]): string | null {
  if (env.type === "wsl" && env.distro) {
    return `wsl:${env.distro}`;
  }
  return null;
}

function reportRowKey(rep: DetectReport): string {
  return `${agentKey(rep.agent)}@${envParam(rep.environment) ?? "native"}`;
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
  const [busyRow, setBusyRow] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);

  const refresh = async () => {
    try {
      const [detected, bks, prs, dirPath] = await Promise.all([
        invoke<DetectReport[]>("cmd_detect_agents"),
        invoke<HookBackupRecord[]>("cmd_list_hook_backups"),
        invoke<CommunityPresetStatus[]>("cmd_list_community_presets"),
        invoke<string>("cmd_get_custom_adapters_dir"),
      ]);
      setAgents(detected);
      setBackups(bks);
      setPresets(prs);
      setAdaptersDir(dirPath);
    } catch (err) {
      setNotice(`扫描 Agent 状态失败: ${String(err)}`);
    }
  };

  useEffect(() => {
    void refresh();
  }, []);

  const handleToggleAgent = async (rep: DetectReport) => {
    const key = agentKey(rep.agent);
    const env = envParam(rep.environment);
    const rowId = reportRowKey(rep);
    const envTag = env ? ` [${env.toUpperCase()}]` : "";
    setBusyRow(rowId);
    setNotice(null);
    try {
      if (rep.hooks_configured) {
        await invoke<DetectReport>("cmd_uninstall_agent_hooks", {
          agent: key,
          env,
        });
        setNotice(`已无痕卸载 ${formatAgentLabel(rep.agent)}${envTag} Hooks`);
      } else {
        await invoke<DetectReport>("cmd_install_agent_hooks", {
          agent: key,
          env,
        });
        setNotice(
          `已无损接入 ${formatAgentLabel(rep.agent)}${envTag} Hooks（原配置已备份）`,
        );
      }
      await refresh();
    } catch (err) {
      setNotice(`操作失败: ${String(err)}`);
    } finally {
      setBusyRow(null);
    }
  };

  const updateSetting = async (patch: Partial<AppSettings>) => {
    const next = { ...settings, ...patch };
    const saved = await invoke<AppSettings>("cmd_update_settings", {
      settings: next,
    });
    onSettingsChange(saved);
  };

  const handleToggleCommunityPreset = async (preset: CommunityPresetStatus) => {
    const rowId = `preset:${preset.id}`;
    setBusyRow(rowId);
    setNotice(null);
    try {
      if (preset.enabled) {
        await invoke("cmd_remove_custom_adapter", { adapterId: preset.id });
        setNotice(`已移除扩展 ${preset.display_name}（并已清理其 Hooks）`);
      } else {
        await invoke<DetectReport>("cmd_enable_community_preset", {
          presetId: preset.id,
        });
        setNotice(
          `已启用 ${preset.display_name} 扩展，可在上方「本机 Agent」中一键接入`,
        );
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
      setNotice(`已热重载自定义 Adapter 目录（共加载 ${count} 个 JSON 规范）`);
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
    const isWsl = rep.environment.type === "wsl";
    return (
      <div
        key={rowId}
        className="flex items-center justify-between gap-2 rounded-lg border border-slate-800 bg-slate-900/60 px-2.5 py-2"
      >
        <div className="min-w-0">
          <div className="flex items-center gap-1.5">
            <span className="font-semibold text-slate-100">
              {formatAgentLabel(rep.agent)}
            </span>
            {isWsl && (
              <span className="rounded bg-indigo-500/20 px-1.5 py-0.5 font-mono text-[9px] text-indigo-300">
                WSL:{rep.environment.distro || "Linux"}
              </span>
            )}
            <span
              className={`rounded px-1.5 py-0.5 text-[9px] ${
                rep.installed
                  ? "bg-emerald-500/15 text-emerald-300"
                  : "bg-slate-700/60 text-slate-400"
              }`}
            >
              {rep.installed ? "已检测到" : "未检测到目录"}
            </span>
          </div>
          {rep.config_path && (
            <p
              className="mt-0.5 truncate font-mono text-[10px] text-slate-500"
              title={rep.config_path}
            >
              {rep.config_path}
            </p>
          )}
        </div>

        <button
          type="button"
          disabled={busy}
          onClick={() => void handleToggleAgent(rep)}
          className={`shrink-0 cursor-pointer rounded-lg px-2.5 py-1 text-[11px] font-semibold transition disabled:opacity-50 ${
            rep.hooks_configured
              ? "bg-rose-500/15 text-rose-300 hover:bg-rose-500/25"
              : "bg-emerald-500/20 text-emerald-300 hover:bg-emerald-500/30"
          }`}
        >
          {busy ? "处理中..." : rep.hooks_configured ? "无痕卸载" : "一键接入"}
        </button>
      </div>
    );
  };

  return (
    <div className="space-y-3 text-xs">
      {/* One-Click Native Agent Hooks (All 5 Core Agents) */}
      <section className="rounded-xl border border-slate-800 bg-slate-800/40 p-3">
        <div className="flex items-center justify-between">
          <h2 className="text-xs font-semibold text-slate-200">
            本机 Agent 一键无损接入
          </h2>
          <button
            type="button"
            onClick={() => void refresh()}
            className="cursor-pointer rounded px-2 py-0.5 text-[10px] text-slate-400 hover:bg-slate-700/60 hover:text-slate-200"
          >
            重新扫描
          </button>
        </div>

        {notice && (
          <p className="mt-2 rounded-lg bg-slate-900/90 px-2.5 py-1.5 text-[11px] text-emerald-300">
            {notice}
          </p>
        )}

        <div className="mt-2.5 space-y-2">
          {nativeAgents.map(renderAgentRow)}
        </div>
      </section>

      {/* Cross-Subsystem WSL2 Agents */}
      {wslAgents.length > 0 && (
        <section className="rounded-xl border border-indigo-500/25 bg-indigo-950/15 p-3">
          <div className="flex items-center justify-between">
            <h2 className="text-xs font-semibold text-indigo-200">
              WSL2 跨子系统一键接入
            </h2>
            <span className="text-[10px] text-indigo-300/70">
              WSL Interop 直连零防火墙
            </span>
          </div>
          <div className="mt-2.5 space-y-2">
            {wslAgents.map(renderAgentRow)}
          </div>
        </section>
      )}

      {/* Open Community Declarative Adapter Extensions */}
      <section className="space-y-2 rounded-xl border border-slate-800 bg-slate-800/40 p-3">
        <div className="flex items-center justify-between gap-2">
          <div>
            <h2 className="text-xs font-semibold text-slate-200">
              开放社区 Adapter 扩展 (Declarative JSON)
            </h2>
            <p className="text-[10px] text-slate-500">
              无需重新编译客户端，启用预设或将自定义 JSON 放入扩展目录即可接入新工具
            </p>
          </div>
          <button
            type="button"
            disabled={busyRow === "reload_custom"}
            onClick={() => void handleReloadCustomAdapters()}
            className="shrink-0 cursor-pointer rounded bg-slate-900/90 px-2 py-1 text-[10px] text-slate-300 transition hover:bg-slate-700/70 disabled:opacity-50"
          >
            {busyRow === "reload_custom" ? "重载中..." : "热重载 JSON"}
          </button>
        </div>

        <div className="grid grid-cols-2 gap-1.5 pt-1">
          {presets.map((p) => {
            const busy = busyRow === `preset:${p.id}`;
            return (
              <div
                key={p.id}
                className="flex items-center justify-between gap-1.5 rounded-lg border border-slate-800 bg-slate-900/60 px-2 py-1.5"
              >
                <div className="min-w-0">
                  <div className="truncate text-[11px] font-medium text-slate-200">
                    {p.display_name}
                  </div>
                  <div
                    className="truncate font-mono text-[9px] text-slate-500"
                    title={p.config_path}
                  >
                    ~/{p.config_path}
                  </div>
                </div>
                <button
                  type="button"
                  disabled={busy}
                  onClick={() => void handleToggleCommunityPreset(p)}
                  className={`shrink-0 cursor-pointer rounded px-2 py-0.5 text-[10px] font-semibold transition disabled:opacity-50 ${
                    p.enabled
                      ? "bg-slate-700/80 text-slate-300 hover:bg-rose-500/20 hover:text-rose-300"
                      : "bg-sky-500/20 text-sky-300 hover:bg-sky-500/30"
                  }`}
                >
                  {busy ? "..." : p.enabled ? "移除" : "启用"}
                </button>
              </div>
            );
          })}
        </div>

        {adaptersDir && (
          <p
            className="truncate font-mono text-[9px] text-slate-500"
            title={adaptersDir}
          >
            自定义目录: {adaptersDir}/*.json
          </p>
        )}
      </section>

      {/* Notification & Focus Settings */}
      <section className="space-y-2 rounded-xl border border-slate-800 bg-slate-800/40 p-3">
        <h2 className="text-xs font-semibold text-slate-200">
          提醒与防打扰策略
        </h2>

        <label className="flex cursor-pointer items-center justify-between py-1">
          <div>
            <div className="font-medium text-slate-200">全局勿扰模式 (DND)</div>
            <div className="text-[10px] text-slate-500">
              暂停所有桌面通知弹窗，仅在胶囊静默更新计数
            </div>
          </div>
          <input
            type="checkbox"
            checked={settings.dnd}
            onChange={(e) => void updateSetting({ dnd: e.target.checked })}
            className="h-4 w-4 accent-emerald-400"
          />
        </label>

        <label className="flex cursor-pointer items-center justify-between border-t border-slate-800/80 pt-2">
          <div>
            <div className="font-medium text-slate-200">任务完成时提醒</div>
            <div className="text-[10px] text-slate-500">
              仅当轮次耗时 ≥ 8 秒且不在目标窗口前景时触发
            </div>
          </div>
          <input
            type="checkbox"
            checked={settings.notify_on_completed}
            onChange={(e) =>
              void updateSetting({ notify_on_completed: e.target.checked })
            }
            className="h-4 w-4 accent-emerald-400"
          />
        </label>

        <label className="flex cursor-pointer items-center justify-between border-t border-slate-800/80 pt-2">
          <div>
            <div className="font-medium text-slate-200">全屏视频/游戏时自动隐藏胶囊</div>
            <div className="text-[10px] text-slate-500">
              默认关闭：胶囊以无焦点置顶方式浮于视频角落提醒且不弹出任务栏
            </div>
          </div>
          <input
            type="checkbox"
            checked={settings.hide_pill_in_fullscreen}
            onChange={(e) =>
              void updateSetting({ hide_pill_in_fullscreen: e.target.checked })
            }
            className="h-4 w-4 accent-emerald-400"
          />
        </label>
      </section>

      {/* Runtime Info & Backup Summary */}
      <section className="rounded-xl border border-slate-800 bg-slate-800/30 p-3 text-[10px] text-slate-400">
        <div className="flex items-center justify-between">
          <span>全局唤出热键</span>
          <kbd className="rounded bg-slate-900 px-1.5 py-0.5 font-mono text-slate-200">
            Alt + Shift + A
          </kbd>
        </div>
        <div className="mt-1.5 flex items-center justify-between">
          <span>本地回环引擎</span>
          <span className="font-mono text-slate-300">
            {stats
              ? `${stats.host}:${stats.port} (PID ${stats.daemon_pid})`
              : "初始化中"}
          </span>
        </div>
        <div className="mt-1.5 flex items-center justify-between">
          <span>配置安全备份数</span>
          <span className="font-mono text-slate-300">{backups.length} 份</span>
        </div>
      </section>
    </div>
  );
}
