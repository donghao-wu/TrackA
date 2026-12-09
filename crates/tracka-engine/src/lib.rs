pub mod engine;
pub mod fsm;
pub mod handoff;
pub mod ingest;
pub mod storage;
pub mod watchdog;

pub use engine::{
    default_adapters, default_phase1_adapters, validate_and_normalize_hotkey, AppSettings,
    CommunityPresetStatus, EngineConfig, InstantJumpDecision, PingPongJumpTracker,
    StatusTransitionEvent, TrackaEngine, DEFAULT_HOTKEY_INSTANT_JUMP, DEFAULT_HOTKEY_TOGGLE_DRAWER,
    DEFAULT_HOTKEY_TOGGLE_PILL,
};
pub use handoff::export_session_handoff_markdown;
pub use ingest::{IngestConfig, IngestServer, IngestStatsSnapshot};
pub use storage::{HookBackupRecord, SessionStore, StorageError};
pub use tracka_adapters::{AgentAdapter, DetectReport};
pub use tracka_platform::PlatformBridge;
pub use watchdog::{OsProcessInspector, ProcessInspector, ProcessSnapshot, ReconcileOutcome};
