import { invoke } from "@tauri-apps/api/core";
import type {
  AppSettings,
  IngestStatsSnapshot,
  SessionSummaryCounts,
} from "../types";

export function PillView({
  stats,
  counts,
  settings,
}: {
  stats: IngestStatsSnapshot | null;
  counts: SessionSummaryCounts;
  settings: AppSettings;
}) {
  const urgentCount = counts.waiting_action + counts.error;
  const hasUrgent = urgentCount > 0;
  const hasError = counts.error > 0;

  const handleMouseUp = () => {
    void invoke("cmd_snap_pill_position");
  };

  return (
    <div className="h-screen w-screen p-0.5" onMouseUp={handleMouseUp}>
      <div
        data-tauri-drag-region
        className={`group flex h-full w-full items-center justify-between rounded-full border px-2.5 text-xs text-slate-100 shadow-[0_6px_20px_rgba(0,0,0,0.45)] backdrop-blur-md transition-colors ${
          hasError
            ? "border-rose-400/85 bg-slate-950/95 shadow-rose-500/25"
            : hasUrgent
              ? "border-amber-400/85 bg-slate-950/95 shadow-amber-500/25"
              : "border-slate-500/70 bg-slate-950/95"
        }`}
      >
        <div
          data-tauri-drag-region
          className="flex items-center gap-2 font-medium tracking-tight"
        >
          <span
            className={`inline-block h-2.5 w-2.5 rounded-full ${
              hasError
                ? "animate-pulse bg-rose-400 shadow-[0_0_8px_rgba(251,113,133,0.95)]"
                : hasUrgent
                  ? "animate-pulse bg-amber-400 shadow-[0_0_8px_rgba(251,191,36,0.95)]"
                  : counts.running > 0
                    ? "animate-pulse bg-emerald-400 shadow-[0_0_8px_rgba(52,211,153,0.85)]"
                    : counts.completed_unread > 0
                      ? "bg-sky-400 shadow-[0_0_8px_rgba(56,189,248,0.8)]"
                      : "bg-slate-500"
            }`}
          />
          <span data-tauri-drag-region className="text-[12px] font-semibold">
            TrackA
          </span>
          {settings.dnd && (
            <span
              className="rounded bg-slate-800 px-1 py-0.5 text-[9px] text-slate-400"
              title="Do Not Disturb enabled"
            >
              勿扰
            </span>
          )}
        </div>

        <div className="flex items-center gap-1">
          <button
            type="button"
            onClick={() => void invoke("cmd_toggle_drawer")}
            className="flex cursor-pointer items-center gap-1.5 rounded-full bg-slate-800/90 px-2.5 py-0.5 text-[11px] font-semibold transition hover:bg-slate-700"
            title={
              stats
                ? `打开 TrackA 抽屉 (Alt+Shift+A) · :${stats.port}`
                : "打开 TrackA 抽屉 (Alt+Shift+A)"
            }
          >
            {counts.waiting_action > 0 && (
              <span className="text-amber-300">▲{counts.waiting_action}</span>
            )}
            {counts.error > 0 && (
              <span className="text-rose-300">!{counts.error}</span>
            )}
            <span className="text-emerald-300">●{counts.running}</span>
            {counts.completed_unread > 0 && (
              <span className="text-sky-300">✓{counts.completed_unread}</span>
            )}
          </button>

          <button
            type="button"
            onClick={() => void invoke("cmd_hide_pill")}
            className="hidden h-5 w-5 cursor-pointer items-center justify-center rounded-full text-[11px] text-slate-500 transition hover:bg-slate-800 hover:text-slate-200 group-hover:flex"
            title="收进系统托盘"
          >
            ×
          </button>
        </div>
      </div>
    </div>
  );
}
