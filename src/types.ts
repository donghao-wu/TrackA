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

export interface MemoryAnchor {
  intent: string;
  progress: string;
  next_action: string;
  source_hash: string;
  provider_label: string;
  updated_at_ms: number;
}

export interface LlmKeyStatus {
  configured: boolean;
  masked_hint: string | null;
  backend: string;
}

export interface MacosPermissionStatus {
  is_macos: boolean;
  accessibility_trusted: boolean;
}

export interface LlmTestResult {
  ok: boolean;
  latency_ms: number;
  message: string;
  model: string | null;
}

export interface SessionRecord {
  session_id: string;
  parent_session_id: string | null;
  active_subagent_count: number;
  agent: string | { custom: string };
  environment: { type: string; distro?: string };
  project_name: string;
  session_title?: string | null;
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
  latest_context_tokens?: number;
  total_session_tokens?: number;
  memory_anchor?: MemoryAnchor | null;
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

export type NotificationStyleId = "island" | "both" | "native";
export type PillStyleId = "capsule" | "orb" | "edge_dock" | "notch_island";
export type PillAvatarId =
  | "radar"
  | "companion_eye"
  | "companion_cat"
  | "custom_image";
export type PillDensityId = "standard" | "compact";
export type MotionLevelId = "full" | "subtle" | "off";
export type UiScaleId = "compact" | "comfortable" | "large";

export type IslandStageMode = "resting" | "alert" | "peek" | "edge_expanded";

export interface PillDockInfo {
  dock_edge: "left" | "right" | "top_center" | null;
  notch_width: number;
  notch_height: number;
}

export interface IslandStageResponse {
  anchor_x: "left" | "center" | "right";
  anchor_y: "top" | "bottom";
  resting_w: number;
  resting_h: number;
  stage_w: number;
  stage_h: number;
  dock_edge: "left" | "right" | "top_center" | null;
  notch_width: number;
  notch_height: number;
}

export interface IslandTransitionPayload {
  event_id: string;
  session: SessionRecord;
  previous_status: SessionRecord["status"] | null;
  timestamp_ms: number;
  suppressed_by_focus: boolean;
  is_nag: boolean;
  waited_ms: number | null;
  is_simulation: boolean;
}

export interface AppSettings {
  dnd: boolean;
  notify_on_completed: boolean;
  hide_pill_in_fullscreen: boolean;
  fullscreen_game_guard?: boolean;
  pill_x: number | null;
  pill_y: number | null;
  drawer_width: number | null;
  drawer_height: number | null;
  theme: string;
  font_preset: string;
  auto_wake_on_hook: boolean;
  hotkey_toggle_drawer: string;
  hotkey_instant_jump: string;
  hotkey_toggle_pill: string;
  context_warn_tokens: number;
  context_critical_tokens: number;
  llm_mode: string;
  llm_provider_format: string;
  llm_base_url: string;
  llm_model: string;
  llm_cli_tool: string;
  llm_auto_summarize: boolean;
  notification_style: NotificationStyleId;
  island_auto_dismiss_secs: number;
  island_hover_peek: boolean;
  pill_style: PillStyleId;
  pill_avatar: PillAvatarId;
  pill_custom_avatar_file: string | null;
  pill_idle_opacity: number;
  pill_density: PillDensityId;
  pill_border_glow: boolean;
  ui_scale: UiScaleId;
  island_persist_approval: boolean;
  motion_level: MotionLevelId;
  sound_cues: boolean;
  quick_reply_presets: string[];
  quick_reply_headless_cli: boolean;
  quick_reply_auto_paste: boolean;
  remote_approval_enabled: boolean;
  remote_approval_allow_high_risk?: boolean;
  active_session_ttl_hours: number;
  quota_window_hours?: number;
  quota_block_caps?: Record<string, number>;
  mobile_bridge_enabled?: boolean;
  mobile_push_policy?: "always" | "afk_only" | "manual_only" | string;
  mobile_afk_idle_mins?: number;
  mobile_notify_completed?: boolean;
  mobile_feishu_enabled?: boolean;
  mobile_feishu_domain?: "feishu" | "lark" | string;
  mobile_feishu_app_id?: string;
  mobile_feishu_bound_open_id?: string | null;
  mobile_feishu_bound_chat_id?: string | null;
  mobile_webhook_kind?: "off" | "wxpusher" | "serverchan" | "custom_webhook" | string;
  mobile_wxpusher_uid?: string;
  mobile_custom_webhook_url?: string;
  official_quota_sync_enabled?: boolean;
  official_quota_providers?: string[];
}

export interface UsageTotals {
  uncached_input_tokens: number;
  cache_write_tokens: number;
  cache_read_tokens: number;
  output_tokens: number;
  total_tokens: number;
  cache_hit_pct: number;
  estimated_cost_usd: number;
  turn_count: number;
  has_estimated: boolean;
}

export interface UsageDailyBucket {
  day_label: string;
  day_start_ms: number;
  uncached_input_tokens: number;
  cache_write_tokens?: number;
  cache_read_tokens: number;
  output_tokens: number;
  total_tokens: number;
  estimated_cost_usd: number;
  turn_count?: number;
}

export interface UsageAgentRow {
  agent: string | { custom: string };
  uncached_input_tokens: number;
  cache_write_tokens: number;
  cache_read_tokens: number;
  output_tokens: number;
  total_tokens: number;
  cache_hit_pct: number;
  estimated_cost_usd: number;
  turn_count: number;
  is_estimated: boolean;
}

export interface UsageProjectRow {
  project_name: string;
  workspace_path: string | null;
  total_tokens: number;
  cache_hit_pct: number;
  estimated_cost_usd: number;
  turn_count: number;
  is_estimated: boolean;
}

export interface UsageReportPayload {
  days: number;
  totals: UsageTotals;
  today_quick: UsageTotals;
  daily_trend: UsageDailyBucket[];
  by_agent: UsageAgentRow[];
  by_project: UsageProjectRow[];
  selected_day_start_ms?: number | null;
  selected_day_label?: string | null;
}

export interface InstantJumpResult {
  action: string;
  session_id: string | null;
  project_name: string | null;
}

export interface GitFileStat {
  rel_path: string;
  insertions: number;
  deletions: number;
  is_binary: boolean;
  is_untracked: boolean;
}

export interface GitDiffSnapshot {
  is_git_repo: boolean;
  branch: string | null;
  files: GitFileStat[];
  total_insertions: number;
  total_deletions: number;
  truncated: boolean;
  captured_at_ms: number;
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
  | "focused_exact_session"
  | "focused_exact_window"
  | "opened_via_deep_link"
  | "focused_fallback_process_window"
  | "not_found";

export interface FileCollisionSessionRef {
  session_id: string;
  title: string;
  agent: string | { custom: string };
  status: SessionRecord["status"];
  updated_at_ms: number;
}

export interface FileCollision {
  rel_path: string;
  sessions: FileCollisionSessionRef[];
}

export interface WorkspaceAgentCount {
  agent: string | { custom: string };
  active: number;
  waiting: number;
  completed: number;
  total: number;
}

export interface WorkspaceDecisionItem {
  session_id: string;
  title: string;
  agent: string | { custom: string };
  status: SessionRecord["status"];
  risk_level?: "low" | "medium" | "high" | null;
  reason?: string | null;
  status_changed_at_ms: number;
}

export interface CrossSessionSynthesis {
  synthesis_id: string;
  scope_kind: string;
  scope_key: string;
  title: string;
  session_ids: string[];
  source_hash: string;
  overview: string;
  completed_items: string[];
  open_risks: string[];
  next_steps: string[];
  file_collisions: FileCollision[];
  provider_label: string;
  generated_at_ms: number;
}

export interface WorkspaceBriefSnapshot {
  workspace_key: string;
  project_name: string;
  workspace_path: string | null;
  environment: { type: string; distro?: string };
  branches: string[];
  agent_counts: WorkspaceAgentCount[];
  active_count: number;
  waiting_count: number;
  completed_count: number;
  total_sessions: number;
  merged_files_count: number;
  git_dirty_files: number;
  git_insertions: number;
  git_deletions: number;
  file_collisions: FileCollision[];
  decision_queue: WorkspaceDecisionItem[];
  session_ids: string[];
  cached_synthesis: CrossSessionSynthesis | null;
}

export type QuickReplyRoute =
  | "headless_resume"
  | "focus_and_stage"
  | "high_risk_jump_only";

export interface QuickReplyCapability {
  session_id: string;
  default_route: QuickReplyRoute;
  supports_headless_resume: boolean;
  live_tui_attached: boolean;
  is_headless_running: boolean;
  reason_hint: string;
}

export interface QuickReplyOutcome {
  ok: boolean;
  route_used: QuickReplyRoute;
  copied_to_clipboard: boolean;
  focused_window: boolean;
  auto_pasted: boolean;
  headless_started: boolean;
  message: string;
}

export interface QuickReplyStatusEvent {
  session_id: string;
  state: string;
  route: QuickReplyRoute;
  message: string;
}

export interface PendingApprovalView {
  approval_id: string;
  session_id: string;
  project_name: string;
  session_title?: string | null;
  agent: string | { custom: string };
  tool_name: string;
  command_summary: string;
  risk_level: "low" | "medium" | "high";
  created_at_ms: number;
  expires_at_ms: number;
}

export interface TranscriptTurn {
  role: "user" | "assistant" | "tool" | "error" | string;
  text: string;
  timestamp_ms?: number | null;
}

export interface TranscriptTailSnapshot {
  session_id: string;
  turns: TranscriptTurn[];
  truncated: boolean;
  source: string;
  captured_at_ms: number;
}

export interface AgentQuotaWindow {
  agent: string | { custom: string };
  active: boolean;
  window_hours: number;
  block_start_ms?: number | null;
  reset_at_ms?: number | null;
  remaining_ms: number;
  block_tokens: number;
  block_non_cache_tokens: number;
  block_turn_count: number;
  burn_rate_tokens_per_min: number;
  burn_rate_non_cache_per_min: number;
  reference_cap_tokens: number;
  cap_source: "custom" | "local_p95" | "default_baseline" | string;
  utilization_pct: number;
  projected_hit_ms?: number | null;
  weekly_tokens: number;
  historical_p95_block_tokens: number;
}

export interface QuotaWindowBucket {
  label: string;
  used_pct: number;
  reset_at_ms?: number | null;
  remaining_ms?: number | null;
  detail?: string | null;
}

export interface OfficialProviderQuota {
  agent: string | { custom: string };
  source:
    | "official_api"
    | "official_statusline"
    | "official_rollout_log"
    | "unavailable"
    | string;
  plan_label?: string | null;
  primary?: QuotaWindowBucket | null;
  secondary?: QuotaWindowBucket | null;
  extra_label?: string | null;
  fetched_at_ms: number;
  stale: boolean;
  error?: string | null;
}

export interface QuotaRadarSnapshot {
  generated_at_ms: number;
  window_hours: number;
  overall: AgentQuotaWindow;
  by_agent: AgentQuotaWindow[];
  official_sync_enabled?: boolean;
  official?: OfficialProviderQuota[];
}

export interface MobileSecretStatus {
  feishu_configured: boolean;
  feishu_masked_hint?: string | null;
  webhook_configured: boolean;
  webhook_masked_hint?: string | null;
  backend: string;
}

export interface MobilePairingCode {
  code: string;
  expires_at_ms: number;
}

export interface MobileBridgeStatus {
  enabled: boolean;
  push_policy: string;
  feishu_state: string;
  feishu_bound_user?: string | null;
  feishu_last_error?: string | null;
  feishu_connected_at_ms?: number | null;
  webhook_kind: string;
  webhook_configured: boolean;
  last_push_at_ms?: number | null;
  last_push_summary?: string | null;
  user_idle_secs: number;
  active_pairing_code?: MobilePairingCode | null;
}

export interface MobileTestResult {
  ok: boolean;
  channel: string;
  latency_ms: number;
  message: string;
}

export interface UpdateCheckResult {
  current_version: string;
  latest_version?: string | null;
  has_update: boolean;
  release_url?: string | null;
  asset_name?: string | null;
  asset_url?: string | null;
  published_at?: string | null;
  notes_preview?: string | null;
  error?: string | null;
}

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

export function formatTokenCompact(tokens: number, estimated = false): string {
  const prefix = estimated && tokens > 0 ? "~" : "";
  if (tokens >= 1_000_000_000) {
    return `${prefix}${(tokens / 1_000_000_000).toFixed(2)}B`;
  }
  if (tokens >= 1_000_000) {
    const val = tokens / 1_000_000;
    return `${prefix}${val >= 100 ? val.toFixed(0) : val >= 10 ? val.toFixed(1) : val.toFixed(2)}M`;
  }
  if (tokens >= 1_000) {
    const val = tokens / 1_000;
    return `${prefix}${val >= 100 ? Math.round(val) : val.toFixed(1)}K`;
  }
  return `${prefix}${Math.round(tokens)}`;
}

export function formatUsdCompact(usd: number): string {
  if (usd <= 0) return "$0.00";
  if (usd < 0.01) return "<$0.01";
  if (usd >= 100) return `$${usd.toFixed(1)}`;
  return `$${usd.toFixed(2)}`;
}

/**
 * Infers the effective context window capacity (in tokens) for a session's model/agent
 * so 1M-context models (Gemini / Antigravity / `[1m]`) and 256K+ models (Grok / Codex)
 * are never falsely flagged red at a flat 160K threshold.
 */
export function inferModelContextWindow(
  modelName: string | null | undefined,
  agent: string | { custom: string },
): number {
  const m = (modelName ?? "").trim().toLowerCase();
  const a = agentKey(agent);
  if (m.includes("[1m]") || m.includes("-1m") || m.includes("1m-context")) {
    return 1_000_000;
  }
  if (m.includes("gemini")) {
    return 1_000_000;
  }
  if (m.includes("grok")) {
    return 256_000;
  }
  if (m.includes("gpt-5") || m.includes("codex") || m.includes("o3") || m.includes("o4")) {
    return 272_000;
  }
  if (m.includes("claude")) {
    return 200_000;
  }
  if (a === "antigravity" || a === "gemini_cli") {
    return 1_000_000;
  }
  if (a === "codex_cli") {
    return 272_000;
  }
  return 200_000;
}

/**
 * Scales user-configured baseline thresholds (calibrated for 200K models, default 120K / 160K = 60% / 80%)
 * proportionally to the active model's actual context window capacity.
 */
export function resolveEffectiveContextThresholds(
  session: Pick<SessionRecord, "model_name" | "agent">,
  baseWarnTokens: number,
  baseCriticalTokens: number,
): { windowTokens: number; warnTokens: number; criticalTokens: number } {
  const windowTokens = inferModelContextWindow(session.model_name, session.agent);
  if (windowTokens <= 200_000) {
    return {
      windowTokens,
      warnTokens: baseWarnTokens,
      criticalTokens: baseCriticalTokens,
    };
  }
  const warnRatio = Math.min(0.9, Math.max(0.4, baseWarnTokens / 200_000));
  const critRatio = Math.min(0.95, Math.max(warnRatio + 0.05, baseCriticalTokens / 200_000));
  return {
    windowTokens,
    warnTokens: Math.round(windowTokens * warnRatio),
    criticalTokens: Math.round(windowTokens * critRatio),
  };
}

function truncateTitleChars(raw: string, maxChars: number): string {
  const singleLine = raw.replace(/[\r\n\t]+/g, " ").trim();
  const chars = Array.from(singleLine);
  if (chars.length <= maxChars) return singleLine;
  return `${chars.slice(0, maxChars - 1).join("")}…`;
}

/**
 * Resolves the primary human-readable Session / Conversation Name for HUD rows & cards:
 * 1. Native agent session title (`session_title` from Antigravity / Cursor / Codex / Claude)
 * 2. Optional 3-line LLM Memory Anchor `intent`
 * 3. User personal quick-note (`user_note`)
 * 4. First cleaned prompt goal (`context.goal` when not generic workspace fallback)
 * 5. Workspace `project_name` (+ `#N` disambiguation)
 */
export function getSessionDisplayTitle(s: SessionRecord): string {
  const native = s.session_title?.trim();
  if (native) return native;

  const anchorIntent = s.memory_anchor?.intent?.trim();
  if (anchorIntent) return truncateTitleChars(anchorIntent, 40);

  const note = s.context.user_note?.trim();
  if (note) return truncateTitleChars(note, 40);

  const goal = s.context.goal?.trim();
  if (goal && s.context.goal_source !== "fallback_workspace") {
    return truncateTitleChars(goal, 38);
  }

  return s.disambiguation_index > 0
    ? `${s.project_name} #${s.disambiguation_index}`
    : s.project_name;
}

export function hasDistinctProjectBadge(
  s: SessionRecord,
  displayTitle = getSessionDisplayTitle(s),
): boolean {
  const proj = s.project_name.trim();
  if (!proj) return false;
  const normTitle = displayTitle.trim().toLowerCase();
  const normProj = proj.toLowerCase();
  const normDisambig =
    s.disambiguation_index > 0 ? `${normProj} #${s.disambiguation_index}` : normProj;
  return normTitle !== normProj && normTitle !== normDisambig;
}
