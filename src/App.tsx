import { useEffect, useMemo, useRef, useState } from "react";
import { flushSync } from "react-dom";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { DrawerView } from "./components/DrawerView";
import { PillView } from "./components/PillView";
import {
  applyAppearance,
  DEFAULT_FONT_PRESET,
  DEFAULT_MOTION_LEVEL,
  DEFAULT_THEME,
  DEFAULT_UI_SCALE,
  getCachedAppearance,
} from "./theme";
import { playTrackaSound } from "./utils/sound";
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
  drawer_width: null,
  drawer_height: null,
  theme: DEFAULT_THEME,
  font_preset: DEFAULT_FONT_PRESET,
  auto_wake_on_hook: true,
  hotkey_toggle_drawer: "Alt+Shift+A",
  hotkey_instant_jump: "Alt+Shift+J",
  hotkey_toggle_pill: "Alt+Shift+P",
  context_warn_tokens: 120000,
  context_critical_tokens: 160000,
  llm_mode: "off",
  llm_provider_format: "openai",
  llm_base_url: "",
  llm_model: "",
  llm_cli_tool: "claude",
  llm_auto_summarize: true,
  notification_style: "island",
  island_auto_dismiss_secs: 6,
  island_hover_peek: true,
  pill_style: "capsule",
  pill_avatar: "radar",
  pill_custom_avatar_file: null,
  pill_idle_opacity: 55,
  pill_density: "standard",
  pill_border_glow: true,
  ui_scale: DEFAULT_UI_SCALE,
  island_persist_approval: false,
  motion_level: DEFAULT_MOTION_LEVEL,
  sound_cues: false,
  quick_reply_presets: [
    "继续推进",
    "跑测试并修复报错",
    "先解释方案，暂不修改",
    "总结改动并准备提交",
  ],
  quick_reply_headless_cli: true,
  quick_reply_auto_paste: false,
  remote_approval_enabled: false,
  active_session_ttl_hours: 12,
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
  const [settings, setSettings] = useState<AppSettings>(() => ({
    ...DEFAULT_SETTINGS,
    ...getCachedAppearance(),
  }));
  const lastOrderSigRef = useRef<string>("");

  const settingsRef = useRef<AppSettings>(settings);
  settingsRef.current = settings;

  // Keep :root theme, font preset, motion level, and typography scale synchronized across BOTH pill and drawer windows
  useEffect(() => {
    applyAppearance(
      settings.theme,
      settings.font_preset,
      settings.motion_level,
      settings.ui_scale,
    );
  }, [settings.theme, settings.font_preset, settings.motion_level, settings.ui_scale]);

  // Acoustic cue listener for `"native"` notification mode (runs in drawer window so sound cues
  // remain audible even when Dynamic Island notifications are disabled or pill is hidden).
  useEffect(() => {
    if (windowKind !== "drawer") return;
    let active = true;
    let unsub: (() => void) | null = null;
    void listen<string>("sound:cue", (ev) => {
      if (!active || !settingsRef.current.sound_cues) return;
      const st = ev.payload;
      if (st === "WAITING_APPROVAL" || st === "WAITING_INPUT") {
        playTrackaSound("attention");
      } else if (st === "ERROR" || st === "STALLED") {
        playTrackaSound("error");
      } else if (st === "COMPLETED") {
        playTrackaSound("completed");
      }
    }).then((fn) => {
      if (active) unsub = fn;
      else fn();
    });
    return () => {
      active = false;
      unsub?.();
    };
  }, [windowKind]);

  useEffect(() => {
    const applySessions = (nextSessions: SessionRecord[], nextCounts?: SessionSummaryCounts) => {
      const nextSig = nextSessions.map((s) => s.session_id).join("|");
      const orderChanged =
        lastOrderSigRef.current.length > 0 && nextSig !== lastOrderSigRef.current;
      lastOrderSigRef.current = nextSig;

      const commit = () => {
        setSessions(nextSessions);
        if (nextCounts) setCounts(nextCounts);
        setSessionsRev((r) => r + 1);
      };

      const prefersReduced =
        settingsRef.current.motion_level === "off" ||
        (typeof window !== "undefined" &&
          window.matchMedia("(prefers-reduced-motion: reduce)").matches);

      const docWithVt = document as Document & {
        startViewTransition?: (cb: () => void) => unknown;
      };

      // Smoothly slide rows via View Transitions only when drawer is visible and order changed
      if (
        windowKind === "drawer" &&
        document.visibilityState === "visible" &&
        orderChanged &&
        !prefersReduced &&
        typeof docWithVt.startViewTransition === "function"
      ) {
        try {
          docWithVt.startViewTransition(() => {
            flushSync(commit);
          });
          return;
        } catch {
          // Fall back cleanly if transition is interrupted
        }
      }
      commit();
    };

    void invoke<IngestStatsSnapshot>("cmd_get_ingest_status")
      .then((res) => {
        if (res) setStats(res);
      })
      .catch(() => {});
    void invoke<SessionRecord[]>("cmd_list_sessions", {
      includeArchived: false,
    })
      .then((list) => {
        if (list) applySessions(list);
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
        applySessions(event.payload.sessions, event.payload.counts);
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
  }, [windowKind]);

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

  return (
    <PillView
      stats={stats}
      sessions={sessions}
      counts={counts}
      settings={settings}
    />
  );
}
