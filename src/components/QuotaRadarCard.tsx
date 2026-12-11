import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import {
  agentKey,
  formatAgentLabel,
  formatTokenCompact,
  type AgentQuotaWindow,
  type AppSettings,
  type QuotaRadarSnapshot,
} from "../types";
import { AgentLogo } from "./Icons";
import { HudTooltip } from "./HudTooltip";

export function formatRemainingDuration(ms: number): string {
  if (ms <= 0) return "即将重置";
  const totalMins = Math.max(1, Math.ceil(ms / 60_000));
  const hrs = Math.floor(totalMins / 60);
  const mins = totalMins % 60;
  if (hrs > 0 && mins > 0) return `${hrs}h${mins}m`;
  if (hrs > 0) return `${hrs}h`;
  return `${mins}m`;
}

export function formatLocalClock(epochMs: number): string {
  const d = new Date(epochMs);
  const hh = String(d.getHours()).padStart(2, "0");
  const mm = String(d.getMinutes()).padStart(2, "0");
  return `${hh}:${mm}`;
}

function utilizationColor(pct: number): string {
  if (pct >= 85) return "var(--st-error)";
  if (pct >= 65) return "var(--st-wait)";
  return "var(--st-done)";
}

function capSourceBadge(source: string): string {
  if (source === "custom") return "自定义上限";
  if (source === "local_p95") return "30天峰值基线";
  return "默认参考基线";
}

export function QuotaRadarCard({
  liveSignal,
  settings,
  onSettingsChange,
}: {
  liveSignal: number;
  settings?: AppSettings;
  onSettingsChange?: (next: AppSettings) => void;
}) {
  const [radar, setRadar] = useState<QuotaRadarSnapshot | null>(null);
  const [editingCap, setEditingCap] = useState(false);
  const [capDraftM, setCapDraftM] = useState("");
  const [nowMs, setNowMs] = useState(() => Date.now());

  useEffect(() => {
    const id = window.setInterval(() => setNowMs(Date.now()), 30_000);
    return () => window.clearInterval(id);
  }, []);

  useEffect(() => {
    let active = true;
    void invoke<QuotaRadarSnapshot>("cmd_get_quota_radar")
      .then((snap) => {
        if (active && snap) setRadar(snap);
      })
      .catch(() => {});
    return () => {
      active = false;
    };
  }, [liveSignal, settings?.quota_window_hours, settings?.quota_block_caps]);

  if (!radar) return null;

  const overall: AgentQuotaWindow = radar.overall;
  const liveRemainingMs = overall.reset_at_ms
    ? Math.max(0, overall.reset_at_ms - nowMs)
    : overall.remaining_ms;
  const pctDisplay = Math.min(999, Math.round(overall.utilization_pct));
  const barWidth = Math.min(100, Math.max(overall.active ? 3 : 0, overall.utilization_pct));
  const barColor = utilizationColor(overall.utilization_pct);
  const visibleAgents = radar.by_agent.filter(
    (a) => a.active || a.weekly_tokens > 0,
  );

  const saveOverallCap = async () => {
    setEditingCap(false);
    if (!settings || !onSettingsChange) return;
    const raw = capDraftM.trim();
    const nextCaps: Record<string, number> = { ...(settings.quota_block_caps ?? {}) };
    if (!raw) {
      delete nextCaps.overall;
    } else {
      const numM = Number(raw);
      if (!Number.isFinite(numM) || numM <= 0) return;
      nextCaps.overall = Math.round(numM * 1_000_000);
    }
    try {
      const saved = await invoke<AppSettings>("cmd_update_settings", {
        settings: { ...settings, quota_block_caps: nextCaps },
      });
      onSettingsChange(saved);
    } catch {
      // Ignore save error
    }
  };

  return (
    <section
      className="space-y-2.5 rounded-lg p-3"
      style={{
        background: "var(--well)",
        border: `1px solid ${
          overall.utilization_pct >= 85
            ? "var(--st-error-border)"
            : overall.utilization_pct >= 65
              ? "var(--st-wait-border)"
              : "var(--hairline)"
        }`,
      }}
    >
      <div className="flex items-center justify-between gap-2">
        <div className="flex items-center gap-2">
          <span
            className={`led-dot ${
              !overall.active
                ? "led-idle"
                : overall.utilization_pct >= 85
                  ? "led-error"
                  : overall.utilization_pct >= 65
                    ? "led-wait"
                    : "led-done"
            }`}
          />
          <span
            className="text-hud-xs font-semibold tracking-wide"
            style={{ color: "var(--ink)" }}
          >
            {radar.window_hours}h 滑动窗口与速率雷达
          </span>
          <HudTooltip
            content="基于本地 usage_ledger 按 5 小时滚动块推算（零外网），用于预判订阅窗口触顶节奏"
            placement="top"
          >
            <span
              className="font-mono-tabular text-hud-2xs rounded px-1.5 py-0.5"
              style={{
                background: "var(--shell-solid)",
                border: "1px solid var(--hairline)",
                color: "var(--ink-3)",
              }}
            >
              {capSourceBadge(overall.cap_source)}
            </span>
          </HudTooltip>
        </div>

        {settings && onSettingsChange && (
          <button
            type="button"
            onClick={() => {
              setCapDraftM(
                overall.cap_source === "custom"
                  ? String(
                      Math.round((overall.reference_cap_tokens / 1_000_000) * 10) /
                        10,
                    )
                  : "",
              );
              setEditingCap((v) => !v);
            }}
            className="text-hud-2xs cursor-pointer transition-opacity hover:opacity-80"
            style={{ color: "var(--accent)" }}
          >
            {editingCap ? "取消" : "校准上限"}
          </button>
        )}
      </div>

      {editingCap && (
        <div className="flex items-center gap-1.5">
          <input
            type="number"
            min={0.5}
            step={0.5}
            value={capDraftM}
            onChange={(e) => setCapDraftM(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter") {
                e.preventDefault();
                void saveOverallCap();
              } else if (e.key === "Escape") {
                setEditingCap(false);
              }
            }}
            placeholder="输入 5h 参考上限 (百万 Token，留空恢复自动峰值)"
            className="font-mono-tabular text-hud-xs h-7 min-w-0 flex-1 rounded px-2 outline-none"
            style={{
              background: "var(--shell-solid)",
              border: "1px solid var(--accent-border)",
              color: "var(--ink)",
            }}
          />
          <button
            type="button"
            onClick={() => void saveOverallCap()}
            className="hud-btn text-hud-xs h-7 shrink-0 cursor-pointer rounded px-2.5"
            style={{
              background: "var(--accent-soft)",
              border: "1px solid var(--accent-border)",
              color: "var(--accent)",
            }}
          >
            保存
          </button>
        </div>
      )}

      {/* Main 5h Progress Bar & Tactical Readout */}
      <div className="space-y-1.5">
        <div className="font-mono-tabular flex items-baseline justify-between gap-2">
          <div className="flex items-baseline gap-2">
            <span
              className="text-hud-lg font-semibold"
              style={{ color: overall.active ? barColor : "var(--ink-3)" }}
            >
              {overall.active ? `${pctDisplay}%` : "当前空闲"}
            </span>
            <span className="text-hud-xs" style={{ color: "var(--ink-2)" }}>
              {formatTokenCompact(overall.block_tokens)} /{" "}
              {formatTokenCompact(overall.reference_cap_tokens)}
            </span>
          </div>
          <span className="text-hud-xs" style={{ color: "var(--ink-2)" }}>
            {overall.active && overall.reset_at_ms
              ? `重置 ${formatLocalClock(overall.reset_at_ms)} · 剩 ${formatRemainingDuration(liveRemainingMs)}`
              : `7天累计 ${formatTokenCompact(overall.weekly_tokens)}`}
          </span>
        </div>

        <div
          className="h-1.5 w-full overflow-hidden rounded-full"
          style={{ background: "var(--shell-solid)" }}
        >
          <div
            className="h-full rounded-full transition-all duration-300"
            style={{
              width: `${barWidth}%`,
              background: barColor,
            }}
          />
        </div>

        <div
          className="font-mono-tabular text-hud-2xs flex flex-wrap items-center justify-between gap-2"
          style={{ color: "var(--ink-3)" }}
        >
          <span>
            15m 速率：
            <strong style={{ color: "var(--ink-2)" }}>
              {overall.burn_rate_tokens_per_min > 0
                ? `${formatTokenCompact(overall.burn_rate_tokens_per_min)}/m`
                : "0/m"}
            </strong>
            {overall.projected_hit_ms && (
              <span style={{ color: "var(--st-wait)" }}>
                {" "}
                · 预计 {formatLocalClock(overall.projected_hit_ms)} 触顶
              </span>
            )}
          </span>
          <span>
            本窗 {overall.block_turn_count} 轮 · 7天{" "}
            {formatTokenCompact(overall.weekly_tokens)}
          </span>
        </div>
      </div>

      {/* Per-Agent Mini 5h Strips */}
      {visibleAgents.length > 0 && (
        <div
          className="grid grid-cols-2 gap-1.5 pt-1"
          style={{ borderTop: "1px solid var(--hairline)" }}
        >
          {visibleAgents.slice(0, 4).map((ag) => {
            const key = agentKey(ag.agent);
            const agPct = Math.min(100, Math.round(ag.utilization_pct));
            const agColor = utilizationColor(ag.utilization_pct);
            return (
              <div
                key={key}
                className="space-y-1 rounded px-2 py-1.5"
                style={{
                  background: "var(--shell-solid)",
                  border: "1px solid var(--hairline)",
                }}
              >
                <div className="flex items-center justify-between gap-1">
                  <span className="flex min-w-0 items-center gap-1">
                    <AgentLogo agent={ag.agent} size={12} />
                    <span
                      className="text-hud-2xs truncate"
                      style={{ color: "var(--ink-2)" }}
                    >
                      {formatAgentLabel(ag.agent)}
                    </span>
                  </span>
                  <span
                    className="font-mono-tabular text-hud-2xs shrink-0"
                    style={{ color: ag.active ? agColor : "var(--ink-3)" }}
                  >
                    {ag.active
                      ? `${formatTokenCompact(ag.block_tokens)} · ${formatRemainingDuration(
                          ag.reset_at_ms
                            ? Math.max(0, ag.reset_at_ms - nowMs)
                            : ag.remaining_ms,
                        )}`
                      : `7d ${formatTokenCompact(ag.weekly_tokens)}`}
                  </span>
                </div>
                <div
                  className="h-1 w-full overflow-hidden rounded-full"
                  style={{ background: "var(--well)" }}
                >
                  <div
                    className="h-full rounded-full"
                    style={{
                      width: `${ag.active ? Math.max(4, agPct) : 0}%`,
                      background: agColor,
                    }}
                  />
                </div>
              </div>
            );
          })}
        </div>
      )}
    </section>
  );
}
