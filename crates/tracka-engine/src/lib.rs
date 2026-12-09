pub mod digest;
pub mod engine;
pub mod fsm;
pub mod git_diff;
pub mod handoff;
pub mod ingest;
pub mod llm;
pub mod storage;
pub mod telemetry;
pub mod watchdog;

pub use digest::build_daily_digest;
pub use engine::{
    default_adapters, default_phase1_adapters, validate_and_normalize_hotkey, AppSettings,
    CommunityPresetStatus, EngineConfig, InstantJumpDecision, PingPongJumpTracker,
    StatusTransitionEvent, TrackaEngine, DEFAULT_CONTEXT_CRITICAL_TOKENS,
    DEFAULT_CONTEXT_WARN_TOKENS, DEFAULT_HOTKEY_INSTANT_JUMP, DEFAULT_HOTKEY_TOGGLE_DRAWER,
    DEFAULT_HOTKEY_TOGGLE_PILL,
};
pub use git_diff::{
    build_ide_file_deep_link, collect_file_diff_preview, collect_workspace_git_diff,
    validate_git_rel_path,
};
pub use llm::{
    build_pinned_http_agent, build_session_sampling_context, generate_memory_anchor,
    is_forbidden_cloud_ip, parse_http_url, resolve_and_validate_endpoint, strip_think_blocks,
    EndpointMode,
};
pub use handoff::export_session_handoff_markdown;
pub use ingest::{IngestConfig, IngestServer, IngestStatsSnapshot};
pub use storage::{HookBackupRecord, ScanCursorRecord, SessionStore, StorageError};
pub use telemetry::{ModelPricePerMillion, PricingCatalog};
pub use tracka_adapters::{AgentAdapter, DetectReport};
pub use tracka_platform::PlatformBridge;
pub use watchdog::{OsProcessInspector, ProcessInspector, ProcessSnapshot, ReconcileOutcome};
