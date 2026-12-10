import { useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import {
  agentKey,
  formatAgentLabel,
  formatTokenCompact,
  formatUsdCompact,
  type UsageReportPayload,
} from "../types";
import { AgentLogo, CopyIcon, RefreshIcon } from "./Icons";
import { copyTextToClipboard } from "../utils/clipboard";
import { isMacOS } from "../utils/platform";

type WindowDays = 1 | 7 | 30;

export function UsageAnalyticsView({
  liveSignal,
  llmEnabled = false,
  onReportLoaded,
}: {
  liveSignal: number;
  llmEnabled?: boolean;
  onReportLoaded?: (report: UsageReportPayload) => void;
}) {
  const [days, setDays] = useState<WindowDays>(1);
  const [report, setReport] = useState<UsageReportPayload | null>(null);
  const [syncing, setSyncing] = useState(false);
  const [exportingDigest, setExportingDigest] = useState(false);
  const [syncNotice, setSyncNotice] = useState<string | null>(null);
  const requestSeqRef = useRef(0);
  const daysRef = useRef<WindowDays>(1);
  const mountedRef = useRef(true);

  useEffect(() => {
    daysRef.current = days;
  }, [days]);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const loadReport = async (targetDays: WindowDays) => {
    const seq = ++requestSeqRef.current;
    try {
      const data = await invoke<UsageReportPayload>("cmd_get_usage_report", {
        days: targetDays,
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
    void loadReport(days);
  }, [days, liveSignal]);

  const handleRescan = async () => {
    setSyncing(true);
    setSyncNotice(null);
    try {
      const count = await invoke<number>("cmd_rescan_usage_logs");
      if (!mountedRef.current) return;
      await loadReport(daysRef.current);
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

  return (
    <div className="flex h-full flex-col text-[12px]">
      {/* Period Selector + Rescan Trigger */}
      <div
        className="flex shrink-0 items-center justify-between px-3.5 py-2"
        style={{ borderBottom: "1px solid var(--hairline)" }}
      >
        <div
          className="flex rounded-md p-0.5 text-[11px]"
          style={{
            background: "var(--well)",
            border: "1px solid var(--hairline)",
          }}
        >
          {(
            [
              [1, "今日"],
              [7, "7 天"],
              [30, "30 天"],
            ] as [WindowDays, string][]
          ).map(([d, label]) => {
            const active = days === d;
            return (
              <button
                key={d}
                type="button"
                onClick={() => setDays(d)}
                className="h-6 cursor-pointer rounded px-2.5 transition-colors"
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

        <div className="flex items-center gap-1.5">
          {syncNotice && (
            <span
              className="max-w-[120px] truncate text-[10.5px]"
              style={{ color: "var(--st-done)" }}
            >
              {syncNotice}
            </span>
          )}
          <button
            type="button"
            disabled={exportingDigest}
            onClick={() => void handleExportDigest()}
            className="inline-flex h-6 cursor-pointer items-center gap-1 rounded px-2 text-[11px] transition-colors hover:bg-[var(--hover)] disabled:opacity-45"
            style={{
              background: "var(--well)",
              border: "1px solid var(--hairline)",
              color: "var(--ink-2)",
            }}
            title="汇总会话进展与 Token 算力并复制复盘日报 Markdown"
          >
            <CopyIcon size={10} />
            <span>{exportingDigest ? "生成中" : "导出日报"}</span>
          </button>
          <button
            type="button"
            disabled={syncing}
            onClick={() => void handleRescan()}
            className="inline-flex h-6 cursor-pointer items-center gap-1 rounded px-2 text-[11px] transition-colors hover:bg-[var(--hover)] disabled:opacity-45"
            style={{
              background: "var(--well)",
              border: "1px solid var(--hairline)",
              color: "var(--ink-2)",
            }}
            title={
              isMacOS()
                ? "立即增量扫描本机各平台会话日志"
                : "立即增量扫描本机与 WSL2 各平台会话日志"
            }
          >
            <RefreshIcon size={11} />
            <span>{syncing ? "对账中..." : "同步日志"}</span>
          </button>
        </div>
      </div>

      {/* Main Scrollable Telemetry Body */}
      <div className="hud-scroller min-h-0 flex-1">
        {/* 3-Column Instrument Readout */}
        <section
          className="grid grid-cols-3"
          style={{ borderBottom: "1px solid var(--hairline)" }}
        >
          <div
            className="px-3 py-2.5"
            style={{ borderRight: "1px solid var(--hairline)" }}
          >
            <div className="text-[10.5px]" style={{ color: "var(--ink-3)" }}>
              总消耗 Token
            </div>
            <div
              className="font-mono-tabular mt-0.5 text-[16px] font-semibold tracking-tight"
              style={{ color: "var(--ink)" }}
            >
              {formatTokenCompact(
                totals?.total_tokens ?? 0,
                totals?.has_estimated,
              )}
            </div>
            <div
              className="font-mono-tabular mt-0.5 truncate text-[9.5px]"
              style={{ color: "var(--ink-3)" }}
              title={`新增输入 ${billedInputSum.toLocaleString()} · 缓存命中 ${(totals?.cache_read_tokens ?? 0).toLocaleString()} · 输出 ${(totals?.output_tokens ?? 0).toLocaleString()}`}
            >
              入 {formatTokenCompact(billedInputSum)} · 缓{" "}
              {formatTokenCompact(totals?.cache_read_tokens ?? 0)} · 出{" "}
              {formatTokenCompact(totals?.output_tokens ?? 0)}
            </div>
          </div>

          <div
            className="px-3 py-2.5"
            style={{ borderRight: "1px solid var(--hairline)" }}
          >
            <div className="text-[10.5px]" style={{ color: "var(--ink-3)" }}>
              缓存命中率
            </div>
            <div
              className="font-mono-tabular mt-0.5 text-[16px] font-semibold tracking-tight"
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
              className="font-mono-tabular mt-0.5 truncate text-[9.5px]"
              style={{ color: "var(--ink-3)" }}
            >
              {totals?.turn_count ?? 0} 轮调用
            </div>
          </div>

          <div className="px-3 py-2.5">
            <div className="text-[10.5px]" style={{ color: "var(--ink-3)" }}>
              等效 API 参考
            </div>
            <div
              className="font-mono-tabular mt-0.5 text-[16px] font-semibold tracking-tight"
              style={{ color: "var(--ink)" }}
            >
              {totals?.has_estimated ? "~" : ""}
              {formatUsdCompact(totals?.estimated_cost_usd ?? 0)}
            </div>
            <div
              className="mt-0.5 truncate text-[9.5px]"
              style={{ color: "var(--ink-3)" }}
              title="按公开官方 API Token 单价折算（可在 ~/.tracka/pricing.json 自定义）"
            >
              公开单价折算
            </div>
          </div>
        </section>

        {/* Daily Geometric Trend Bars */}
        <section
          className="px-3.5 py-2.5"
          style={{ borderBottom: "1px solid var(--hairline)" }}
        >
          <div className="mb-2 flex items-center justify-between text-[10.5px]">
            <span style={{ color: "var(--ink-3)" }}>
              {trend.length > 7 ? "近 30 天日消耗分布" : "近 7 天日消耗分布"}
            </span>
            <span
              className="font-mono-tabular"
              style={{ color: "var(--ink-3)" }}
            >
              峰值 {formatTokenCompact(maxTrendTokens === 1 && trend.every((b) => b.total_tokens === 0) ? 0 : maxTrendTokens)}
            </span>
          </div>

          <div className="flex h-14 items-end gap-[3px]">
            {trend.map((b, idx) => {
              const isToday = idx === trend.length - 1;
              const inSelectedRange =
                days === 1 ? isToday : idx >= trend.length - days;
              const ratio =
                b.total_tokens > 0 ? Math.max(0.08, b.total_tokens / maxTrendTokens) : 0;
              const heightPct = Math.round(ratio * 100);

              return (
                <div
                  key={b.day_start_ms}
                  className="group flex h-full flex-1 flex-col justify-end"
                  title={`${b.day_label} · 总计 ${formatTokenCompact(b.total_tokens)} tok (入 ${formatTokenCompact(b.uncached_input_tokens)} / 缓 ${formatTokenCompact(b.cache_read_tokens)} / 出 ${formatTokenCompact(b.output_tokens)}) · ${formatUsdCompact(b.estimated_cost_usd)}`}
                >
                  <div
                    className="w-full rounded-t-[1.5px] transition-all duration-150 group-hover:opacity-100"
                    style={{
                      height: b.total_tokens > 0 ? `${heightPct}%` : "2px",
                      background:
                        b.total_tokens === 0
                          ? "var(--hairline)"
                          : isToday
                            ? "var(--st-running)"
                            : inSelectedRange
                              ? "var(--accent)"
                              : "var(--ink-3)",
                      opacity: b.total_tokens === 0 ? 0.6 : inSelectedRange ? 0.9 : 0.35,
                    }}
                  />
                </div>
              );
            })}
          </div>

          {trend.length > 0 && (
            <div
              className="font-mono-tabular mt-1 flex items-center justify-between text-[9.5px]"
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

        {/* Dimension 1: By Agent Platform */}
        <section
          className="px-3.5 py-2.5"
          style={{ borderBottom: "1px solid var(--hairline)" }}
        >
          <div className="mb-1.5 flex items-center justify-between">
            <h2
              className="text-[11px] font-medium tracking-wide"
              style={{ color: "var(--ink-3)" }}
            >
              按 Agent 平台
            </h2>
            <span
              className="font-mono-tabular text-[10px]"
              style={{ color: "var(--ink-3)" }}
            >
              缓存效率 · 参考成本 · 总量
            </span>
          </div>

          {byAgent.length === 0 ? (
            <p className="py-3 text-center text-[11.5px]" style={{ color: "var(--ink-3)" }}>
              所选时间窗内暂无 Token 记录
            </p>
          ) : (
            <div className="space-y-2">
              {byAgent.map((row) => {
                const key = agentKey(row.agent);
                const barPct = Math.max(
                  2,
                  Math.round((row.total_tokens / maxAgentTokens) * 100),
                );
                return (
                  <div key={key} className="space-y-1">
                    <div className="flex items-center justify-between gap-2 text-[11.5px]">
                      <div className="flex min-w-0 items-center gap-1.5">
                        <AgentLogo agent={row.agent} size={14} />
                        <span
                          className="truncate font-medium"
                          style={{ color: "var(--ink)" }}
                        >
                          {formatAgentLabel(row.agent)}
                        </span>
                        {row.is_estimated && (
                          <span
                            className="font-mono-tabular rounded px-1 py-px text-[9.5px]"
                            style={{
                              background: "var(--well)",
                              border: "1px solid var(--hairline)",
                              color: "var(--ink-3)",
                            }}
                            title="该平台本地未暴露原始账单字段，按字节启发式估算"
                          >
                            估算
                          </span>
                        )}
                      </div>

                      <div className="font-mono-tabular flex shrink-0 items-center gap-2 text-[11px]">
                        <span style={{ color: "var(--ink-3)" }}>
                          缓 {Math.round(row.cache_hit_pct)}%
                        </span>
                        <span style={{ color: "var(--ink-3)" }}>
                          {row.is_estimated ? "~" : ""}
                          {formatUsdCompact(row.estimated_cost_usd)}
                        </span>
                        <span
                          className="min-w-[48px] text-right font-semibold"
                          style={{ color: "var(--ink)" }}
                        >
                          {formatTokenCompact(row.total_tokens, row.is_estimated)}
                        </span>
                      </div>
                    </div>

                    <div
                      className="h-[2.5px] w-full overflow-hidden rounded-full"
                      style={{ background: "var(--hairline)" }}
                    >
                      <div
                        className="h-full rounded-full transition-all duration-200"
                        style={{
                          width: `${barPct}%`,
                          background: "var(--st-running)",
                        }}
                      />
                    </div>
                  </div>
                );
              })}
            </div>
          )}
        </section>

        {/* Dimension 2: By Project Repository */}
        <section className="px-3.5 py-2.5">
          <div className="mb-1.5 flex items-center justify-between">
            <h2
              className="text-[11px] font-medium tracking-wide"
              style={{ color: "var(--ink-3)" }}
            >
              按项目仓库归因
            </h2>
            <span
              className="font-mono-tabular text-[10px]"
              style={{ color: "var(--ink-3)" }}
            >
              Top {Math.min(byProject.length, 12)}
            </span>
          </div>

          {byProject.length === 0 ? (
            <p className="py-3 text-center text-[11.5px]" style={{ color: "var(--ink-3)" }}>
              暂无项目归因数据
            </p>
          ) : (
            <div className="space-y-2">
              {byProject.slice(0, 12).map((proj) => {
                const barPct = Math.max(
                  2,
                  Math.round((proj.total_tokens / maxProjectTokens) * 100),
                );
                return (
                  <div
                    key={proj.project_name}
                    className="space-y-1"
                    title={proj.workspace_path ?? proj.project_name}
                  >
                    <div className="flex items-center justify-between gap-2 text-[11.5px]">
                      <div className="flex min-w-0 items-center gap-1.5">
                        <span
                          className="truncate font-medium"
                          style={{ color: "var(--ink)" }}
                        >
                          {proj.project_name}
                        </span>
                        <span
                          className="font-mono-tabular shrink-0 text-[10.5px]"
                          style={{ color: "var(--ink-3)" }}
                        >
                          {proj.turn_count} 轮
                        </span>
                      </div>

                      <div className="font-mono-tabular flex shrink-0 items-center gap-2 text-[11px]">
                        <span style={{ color: "var(--ink-3)" }}>
                          缓 {Math.round(proj.cache_hit_pct)}%
                        </span>
                        <span style={{ color: "var(--ink-3)" }}>
                          {proj.is_estimated ? "~" : ""}
                          {formatUsdCompact(proj.estimated_cost_usd)}
                        </span>
                        <span
                          className="min-w-[48px] text-right font-semibold"
                          style={{ color: "var(--ink)" }}
                        >
                          {formatTokenCompact(proj.total_tokens, proj.is_estimated)}
                        </span>
                      </div>
                    </div>

                    <div
                      className="h-[2px] w-full overflow-hidden rounded-full"
                      style={{ background: "var(--hairline)" }}
                    >
                      <div
                        className="h-full rounded-full transition-all duration-200"
                        style={{
                          width: `${barPct}%`,
                          background: "var(--accent)",
                          opacity: 0.78,
                        }}
                      />
                    </div>
                  </div>
                );
              })}
            </div>
          )}

          <p
            className="mt-3 pt-2 text-[10px]"
            style={{
              borderTop: "1px solid var(--hairline)",
              color: "var(--ink-3)",
            }}
          >
            本地增量对账 · 0 网页爬虫 · 可通过 ~/.tracka/pricing.json 覆盖单价
          </p>
        </section>
      </div>
    </div>
  );
}
