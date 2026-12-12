import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import {
  agentKey,
  formatAgentLabel,
  formatTokenCompact,
  type AgentQuotaWindow,
  type AppSettings,
  type LlmKeyStatus,
  type OfficialProviderQuota,
  type QuotaRadarSnapshot,
  type QuotaWindowBucket,
} from "../types";
import { AgentLogo } from "./Icons";
import { HudTooltip } from "./HudTooltip";

const OFFICIAL_PROVIDERS: { id: string; label: string }[] = [
  { id: "codex_cli", label: "Codex" },
  { id: "claude_code", label: "Claude" },
  { id: "cursor", label: "Cursor" },
  { id: "gemini_cli", label: "Gemini" },
];

export function formatRemainingDuration(ms: number): string {
  if (ms <= 0) return "即将重置";
  const totalMins = Math.max(1, Math.ceil(ms / 60_000));
  const days = Math.floor(totalMins / (60 * 24));
  const hrs = Math.floor((totalMins % (60 * 24)) / 60);
  const mins = totalMins % 60;
  if (days >= 1) return hrs > 0 ? `${days}天${hrs}h` : `${days}天`;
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
  if (source === "local_p95") return "30天峰值估算";
  return "本地默认基线";
}

function officialSourceMeta(source: string, stale: boolean): { label: string; color: string } {
  if (source === "official_api") {
    return stale
      ? { label: "官方缓存", color: "var(--st-wait)" }
      : { label: "官方实时", color: "var(--st-done)" };
  }
  if (source === "official_statusline") {
    return { label: "StatusLine", color: "var(--st-run)" };
  }
  if (source === "official_rollout_log") {
    return { label: "日志捕获", color: "var(--st-run)" };
  }
  return { label: "未连接", color: "var(--ink-3)" };
}

function OfficialBucketRow({
  bucket,
  nowMs,
  compact = false,
}: {
  bucket: QuotaWindowBucket;
  nowMs: number;
  compact?: boolean;
}) {
  const pct = Math.min(100, Math.max(0, Math.round(bucket.used_pct)));
  const color = utilizationColor(bucket.used_pct);
  const remMs = bucket.reset_at_ms
    ? Math.max(0, bucket.reset_at_ms - nowMs)
    : bucket.remaining_ms ?? null;

  return (
    <div className="space-y-1">
      <div className="font-mono-tabular flex items-center justify-between gap-2">
        <div className="flex min-w-0 items-center gap-1.5">
          <span
            className={compact ? "text-hud-2xs" : "text-hud-xs"}
            style={{ color: "var(--ink-2)" }}
          >
            {bucket.label}
          </span>
          <span
            className={`${compact ? "text-hud-xs" : "text-hud-sm"} font-semibold`}
            style={{ color }}
          >
            {pct}%
          </span>
          {bucket.detail && (
            <span
              className="text-hud-2xs truncate"
              style={{ color: "var(--ink-3)" }}
            >
              {bucket.detail}
            </span>
          )}
        </div>
        {remMs !== null && (
          <span
            className="text-hud-2xs shrink-0"
            style={{ color: "var(--ink-3)" }}
          >
            剩 {formatRemainingDuration(remMs)}
          </span>
        )}
      </div>
      <div
        className={`${compact ? "h-1" : "h-1.5"} w-full overflow-hidden rounded-full`}
        style={{ background: "var(--well)" }}
      >
        <div
          className="h-full rounded-full transition-all duration-300"
          style={{
            width: `${Math.max(pct > 0 ? 3 : 0, pct)}%`,
            background: color,
          }}
        />
      </div>
    </div>
  );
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
  const [refreshingOfficial, setRefreshingOfficial] = useState(false);
  const [editingCursorToken, setEditingCursorToken] = useState(false);
  const [cursorTokenDraft, setCursorTokenDraft] = useState("");
  const [cursorTokenStatus, setCursorTokenStatus] =
    useState<LlmKeyStatus | null>(null);
  const [cursorTokenErr, setCursorTokenErr] = useState<string | null>(null);
  const [editingCap, setEditingCap] = useState(false);
  const [capDraftM, setCapDraftM] = useState("");
  const [nowMs, setNowMs] = useState(() => Date.now());

  useEffect(() => {
    const id = window.setInterval(() => setNowMs(Date.now()), 30_000);
    return () => window.clearInterval(id);
  }, []);

  const loadCachedRadar = useCallback(async () => {
    try {
      const snap = await invoke<QuotaRadarSnapshot>("cmd_get_quota_radar");
      if (snap) setRadar(snap);
    } catch {
      // Ignore transient load error
    }
  }, []);

  const triggerOfficialRefresh = useCallback(async (force: boolean) => {
    setRefreshingOfficial(true);
    try {
      const snap = await invoke<QuotaRadarSnapshot>(
        "cmd_refresh_official_quota",
        { force },
      );
      if (snap) setRadar(snap);
    } catch {
      // Ignore network/IPC errors gracefully
    } finally {
      setRefreshingOfficial(false);
    }
  }, []);

  useEffect(() => {
    void loadCachedRadar();
    void invoke<LlmKeyStatus>("cmd_get_cursor_quota_token_status")
      .then((st) => {
        if (st) setCursorTokenStatus(st);
      })
      .catch(() => {});
  }, [
    loadCachedRadar,
    liveSignal,
    settings?.quota_window_hours,
    settings?.quota_block_caps,
    settings?.official_quota_sync_enabled,
    settings?.official_quota_providers,
  ]);

  useEffect(() => {
    if (!settings?.official_quota_sync_enabled) return;
    void triggerOfficialRefresh(false);
  }, [
    settings?.official_quota_sync_enabled,
    settings?.official_quota_providers,
    triggerOfficialRefresh,
  ]);

  if (!radar) return null;

  const syncEnabled = Boolean(
    settings?.official_quota_sync_enabled ?? radar.official_sync_enabled,
  );
  const enabledProviders = settings?.official_quota_providers ?? [
    "codex_cli",
    "claude_code",
    "cursor",
    "gemini_cli",
  ];
  const officialList: OfficialProviderQuota[] = radar.official ?? [];
  const hasLiveOfficial = officialList.some(
    (o) => o.source !== "unavailable" && (o.primary || o.secondary),
  );

  const overall: AgentQuotaWindow = radar.overall;
  const liveRemainingMs = overall.reset_at_ms
    ? Math.max(0, overall.reset_at_ms - nowMs)
    : overall.remaining_ms;
  const pctDisplay = Math.min(999, Math.round(overall.utilization_pct));
  const barWidth = Math.min(
    100,
    Math.max(overall.active ? 3 : 0, overall.utilization_pct),
  );
  const barColor = utilizationColor(overall.utilization_pct);
  const visibleAgents = radar.by_agent.filter(
    (a) => a.active || a.weekly_tokens > 0,
  );

  const toggleOfficialSync = async () => {
    if (!settings || !onSettingsChange) return;
    const nextEnabled = !syncEnabled;
    const nextSettings: AppSettings = {
      ...settings,
      official_quota_sync_enabled: nextEnabled,
    };
    onSettingsChange(nextSettings);
    try {
      const saved = await invoke<AppSettings>("cmd_update_settings", {
        settings: nextSettings,
      });
      onSettingsChange(saved);
      if (nextEnabled) {
        void triggerOfficialRefresh(true);
      } else {
        void loadCachedRadar();
      }
    } catch {
      onSettingsChange(settings);
    }
  };

  const toggleProvider = async (providerId: string) => {
    if (!settings || !onSettingsChange) return;
    const cur = settings.official_quota_providers ?? [
      "codex_cli",
      "claude_code",
      "cursor",
      "gemini_cli",
    ];
    const nextList = cur.includes(providerId)
      ? cur.filter((p) => p !== providerId)
      : [...cur, providerId];
    const nextSettings: AppSettings = {
      ...settings,
      official_quota_providers: nextList,
    };
    onSettingsChange(nextSettings);
    try {
      const saved = await invoke<AppSettings>("cmd_update_settings", {
        settings: nextSettings,
      });
      onSettingsChange(saved);
      if (saved.official_quota_sync_enabled) {
        void triggerOfficialRefresh(false);
      }
    } catch {
      onSettingsChange(settings);
    }
  };

  const handleSaveCursorToken = async () => {
    const trimmed = cursorTokenDraft.trim();
    if (!trimmed) return;
    setCursorTokenErr(null);
    try {
      const st = await invoke<LlmKeyStatus>("cmd_set_cursor_quota_token", {
        token: trimmed,
      });
      setCursorTokenStatus(st);
      setCursorTokenDraft("");
      setEditingCursorToken(false);
      void triggerOfficialRefresh(true);
    } catch (err) {
      setCursorTokenErr(String(err));
    }
  };

  const handleClearCursorToken = async () => {
    setCursorTokenErr(null);
    try {
      const st = await invoke<LlmKeyStatus>("cmd_clear_cursor_quota_token");
      setCursorTokenStatus(st);
      void triggerOfficialRefresh(true);
    } catch (err) {
      setCursorTokenErr(String(err));
    }
  };

  const saveOverallCap = async () => {
    setEditingCap(false);
    if (!settings || !onSettingsChange) return;
    const raw = capDraftM.trim();
    const nextCaps: Record<string, number> = {
      ...(settings.quota_block_caps ?? {}),
    };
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
    <div className="space-y-2.5">
      {/* 1. Official Real-Time Provider Quotas (Codex / Claude / Cursor / Gemini) */}
      <section
        className="space-y-2.5 rounded-lg p-3"
        style={{
          background: "var(--well)",
          border: `1px solid ${
            hasLiveOfficial ? "var(--accent-border)" : "var(--hairline)"
          }`,
        }}
      >
        <div className="flex items-center justify-between gap-2">
          <div className="flex min-w-0 items-center gap-2">
            <span
              className={`led-dot ${
                hasLiveOfficial
                  ? "led-done"
                  : syncEnabled
                    ? "led-wait"
                    : "led-idle"
              }`}
            />
            <span
              className="text-hud-xs font-semibold tracking-wide"
              style={{ color: "var(--ink)" }}
            >
              官方实时额度
            </span>
            <HudTooltip
              content="复用本机已登录的 Codex / Claude / Cursor / Gemini 凭据直连官方额度接口（每 3 分钟缓存，默认关闭零外网）；支持 Claude v2.1.80+ StatusLine 零外网捕获"
              placement="top"
            >
              <span
                className="font-mono-tabular text-hud-2xs rounded px-1.5 py-0.5"
                style={{
                  background: "var(--shell-solid)",
                  border: "1px solid var(--hairline)",
                  color: syncEnabled ? "var(--st-done)" : "var(--ink-3)",
                }}
              >
                {syncEnabled ? "自动同步已开" : "默认零外网"}
              </span>
            </HudTooltip>
          </div>

          <div className="flex shrink-0 items-center gap-2">
            {syncEnabled && (
              <button
                type="button"
                disabled={refreshingOfficial}
                onClick={() => void triggerOfficialRefresh(true)}
                className="text-hud-2xs cursor-pointer transition-opacity hover:opacity-80 disabled:opacity-45"
                style={{ color: "var(--accent)" }}
              >
                {refreshingOfficial ? "同步中..." : "刷新"}
              </button>
            )}
            {settings && onSettingsChange && (
              <button
                type="button"
                onClick={() => void toggleOfficialSync()}
                className="text-hud-2xs h-6 cursor-pointer rounded px-2 font-medium transition-opacity hover:opacity-90"
                style={{
                  background: syncEnabled
                    ? "var(--shell-solid)"
                    : "var(--accent-soft)",
                  border: `1px solid ${
                    syncEnabled ? "var(--hairline)" : "var(--accent-border)"
                  }`,
                  color: syncEnabled ? "var(--ink-2)" : "var(--accent)",
                }}
              >
                {syncEnabled ? "关闭同步" : "开启官方同步"}
              </button>
            )}
          </div>
        </div>

        {/* Provider Filter Chips when enabled */}
        {syncEnabled && settings && onSettingsChange && (
          <div className="space-y-1.5">
            <div className="flex flex-wrap items-center justify-between gap-1.5">
              <div className="flex flex-wrap items-center gap-1.5">
                {OFFICIAL_PROVIDERS.map((p) => {
                  const active = enabledProviders.includes(p.id);
                  return (
                    <button
                      key={p.id}
                      type="button"
                      onClick={() => void toggleProvider(p.id)}
                      className="text-hud-2xs flex h-6 cursor-pointer items-center gap-1 rounded px-2 transition-colors"
                      style={{
                        background: active
                          ? "var(--accent-soft)"
                          : "var(--shell-solid)",
                        border: `1px solid ${
                          active ? "var(--accent-border)" : "var(--hairline)"
                        }`,
                        color: active ? "var(--ink)" : "var(--ink-3)",
                      }}
                    >
                      <AgentLogo agent={p.id} size={11} />
                      <span>{p.label}</span>
                    </button>
                  );
                })}
              </div>
              {enabledProviders.includes("cursor") && (
                <button
                  type="button"
                  onClick={() => {
                    setCursorTokenErr(null);
                    setEditingCursorToken((v) => !v);
                  }}
                  className="text-hud-2xs cursor-pointer transition-opacity hover:opacity-80"
                  style={{
                    color: cursorTokenStatus?.configured
                      ? "var(--st-done)"
                      : "var(--accent)",
                  }}
                >
                  {editingCursorToken
                    ? "收起凭据"
                    : cursorTokenStatus?.configured
                      ? "Cursor 凭据已存"
                      : "Cursor 凭据"}
                </button>
              )}
            </div>

            {editingCursorToken && (
              <div
                className="space-y-1.5 rounded px-2.5 py-2"
                style={{
                  background: "var(--shell-solid)",
                  border: "1px solid var(--hairline)",
                }}
              >
                {cursorTokenStatus?.configured ? (
                  <div className="flex items-center justify-between gap-2">
                    <span
                      className="font-mono-tabular text-hud-2xs truncate"
                      style={{ color: "var(--st-done)" }}
                    >
                      凭据库已存：{cursorTokenStatus.masked_hint || "****"}
                    </span>
                    <button
                      type="button"
                      onClick={() => void handleClearCursorToken()}
                      className="text-hud-2xs shrink-0 cursor-pointer"
                      style={{ color: "var(--st-error)" }}
                    >
                      抹除
                    </button>
                  </div>
                ) : (
                  <div className="flex items-center gap-1.5">
                    <input
                      type="password"
                      value={cursorTokenDraft}
                      onChange={(e) => setCursorTokenDraft(e.target.value)}
                      onKeyDown={(e) => {
                        if (e.key === "Enter") {
                          e.preventDefault();
                          void handleSaveCursorToken();
                        }
                      }}
                      placeholder="粘贴 cursor.com Cookie 中的 WorkosCursorSessionToken"
                      aria-label="Cursor Session Token"
                      className="font-mono-tabular text-hud-2xs h-7 min-w-0 flex-1 rounded px-2 outline-none"
                      style={{
                        background: "var(--well)",
                        border: "1px solid var(--hairline)",
                        color: "var(--ink)",
                      }}
                    />
                    <button
                      type="button"
                      disabled={!cursorTokenDraft.trim()}
                      onClick={() => void handleSaveCursorToken()}
                      className="hud-btn text-hud-2xs h-7 shrink-0 cursor-pointer rounded px-2 disabled:opacity-45"
                      style={{
                        background: "var(--accent-soft)",
                        border: "1px solid var(--accent-border)",
                        color: "var(--accent)",
                      }}
                    >
                      存入
                    </button>
                  </div>
                )}
                <p
                  className="text-hud-2xs leading-snug"
                  style={{ color: "var(--ink-3)" }}
                >
                  在浏览器打开 cursor.com/dashboard → F12 → Application →
                  Cookies 复制 WorkosCursorSessionToken（加密写入系统凭据库）。
                </p>
                {cursorTokenErr && (
                  <p
                    className="text-hud-2xs"
                    style={{ color: "var(--st-error)" }}
                  >
                    {cursorTokenErr}
                  </p>
                )}
              </div>
            )}
          </div>
        )}

        {/* Official Provider Cards */}
        {officialList.length > 0 ? (
          <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
            {officialList.map((item) => {
              const key = agentKey(item.agent);
              const meta = officialSourceMeta(item.source, item.stale);
              return (
                <div
                  key={key}
                  className="space-y-1.5 rounded-md p-2.5"
                  style={{
                    background: "var(--shell-solid)",
                    border: "1px solid var(--hairline)",
                  }}
                >
                  <div className="flex items-center justify-between gap-1.5">
                    <div className="flex min-w-0 items-center gap-1.5">
                      <AgentLogo agent={item.agent} size={13} />
                      <span
                        className="text-hud-xs truncate font-medium"
                        style={{ color: "var(--ink)" }}
                      >
                        {formatAgentLabel(item.agent)}
                      </span>
                      {item.plan_label && (
                        <span
                          className="font-mono-tabular text-hud-2xs rounded px-1 py-0.2"
                          style={{
                            background: "var(--well)",
                            border: "1px solid var(--hairline)",
                            color: "var(--ink-2)",
                          }}
                        >
                          {item.plan_label}
                        </span>
                      )}
                    </div>
                    <span
                      className="font-mono-tabular text-hud-2xs shrink-0"
                      style={{ color: meta.color }}
                    >
                      {meta.label}
                    </span>
                  </div>

                  {item.primary && (
                    <OfficialBucketRow bucket={item.primary} nowMs={nowMs} />
                  )}
                  {item.secondary && (
                    <OfficialBucketRow
                      bucket={item.secondary}
                      nowMs={nowMs}
                      compact
                    />
                  )}
                  {item.extra_label && (
                    <div
                      className="font-mono-tabular text-hud-2xs"
                      style={{ color: "var(--ink-2)" }}
                    >
                      {item.extra_label}
                    </div>
                  )}
                  {item.error && (
                    <p
                      className="text-hud-2xs leading-snug"
                      style={{
                        color: item.primary ? "var(--st-wait)" : "var(--ink-3)",
                      }}
                    >
                      {item.error}
                    </p>
                  )}
                </div>
              );
            })}
          </div>
        ) : (
          <p
            className="text-hud-2xs leading-relaxed"
            style={{ color: "var(--ink-3)" }}
          >
            {syncEnabled
              ? refreshingOfficial
                ? "正在同步各平台官方真实配额..."
                : "点击「刷新」获取 Codex / Claude / Cursor / Gemini 官方真实剩余额度与重置倒计时。"
              : "开启后将自动复用本机已登录的 Codex、Claude、Cursor、Gemini 凭据查询官方真实 5h / 7d / 账期额度；未开启时零外网请求。"}
          </p>
        )}
      </section>

      {/* 2. Local 5-Hour Rolling Token Ledger & Burn-Rate Radar */}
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
              本地 {radar.window_hours}h 消耗速率雷达
            </span>
            <HudTooltip
              content="100% 基于本地日志核算（含 Antigravity 与第三方中转 API），用于追踪实时 Token 燃烧速率"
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
                        Math.round(
                          (overall.reference_cap_tokens / 1_000_000) * 10,
                        ) / 10,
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
              placeholder="输入 5h 本地参考上限 (百万 Token，留空恢复自动峰值)"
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
    </div>
  );
}
