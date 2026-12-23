pub mod antigravity;
pub mod claude;
pub mod cleaner;
pub mod codex;
pub mod cursor;
pub mod custom;
pub mod gemini;
pub mod installer;
pub mod risk;
pub mod wsl;

pub use antigravity::{sniff_antigravity_parent_and_role, AntigravityAdapter};
pub use claude::ClaudeCodeAdapter;
pub use codex::CodexAdapter;
pub use cursor::CursorAdapter;
pub use custom::{
    builtin_community_presets, load_custom_adapters_from_dir, validate_custom_adapter_spec,
    CustomAdapterSpec, CustomFieldMappings, DeclarativeCustomAdapter,
};
pub use gemini::GeminiCliAdapter;
pub use risk::{
    classify_approval_risk, classify_shell_command_risk, is_sensitive_file_target,
    split_compound_shell_commands,
};
pub use wsl::{
    discover_wsl_distros, parse_wsl_list_utf16le, resolve_home_for_env, resolve_host_readable_path,
    windows_to_wsl_path, wsl_to_windows_host_path, WslDistroInfo,
};

/// Upper bound of transcript bytes read per incremental tick to prevent OOM or Watchdog stalls.
pub const MAX_TRANSCRIPT_READ_BYTES_PER_TICK: u64 = 2 * 1024 * 1024;
/// Upper bound for monolithic legacy JSON chat transcripts (Gemini CLI `.json`).
pub const MAX_MONOLITHIC_JSON_BYTES: u64 = 16 * 1024 * 1024;

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use thiserror::Error;
use tracka_protocol::{
    AgentKind, ApprovalConfidence, CommandRiskLevel, EnvContext, RawHookEnvelope, SessionStatus,
    StepItem, TokenTurnUsage,
};

#[derive(Debug, Error)]
pub enum AdapterError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("Configuration parse error: {0}")]
    Parse(String),
    #[error("Unsafe hook event blocked by security policy: {0}")]
    UnsafeHookEvent(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DetectReport {
    pub agent: AgentKind,
    pub environment: EnvContext,
    pub installed: bool,
    pub hooks_configured: bool,
    pub config_path: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NormalizedEvent {
    pub session_key: String,
    pub parent_session_key: Option<String>,
    pub agent: AgentKind,
    pub environment: EnvContext,
    pub agent_pid: Option<u32>,
    pub host_app: Option<String>,
    pub workspace_path: Option<String>,
    pub transcript_path: Option<String>,
    pub model_name: Option<String>,
    pub status_transition: Option<SessionStatus>,
    pub approval_confidence: Option<ApprovalConfidence>,
    pub risk_level: Option<CommandRiskLevel>,
    pub status_reason: Option<String>,
    pub prompt_text: Option<String>,
    pub native_summary_title: Option<String>,
    pub current_focus: Option<String>,
    pub steps_update: Option<Vec<StepItem>>,
    pub modified_file: Option<String>,
    pub tool_summary: Option<String>,
    pub increment_tool_count: bool,
    pub agent_conclusion: Option<String>,
    #[serde(default)]
    pub token_turn: Option<TokenTurnUsage>,
    pub subagent_delta: i32,
    pub is_subagent_only: bool,
    pub is_session_end: bool,
    pub is_new_turn: bool,
    pub timestamp_ms: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TranscriptDelta {
    pub new_offset: u64,
    pub summary_title: Option<String>,
    pub latest_steps: Option<Vec<StepItem>>,
    pub current_focus: Option<String>,
    pub last_agent_conclusion: Option<String>,
    pub git_branch: Option<String>,
    pub pending_question: Option<String>,
    pub latest_model: Option<String>,
    pub detected_workspace: Option<String>,
    pub detected_session_id: Option<String>,
    pub token_turns: Vec<TokenTurnUsage>,
}

pub trait AgentAdapter: Send + Sync {
    fn kind(&self) -> AgentKind;
    fn detect(&self, env: &EnvContext) -> Result<DetectReport, AdapterError>;
    fn install_hooks(
        &self,
        env: &EnvContext,
        hook_binary: &Path,
    ) -> Result<Option<PathBuf>, AdapterError>;
    fn uninstall_hooks(&self, env: &EnvContext) -> Result<(), AdapterError>;
    fn normalize_hook(
        &self,
        envelope: &RawHookEnvelope,
    ) -> Result<Vec<NormalizedEvent>, AdapterError>;
    fn parse_transcript_delta(
        &self,
        path: &Path,
        from_offset: u64,
    ) -> Result<TranscriptDelta, AdapterError>;
}
