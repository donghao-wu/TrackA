use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use thiserror::Error;
use tracka_protocol::{AgentKind, ApprovalConfidence, EnvContext, RawHookEnvelope, SessionStatus};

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
pub struct StepItem {
    pub title: String,
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NormalizedEvent {
    pub session_key: String,
    pub parent_session_key: Option<String>,
    pub agent: AgentKind,
    pub environment: EnvContext,
    pub workspace_path: Option<String>,
    pub transcript_path: Option<String>,
    pub model_name: Option<String>,
    pub status_transition: Option<SessionStatus>,
    pub approval_confidence: Option<ApprovalConfidence>,
    pub status_reason: Option<String>,
    pub prompt_text: Option<String>,
    pub current_focus: Option<String>,
    pub steps_update: Option<Vec<StepItem>>,
    pub modified_file: Option<String>,
    pub tool_summary: Option<String>,
    pub agent_conclusion: Option<String>,
    pub is_subagent_event: bool,
    pub timestamp_ms: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TranscriptDelta {
    pub new_offset: u64,
    pub summary_title: Option<String>,
    pub latest_steps: Option<Vec<StepItem>>,
    pub last_agent_conclusion: Option<String>,
}

/// Core adapter interface implemented by each supported AI coding agent in Phase 1 & Phase 3.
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
