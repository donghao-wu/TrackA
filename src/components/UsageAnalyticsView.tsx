import { useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import {
  agentKey,
  formatAgentLabel,
  formatTokenCompact,
  formatUsdCompact,
  type AppSettings,
  type UsageDailyBucket,
  type UsageReportPayload,
} from "../types";
import { AgentLogo, CopyIcon, JumpIcon, RefreshIcon } from "./Icons";
import { HudTooltip } from "./HudTooltip";
import { QuotaRadarCard } from "./QuotaRadarCard";
import { SlidingSegmented } from "./SlidingTabs";
import { copyTextToClipboard } from "../utils/clipboard";
import { isMacOS } from "../utils/platform";

type WindowDays = 1 | 7 | 30;

const PERIOD_ITEMS: readonly { id: WindowDays; label: string }[] = [
  { id: 1, label: "今日" },
  { id: 7, label: "7 天" },
  { id: 30, label: "30 天" },
];

const WEEKDAYS_ZH = ["周日", "周一", "周二", "周三", "周四", "周五", "周六"];

function formatWeekdayZh(dayStartMs: number): string {
  const d = new Date(dayStartMs);
  return WEEKDAYS_ZH[d.getDay()] ?? "";
}

function DailyBarTooltipBody({
  bucket,
  isSelected,
}: {
  bucket: UsageDailyBucket;
  isSelected: boolean;
}) {
  const billedIn =
    bucket.uncached_input_tokens + (bucket.cache_write_tokens ?? 0);
  const cacheRead = bucket.cache_read_tokens;
  const output = bucket.output_tokens;
  const sum = Math.max(1, billedIn + cacheRead + output);
  const pIn = Math.round((billedIn / sum) * 100);
  const pCache = Math.round((cacheRead / sum) * 100);
  const pOut = Math.max(0, 100 - pIn - pCache);
  const hitPct =
    billedIn + cacheRead > 0
      ? Math.round((cacheRead / (billedIn + cacheRead)) * 100)
      : 0;

  return (
    <div className="min-w-[178px] space-y-1.5 py-0.5">
      <div className="flex items-center justify-between gap-3">
        <span className="font-mono-tabular text-hud-xs font-semibold" style={{ color: "var(--ink)" }}>
          {bucket.day_label} · {formatWeekdayZh(bucket.day_start_ms)}
        </span>
        <span className="font-mono-tabular text-hud-2xs" style={{ color: "var(--ink-2)" }}>
          {formatUsdCompact(bucket.estimated_cost_usd)}
        </span>
      </div>

      <div className="font-mono-tabular flex items-baseline justify-between gap-2">
        <span className="text-hud-md font-semibold" style={{ color: "var(--ink)" }}>
          {formatTokenCompact(bucket.total_tokens)} tok
        </span>
        <span className="text-hud-2xs" style={{ color: "var(--ink-3)" }}>
          {bucket.turn_count ?? 0} 轮 · 缓 {hitPct}%
        </span>
      </div>

      {bucket.total_tokens > 0 && (
        <>
          <div
            className="flex h-1.5 w-full overflow-hidden rounded-full"
            style={{ background: "var(--well)" }}
          >
            <div style={{ width: `${pIn}%`, background: "var(--st-wait)" }} />
            <div style={{ width: `${pCache}%`, background: "var(--st-done)" }} />
            <div style={{ width: `${pOut}%`, background: "var(--st-running)" }} />
          </div>
          <div
            className="font-mono-tabular text-hud-2xs flex items-center justify-between gap-2"
            style={{ color: "var(--ink-2)" }}
          >
            <span>入 {formatTokenCompact(billedIn)}</span>
            <span>缓 {formatTokenCompact(cacheRead)}</span>
            <span>出 {formatTokenCompact(output)}</span>
          </div>
        </>
      )}

      <div className="text-hud-2xs" style={{ color: "var(--ink-3)" }}>
        {isSelected ? "再次点击或按 Esc 返回多日汇总" : "点击柱子下钻当日明细"}
      </div>
    </div>
  );
}

export function UsageAnalyticsView({
  liveSignal,
  llmEnabled = false,
  settings,
  onSettingsChange,
  onReportLoaded,
  onSelectProjectHistory,
}: {
  liveSignal: number;
  llmEnabled?: boolean;
  settings?: AppSettings;
  onSettingsChange?: (next: AppSettings) => void;
  onReportLoaded?: (report: UsageReportPayload) => void;
  onSelectProjectHistory?: (projectName: string) => void;
}) {
  const [days, setDays] = useState<WindowDays>(1);
  const [selectedDayStartMs, setSelectedDayStartMs] = useState<number | null>(null);
  const [hoveredDayStartMs, setHoveredDayStartMs] = useState<number | null>(null);
  const [report, setReport] = useState<UsageReportPayload | null>(null);
  const [syncing, setSyncing] = useState(false);
  const [exportingDigest, setExportingDigest] = useState(false);
  const [syncNotice, setSyncNotice] = useState<string | null>(null);
  const requestSeqRef = useRef(0);
  const daysRef = useRef<WindowDays>(1);
  const selectedDayRef = useRef<number | null>(null);
  const mountedRef = useRef(true);

  useEffect(() => {
    daysRef.current = days;
  }, [days]);

  useEffect(() => {
    selectedDayRef.current = selectedDayStartMs;
  }, [selectedDayStartMs]);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const loadReport = async (
    targetDays: WindowDays,
    dayStartMs: number | null,
  ) => {
    const seq = ++requestSeqRef.current;
    try {
      const data = await invoke<UsageReportPayload>("cmd_get_usage_report", {
        days: targetDays,
        selectedDayStartMs: dayStartMs,
      });
      if (!mountedRef.current || seq !== requestSeqRef.current) return;
      if (data) {
        setReport(data);
        onReportLoaded?.(data);
      }
    } catch {
      // Ignore transient query errors
    }
  };

  useEffect(() => {
    void loadReport(days, selectedDayStartMs);
  }, [days, selectedDayStartMs, liveSignal]);

  // P0-12: Pressing Escape in single-day drill-down exits single-day filter FIRST before closing Drawer
  useEffect(() => {
    if (selectedDayStartMs === null) return;
    const onEsc = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        setSelectedDayStartMs(null);
      }
    };
    window.addEventListener("keydown", onEsc, true);
    return () => window.removeEventListener("keydown", onEsc, true);
  }, [selectedDayStartMs]);

  const handleChangeDays = (nextDays: WindowDays) => {
    setDays(nextDays);
    setSelectedDayStartMs(null);
  };

  const handleClickDayBar = (bucket: UsageDailyBucket) => {
    setSelectedDayStartMs((cur) =>
      cur === bucket.day_start_ms ? null : bucket.day_start_ms,
    );
  };

  const handleRescan = async () => {
    setSyncing(true);
    setSyncNotice(null);
    try {
      const count = await invoke<number>("cmd_rescan_usage_logs");
      if (!mountedRef.current) return;
      await loadReport(daysRef.current, selectedDayRef.current);
      if (!mountedRef.current) return;
      setSyncNotice(
        count > 0 ? `已增量对账 ${count} 轮日志记录` : "本地日志已处于最新状态",
      );
      window.setTimeout(() => {
        if (mountedRef.current) setSyncNotice(null);
      }, 2400);
    } catch (err) {
      if (mountedRef.current) setSyncNotice(`扫描异常: ${String(err)}`);
    } finally {
      if (mountedRef.current) setSyncing(false);
    }
  };

  const handleExportDigest = async () => {
    if (exportingDigest) return;
    setExportingDigest(true);
    setSyncNotice(null);
    try {
      const range = days === 1 ? "today" : days === 7 ? "7d" : "30d";
      const md = await invoke<string>("cmd_export_daily_digest", {
        range,
        useLlm: llmEnabled,
      });
      const ok = await copyTextToClipboard(md);
      if (mountedRef.current) {
        setSyncNotice(ok ? "已复制复盘日报 Markdown" : "复制剪贴板失败");
        window.setTimeout(() => {
          if (mountedRef.current) setSyncNotice(null);
        }, 2400);
      }
    } catch (err) {
      if (mountedRef.current) setSyncNotice(`导出异常: ${String(err)}`);
    } finally {
      if (mountedRef.current) setExportingDigest(false);
    }
  };

  const totals = report?.totals;
  const trend = report?.daily_trend ?? [];
  const byAgent = report?.by_agent ?? [];
  const byProject = report?.by_project ?? [];
  const activeDayMs =
    selectedDayStartMs !== null
      ? (report?.selected_day_start_ms ?? selectedDayStartMs)
      : null;
  const activeDayLabel =
    activeDayMs !== null ? (report?.selected_day_label ?? null) : null;

  const maxTrendTokens = useMemo(
    () => Math.max(1, ...trend.map((b) => b.total_tokens)),
    [trend],
  );
  const maxAgentTokens = useMemo(
    () => Math.max(1, ...byAgent.map((a) => a.total_tokens)),
    [byAgent],
  );
  const maxProjectTokens = useMemo(
    () => Math.max(1, ...byProject.map((p) => p.total_tokens)),
    [byProject],
  );

  const billedInputSum =
    (totals?.uncached_input_tokens ?? 0) + (totals?.cache_write_tokens ?? 0);
  const rangeLabel = days === 1 ? "今日" : days === 7 ? "7 天" : "30 天";

  return (
    <div className="text-hud-sm flex h-full flex-col">
      {/* Period Selector + Rescan Trigger */}
      <div
        className="flex shrink-0 items-center justify-between px-4 py-2.5"
        style={{ borderBottom: "1px solid var(--hairline)" }}
      >
        <SlidingSegmented
          items={PERIOD_ITEMS}
          value={days}
          onChange={handleChangeDays}
        />

        <div className="flex items-center gap-1.5">
          {syncNotice && (
            <span
              className="text-hud-xs max-w-[140px] truncate"
              style={{ color: "var(--st-done)" }}
            >
              {syncNotice}
            </span>
          )}
          <HudTooltip content="汇总会话进展与 Token 算力并复制复盘日报 Markdown" placement="bottom">
            <button
              type="button"
              disabled={exportingDigest}
              onClick={() => void handleExportDigest()}
              className="hud-btn text-hud-xs inline-flex h-7 cursor-pointer items-center gap-1.5 rounded px-2.5 disabled:opacity-45"
              style={{
                background: "var(--well)",
                border: "1px solid var(--hairline)",
                color: "var(--ink-2)",
              }}
            >
              <CopyIcon size={11} />
              <span>{exportingDigest ? "生成中" : "导出日报"}</span>
            </button>
          </HudTooltip>
          <HudTooltip
            content={
              isMacOS()
                ? "立即增量扫描本机各平台会话日志"
                : "立即增量扫描本机与 WSL2 各平台会话日志"
            }
            placement="bottom"
          >
            <button
              type="button"
              disabled={syncing}
              onClick={() => void handleRescan()}
              className="hud-btn text-hud-xs inline-flex h-7 cursor-pointer items-center gap-1.5 rounded px-2.5 disabled:opacity-45"
              style={{
                background: "var(--well)",
                border: "1px solid var(--hairline)",
                color: "var(--ink-2)",
              }}
            >
              <span className={syncing ? "animate-spin" : ""}>
                <RefreshIcon size={12} />
              </span>
              <span>{syncing ? "对账中..." : "同步日志"}</span>
            </button>
          </HudTooltip>
        </div>
      </div>

      {/* Main Scrollable Telemetry Body */}
      <div className="hud-scroller min-h-0 flex-1">
        {/* Rolling 5h Quota & Burn-Rate Tactical Radar (v0.5 M2) */}
        <div
          className="px-4 py-3"
          style={{ borderBottom: "1px solid var(--hairline)" }}
        >
          <QuotaRadarCard
            liveSignal={liveSignal}
            settings={settings}
            onSettingsChange={onSettingsChange}
          />
        </div>

        {/* Active Single-Day Drill-Down Banner */}
        {activeDayMs !== null && activeDayLabel && (
          <div
            className="text-hud-xs flex items-center justify-between gap-2 px-4 py-2"
            style={{
              background: "var(--st-running-soft)",
              borderBottom: "1px solid var(--st-running-border)",
            }}
          >
            <span className="font-mono-tabular font-medium" style={{ color: "var(--ink)" }}>
              正在查看 {activeDayLabel} ({formatWeekdayZh(activeDayMs)}) 单日明细
            </span>
            <button
              type="button"
              onClick={() => setSelectedDayStartMs(null)}
              className="hud-btn text-hud-xs cursor-pointer rounded px-2.5 py-0.5"
              style={{
                background: "var(--shell-solid)",
                border: "1px solid var(--hairline)",
                color: "var(--ink)",
              }}
            >
              返回{rangeLabel}汇总 (Esc)
            </button>
          </div>
        )}

        {/* 3-Column Instrument Readout */}
        <section
          className="grid grid-cols-3"
          style={{ borderBottom: "1px solid var(--hairline)" }}
        >
          <HudTooltip
            className="w-full"
            placement="bottom"
            content={
              <div className="font-mono-tabular text-hud-2xs space-y-0.5">
                <div>新增输入: {(totals?.uncached_input_tokens ?? 0).toLocaleString()}</div>
                <div>缓存写入: {(totals?.cache_write_tokens ?? 0).toLocaleString()}</div>
                <div>缓存命中: {(totals?.cache_read_tokens ?? 0).toLocaleString()}</div>
                <div>模型输出: {(totals?.output_tokens ?? 0).toLocaleString()}</div>
              </div>
            }
          >
            <div
              className="hud-row-interactive w-full px-3.5 py-3"
              style={{ borderRight: "1px solid var(--hairline)" }}
            >
              <div className="text-hud-xs" style={{ color: "var(--ink-3)" }}>
                {activeDayLabel ? `${activeDayLabel} 消耗` : "总消耗 Token"}
              </div>
              <div
                className="font-mono-tabular text-hud-kpi mt-1 font-semibold tracking-tight"
                style={{ color: "var(--ink)" }}
              >
                {formatTokenCompact(
                  totals?.total_tokens ?? 0,
                  totals?.has_estimated,
                )}
              </div>
              <div
                className="font-mono-tabular text-hud-2xs mt-1 truncate"
                style={{ color: "var(--ink-3)" }}
              >
                入 {formatTokenCompact(billedInputSum)} · 缓{" "}
                {formatTokenCompact(totals?.cache_read_tokens ?? 0)} · 出{" "}
                {formatTokenCompact(totals?.output_tokens ?? 0)}
              </div>
            </div>
          </HudTooltip>

          <div
            className="hud-row-interactive px-3.5 py-3"
            style={{ borderRight: "1px solid var(--hairline)" }}
          >
            <div className="text-hud-xs" style={{ color: "var(--ink-3)" }}>
              缓存命中率
            </div>
            <div
              className="font-mono-tabular text-hud-kpi mt-1 font-semibold tracking-tight"
              style={{
                color:
                  (totals?.cache_hit_pct ?? 0) >= 70
                    ? "var(--st-done)"
                    : "var(--ink)",
              }}
            >
              {(totals?.cache_hit_pct ?? 0).toFixed(1)}%
            </div>
            <div
              className="font-mono-tabular text-hud-2xs mt-1 truncate"
              style={{ color: "var(--ink-3)" }}
            >
              {totals?.turn_count ?? 0} 轮调用
            </div>
          </div>

          <HudTooltip
            className="w-full"
            placement="bottom"
            content="按公开官方 API Token 单价折算（可在 ~/.tracka/pricing.json 自定义）"
          >
            <div className="hud-row-interactive w-full px-3.5 py-3">
              <div className="text-hud-xs" style={{ color: "var(--ink-3)" }}>
                等效 API 参考
              </div>
              <div
                className="font-mono-tabular text-hud-kpi mt-1 font-semibold tracking-tight"
                style={{ color: "var(--ink)" }}
              >
                {totals?.has_estimated ? "~" : ""}
                {formatUsdCompact(totals?.estimated_cost_usd ?? 0)}
              </div>
              <div
                className="text-hud-2xs mt-1 truncate"
                style={{ color: "var(--ink-3)" }}
              >
                公开单价折算
              </div>
            </div>
          </HudTooltip>
        </section>

        {/* Interactive Daily Geometric Trend Bars (Hover HUD + Click-to-Drill-Down) */}
        <section
          className="px-4 py-3"
          style={{ borderBottom: "1px solid var(--hairline)" }}
        >
          <div className="text-hud-xs mb-2 flex items-center justify-between">
            <span style={{ color: "var(--ink-3)" }}>
              {trend.length > 7 ? "近 30 天日消耗分布" : "近 7 天日消耗分布"}
              <span className="ml-1.5 opacity-80">· 点击柱子查单日</span>
            </span>
            <span
              className="font-mono-tabular"
              style={{ color: "var(--ink-3)" }}
            >
              峰值{" "}
              {formatTokenCompact(
                maxTrendTokens === 1 && trend.every((b) => b.total_tokens === 0)
                  ? 0
                  : maxTrendTokens,
              )}
            </span>
          </div>

          <div
            className="flex h-16 items-end gap-[3px]"
            onMouseLeave={() => setHoveredDayStartMs(null)}
          >
            {trend.map((b, idx) => {
              const isToday = idx === trend.length - 1;
              const isSelected = activeDayMs === b.day_start_ms;
              const isHovered = hoveredDayStartMs === b.day_start_ms;
              const anyHovered = hoveredDayStartMs !== null;
              const inSelectedRange =
                activeDayMs !== null
                  ? isSelected
                  : days === 1
                    ? isToday
                    : idx >= trend.length - days;
              const ratio =
                b.total_tokens > 0
                  ? Math.max(0.1, b.total_tokens / maxTrendTokens)
                  : 0;
              const heightPct = Math.round(ratio * 100);

              const barBg =
                b.total_tokens === 0
                  ? isSelected
                    ? "var(--st-running)"
                    : "var(--hairline)"
                  : isSelected
                    ? "var(--st-running)"
                    : isToday
                      ? "var(--st-running)"
                      : inSelectedRange
                        ? "var(--accent)"
                        : "var(--ink-3)";

              const barOpacity = isSelected || isHovered
                ? 1
                : anyHovered
                  ? b.total_tokens === 0
                    ? 0.35
                    : 0.42
                  : b.total_tokens === 0
                    ? 0.55
                    : inSelectedRange
                      ? 0.88
                      : 0.36;

              return (
                <HudTooltip
                  key={b.day_start_ms}
                  delayMs={0}
                  placement="top"
                  className="h-full flex-1"
                  content={
                    <DailyBarTooltipBody bucket={b} isSelected={isSelected} />
                  }
                >
                  <button
                    type="button"
                    onMouseEnter={() => setHoveredDayStartMs(b.day_start_ms)}
                    onClick={() => handleClickDayBar(b)}
                    aria-label={`查看 ${b.day_label} 用量明细`}
                    aria-pressed={isSelected}
                    className="usage-bar-col relative flex h-full w-full cursor-pointer flex-col items-center justify-end focus:outline-none"
                  >
                    {isSelected && (
                      <span
                        aria-hidden="true"
                        className="mb-1 h-1 w-1 rounded-full"
                        style={{ background: "var(--st-running)" }}
                      />
                    )}
                    <div
                      className="usage-bar-fill w-full rounded-t-[2px]"
                      style={{
                        height: b.total_tokens > 0 ? `${heightPct}%` : "3px",
                        background: barBg,
                        opacity: barOpacity,
                        boxShadow: isSelected
                          ? "0 0 0 1px var(--st-running), 0 0 10px var(--st-running-soft)"
                          : isHovered
                            ? "0 0 0 1px var(--rim)"
                            : "none",
                      }}
                    />
                  </button>
                </HudTooltip>
              );
            })}
          </div>

          {trend.length > 0 && (
            <div
              className="font-mono-tabular text-hud-2xs mt-1.5 flex items-center justify-between"
              style={{ color: "var(--ink-3)" }}
            >
              <span>{trend[0].day_label}</span>
              {trend.length >= 7 && (
                <span>{trend[Math.floor(trend.length / 2)].day_label}</span>
              )}
              <span style={{ color: "var(--ink-2)" }}>
                {trend[trend.length - 1].day_label} (今日)
              </span>
            </div>
          )}
        </section>

        <div className="usage-split-grid">
          {/* Dimension 1: By Agent Platform */}
          <section
            className="px-4 py-3"
            style={{ borderBottom: "1px solid var(--hairline)" }}
          >
            <div className="mb-2 flex items-center justify-between">
              <h2
                className="text-hud-xs font-medium tracking-wide"
                style={{ color: "var(--ink-3)" }}
              >
                按 Agent 平台{activeDayLabel ? ` · ${activeDayLabel}` : ""}
              </h2>
              <span
                className="font-mono-tabular text-hud-2xs"
                style={{ color: "var(--ink-3)" }}
              >
                缓存效率 · 参考成本 · 总量
              </span>
            </div>

            {byAgent.length === 0 ? (
              <p className="text-hud-sm py-3 text-center" style={{ color: "var(--ink-3)" }}>
                {activeDayLabel
                  ? `${activeDayLabel} 当日无 Token 消耗记录`
                  : "所选时间窗内暂无 Token 记录"}
              </p>
            ) : (
              <div className="space-y-1.5">
                {byAgent.map((row) => {
                  const key = agentKey(row.agent);
                  const barPct = Math.max(
                    2,
                    Math.round((row.total_tokens / maxAgentTokens) * 100),
                  );
                  return (
                    <HudTooltip
                      key={key}
                      className="w-full"
                      placement="top"
                      content={
                        <div className="font-mono-tabular text-hud-2xs space-y-0.5">
                          <div className="font-semibold">{formatAgentLabel(row.agent)} · {row.turn_count} 轮</div>
                          <div>
                            入 {formatTokenCompact(row.uncached_input_tokens + row.cache_write_tokens)} ·
                            缓 {formatTokenCompact(row.cache_read_tokens)} ·
                            出 {formatTokenCompact(row.output_tokens)}
                          </div>
                        </div>
                      }
                    >
                      <div className="hud-row-interactive group w-full space-y-1.5 rounded-md px-2 py-1.5">
                        <div className="text-hud-sm flex items-center justify-between gap-2">
                          <div className="flex min-w-0 items-center gap-1.5">
                            <AgentLogo agent={row.agent} size={15} />
                            <span
                              className="truncate font-medium"
                              style={{ color: "var(--ink)" }}
                            >
                              {formatAgentLabel(row.agent)}
                            </span>
                            {row.is_estimated && (
                              <span
                                className="font-mono-tabular text-hud-2xs rounded px-1.5 py-px"
                                style={{
                                  background: "var(--well)",
                                  border: "1px solid var(--hairline)",
                                  color: "var(--ink-3)",
                                }}
                              >
                                估算
                              </span>
                            )}
                          </div>

                          <div className="font-mono-tabular text-hud-xs flex shrink-0 items-center gap-2.5">
                            <span style={{ color: "var(--ink-3)" }}>
                              缓 {Math.round(row.cache_hit_pct)}%
                            </span>
                            <span style={{ color: "var(--ink-3)" }}>
                              {row.is_estimated ? "~" : ""}
                              {formatUsdCompact(row.estimated_cost_usd)}
                            </span>
                            <span
                              className="min-w-[54px] text-right font-semibold"
                              style={{ color: "var(--ink)" }}
                            >
                              {formatTokenCompact(row.total_tokens, row.is_estimated)}
                            </span>
                          </div>
                        </div>

                        <div
                          className="h-[3px] w-full overflow-hidden rounded-full"
                          style={{ background: "var(--hairline)" }}
                        >
                          <div
                            className="h-full rounded-full transition-all duration-300 group-hover:brightness-110"
                            style={{
                              width: `${barPct}%`,
                              background: "var(--st-running)",
                            }}
                          />
                        </div>
                      </div>
                    </HudTooltip>
                  );
                })}
              </div>
            )}
          </section>

          {/* Dimension 2: By Project Repository (Click to jump to History filtered by project) */}
          <section className="px-4 py-3">
            <div className="mb-2 flex items-center justify-between">
              <h2
                className="text-hud-xs font-medium tracking-wide"
                style={{ color: "var(--ink-3)" }}
              >
                按项目仓库归因{activeDayLabel ? ` · ${activeDayLabel}` : ""}
              </h2>
              <span
                className="font-mono-tabular text-hud-2xs"
                style={{ color: "var(--ink-3)" }}
              >
                Top {Math.min(byProject.length, 12)}
                {onSelectProjectHistory ? " · 点击查历史" : ""}
              </span>
            </div>

            {byProject.length === 0 ? (
              <p className="text-hud-sm py-3 text-center" style={{ color: "var(--ink-3)" }}>
                {activeDayLabel
                  ? `${activeDayLabel} 当日无项目归因数据`
                  : "暂无项目归因数据"}
              </p>
            ) : (
              <div className="space-y-1.5">
                {byProject.slice(0, 12).map((proj) => {
                  const barPct = Math.max(
                    2,
                    Math.round((proj.total_tokens / maxProjectTokens) * 100),
                  );
                  const cleanName = proj.workspace_path
                    ? proj.workspace_path
                        .replace(/\\/g, "/")
                        .replace(/\/+$/, "")
                        .split("/")
                        .pop() || proj.project_name
                    : proj.project_name.replace(/\s+\([^)]*\)$/, "");
                  return (
                    <HudTooltip
                      key={proj.project_name}
                      className="w-full"
                      placement="top"
                      content={
                        <div className="text-hud-2xs space-y-0.5">
                          <div className="font-mono-tabular break-all">
                            {proj.workspace_path ?? proj.project_name}
                          </div>
                          {onSelectProjectHistory && (
                            <div style={{ color: "var(--accent)" }}>
                              点击跳转历史记录并筛选该项目
                            </div>
                          )}
                        </div>
                      }
                    >
                      <button
                        type="button"
                        onClick={() => onSelectProjectHistory?.(cleanName)}
                        className="hud-row-interactive group w-full cursor-pointer space-y-1.5 rounded-md px-2 py-1.5 text-left"
                      >
                        <div className="text-hud-sm flex items-center justify-between gap-2">
                          <div className="flex min-w-0 items-center gap-1.5">
                            <span
                              className="truncate font-medium"
                              style={{ color: "var(--ink)" }}
                            >
                              {proj.project_name}
                            </span>
                            <span
                              className="font-mono-tabular text-hud-2xs shrink-0"
                              style={{ color: "var(--ink-3)" }}
                            >
                              {proj.turn_count} 轮
                            </span>
                            {onSelectProjectHistory && (
                              <span
                                className="opacity-0 transition-opacity group-hover:opacity-80"
                                style={{ color: "var(--accent)" }}
                              >
                                <JumpIcon size={10} />
                              </span>
                            )}
                          </div>

                          <div className="font-mono-tabular text-hud-xs flex shrink-0 items-center gap-2.5">
                            <span style={{ color: "var(--ink-3)" }}>
                              缓 {Math.round(proj.cache_hit_pct)}%
                            </span>
                            <span style={{ color: "var(--ink-3)" }}>
                              {proj.is_estimated ? "~" : ""}
                              {formatUsdCompact(proj.estimated_cost_usd)}
                            </span>
                            <span
                              className="min-w-[54px] text-right font-semibold"
                              style={{ color: "var(--ink)" }}
                            >
                              {formatTokenCompact(proj.total_tokens, proj.is_estimated)}
                            </span>
                          </div>
                        </div>

                        <div
                          className="h-[2.5px] w-full overflow-hidden rounded-full"
                          style={{ background: "var(--hairline)" }}
                        >
                          <div
                            className="h-full rounded-full transition-all duration-300 group-hover:opacity-100"
                            style={{
                              width: `${barPct}%`,
                              background: "var(--accent)",
                              opacity: 0.78,
                            }}
                          />
                        </div>
                      </button>
                    </HudTooltip>
                  );
                })}
              </div>
            )}
          </section>
        </div>

        <p
          className="text-hud-2xs mx-4 mb-3 mt-1 pt-2.5"
          style={{
            borderTop: "1px solid var(--hairline)",
            color: "var(--ink-3)",
          }}
        >
          本地增量对账 · 0 网页爬虫 · 可通过 ~/.tracka/pricing.json 覆盖单价
        </p>
      </div>
    </div>
  );
}
