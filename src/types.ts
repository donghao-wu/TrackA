export interface IngestStatsSnapshot {
  host: string;
  port: number;
  daemon_pid: number;
  started_at_ms: number;
  events_accepted: number;
  auth_failures: number;
  malformed_requests: number;
}

export interface StepItem {
  title: string;
  status: string;
}

export interface HostWindowRef {
  agent_pid: number | null;
  host_app: string | null;
  workspace_matcher: string | null;
  deep_link_uri: string | null;
}

export type CommandRiskLevel = "low" | "medium" | "high";

export interface SessionRecord {
  session_id: string;
  parent_session_id: string | null;
  active_subagent_count: number;
  agent: string | { custom: string };
  environment: { type: string; distro?: string };
  project_name: string;
  disambiguation_index: number;
  workspace_path: string | null;
  git_branch: string | null;
  model_name: string | null;
  status:
    | "IDLE"
    | "RUNNING"
    | "WAITING_APPROVAL"
    | "WAITING_INPUT"
    | "COMPLETED"
    | "ERROR"
    | "STALLED"
    | "ARCHIVED";
  approval_confidence: "confirmed" | "suspected" | null;
  risk_level?: CommandRiskLevel | null;
  status_reason: string | null;
  host_window: HostWindowRef;
  context: {
    goal: string | null;
    goal_source: string;
    current_focus: string | null;
    steps: StepItem[];
    tool_call_count: number;
    modified_files: string[];
    last_tool_call: string | null;
    last_agent_conclusion: string | null;
    user_note: string | null;
  };
  flags: {
    pinned: boolean;
    unread: boolean;
    muted: boolean;
    archived: boolean;
  };
  nag_sent: boolean;
  created_at_ms: number;
  turn_started_at_ms: number | null;
  status_changed_at_ms: number;
  last_heartbeat_at_ms: number;
}

export interface SessionSummaryCounts {
  waiting_action: number;
  running: number;
  completed_unread: number;
  error: number;
  total_active: number;
}

export interface SessionsPayload {
  sessions: SessionRecord[];
  counts: SessionSummaryCounts;
}

export interface AppSettings {
  dnd: boolean;
  notify_on_completed: boolean;
  hide_pill_in_fullscreen: boolean;
  pill_x: number | null;
  pill_y: number | null;
  theme: string;
  font_preset: string;
  auto_wake_on_hook: boolean;
  hotkey_toggle_drawer: string;
  hotkey_instant_jump: string;
  hotkey_toggle_pill: string;
}

export interface InstantJumpResult {
  action: string;
  session_id: string | null;
  project_name: string | null;
}

export interface DetectReport {
  agent: string | { custom: string };
  environment: { type: string; distro?: string };
  installed: boolean;
  hooks_configured: boolean;
  config_path: string | null;
}

export interface HookBackupRecord {
  backup_id: string;
  agent: string | { custom: string };
  target_path: string;
  backup_path: string;
  installed_at_ms: number;
}

export interface CommunityPresetStatus {
  id: string;
  display_name: string;
  config_path: string;
  enabled: boolean;
}

export type FocusOutcome =
  | "focused_exact_window"
  | "opened_via_deep_link"
  | "focused_fallback_process_window"
  | "not_found";

export function agentKey(agent: string | { custom: string }): string {
  return typeof agent === "string" ? agent : agent.custom ?? "custom";
}

export function formatAgentLabel(agent: string | { custom: string }): string {
  const key = agentKey(agent);
  switch (key) {
    case "claude_code":
      return "Claude Code";
    case "antigravity":
      return "Antigravity";
    case "cursor":
      return "Cursor";
    case "codex_cli":
      return "Codex CLI";
    case "gemini_cli":
      return "Gemini CLI";
    case "opencode":
      return "OpenCode";
    case "windsurf":
      return "Windsurf";
    case "cline":
      return "Cline";
    case "aider":
      return "Aider";
    default:
      return key;
  }
}

export function isActionableSession(s: SessionRecord): boolean {
  return (
    (s.status === "WAITING_APPROVAL" && s.approval_confidence === "confirmed") ||
    s.status === "WAITING_INPUT" ||
    s.status === "ERROR"
  );
}

export function isRunningSession(s: SessionRecord): boolean {
  return (
    s.status === "RUNNING" ||
    s.status === "STALLED" ||
    (s.status === "WAITING_APPROVAL" && s.approval_confidence === "suspected")
  );
}

export function formatElapsed(sinceMs: number, nowMs: number): string {
  const diffSec = Math.max(0, Math.floor((nowMs - sinceMs) / 1000));
  if (diffSec < 45) return `${diffSec}s`;
  const mins = Math.floor(diffSec / 60);
  if (mins < 60) return `${mins}m`;
  const hrs = Math.floor(mins / 60);
  const remMins = mins % 60;
  return remMins > 0 ? `${hrs}h${remMins}m` : `${hrs}h`;
}

export function toViewTransitionName(sessionId: string): string {
  return `vt-s-${sessionId.replace(/[^a-zA-Z0-9_-]/g, "_")}`;
}
