pub mod avatar;
pub mod digest;
pub mod jump_tracker;
pub mod settings;
pub mod engine;
pub mod fsm;
pub mod git_diff;
pub mod handoff;
pub mod ingest;
pub mod llm;
pub mod mobile;
pub mod official_quota;
pub mod quick_reply;
pub mod session_title;
pub mod storage;
pub mod synthesis;
pub mod telemetry;
pub mod transcript_tail;
pub mod updater;
pub mod watchdog;

pub use digest::build_daily_digest;
pub use engine::{
    clear_custom_pill_avatar_in, default_adapters, default_phase1_adapters,
    default_quick_reply_presets, load_custom_pill_avatar_data_url_in, sanitize_avatar_filename,
    save_custom_pill_avatar_in, sniff_safe_raster_image, validate_and_normalize_hotkey,
    AppSettings, ApprovalsChangedCallback, CommunityPresetStatus, EngineConfig,
    InstantJumpDecision, PingPongJumpTracker, StatusTransitionEvent, TrackaEngine,
    DEFAULT_CONTEXT_CRITICAL_TOKENS, DEFAULT_CONTEXT_WARN_TOKENS, DEFAULT_HOTKEY_INSTANT_JUMP,
    DEFAULT_HOTKEY_TOGGLE_DRAWER, DEFAULT_HOTKEY_TOGGLE_PILL, MAX_CUSTOM_AVATAR_BYTES,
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
pub use handoff::{export_multi_session_handoff_markdown, export_session_handoff_markdown};
pub use ingest::{IngestConfig, IngestServer, IngestStatsSnapshot};
pub use mobile::{evaluate_push_policy, MobileBridgeManager};
pub use official_quota::OfficialQuotaManager;
pub use quick_reply::{
    build_enriched_focus_target, extract_raw_cli_session_id, validate_cli_resume_session_id,
    QuickReplyManager, QuickReplyStatusCallback,
};
pub use storage::{HookBackupRecord, ScanCursorRecord, SessionStore, StorageError};
pub use synthesis::{
    build_multi_session_handoff, build_workspace_briefs, detect_file_collisions,
    normalize_workspace_key, synthesize_sessions,
};
pub use telemetry::{ModelPricePerMillion, PricingCatalog};
pub use transcript_tail::{extract_latest_decision_snippet, extract_session_transcript_tail};
pub use updater::{
    check_latest_github_release, is_newer_version, parse_github_release_payload, parse_semver,
    UpdateCheckResult,
};
pub use tracka_adapters::{AgentAdapter, DetectReport};
pub use tracka_platform::PlatformBridge;
pub use watchdog::{
    auto_archive_inactive_sessions, OsProcessInspector, ProcessInspector, ProcessSnapshot,
    ReconcileOutcome, DEFAULT_ACTIVE_SESSION_TTL_HOURS,
};
