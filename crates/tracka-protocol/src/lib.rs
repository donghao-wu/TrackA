use serde::{Deserialize, Serialize};
use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const DEFAULT_PORT_START: u16 = 43115;
pub const DEFAULT_PORT_END: u16 = 43125;
pub const INGEST_EVENTS_PATH: &str = "/v1/events";
pub const APPROVAL_GATE_PATH: &str = "/v1/approval-gate";
pub const HEALTH_PATH: &str = "/v1/health";
pub const DATA_DIR_ENV: &str = "TRACKA_DATA_DIR";

/// Strict safe-identifier check (`^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$`, no `..`)
/// used to prevent shell command injection and path traversal in adapter IDs, event names, and WSL distros.
pub fn is_valid_identifier(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    if bytes.is_empty() || bytes.len() > 64 {
        return false;
    }
    if !bytes[0].is_ascii_alphanumeric() {
        return false;
    }
    if raw.contains("..") {
        return false;
    }
    bytes
        .iter()
        .all(|&b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

/// Supported AI coding agent types.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentKind {
    ClaudeCode,
    Antigravity,
    Cursor,
    CodexCli,
    GeminiCli,
    Custom(String),
}

impl AgentKind {
    pub fn from_cli_str(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "claude_code" | "claude-code" | "claude" => Self::ClaudeCode,
            "antigravity" | "agy" => Self::Antigravity,
            "cursor" => Self::Cursor,
            "codex_cli" | "codex-cli" | "codex" => Self::CodexCli,
            "gemini_cli" | "gemini-cli" | "gemini" => Self::GeminiCli,
            other => Self::Custom(other.to_string()),
        }
    }

    pub fn as_str(&self) -> &str {
        match self {
            Self::ClaudeCode => "claude_code",
            Self::Antigravity => "antigravity",
            Self::Cursor => "cursor",
            Self::CodexCli => "codex_cli",
            Self::GeminiCli => "gemini_cli",
            Self::Custom(name) => name.as_str(),
        }
    }

    pub fn display_name(&self) -> &str {
        match self {
            Self::ClaudeCode => "Claude Code",
            Self::Antigravity => "Antigravity",
            Self::Cursor => "Cursor",
            Self::CodexCli => "Codex CLI",
            Self::GeminiCli => "Gemini CLI",
            Self::Custom(name) => match name.as_str() {
                "opencode" => "OpenCode",
                "windsurf" => "Windsurf Cascade",
                "cline" => "Cline / Roo Code",
                "aider" => "Aider CLI",
                _ => name.as_str(),
            },
        }
    }
}

/// Execution environment where the hook event originated.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum EnvContext {
    WindowsNative,
    MacosNative,
    LinuxNative,
    Wsl { distro: String },
}

impl EnvContext {
    pub fn current_native() -> Self {
        if cfg!(target_os = "windows") {
            Self::WindowsNative
        } else if cfg!(target_os = "macos") {
            Self::MacosNative
        } else {
            Self::LinuxNative
        }
    }

    pub fn from_cli_opt(opt: Option<&str>) -> Self {
        if let Some(raw) = opt {
            let trimmed = raw.trim();
            if let Some(distro) = trimmed
                .strip_prefix("wsl:")
                .or_else(|| trimmed.strip_prefix("WSL:"))
            {
                let d = distro.trim();
                if is_valid_identifier(d) {
                    return Self::Wsl {
                        distro: d.to_string(),
                    };
                }
            }
            match trimmed.to_ascii_lowercase().as_str() {
                "windows" | "windows_native" => return Self::WindowsNative,
                "macos" | "macos_native" => return Self::MacosNative,
                "linux" | "linux_native" => return Self::LinuxNative,
                _ => {}
            }
        }
        Self::current_native()
    }

    pub fn to_db_key(&self) -> String {
        match self {
            Self::WindowsNative => "windows_native".to_string(),
            Self::MacosNative => "macos_native".to_string(),
            Self::LinuxNative => "linux_native".to_string(),
            Self::Wsl { distro } => format!("wsl:{}", distro),
        }
    }

    pub fn from_db_key(key: &str) -> Self {
        Self::from_cli_opt(Some(key))
    }
}

/// Unified session lifecycle states across all agents.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SessionStatus {
    Idle,
    Running,
    WaitingApproval,
    WaitingInput,
    Completed,
    Error,
    Stalled,
    Archived,
}

impl SessionStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Idle => "IDLE",
            Self::Running => "RUNNING",
            Self::WaitingApproval => "WAITING_APPROVAL",
            Self::WaitingInput => "WAITING_INPUT",
            Self::Completed => "COMPLETED",
            Self::Error => "ERROR",
            Self::Stalled => "STALLED",
            Self::Archived => "ARCHIVED",
        }
    }

    pub fn from_db_str(s: &str) -> Self {
        match s {
            "IDLE" => Self::Idle,
            "WAITING_APPROVAL" => Self::WaitingApproval,
            "WAITING_INPUT" => Self::WaitingInput,
            "COMPLETED" => Self::Completed,
            "ERROR" => Self::Error,
            "STALLED" => Self::Stalled,
            "ARCHIVED" => Self::Archived,
            _ => Self::Running,
        }
    }
}

/// Confidence level for approval waits (prevents false-positive alert storms).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalConfidence {
    Confirmed,
    Suspected,
}

impl ApprovalConfidence {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Confirmed => "confirmed",
            Self::Suspected => "suspected",
        }
    }

    pub fn from_db_str(s: &str) -> Option<Self> {
        match s {
            "confirmed" => Some(Self::Confirmed),
            "suspected" => Some(Self::Suspected),
            _ => None,
        }
    }
}

/// Deterministic 3-tier risk level for pending approval commands and tool invocations (PRD v0.2 M4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommandRiskLevel {
    Low,
    Medium,
    High,
}

impl CommandRiskLevel {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
        }
    }

    pub fn from_db_str(s: &str) -> Option<Self> {
        match s {
            "low" => Some(Self::Low),
            "medium" => Some(Self::Medium),
            "high" => Some(Self::High),
            _ => None,
        }
    }

    pub fn display_label(&self) -> &'static str {
        match self {
            Self::Low => "只读",
            Self::Medium => "变更",
            Self::High => "高危",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepItem {
    pub title: String,
    pub status: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GoalSource {
    UserNote,
    AgentSummary,
    CleanedPrompt,
    FallbackWorkspace,
}

impl Default for GoalSource {
    fn default() -> Self {
        Self::FallbackWorkspace
    }
}

impl GoalSource {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::UserNote => "user_note",
            Self::AgentSummary => "agent_summary",
            Self::CleanedPrompt => "cleaned_prompt",
            Self::FallbackWorkspace => "fallback_workspace",
        }
    }

    pub fn from_db_str(s: &str) -> Self {
        match s {
            "user_note" => Self::UserNote,
            "agent_summary" => Self::AgentSummary,
            "cleaned_prompt" => Self::CleanedPrompt,
            _ => Self::FallbackWorkspace,
        }
    }
}

/// Lightweight envelope emitted by `tracka-hook` over 127.0.0.1 HTTP.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RawHookEnvelope {
    pub agent: AgentKind,
    pub raw_event_name: String,
    pub environment: EnvContext,
    pub cwd: Option<String>,
    pub client_pid: u32,
    pub parent_pid: Option<u32>,
    #[serde(default)]
    pub agent_pid: Option<u32>,
    #[serde(default)]
    pub host_app: Option<String>,
    pub captured_at_ms: i64,
    pub stdin_truncated: bool,
    pub stdin_json: serde_json::Value,
}

/// Host window reference used by `tracka-platform` composite window locator.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HostWindowRef {
    pub agent_pid: Option<u32>,
    pub host_app: Option<String>,
    pub workspace_matcher: Option<String>,
    pub deep_link_uri: Option<String>,
    #[serde(default)]
    pub session_title_hint: Option<String>,
    #[serde(default)]
    pub workspace_ancestors: Vec<String>,
    #[serde(default)]
    pub last_window_hwnd: Option<usize>,
    #[serde(default)]
    pub terminal_pane_id: Option<String>,
}

/// 3-second context recovery snapshot persisted per session.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ContextSnapshot {
    pub goal: Option<String>,
    pub goal_source: GoalSource,
    pub current_focus: Option<String>,
    pub steps: Vec<StepItem>,
    pub tool_call_count: u32,
    pub modified_files: Vec<String>,
    pub last_tool_call: Option<String>,
    pub last_agent_conclusion: Option<String>,
    pub user_note: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SessionFlags {
    pub pinned: bool,
    pub unread: bool,
    pub muted: bool,
    pub archived: bool,
}

/// Canonical session record stored in SQLite and pushed to the TrackA HUD.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionRecord {
    pub session_id: String,
    pub parent_session_id: Option<String>,
    pub active_subagent_count: u32,
    pub agent: AgentKind,
    pub environment: EnvContext,
    pub project_name: String,
    #[serde(default)]
    pub session_title: Option<String>,
    pub disambiguation_index: u32,
    pub workspace_path: Option<String>,
    pub git_branch: Option<String>,
    pub model_name: Option<String>,
    pub status: SessionStatus,
    pub approval_confidence: Option<ApprovalConfidence>,
    #[serde(default)]
    pub risk_level: Option<CommandRiskLevel>,
    pub status_reason: Option<String>,
    pub host_window: HostWindowRef,
    pub transcript_path: Option<String>,
    pub transcript_offset: u64,
    #[serde(default)]
    pub latest_context_tokens: u64,
    #[serde(default)]
    pub total_session_tokens: u64,
    #[serde(default)]
    pub memory_anchor: Option<MemoryAnchor>,
    pub context: ContextSnapshot,
    pub flags: SessionFlags,
    pub nag_sent: bool,
    pub created_at_ms: i64,
    pub turn_started_at_ms: Option<i64>,
    pub status_changed_at_ms: i64,
    pub last_heartbeat_at_ms: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SessionSummaryCounts {
    pub waiting_action: u32,
    pub running: u32,
    pub completed_unread: u32,
    pub error: u32,
    pub total_active: u32,
}

/// Canonical disjoint per-turn token usage record extracted from local agent transcripts (PRD v0.2 M2).
/// Across ALL agents: `context_window_tokens = uncached_input_tokens + cache_write_tokens + cache_read_tokens`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenTurnUsage {
    pub turn_uid: String,
    pub model_name: Option<String>,
    pub uncached_input_tokens: u64,
    pub cache_write_tokens: u64,
    pub cache_read_tokens: u64,
    pub output_tokens: u64,
    pub context_window_tokens: u64,
    pub is_estimated: bool,
    pub updates_main_context: bool,
    #[serde(default)]
    pub is_cumulative_total: bool,
    pub recorded_at_ms: Option<i64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UsageTotals {
    pub uncached_input_tokens: u64,
    pub cache_write_tokens: u64,
    pub cache_read_tokens: u64,
    pub output_tokens: u64,
    pub total_tokens: u64,
    pub cache_hit_pct: f64,
    pub estimated_cost_usd: f64,
    pub turn_count: u64,
    pub has_estimated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UsageDailyBucket {
    pub day_label: String,
    pub day_start_ms: i64,
    pub uncached_input_tokens: u64,
    #[serde(default)]
    pub cache_write_tokens: u64,
    pub cache_read_tokens: u64,
    pub output_tokens: u64,
    pub total_tokens: u64,
    pub estimated_cost_usd: f64,
    #[serde(default)]
    pub turn_count: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UsageAgentRow {
    pub agent: AgentKind,
    pub uncached_input_tokens: u64,
    pub cache_write_tokens: u64,
    pub cache_read_tokens: u64,
    pub output_tokens: u64,
    pub total_tokens: u64,
    pub cache_hit_pct: f64,
    pub estimated_cost_usd: f64,
    pub turn_count: u64,
    pub is_estimated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UsageProjectRow {
    pub project_name: String,
    pub workspace_path: Option<String>,
    pub total_tokens: u64,
    pub cache_hit_pct: f64,
    pub estimated_cost_usd: f64,
    pub turn_count: u64,
    pub is_estimated: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UsageReportPayload {
    pub days: u32,
    pub totals: UsageTotals,
    pub today_quick: UsageTotals,
    pub daily_trend: Vec<UsageDailyBucket>,
    pub by_agent: Vec<UsageAgentRow>,
    pub by_project: Vec<UsageProjectRow>,
    #[serde(default)]
    pub selected_day_start_ms: Option<i64>,
    #[serde(default)]
    pub selected_day_label: Option<String>,
}

/// Emitted by Watchdog when an actionable or unread session exceeds its stale reminder threshold.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StaleNagEvent {
    pub session_id: String,
    pub project_name: String,
    pub agent: AgentKind,
    pub status: SessionStatus,
    #[serde(default)]
    pub risk_level: Option<CommandRiskLevel>,
    pub status_reason: Option<String>,
    pub waited_ms: i64,
}

/// Per-file diff line count summary produced by on-demand `git diff --numstat` (PRD v0.2 M5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitFileStat {
    pub rel_path: String,
    pub insertions: u64,
    pub deletions: u64,
    #[serde(default)]
    pub is_binary: bool,
    #[serde(default)]
    pub is_untracked: bool,
}

/// On-demand workspace Git diff snapshot cached per workspace for 5 seconds (PRD v0.2 M5).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitDiffSnapshot {
    pub is_git_repo: bool,
    pub branch: Option<String>,
    pub files: Vec<GitFileStat>,
    pub total_insertions: u64,
    pub total_deletions: u64,
    pub truncated: bool,
    pub captured_at_ms: i64,
}

/// Structured 3-line Memory Anchor produced by optional LLM summary engine (PRD v0.2 M1 / Phase 10).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryAnchor {
    pub intent: String,
    pub progress: String,
    pub next_action: String,
    pub source_hash: String,
    pub provider_label: String,
    pub updated_at_ms: i64,
}

/// Write-only OS credential vault key status exposed to UI (NEVER returns plaintext secret!).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LlmKeyStatus {
    pub configured: bool,
    pub masked_hint: Option<String>,
    pub backend: String,
}

/// Connectivity test outcome for Cloud BYOK / Local Ollama / Local CLI summary engines.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LlmTestResult {
    pub ok: bool,
    pub latency_ms: u64,
    pub message: String,
    pub model: Option<String>,
}

/// Session reference participating in a cross-session file collision (v0.4 M1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileCollisionSessionRef {
    pub session_id: String,
    pub title: String,
    pub agent: AgentKind,
    pub status: SessionStatus,
    pub updated_at_ms: i64,
}

/// Multi-agent / multi-session file modification collision warning (v0.4 M1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileCollision {
    pub rel_path: String,
    pub sessions: Vec<FileCollisionSessionRef>,
}

/// Per-agent session breakdown inside a workspace situation brief.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceAgentCount {
    pub agent: AgentKind,
    pub active: u32,
    pub waiting: u32,
    pub completed: u32,
    pub total: u32,
}

/// Actionable blocker / decision item bubbled up to the workspace situation card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceDecisionItem {
    pub session_id: String,
    pub title: String,
    pub agent: AgentKind,
    pub status: SessionStatus,
    #[serde(default)]
    pub risk_level: Option<CommandRiskLevel>,
    #[serde(default)]
    pub reason: Option<String>,
    pub status_changed_at_ms: i64,
}

/// Structured cross-session synthesis cached in SQLite by composite `source_hash` (v0.4 M1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CrossSessionSynthesis {
    pub synthesis_id: String,
    pub scope_kind: String,
    pub scope_key: String,
    pub title: String,
    pub session_ids: Vec<String>,
    pub source_hash: String,
    pub overview: String,
    pub completed_items: Vec<String>,
    pub open_risks: Vec<String>,
    pub next_steps: Vec<String>,
    #[serde(default)]
    pub file_collisions: Vec<FileCollision>,
    pub provider_label: String,
    pub generated_at_ms: i64,
}

/// Zero-token live workspace situation snapshot aggregated across all agents (v0.4 M1).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkspaceBriefSnapshot {
    pub workspace_key: String,
    pub project_name: String,
    pub workspace_path: Option<String>,
    pub environment: EnvContext,
    pub branches: Vec<String>,
    pub agent_counts: Vec<WorkspaceAgentCount>,
    pub active_count: u32,
    pub waiting_count: u32,
    pub completed_count: u32,
    pub total_sessions: u32,
    pub merged_files_count: u32,
    pub git_dirty_files: u32,
    pub git_insertions: u64,
    pub git_deletions: u64,
    pub file_collisions: Vec<FileCollision>,
    pub decision_queue: Vec<WorkspaceDecisionItem>,
    pub session_ids: Vec<String>,
    pub cached_synthesis: Option<CrossSessionSynthesis>,
}

/// Delivery route selected by TrackA's Quick Reply Smart Delivery Router (v0.4 M2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuickReplyRoute {
    HeadlessResume,
    FocusAndStage,
    HighRiskJumpOnly,
}

impl QuickReplyRoute {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::HeadlessResume => "headless_resume",
            Self::FocusAndStage => "focus_and_stage",
            Self::HighRiskJumpOnly => "high_risk_jump_only",
        }
    }
}

/// Inspectable quick-reply routing capabilities for a specific session.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuickReplyCapability {
    pub session_id: String,
    pub default_route: QuickReplyRoute,
    pub supports_headless_resume: bool,
    pub live_tui_attached: bool,
    pub is_headless_running: bool,
    pub reason_hint: String,
}

/// Result returned to the HUD after dispatching a quick reply.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuickReplyOutcome {
    pub ok: bool,
    pub route_used: QuickReplyRoute,
    pub copied_to_clipboard: bool,
    pub focused_window: bool,
    pub auto_pasted: bool,
    pub headless_started: bool,
    pub message: String,
}

/// Real-time status update emitted while a background `--resume` quick reply executes.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuickReplyStatusEvent {
    pub session_id: String,
    pub state: String,
    pub route: QuickReplyRoute,
    pub message: String,
}

/// Decision returned by `POST /v1/approval-gate` back to `tracka-hook` (v0.4 M2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalGateDecision {
    Allow,
    Deny,
    Fallback,
}

/// Wire response payload for `POST /v1/approval-gate`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApprovalGateResponse {
    pub decision: ApprovalGateDecision,
    #[serde(default)]
    pub message: Option<String>,
}

/// Active remote-approvable pending tool permission request exposed to the HUD.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingApprovalView {
    pub approval_id: String,
    pub session_id: String,
    pub project_name: String,
    #[serde(default)]
    pub session_title: Option<String>,
    pub agent: AgentKind,
    pub tool_name: String,
    pub command_summary: String,
    pub risk_level: CommandRiskLevel,
    pub created_at_ms: i64,
    pub expires_at_ms: i64,
}

/// Single secret-scrubbed recent conversation turn extracted for 3-second context recovery (v0.5 M1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranscriptTurn {
    /// `"user" | "assistant" | "tool" | "error"`
    pub role: String,
    pub text: String,
    #[serde(default)]
    pub timestamp_ms: Option<i64>,
}

/// Recent conversation tail snapshot for desktop Decision Queue and mobile cards (v0.5 M1).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TranscriptTailSnapshot {
    pub session_id: String,
    pub turns: Vec<TranscriptTurn>,
    pub truncated: bool,
    /// `"transcript_jsonl" | "transcript_json" | "session_context"`
    pub source: String,
    pub captured_at_ms: i64,
}

/// Local 5-hour rolling quota block & real-time burn-rate telemetry for one agent or overall (v0.5 M2).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentQuotaWindow {
    pub agent: AgentKind,
    pub active: bool,
    pub window_hours: u32,
    #[serde(default)]
    pub block_start_ms: Option<i64>,
    #[serde(default)]
    pub reset_at_ms: Option<i64>,
    pub remaining_ms: u64,
    /// Total tokens (uncached input + cache write + cache read + output) in the active block.
    pub block_tokens: u64,
    /// Non-cache tokens (uncached input + output) in the active block.
    pub block_non_cache_tokens: u64,
    pub block_turn_count: u64,
    /// Total token burn rate over the trailing 15-minute window.
    pub burn_rate_tokens_per_min: f64,
    /// Non-cache token burn rate over the trailing 15-minute window.
    pub burn_rate_non_cache_per_min: f64,
    /// Reference block cap used to compute `utilization_pct`.
    pub reference_cap_tokens: u64,
    /// `"custom" | "local_p95" | "default_baseline"`
    pub cap_source: String,
    pub utilization_pct: f64,
    /// Estimated epoch ms when current burn rate would hit `reference_cap_tokens` before reset.
    #[serde(default)]
    pub projected_hit_ms: Option<i64>,
    /// Rolling trailing 7-day total tokens.
    pub weekly_tokens: u64,
    /// Historical 30-day p95 / peak single-block token count observed locally.
    pub historical_p95_block_tokens: u64,
}

/// Single official rate-limit / quota window bucket returned by an AI provider (v0.5.1).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuotaWindowBucket {
    pub label: String,
    pub used_pct: f64,
    #[serde(default)]
    pub reset_at_ms: Option<i64>,
    #[serde(default)]
    pub remaining_ms: Option<u64>,
    #[serde(default)]
    pub detail: Option<String>,
}

/// Official real-time quota status captured for a specific AI coding platform (v0.5.1).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OfficialProviderQuota {
    pub agent: AgentKind,
    /// `"official_api" | "official_statusline" | "official_rollout_log" | "unavailable"`
    pub source: String,
    #[serde(default)]
    pub plan_label: Option<String>,
    #[serde(default)]
    pub primary: Option<QuotaWindowBucket>,
    #[serde(default)]
    pub secondary: Option<QuotaWindowBucket>,
    #[serde(default)]
    pub extra_label: Option<String>,
    pub fetched_at_ms: i64,
    #[serde(default)]
    pub stale: bool,
    #[serde(default)]
    pub error: Option<String>,
}

/// Full local rolling quota & official real-time quota snapshot returned to HUD and mobile `/status` (v0.5 / v0.5.1).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuotaRadarSnapshot {
    pub generated_at_ms: i64,
    pub window_hours: u32,
    pub overall: AgentQuotaWindow,
    pub by_agent: Vec<AgentQuotaWindow>,
    #[serde(default)]
    pub official_sync_enabled: bool,
    #[serde(default)]
    pub official: Vec<OfficialProviderQuota>,
}

/// Write-only credential vault status for Mobile Bridge secrets (v0.5 M3).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MobileSecretStatus {
    pub feishu_configured: bool,
    #[serde(default)]
    pub feishu_masked_hint: Option<String>,
    pub webhook_configured: bool,
    #[serde(default)]
    pub webhook_masked_hint: Option<String>,
    pub backend: String,
}

/// Short-lived 6-digit pairing code generated on desktop to authorize a mobile user ID (v0.5 M3).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MobilePairingCode {
    pub code: String,
    pub expires_at_ms: i64,
}

/// Live runtime telemetry for the Mobile Bridge (Feishu WebSocket + Personal WeChat/Webhook Push) (v0.5 M3).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MobileBridgeStatus {
    pub enabled: bool,
    /// `"always" | "afk_only" | "manual_only"`
    pub push_policy: String,
    /// `"disabled" | "disconnected" | "connecting" | "connected" | "reconnecting" | "error"`
    pub feishu_state: String,
    #[serde(default)]
    pub feishu_bound_user: Option<String>,
    #[serde(default)]
    pub feishu_last_error: Option<String>,
    #[serde(default)]
    pub feishu_connected_at_ms: Option<i64>,
    /// `"off" | "wxpusher" | "serverchan" | "custom_webhook"`
    pub webhook_kind: String,
    pub webhook_configured: bool,
    #[serde(default)]
    pub last_push_at_ms: Option<i64>,
    #[serde(default)]
    pub last_push_summary: Option<String>,
    pub user_idle_secs: u64,
    #[serde(default)]
    pub active_pairing_code: Option<MobilePairingCode>,
}

/// Result of a manual mobile connectivity test push (v0.5 M3).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MobileTestResult {
    pub ok: bool,
    pub channel: String,
    pub latency_ms: u64,
    pub message: String,
}

/// Local daemon discovery metadata persisted at `~/.tracka/runtime.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeDiscovery {
    pub host: String,
    pub port: u16,
    pub token: String,
    pub daemon_pid: u32,
    pub started_at_ms: i64,
}

fn default_true_proto() -> bool {
    true
}

/// On-demand desktop auto-wake configuration persisted at `~/.tracka/launcher.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LauncherConfig {
    pub desktop_exe: String,
    #[serde(default = "default_true_proto")]
    pub auto_wake: bool,
    #[serde(default)]
    pub quit_cooldown_until_ms: i64,
}

pub const MAX_SPOOL_FILES: usize = 32;
pub const MAX_SPOOL_FILE_BYTES: u64 = 512 * 1024;

/// Returns whether a given `(agent, event)` pair is safe to mount in read-only observer mode.
pub fn is_event_safe_to_mount(agent: &AgentKind, raw_event: &str) -> bool {
    let ev = raw_event.trim();
    match agent {
        AgentKind::Antigravity => !ev.eq_ignore_ascii_case("PreToolUse"),
        AgentKind::Cursor => {
            !ev.eq_ignore_ascii_case("preToolUse")
                && !ev.eq_ignore_ascii_case("beforeShellExecution")
                && !ev.eq_ignore_ascii_case("beforeMCPExecution")
                && !ev.eq_ignore_ascii_case("beforeReadFile")
        }
        AgentKind::GeminiCli => !ev.eq_ignore_ascii_case("BeforeTool"),
        AgentKind::ClaudeCode | AgentKind::CodexCli | AgentKind::Custom(_) => true,
    }
}

/// Exact, zero-side-effect `stdout` byte contract for each `(agent, event)` pair.
pub fn hook_stdout_contract(agent: &AgentKind, raw_event: &str) -> &'static [u8] {
    let ev = raw_event.trim();
    match agent {
        AgentKind::ClaudeCode => b"",
        AgentKind::Antigravity => {
            if ev.eq_ignore_ascii_case("Stop") {
                b"{\"decision\":\"stop\"}"
            } else {
                b"{}"
            }
        }
        AgentKind::Cursor => {
            if ev.eq_ignore_ascii_case("beforeSubmitPrompt") {
                b"{\"continue\":true}"
            } else {
                b"{}"
            }
        }
        AgentKind::CodexCli => b"",
        AgentKind::GeminiCli => b"{}",
        AgentKind::Custom(_) => b"",
    }
}

/// Current epoch timestamp in milliseconds using pure `std`.
pub fn now_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Resolves TrackA's local runtime directory (`TRACKA_DATA_DIR` override or `~/.tracka`).
pub fn tracka_data_dir() -> Option<PathBuf> {
    if let Ok(custom) = env::var(DATA_DIR_ENV) {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed));
        }
    }
    let home = env::var_os("USERPROFILE").or_else(|| env::var_os("HOME"))?;
    Some(PathBuf::from(home).join(".tracka"))
}

pub fn runtime_file_path_in(base_dir: &Path) -> PathBuf {
    base_dir.join("runtime.json")
}

pub fn runtime_file_path() -> Option<PathBuf> {
    tracka_data_dir().map(|d| runtime_file_path_in(&d))
}

/// Atomically replaces `final_path` with `tmp_path` without ever deleting `final_path` first.
/// Uses Win32 `MoveFileExW(MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH)` on Windows.
pub fn atomic_replace_file(tmp_path: &Path, final_path: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        const MOVEFILE_REPLACE_EXISTING: u32 = 0x1;
        const MOVEFILE_WRITE_THROUGH: u32 = 0x8;

        #[link(name = "kernel32")]
        extern "system" {
            fn MoveFileExW(
                lp_existing_file_name: *const u16,
                lp_new_file_name: *const u16,
                dw_flags: u32,
            ) -> i32;
        }

        let src: Vec<u16> = tmp_path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let dst: Vec<u16> = final_path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();

        let ok = unsafe {
            MoveFileExW(
                src.as_ptr(),
                dst.as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        };
        if ok != 0 {
            return Ok(());
        }
        // Fallback for virtual filesystems (e.g. WSL2 9P `\\wsl.localhost\...`) that may reject WRITE_THROUGH:
        let ok_basic = unsafe { MoveFileExW(src.as_ptr(), dst.as_ptr(), MOVEFILE_REPLACE_EXISTING) };
        if ok_basic != 0 {
            return Ok(());
        }
        Err(io::Error::last_os_error())
    }
    #[cfg(not(windows))]
    {
        fs::rename(tmp_path, final_path)
    }
}

/// Atomically writes `runtime.json` via temporary sibling file + atomic replace.
/// Enforces owner-only permissions (`0o700` dir / `0o600` file) on Unix/macOS.
pub fn write_runtime_atomic_in(
    base_dir: &Path,
    discovery: &RuntimeDiscovery,
) -> io::Result<PathBuf> {
    fs::create_dir_all(base_dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(base_dir, fs::Permissions::from_mode(0o700));
    }

    let final_path = runtime_file_path_in(base_dir);
    let tmp_path = base_dir.join(format!("runtime.{}.tmp", discovery.daemon_pid));
    let payload = serde_json::to_vec_pretty(discovery)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;

    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp_path)?;
        f.write_all(&payload)?;
        f.sync_all()?;
    }
    #[cfg(not(unix))]
    {
        fs::write(&tmp_path, payload)?;
    }

    atomic_replace_file(&tmp_path, &final_path)?;
    Ok(final_path)
}

pub fn read_runtime_from(base_dir: &Path) -> io::Result<RuntimeDiscovery> {
    let bytes = fs::read(runtime_file_path_in(base_dir))?;
    serde_json::from_slice(&bytes).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

pub fn read_runtime() -> io::Result<RuntimeDiscovery> {
    let dir = tracka_data_dir()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "home directory not resolved"))?;
    read_runtime_from(&dir)
}

pub fn launcher_file_path_in(base_dir: &Path) -> PathBuf {
    base_dir.join("launcher.json")
}

pub fn spool_dir_in(base_dir: &Path) -> PathBuf {
    base_dir.join("spool")
}

pub fn wake_lock_path_in(base_dir: &Path) -> PathBuf {
    base_dir.join("wake.lock")
}

/// Validates that `path` points to an existing local TrackA desktop executable
/// (`TrackA` / `tracka-desktop`), blocking relative paths, SMB/UNC coercion, and arbitrary binaries.
pub fn is_safe_desktop_executable_path(path: &Path) -> bool {
    if !path.is_absolute() {
        return false;
    }
    let raw = path.to_string_lossy();
    let lower = raw.to_ascii_lowercase();
    // Block SMB/UNC paths (`\\server\share` or `\\?\UNC\...` or `//server/...`), while permitting `\\?\C:\...`
    if lower.starts_with("\\\\?\\unc\\")
        || lower.starts_with("//")
        || (lower.starts_with("\\\\") && !lower.starts_with("\\\\?\\"))
    {
        return false;
    }
    if let Ok(meta) = fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() || !meta.is_file() {
            return false;
        }
    } else {
        return false;
    }
    #[cfg(windows)]
    {
        let ext_ok = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("exe"))
            .unwrap_or(false);
        if !ext_ok {
            return false;
        }
    }
    let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
        return false;
    };
    matches!(
        stem.to_ascii_lowercase().as_str(),
        "tracka" | "tracka-desktop"
    )
}

fn write_json_atomic_private(base_dir: &Path, final_path: &Path, payload: &[u8]) -> io::Result<()> {
    fs::create_dir_all(base_dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(base_dir, fs::Permissions::from_mode(0o700));
    }
    let fname = final_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("tmp");
    let tmp_path = base_dir.join(format!(
        ".{}.{}.{}.tmp",
        fname,
        std::process::id(),
        now_epoch_ms()
    ));

    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp_path)?;
        f.write_all(payload)?;
        f.sync_all()?;
    }
    #[cfg(not(unix))]
    {
        fs::write(&tmp_path, payload)?;
    }

    let res = atomic_replace_file(&tmp_path, final_path);
    if res.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    res
}

pub fn write_launcher_config_in(base_dir: &Path, cfg: &LauncherConfig) -> io::Result<PathBuf> {
    let final_path = launcher_file_path_in(base_dir);
    let payload =
        serde_json::to_vec_pretty(cfg).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    write_json_atomic_private(base_dir, &final_path, &payload)?;
    Ok(final_path)
}

pub fn read_launcher_config_from(base_dir: &Path) -> io::Result<LauncherConfig> {
    let bytes = fs::read(launcher_file_path_in(base_dir))?;
    serde_json::from_slice(&bytes).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

/// Atomically acquires a short-lived wake slot (`wake.lock`) so concurrent hooks firing within
/// `window_ms` while TrackA Desktop is booting only spawn ONE desktop process (zero stampede).
pub fn try_acquire_wake_slot_in(base_dir: &Path, now_ms: i64, window_ms: i64) -> bool {
    let _ = fs::create_dir_all(base_dir);
    let lock_path = wake_lock_path_in(base_dir);

    let try_create = || -> bool {
        use std::io::Write;
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        if let Ok(mut f) = opts.open(&lock_path) {
            let _ = f.write_all(now_ms.to_string().as_bytes());
            true
        } else {
            false
        }
    };

    if try_create() {
        return true;
    }

    // Check whether existing lock has expired
    let expired = fs::read_to_string(&lock_path)
        .ok()
        .and_then(|s| s.trim().parse::<i64>().ok())
        .map(|ts| now_ms.saturating_sub(ts) >= window_ms || ts > now_ms + window_ms)
        .unwrap_or(true);

    if expired {
        let _ = fs::remove_file(&lock_path);
        return try_create();
    }
    false
}

pub fn clear_wake_slot_in(base_dir: &Path) {
    let _ = fs::remove_file(wake_lock_path_in(base_dir));
}

/// Returns `true` if `wake.lock` was written within `window_ms` of `now_ms`,
/// indicating an in-flight background hook auto-wake rather than a user-initiated app reopen.
pub fn is_recent_wake_slot_in(base_dir: &Path, now_ms: i64, window_ms: i64) -> bool {
    let lock_path = wake_lock_path_in(base_dir);
    fs::read_to_string(&lock_path)
        .ok()
        .and_then(|s| s.trim().parse::<i64>().ok())
        .map(|ts| {
            let delta = now_ms.saturating_sub(ts);
            (0..=window_ms).contains(&delta)
        })
        .unwrap_or(false)
}

/// Enqueues a single missed `RawHookEnvelope` into `<base_dir>/spool/` while TrackA Desktop
/// is waking up, bounded strictly to `MAX_SPOOL_FILES` and `MAX_SPOOL_FILE_BYTES`.
pub fn enqueue_spool_envelope_in(
    base_dir: &Path,
    envelope: &RawHookEnvelope,
) -> io::Result<Option<PathBuf>> {
    let payload =
        serde_json::to_vec(envelope).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    if payload.len() as u64 > MAX_SPOOL_FILE_BYTES {
        return Ok(None);
    }

    let spool_dir = spool_dir_in(base_dir);
    fs::create_dir_all(&spool_dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&spool_dir, fs::Permissions::from_mode(0o700));
    }

    let mut existing: Vec<PathBuf> = fs::read_dir(&spool_dir)?
        .filter_map(|e| e.ok().map(|ent| ent.path()))
        .filter(|p| {
            p.extension()
                .and_then(|ext| ext.to_str())
                .map(|ext| ext.eq_ignore_ascii_case("json"))
                .unwrap_or(false)
        })
        .collect();
    existing.sort();

    while existing.len() >= MAX_SPOOL_FILES {
        let oldest = existing.remove(0);
        let _ = fs::remove_file(oldest);
    }

    let ts = envelope.captured_at_ms.max(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    let file_name = format!(
        "{:015}-{:08}-{:09}.json",
        ts, envelope.client_pid, nanos
    );
    let final_path = spool_dir.join(file_name);
    write_json_atomic_private(&spool_dir, &final_path, &payload)?;
    Ok(Some(final_path))
}

/// Drains and deletes all spooled `RawHookEnvelope` files in chronological order.
pub fn drain_spool_envelopes_in(base_dir: &Path) -> Vec<RawHookEnvelope> {
    let spool_dir = spool_dir_in(base_dir);
    let Ok(rd) = fs::read_dir(&spool_dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = rd
        .filter_map(|e| e.ok().map(|ent| ent.path()))
        .filter(|p| {
            p.extension()
                .and_then(|ext| ext.to_str())
                .map(|ext| ext.eq_ignore_ascii_case("json"))
                .unwrap_or(false)
        })
        .collect();
    files.sort();

    let mut out = Vec::with_capacity(files.len());
    for path in files {
        let valid_meta = fs::symlink_metadata(&path)
            .ok()
            .filter(|m| !m.file_type().is_symlink() && m.is_file() && m.len() <= MAX_SPOOL_FILE_BYTES);
        if valid_meta.is_some() {
            if let Ok(bytes) = fs::read(&path) {
                if let Ok(env) = serde_json::from_slice::<RawHookEnvelope>(&bytes) {
                    out.push(env);
                }
            }
        }
        let _ = fs::remove_file(&path);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verify_agent_stdout_contracts() {
        assert_eq!(
            hook_stdout_contract(&AgentKind::ClaudeCode, "UserPromptSubmit"),
            b""
        );
        assert_eq!(
            hook_stdout_contract(&AgentKind::ClaudeCode, "PermissionRequest"),
            b""
        );
        assert_eq!(
            hook_stdout_contract(&AgentKind::Antigravity, "Stop"),
            b"{\"decision\":\"stop\"}"
        );
        assert_eq!(
            hook_stdout_contract(&AgentKind::Antigravity, "PostToolUse"),
            b"{}"
        );
        assert_eq!(hook_stdout_contract(&AgentKind::Cursor, "stop"), b"{}");
        assert_eq!(
            hook_stdout_contract(&AgentKind::Cursor, "beforeSubmitPrompt"),
            b"{\"continue\":true}"
        );
        assert_eq!(hook_stdout_contract(&AgentKind::CodexCli, "Stop"), b"");
        assert_eq!(
            hook_stdout_contract(&AgentKind::GeminiCli, "AfterAgent"),
            b"{}"
        );
    }

    #[test]
    fn verify_unsafe_gating_hooks_are_blocked() {
        assert!(!is_event_safe_to_mount(
            &AgentKind::Antigravity,
            "PreToolUse"
        ));
        assert!(is_event_safe_to_mount(
            &AgentKind::Antigravity,
            "PostToolUse"
        ));
        assert!(!is_event_safe_to_mount(&AgentKind::Cursor, "preToolUse"));
        assert!(is_event_safe_to_mount(&AgentKind::Cursor, "afterFileEdit"));
        assert!(!is_event_safe_to_mount(&AgentKind::GeminiCli, "BeforeTool"));
        assert!(is_event_safe_to_mount(
            &AgentKind::ClaudeCode,
            "PermissionRequest"
        ));
    }

    #[test]
    fn parse_env_context_cli_strings() {
        assert_eq!(
            EnvContext::from_cli_opt(Some("wsl:Ubuntu")),
            EnvContext::Wsl {
                distro: "Ubuntu".to_string()
            }
        );
    }

    #[test]
    fn launcher_exe_guard_blocks_unc_and_untrusted_binaries() {
        let dir = env::temp_dir().join(format!("tracka_proto_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let valid_name = if cfg!(windows) {
            "tracka-desktop.exe"
        } else {
            "tracka-desktop"
        };
        let valid_bin = dir.join(valid_name);
        fs::write(&valid_bin, b"stub").unwrap();
        assert!(is_safe_desktop_executable_path(&valid_bin));

        let rogue_name = if cfg!(windows) { "cmd.exe" } else { "sh" };
        let rogue_bin = dir.join(rogue_name);
        fs::write(&rogue_bin, b"stub").unwrap();
        assert!(!is_safe_desktop_executable_path(&rogue_bin));
        assert!(!is_safe_desktop_executable_path(Path::new(
            r"\\evil.example.com\share\TrackA.exe"
        )));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn spool_queue_preserves_order_caps_at_32_and_wake_lock_prevents_stampede() {
        let dir = env::temp_dir().join(format!("tracka_spool_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        for i in 0..36 {
            let env = RawHookEnvelope {
                agent: AgentKind::ClaudeCode,
                raw_event_name: format!("ev-{i}"),
                environment: EnvContext::WindowsNative,
                cwd: None,
                client_pid: 100 + i,
                parent_pid: None,
                agent_pid: None,
                host_app: None,
                captured_at_ms: 1_000 + (i as i64),
                stdin_truncated: false,
                stdin_json: serde_json::Value::Null,
            };
            enqueue_spool_envelope_in(&dir, &env).unwrap();
        }

        let drained = drain_spool_envelopes_in(&dir);
        assert_eq!(drained.len(), MAX_SPOOL_FILES);
        assert_eq!(drained.first().unwrap().raw_event_name, "ev-4");
        assert_eq!(drained.last().unwrap().raw_event_name, "ev-35");
        assert!(drain_spool_envelopes_in(&dir).is_empty());

        // Wake lock stampede protection + window expiry + recent-wake detection
        assert!(!is_recent_wake_slot_in(&dir, 10_000, 10_000));
        assert!(try_acquire_wake_slot_in(&dir, 10_000, 4_000));
        assert!(is_recent_wake_slot_in(&dir, 10_500, 10_000));
        assert!(!is_recent_wake_slot_in(&dir, 20_001, 10_000));
        assert!(!try_acquire_wake_slot_in(&dir, 11_500, 4_000));
        assert!(try_acquire_wake_slot_in(&dir, 14_001, 4_000));
        clear_wake_slot_in(&dir);
        assert!(!is_recent_wake_slot_in(&dir, 14_050, 10_000));
        assert!(try_acquire_wake_slot_in(&dir, 14_100, 4_000));

        let _ = fs::remove_dir_all(&dir);
    }
}
