import { useEffect, useMemo, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

interface IngestStatsSnapshot {
  host: string;
  port: number;
  daemon_pid: number;
  started_at_ms: number;
  events_accepted: number;
  auth_failures: number;
  malformed_requests: number;
}

interface StepItem {
  title: string;
  status: string;
}

interface SessionRecord {
  session_id: string;
  active_subagent_count: number;
  agent: string | { custom: string };
  environment: { type: string; distro?: string };
  project_name: string;
  disambiguation_index: number;
  git_branch: string | null;
  status: string;
  approval_confidence: string | null;
  status_reason: string | null;
  context: {
    goal: string | null;
    current_focus: string | null;
    steps: StepItem[];
    tool_call_count: number;
    modified_files: string[];
    last_agent_conclusion: string | null;
    user_note: string | null;
  };
  flags: {
    pinned: boolean;
    unread: boolean;
    archived: boolean;
  };
  status_changed_at_ms: number;
}

interface SessionSummaryCounts {
  waiting_action: number;
  running: number;
  completed_unread: number;
  error: number;
  total_active: number;
}

interface SessionsPayload {
  sessions: SessionRecord[];
  counts: SessionSummaryCounts;
}

function formatAgent(agent: SessionRecord["agent"]): string {
  if (typeof agent === "string") {
    switch (agent) {
      case "claude_code":
        return "Claude";
      case "antigravity":
        return "Antigravity";
      case "cursor":
        return "Cursor";
      case "codex_cli":
        return "Codex";
      case "gemini_cli":
        return "Gemini";
      default:
        return agent;
    }
  }
  return agent.custom ?? "Custom";
}

function statusBadgeStyle(status: string, confidence: string | null): string {
  if (status === "WAITING_APPROVAL" && confidence === "confirmed") {
    return "bg-amber-500/20 text-amber-300 border-amber-500/40";
  }
  if (status === "WAITING_INPUT") {
    return "bg-yellow-500/20 text-yellow-200 border-yellow-500/40";
  }
  if (status === "ERROR") {
    return "bg-rose-500/20 text-rose-300 border-rose-500/40";
  }
  if (status === "RUNNING" || status === "WAITING_APPROVAL") {
    return "bg-emerald-500/20 text-emerald-300 border-emerald-500/40";
  }
  if (status === "STALLED") {
    return "bg-purple-500/20 text-purple-300 border-purple-500/40";
  }
  if (status === "COMPLETED") {
    return "bg-sky-500/20 text-sky-300 border-sky-500/40";
  }
  return "bg-slate-700/40 text-slate-300 border-slate-600/40";
}

function PillWindow({
  stats,
  counts,
}: {
  stats: IngestStatsSnapshot | null;
  counts: SessionSummaryCounts;
}) {
  const hasUrgent = counts.waiting_action > 0 || counts.error > 0;

  return (
    <div className="h-screen w-screen p-0.5">
      <div
        data-tauri-drag-region
        className={`flex h-full w-full items-center justify-between rounded-full border px-3 text-xs text-slate-100 shadow-lg backdrop-blur-md transition ${
          hasUrgent
            ? "border-amber-400/80 bg-slate-900/95 shadow-amber-500/20"
            : "border-slate-700/80 bg-slate-900/95"
        }`}
      >
        <div
          data-tauri-drag-region
          className="flex items-center gap-2 font-medium tracking-tight"
        >
          <span
            className={`inline-block h-2.5 w-2.5 rounded-full ${
              hasUrgent
                ? "animate-pulse bg-amber-400 shadow-[0_0_8px_rgba(251,191,36,0.9)]"
                : counts.running > 0
                  ? "bg-emerald-400 shadow-[0_0_8px_rgba(52,211,153,0.8)]"
                  : "bg-slate-500"
            }`}
          />
          <span data-tauri-drag-region>TrackA</span>
        </div>

        <button
          type="button"
          onClick={() => void invoke("cmd_toggle_drawer")}
          className="flex cursor-pointer items-center gap-1.5 rounded-full bg-slate-800/90 px-2.5 py-0.5 text-[11px] font-semibold transition hover:bg-slate-700"
          title={stats ? `Loopback :${stats.port}` : "Open TrackA Drawer"}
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
      </div>
    </div>
  );
}

function DrawerWindow({
  stats,
  sessions,
}: {
  stats: IngestStatsSnapshot | null;
  sessions: SessionRecord[];
}) {
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        void invoke("cmd_hide_drawer");
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, []);

  return (
    <div className="h-screen w-screen p-1.5">
      <div className="flex h-full w-full flex-col overflow-hidden rounded-2xl border border-slate-700/80 bg-slate-900/95 text-slate-100 shadow-2xl backdrop-blur-xl">
        <header
          data-tauri-drag-region
          className="flex items-center justify-between border-b border-slate-800 px-4 py-3"
        >
          <div data-tauri-drag-region>
            <h1
              data-tauri-drag-region
              className="text-sm font-semibold tracking-tight"
            >
              TrackA · Session Radar
            </h1>
            <p className="text-[11px] text-slate-400">
              {stats
                ? `Loopback ${stats.host}:${stats.port} · ${sessions.length} active`
                : "Connecting to local engine..."}
            </p>
          </div>
          <button
            type="button"
            onClick={() => void invoke("cmd_hide_drawer")}
            className="cursor-pointer rounded-lg px-2 py-1 text-xs text-slate-400 transition hover:bg-slate-800 hover:text-slate-200"
          >
            Esc
          </button>
        </header>

        <main className="flex-1 space-y-2 overflow-y-auto p-3">
          {sessions.length === 0 ? (
            <div className="flex h-full flex-col items-center justify-center text-center text-xs text-slate-400">
              <p className="font-medium text-slate-300">No active AI sessions</p>
              <p className="mt-1 text-[11px] text-slate-500">
                Start Claude Code, Antigravity, or Cursor to see live status &
                context cards here.
              </p>
            </div>
          ) : (
            sessions.map((s) => {
              const doneSteps = s.context.steps.filter(
                (st) => st.status === "done",
              ).length;
              const totalSteps = s.context.steps.length;
              return (
                <div
                  key={s.session_id}
                  className="rounded-xl border border-slate-800 bg-slate-800/50 p-3 text-xs transition hover:border-slate-700"
                >
                  <div className="flex items-center justify-between gap-2">
                    <div className="flex min-w-0 items-center gap-1.5">
                      <span
                        className={`shrink-0 rounded border px-1.5 py-0.5 text-[10px] font-semibold ${statusBadgeStyle(s.status, s.approval_confidence)}`}
                      >
                        {s.status}
                      </span>
                      <span className="truncate font-semibold text-slate-100">
                        {s.project_name}
                        {s.disambiguation_index > 0
                          ? ` #${s.disambiguation_index}`
                          : ""}
                      </span>
                      {s.git_branch && (
                        <span className="truncate font-mono text-[10px] text-slate-400">
                          ({s.git_branch})
                        </span>
                      )}
                    </div>
                    <span className="shrink-0 rounded bg-slate-900 px-1.5 py-0.5 font-mono text-[10px] text-slate-300">
                      {formatAgent(s.agent)}
                    </span>
                  </div>

                  {s.context.goal && (
                    <p className="mt-1.5 line-clamp-2 text-[11px] text-slate-200">
                      {s.context.goal}
                    </p>
                  )}

                  {s.status_reason && (
                    <p className="mt-1 truncate text-[11px] text-amber-300/90">
                      {s.status_reason}
                    </p>
                  )}

                  <div className="mt-1.5 flex items-center justify-between text-[10px] text-slate-400">
                    {totalSteps > 0 ? (
                      <span>
                        Steps {doneSteps}/{totalSteps}
                        {s.context.current_focus
                          ? ` · ${s.context.current_focus}`
                          : ""}
                      </span>
                    ) : (
                      <span>
                        Tools: {s.context.tool_call_count} · Files:{" "}
                        {s.context.modified_files.length}
                      </span>
                    )}
                    {s.active_subagent_count > 0 && (
                      <span className="text-emerald-300">
                        +{s.active_subagent_count} subagent
                      </span>
                    )}
                  </div>

                  {s.context.last_agent_conclusion && (
                    <p className="mt-1.5 line-clamp-2 rounded bg-slate-900/60 px-2 py-1 text-[10px] text-slate-300">
                      {s.context.last_agent_conclusion}
                    </p>
                  )}

                  <div className="mt-2 flex items-center justify-end gap-1.5">
                    {s.flags.unread && (
                      <button
                        type="button"
                        onClick={() =>
                          void invoke("cmd_mark_read", {
                            sessionId: s.session_id,
                          })
                        }
                        className="cursor-pointer rounded bg-sky-500/20 px-2 py-0.5 text-[10px] text-sky-300 hover:bg-sky-500/30"
                      >
                        Mark Read
                      </button>
                    )}
                    <button
                      type="button"
                      onClick={() =>
                        void invoke("cmd_archive_session", {
                          sessionId: s.session_id,
                        })
                      }
                      className="cursor-pointer rounded bg-slate-700/60 px-2 py-0.5 text-[10px] text-slate-300 hover:bg-slate-700"
                    >
                      Archive
                    </button>
                  </div>
                </div>
              );
            })
          )}
        </main>
      </div>
    </div>
  );
}

export default function App() {
  const windowKind = useMemo(() => {
    const params = new URLSearchParams(window.location.search);
    return params.get("window") === "drawer" ? "drawer" : "pill";
  }, []);

  const [stats, setStats] = useState<IngestStatsSnapshot | null>(null);
  const [sessions, setSessions] = useState<SessionRecord[]>([]);
  const [counts, setCounts] = useState<SessionSummaryCounts>({
    waiting_action: 0,
    running: 0,
    completed_unread: 0,
    error: 0,
    total_active: 0,
  });

  useEffect(() => {
    void invoke<IngestStatsSnapshot>("cmd_get_ingest_status").then((res) => {
      if (res) setStats(res);
    });
    void invoke<SessionRecord[]>("cmd_list_sessions", {
      includeArchived: false,
    }).then((list) => {
      if (list) setSessions(list);
    });
    void invoke<SessionSummaryCounts>("cmd_get_summary_counts").then((c) => {
      if (c) setCounts(c);
    });

    const unlistenPromise = listen<SessionsPayload>(
      "sessions:updated",
      (event) => {
        setSessions(event.payload.sessions);
        setCounts(event.payload.counts);
      },
    );

    return () => {
      void unlistenPromise.then((unlisten) => unlisten());
    };
  }, []);

  if (windowKind === "drawer") {
    return <DrawerWindow stats={stats} sessions={sessions} />;
  }

  return <PillWindow stats={stats} counts={counts} />;
}
