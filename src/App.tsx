import { useEffect, useMemo, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { DrawerView } from "./components/DrawerView";
import { PillView } from "./components/PillView";
import type {
  AppSettings,
  IngestStatsSnapshot,
  SessionRecord,
  SessionSummaryCounts,
  SessionsPayload,
} from "./types";

const EMPTY_COUNTS: SessionSummaryCounts = {
  waiting_action: 0,
  running: 0,
  completed_unread: 0,
  error: 0,
  total_active: 0,
};

const DEFAULT_SETTINGS: AppSettings = {
  dnd: false,
  notify_on_completed: true,
  hide_pill_in_fullscreen: false,
  pill_x: null,
  pill_y: null,
};

export default function App() {
  const windowKind = useMemo(() => {
    const params = new URLSearchParams(window.location.search);
    return params.get("window") === "drawer" ? "drawer" : "pill";
  }, []);

  const [stats, setStats] = useState<IngestStatsSnapshot | null>(null);
  const [sessions, setSessions] = useState<SessionRecord[]>([]);
  const [sessionsRev, setSessionsRev] = useState<number>(0);
  const [counts, setCounts] = useState<SessionSummaryCounts>(EMPTY_COUNTS);
  const [settings, setSettings] = useState<AppSettings>(DEFAULT_SETTINGS);

  useEffect(() => {
    void invoke<IngestStatsSnapshot>("cmd_get_ingest_status")
      .then((res) => {
        if (res) setStats(res);
      })
      .catch(() => {});
    void invoke<SessionRecord[]>("cmd_list_sessions", {
      includeArchived: false,
    })
      .then((list) => {
        if (list) {
          setSessions(list);
          setSessionsRev((r) => r + 1);
        }
      })
      .catch(() => {});
    void invoke<SessionSummaryCounts>("cmd_get_summary_counts")
      .then((c) => {
        if (c) setCounts(c);
      })
      .catch(() => {});
    void invoke<AppSettings>("cmd_get_settings")
      .then((s) => {
        if (s) setSettings(s);
      })
      .catch(() => {});

    const unlistenSessions = listen<SessionsPayload>(
      "sessions:updated",
      (event) => {
        setSessions(event.payload.sessions);
        setCounts(event.payload.counts);
        setSessionsRev((r) => r + 1);
      },
    );
    const unlistenSettings = listen<AppSettings>(
      "settings:updated",
      (event) => {
        setSettings(event.payload);
      },
    );

    return () => {
      void unlistenSessions.then((u) => u());
      void unlistenSettings.then((u) => u());
    };
  }, []);

  if (windowKind === "drawer") {
    return (
      <DrawerView
        stats={stats}
        sessions={sessions}
        sessionsRev={sessionsRev}
        counts={counts}
        settings={settings}
        onSettingsChange={setSettings}
      />
    );
  }

  return <PillView stats={stats} counts={counts} settings={settings} />;
}
