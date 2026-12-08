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

interface RawHookEnvelope {
  agent: string | { custom: string };
  raw_event_name: string;
  environment: { type: string; distro?: string };
  cwd: string | null;
  client_pid: number;
  captured_at_ms: number;
}

function formatAgent(agent: RawHookEnvelope["agent"]): string {
  if (typeof agent === "string") {
    return agent;
  }
  return agent.custom ?? "custom";
}

function PillWindow({
  stats,
  eventCount,
}: {
  stats: IngestStatsSnapshot | null;
  eventCount: number;
}) {
  const handleToggleDrawer = () => {
    void invoke("cmd_toggle_drawer");
  };

  return (
    <div className="h-screen w-screen p-0.5">
      <div
        data-tauri-drag-region
        className="flex h-full w-full items-center justify-between rounded-full border border-slate-700/80 bg-slate-900/95 px-3 text-xs text-slate-100 shadow-lg backdrop-blur-md"
      >
        <div
          data-tauri-drag-region
          className="flex items-center gap-2 font-medium tracking-tight"
        >
          <span className="inline-block h-2.5 w-2.5 rounded-full bg-emerald-400 shadow-[0_0_8px_rgba(52,211,153,0.8)]" />
          <span data-tauri-drag-region>TrackA</span>
          <span className="rounded-full bg-slate-800 px-1.5 py-0.5 text-[11px] text-slate-300">
            {stats ? `:${stats.port}` : "init"}
          </span>
        </div>

        <button
          type="button"
          onClick={handleToggleDrawer}
          className="cursor-pointer rounded-full bg-emerald-500/20 px-2.5 py-0.5 text-[11px] font-semibold text-emerald-300 transition hover:bg-emerald-500/30"
          title="Toggle TrackA Session Drawer"
        >
          {eventCount} events
        </button>
      </div>
    </div>
  );
}

function DrawerWindow({
  stats,
  events,
}: {
  stats: IngestStatsSnapshot | null;
  events: RawHookEnvelope[];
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
              TrackA · Session Radar (Phase 0 Bus)
            </h1>
            <p className="text-[11px] text-slate-400">
              {stats
                ? `Loopback ${stats.host}:${stats.port} · PID ${stats.daemon_pid}`
                : "Connecting to local ingest daemon..."}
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
          {events.length === 0 ? (
            <div className="flex h-full flex-col items-center justify-center text-center text-xs text-slate-400">
              <p className="font-medium text-slate-300">
                Ready to receive zero-side-effect agent hooks
              </p>
              <p className="mt-1 text-[11px] text-slate-500">
                Run `tracka-hook emit --agent claude_code --event SessionStart`
              </p>
            </div>
          ) : (
            [...events].reverse().map((ev, idx) => (
              <div
                key={`${ev.captured_at_ms}-${ev.client_pid}-${idx}`}
                className="rounded-xl border border-slate-800 bg-slate-800/50 p-2.5 text-xs"
              >
                <div className="flex items-center justify-between">
                  <span className="rounded bg-emerald-500/15 px-1.5 py-0.5 font-mono text-[11px] text-emerald-300">
                    {formatAgent(ev.agent)}
                  </span>
                  <span className="font-mono text-[11px] text-amber-300">
                    {ev.raw_event_name}
                  </span>
                </div>
                <div className="mt-1.5 truncate text-[11px] text-slate-400">
                  {ev.cwd ?? "(no cwd)"}
                </div>
                <div className="mt-1 flex items-center justify-between text-[10px] text-slate-500">
                  <span>
                    {ev.environment.type === "wsl"
                      ? `WSL:${ev.environment.distro ?? ""}`
                      : ev.environment.type}
                  </span>
                  <span>
                    {new Date(ev.captured_at_ms).toLocaleTimeString()}
                  </span>
                </div>
              </div>
            ))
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
  const [events, setEvents] = useState<RawHookEnvelope[]>([]);

  useEffect(() => {
    void invoke<IngestStatsSnapshot | null>("cmd_get_ingest_status").then(
      (res) => {
        if (res) setStats(res);
      },
    );
    void invoke<RawHookEnvelope[]>("cmd_get_recent_events").then((list) => {
      if (list) setEvents(list);
    });

    const unlistenPromise = listen<RawHookEnvelope>("hook:event", (event) => {
      setEvents((prev) => [...prev.slice(-199), event.payload]);
      setStats((prev) =>
        prev
          ? { ...prev, events_accepted: prev.events_accepted + 1 }
          : prev,
      );
    });

    return () => {
      void unlistenPromise.then((unlisten) => unlisten());
    };
  }, []);

  if (windowKind === "drawer") {
    return <DrawerWindow stats={stats} events={events} />;
  }

  return <PillWindow stats={stats} eventCount={events.length} />;
}
