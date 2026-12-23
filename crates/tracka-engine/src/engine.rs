pub use crate::avatar::{
    clear_custom_pill_avatar_in, load_custom_pill_avatar_data_url_in, sanitize_avatar_filename,
    save_custom_pill_avatar_in, sniff_safe_raster_image, MAX_CUSTOM_AVATAR_BYTES,
};
pub use crate::jump_tracker::{InstantJumpDecision, PingPongJumpTracker};
use crate::settings::default_pill_avatar;
pub use crate::settings::{
    default_quick_reply_presets, validate_and_normalize_hotkey, AppSettings,
    DEFAULT_CONTEXT_CRITICAL_TOKENS, DEFAULT_CONTEXT_WARN_TOKENS, DEFAULT_HOTKEY_INSTANT_JUMP,
    DEFAULT_HOTKEY_TOGGLE_DRAWER, DEFAULT_HOTKEY_TOGGLE_PILL,
};
use crate::digest::build_daily_digest;
use crate::fsm::{apply_normalized_event, FsmApplyOutcome};
use crate::git_diff::{
    build_ide_file_deep_link, collect_file_diff_preview, collect_workspace_git_diff,
    validate_git_rel_path, GitDiffCache,
};
use crate::handoff::export_session_handoff_markdown;
use crate::ingest::{IngestConfig, IngestServer, IngestStatsSnapshot};
use crate::llm::{
    build_session_sampling_context, generate_memory_anchor, generate_smart_handoff_prompt,
    should_auto_summarize_status, test_llm_connection,
};
use crate::official_quota::OfficialQuotaManager;
use crate::quick_reply::{QuickReplyManager, QuickReplyStatusCallback};
use crate::storage::{HookBackupRecord, SessionStore, StorageError};
use crate::synthesis::{
    build_multi_session_handoff, build_workspace_briefs, synthesize_sessions,
};
use crate::telemetry::{
    current_local_tz_offset_ms, default_telemetry_roots, scan_recent_local_transcripts,
    PricingCatalog,
};
use crate::watchdog::{
    auto_archive_inactive_sessions, reconcile_active_sessions_with_ttl, OsProcessInspector,
    ProcessInspector, ReconcileOutcome, DEFAULT_ACTIVE_SESSION_TTL_HOURS,
};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::fs;
use std::io;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use tracka_adapters::cleaner::{scrub_secrets, truncate_chars};
use tracka_adapters::{
    builtin_community_presets, classify_approval_risk, discover_wsl_distros,
    load_custom_adapters_from_dir, sniff_antigravity_parent_and_role, validate_custom_adapter_spec,
    AgentAdapter, AntigravityAdapter, ClaudeCodeAdapter, CodexAdapter, CursorAdapter,
    CustomAdapterSpec, DeclarativeCustomAdapter, DetectReport, GeminiCliAdapter,
};
use tracka_platform::{
    create_credential_vault, mask_api_key, parse_valid_terminal_pane, CredentialVault,
    PlatformBridge, CURSOR_SESSION_COOKIE_SLOT, LLM_API_KEY_SLOT, MOBILE_FEISHU_SECRET_SLOT,
    MOBILE_WEBHOOK_SECRET_SLOT,
};
use tracka_protocol::{
    drain_spool_envelopes_in, is_valid_identifier, now_epoch_ms, AgentKind, ApprovalConfidence,
    ApprovalGateDecision, ApprovalGateResponse, CommandRiskLevel, CrossSessionSynthesis,
    EnvContext, GitDiffSnapshot, LlmKeyStatus, LlmTestResult, MemoryAnchor, MobileSecretStatus,
    PendingApprovalView, QuickReplyCapability, QuickReplyOutcome, RawHookEnvelope, SessionRecord,
    SessionStatus, SessionSummaryCounts, StaleNagEvent, UsageReportPayload, WorkspaceBriefSnapshot,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommunityPresetStatus {
    pub id: String,
    pub display_name: String,
    pub config_path: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatusTransitionEvent {
    pub session: SessionRecord,
    pub previous_status: Option<SessionStatus>,
}

pub type SessionsChangedCallback = Arc<dyn Fn() + Send + Sync + 'static>;
pub type StaleNagCallback = Arc<dyn Fn(&StaleNagEvent) + Send + Sync + 'static>;
pub type StatusTransitionCallback = Arc<dyn Fn(&StatusTransitionEvent) + Send + Sync + 'static>;
pub type ApprovalsChangedCallback = Arc<dyn Fn(&[PendingApprovalView]) + Send + Sync + 'static>;

const APPROVAL_GATE_TIMEOUT_SECS: u64 = 55;
static APPROVAL_ID_SEQ: AtomicU64 = AtomicU64::new(1);

struct PendingApprovalEntry {
    view: PendingApprovalView,
    responder: mpsc::Sender<ApprovalGateResponse>,
}

pub struct EngineConfig {
    pub ingest: IngestConfig,
    pub db_path: Option<PathBuf>,
    pub watchdog_interval_ms: u64,
}

impl Default for EngineConfig {
    fn default() -> Self {
        let ingest = IngestConfig::default();
        let db_path = Some(ingest.data_dir.join("tracka.db"));
        Self {
            ingest,
            db_path,
            watchdog_interval_ms: 5_000,
        }
    }
}

const LLM_QUEUE_CAPACITY: usize = 16;

struct CoreShared {
    data_dir: PathBuf,
    custom_home_override: RwLock<Option<PathBuf>>,
    store: SessionStore,
    adapters: RwLock<HashMap<AgentKind, Box<dyn AgentAdapter>>>,
    inspector: Box<dyn ProcessInspector>,
    vault: Arc<dyn CredentialVault>,
    change_listeners: Mutex<Vec<SessionsChangedCallback>>,
    nag_listeners: Mutex<Vec<StaleNagCallback>>,
    transition_listeners: Mutex<Vec<StatusTransitionCallback>>,
    approvals_listeners: Mutex<Vec<ApprovalsChangedCallback>>,
    pending_approvals: Mutex<HashMap<String, PendingApprovalEntry>>,
    quick_reply: QuickReplyManager,
    telemetry_scan_running: AtomicBool,
    git_diff_cache: Mutex<GitDiffCache>,
    official_quota: OfficialQuotaManager,
    llm_queue: (Mutex<VecDeque<(String, Instant)>>, Condvar),
    llm_stop: AtomicBool,
}

struct AtomicFlagGuard<'a>(&'a AtomicBool);
impl Drop for AtomicFlagGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

impl CoreShared {
    fn load_settings_sanitized(&self) -> AppSettings {
        let mut settings = self
            .store
            .get_setting("app_settings")
            .ok()
            .flatten()
            .and_then(|raw| serde_json::from_str::<AppSettings>(&raw).ok())
            .unwrap_or_default();
        settings.sanitize_appearance();
        settings.sanitize_hotkeys_fallback();
        settings
    }

    fn enqueue_auto_summarize(&self, session: &SessionRecord) {
        if session.flags.archived
            || session.parent_session_id.is_some()
            || !should_auto_summarize_status(session.status)
        {
            return;
        }
        let settings = self.load_settings_sanitized();
        if !settings.llm_auto_summarize || settings.llm_mode == "off" {
            return;
        }
        let (_ctx, new_hash) = build_session_sampling_context(session);
        if let Ok(Some(existing)) = self.store.get_ai_summary(&session.session_id) {
            if existing.source_hash == new_hash {
                return;
            }
        }
        // PRD v0.2 M1: debounce WAITING_APPROVAL / WAITING_INPUT by 2 seconds so instant approvals
        // (<2s) never waste outbound cloud API tokens.
        let ready_at = if matches!(
            session.status,
            SessionStatus::WaitingApproval | SessionStatus::WaitingInput
        ) {
            Instant::now() + Duration::from_secs(2)
        } else {
            Instant::now()
        };
        let (lock, cvar) = &self.llm_queue;
        if let Ok(mut q) = lock.lock() {
            if let Some(existing_entry) = q.iter_mut().find(|(id, _)| id == &session.session_id) {
                existing_entry.1 = existing_entry.1.min(ready_at);
                cvar.notify_one();
            } else {
                if q.len() >= LLM_QUEUE_CAPACITY {
                    let _ = q.pop_front();
                }
                q.push_back((session.session_id.clone(), ready_at));
                cvar.notify_one();
            }
        }
    }

    fn run_llm_summary_job(
        &self,
        session_id: &str,
        force: bool,
        auto_triggered: bool,
    ) -> Result<Option<MemoryAnchor>, String> {
        let settings = self.load_settings_sanitized();
        if settings.llm_mode == "off" {
            return Err("智能摘要引擎当前已关闭，请先在「接入与设置」中开启".to_string());
        }
        let Some(session) = self.store.get_session(session_id).map_err(|e| e.to_string())? else {
            return Err("未找到该会话".to_string());
        };
        if auto_triggered {
            // Re-verify session is still in an auto-summarizable state after any debounce delay
            if session.flags.archived
                || session.parent_session_id.is_some()
                || !should_auto_summarize_status(session.status)
            {
                return Ok(None);
            }
        }
        if !force {
            let (_ctx, new_hash) = build_session_sampling_context(&session);
            if let Ok(Some(existing)) = self.store.get_ai_summary(session_id) {
                if existing.source_hash == new_hash {
                    return Ok(None);
                }
            }
        }
        let anchor = generate_memory_anchor(&settings, self.vault.as_ref(), &session)?;
        self.store
            .upsert_ai_summary(session_id, &anchor)
            .map_err(|e| e.to_string())?;
        self.notify_listeners();
        Ok(Some(anchor))
    }

    fn run_telemetry_scan_exclusive(
        &self,
        roots: &[(EnvContext, PathBuf)],
        now_ms: i64,
    ) -> usize {
        if self
            .telemetry_scan_running
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return 0;
        }
        let _guard = AtomicFlagGuard(&self.telemetry_scan_running);
        let count = if let Ok(adapters_guard) = self.adapters.read() {
            scan_recent_local_transcripts(&self.store, &adapters_guard, roots, now_ms)
        } else {
            0
        };
        if count > 0 {
            self.notify_listeners();
        }
        count
    }
    fn custom_adapters_dir(&self) -> PathBuf {
        self.data_dir.join("adapters")
    }

    fn backups_dir(&self) -> PathBuf {
        self.data_dir.join("backups")
    }

    fn build_custom_adapter(&self, spec: CustomAdapterSpec) -> DeclarativeCustomAdapter {
        let backup_dir = self.backups_dir();
        if let Ok(guard) = self.custom_home_override.read() {
            if let Some(ref home_dir) = *guard {
                return DeclarativeCustomAdapter::with_paths(spec, home_dir.clone(), backup_dir);
            }
        }
        DeclarativeCustomAdapter::with_backup_dir(spec, backup_dir)
    }

    fn reload_custom_adapters_into_map(&self) -> usize {
        let specs = load_custom_adapters_from_dir(&self.custom_adapters_dir());
        let count = specs.len();
        if let Ok(mut map) = self.adapters.write() {
            map.retain(|k, _| !matches!(k, AgentKind::Custom(_)));
            for spec in specs {
                let kind = AgentKind::Custom(spec.id.clone());
                map.insert(kind, Box::new(self.build_custom_adapter(spec)));
            }
        }
        count
    }

    fn notify_listeners(&self) {
        let cbs: Vec<SessionsChangedCallback> = self
            .change_listeners
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        for cb in cbs {
            cb();
        }
    }

    fn snapshot_pending_approvals(&self) -> Vec<PendingApprovalView> {
        let now = now_epoch_ms();
        let mut list: Vec<PendingApprovalView> = self
            .pending_approvals
            .lock()
            .map(|g| {
                g.values()
                    .filter(|e| e.view.expires_at_ms > now)
                    .map(|e| e.view.clone())
                    .collect()
            })
            .unwrap_or_default();
        list.sort_by(|a, b| a.created_at_ms.cmp(&b.created_at_ms));
        list
    }

    fn notify_approvals_listeners(&self) {
        let snapshot = self.snapshot_pending_approvals();
        let cbs: Vec<ApprovalsChangedCallback> = self
            .approvals_listeners
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        for cb in cbs {
            cb(&snapshot);
        }
    }

    fn cancel_all_pending_approvals(&self) {
        let drained: Vec<PendingApprovalEntry> = self
            .pending_approvals
            .lock()
            .map(|mut g| g.drain().map(|(_, v)| v).collect())
            .unwrap_or_default();
        for entry in drained {
            let _ = entry.responder.send(ApprovalGateResponse {
                decision: ApprovalGateDecision::Fallback,
                message: None,
            });
        }
        self.notify_approvals_listeners();
    }

    /// Evaluates an incoming Claude Code `PermissionRequest` approval gate (v0.4 M2):
    /// - If `remote_approval_enabled` is false OR risk level is `High` -> instant `Fallback` (<1ms).
    /// - Otherwise holds the gate up to 55s awaiting HUD `[Allow]` / `[Deny]` / `[Fallback]`.
    fn handle_approval_gate_request(&self, envelope: &RawHookEnvelope) -> ApprovalGateResponse {
        let fallback = || ApprovalGateResponse {
            decision: ApprovalGateDecision::Fallback,
            message: None,
        };
        if envelope.agent != AgentKind::ClaudeCode
            || !envelope
                .raw_event_name
                .eq_ignore_ascii_case("PermissionRequest")
        {
            return fallback();
        }
        let settings = self.load_settings_sanitized();
        if !settings.remote_approval_enabled {
            return fallback();
        }

        let j = &envelope.stdin_json;
        let tool_name = j
            .get("tool_name")
            .or_else(|| j.get("toolName"))
            .and_then(|v| v.as_str())
            .unwrap_or("Tool")
            .trim()
            .to_string();
        let tool_input = j
            .get("tool_input")
            .or_else(|| j.get("toolInput"))
            .unwrap_or(&serde_json::Value::Null);

        let fallback_msg = j.get("message").and_then(|v| v.as_str());
        let risk = classify_approval_risk(Some(&tool_name), tool_input, fallback_msg);
        // Default security guard: block High-risk remote approval unless user explicitly enabled `remote_approval_allow_high_risk` (v0.5).
        if risk == CommandRiskLevel::High && !settings.remote_approval_allow_high_risk {
            return fallback();
        }

        let raw_sid = j
            .get("session_id")
            .or_else(|| j.get("sessionId"))
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("pid-{}", envelope.client_pid));
        let session_id = format!("claude:{raw_sid}");

        let existing = self.store.get_session(&session_id).ok().flatten();
        let project_name = existing
            .as_ref()
            .map(|s| s.project_name.clone())
            .unwrap_or_else(|| {
                j.get("cwd")
                    .and_then(|v| v.as_str())
                    .or(envelope.cwd.as_deref())
                    .and_then(|p| p.replace('\\', "/").trim_end_matches('/').rsplit('/').next().map(str::to_string))
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "Claude Code".to_string())
            });
        let session_title = existing.as_ref().and_then(|s| s.session_title.clone());

        let detail = match tool_name.as_str() {
            "Bash" => tool_input
                .get("command")
                .or_else(|| tool_input.get("description"))
                .and_then(|v| v.as_str()),
            "Edit" | "MultiEdit" | "Write" | "Read" => {
                tool_input.get("file_path").and_then(|v| v.as_str())
            }
            _ => tool_input
                .get("command")
                .or_else(|| tool_input.get("file_path"))
                .or_else(|| tool_input.get("path"))
                .or_else(|| tool_input.get("description"))
                .and_then(|v| v.as_str()),
        };
        let raw_summary = match detail {
            Some(d) if !d.trim().is_empty() => format!("{tool_name}: {}", d.trim()),
            _ => tool_name.clone(),
        };
        let command_summary = scrub_secrets(&truncate_chars(&raw_summary, 140));

        let now = now_epoch_ms();
        let seq = APPROVAL_ID_SEQ.fetch_add(1, Ordering::Relaxed);
        let approval_id = format!("appr-{now}-{seq}");
        let view = PendingApprovalView {
            approval_id: approval_id.clone(),
            session_id: session_id.clone(),
            project_name,
            session_title,
            agent: AgentKind::ClaudeCode,
            tool_name,
            command_summary,
            risk_level: risk,
            created_at_ms: now,
            expires_at_ms: now + (APPROVAL_GATE_TIMEOUT_SECS as i64) * 1_000,
        };

        let (tx, rx) = mpsc::channel::<ApprovalGateResponse>();
        if let Ok(mut map) = self.pending_approvals.lock() {
            // Release any stale previous pending approval for the same session cleanly
            let stale_keys: Vec<String> = map
                .iter()
                .filter(|(_, e)| e.view.session_id == session_id)
                .map(|(k, _)| k.clone())
                .collect();
            for k in stale_keys {
                if let Some(old) = map.remove(&k) {
                    let _ = old.responder.send(fallback());
                }
            }
            map.insert(
                approval_id.clone(),
                PendingApprovalEntry {
                    view,
                    responder: tx,
                },
            );
        }
        self.notify_approvals_listeners();

        let resp = rx
            .recv_timeout(Duration::from_secs(APPROVAL_GATE_TIMEOUT_SECS))
            .unwrap_or_else(|_| fallback());

        if let Ok(mut map) = self.pending_approvals.lock() {
            map.remove(&approval_id);
        }
        self.notify_approvals_listeners();
        resp
    }

    fn resolve_pending_approval_inner(
        &self,
        approval_id: &str,
        decision: ApprovalGateDecision,
        reason: Option<String>,
    ) -> bool {
        let entry = self
            .pending_approvals
            .lock()
            .ok()
            .and_then(|mut map| map.remove(approval_id));
        let Some(entry) = entry else {
            return false;
        };
        let clean_msg = reason
            .map(|r| scrub_secrets(&truncate_chars(r.trim(), 200)))
            .filter(|s| !s.is_empty());
        let _ = entry.responder.send(ApprovalGateResponse {
            decision,
            message: clean_msg,
        });
        // Optimistically transition session back to Running when Allow is dispatched
        if decision == ApprovalGateDecision::Allow {
            if let Ok(Some(mut rec)) = self.store.get_session(&entry.view.session_id) {
                if rec.status == SessionStatus::WaitingApproval {
                    rec.status = SessionStatus::Running;
                    rec.status_reason = None;
                    rec.risk_level = None;
                    rec.flags.unread = false;
                    rec.status_changed_at_ms = now_epoch_ms();
                    let _ = self.store.upsert_session(&rec);
                    self.notify_listeners();
                }
            }
        }
        self.notify_approvals_listeners();
        true
    }

    fn handle_raw_envelope(&self, envelope: &RawHookEnvelope) {
        // Zero-network passive official quota capture from Claude Code v2.1.80+ statusLine / hooks
        if envelope.agent == AgentKind::ClaudeCode {
            if let Some(q) = crate::official_quota::claude::parse_claude_statusline_rate_limits(
                &envelope.stdin_json,
                envelope.captured_at_ms.max(now_epoch_ms()),
            ) {
                self.official_quota.record_passive_quota(&self.store, q);
            }
            if envelope.raw_event_name.eq_ignore_ascii_case("StatusLine") {
                return;
            }
        }

        let Ok(adapters_guard) = self.adapters.read() else {
            return;
        };
        let Some(adapter) = adapters_guard.get(&envelope.agent) else {
            return;
        };
        let Ok(mut events) = adapter.normalize_hook(envelope) else {
            return;
        };

        // Resolve persistent ancestor `agent_pid` and GUI `host_app` asynchronously on daemon side
        // (zero latency impact on `tracka-hook` which already received 202 Accepted!)
        for ev in &mut events {
            let is_wsl = matches!(ev.environment, EnvContext::Wsl { .. });
            if is_wsl {
                // WSL sessions run inside Linux; default host app to Windows Terminal when unknown
                // so clicking Jump can cleanly bring up the WSL terminal window.
                if ev.host_app.is_none() {
                    ev.host_app = Some("WindowsTerminal.exe".to_string());
                }
                continue;
            }
            if ev.agent_pid.is_none() {
                let already_has_pid = self
                    .store
                    .get_session(&ev.session_key)
                    .ok()
                    .flatten()
                    .and_then(|s| s.host_window.agent_pid)
                    .is_some();
                if !already_has_pid {
                    if let Some(ppid) = envelope.parent_pid {
                        let snap = self.inspector.capture_snapshot();
                        let (resolved_pid, resolved_app) = snap.resolve_ancestors_from_ppid(ppid);
                        ev.agent_pid = resolved_pid;
                        if ev.host_app.is_none() {
                            ev.host_app = resolved_app;
                        }
                    }
                }
            }
        }

        let captured_pane = envelope
            .stdin_json
            .get("__tracka_terminal_pane")
            .and_then(|v| v.as_str())
            .filter(|p| parse_valid_terminal_pane(p).is_some())
            .map(str::to_string);

        let mut any_changed = false;
        let mut transitions: Vec<StatusTransitionEvent> = Vec::new();
        for ev in events {
            let sid_for_pane = ev.session_key.clone();
            if let Ok(outcome) = apply_normalized_event(&self.store, adapter.as_ref(), ev) {
                if let Some(ref pane) = captured_pane {
                    let _ = self.store.update_session_terminal_pane(&sid_for_pane, pane);
                }
                match outcome {
                    FsmApplyOutcome::Updated {
                        session,
                        status_changed,
                        previous_status,
                    } => {
                        any_changed = true;
                        // Enqueue on every update to a summarizable session (deduplicated O(1) via `source_hash`!)
                        // so muted sessions and delayed post-transition conclusions are never missed (BH2-07).
                        self.enqueue_auto_summarize(&session);
                        if status_changed && is_notifiable_session(&session) {
                            transitions.push(StatusTransitionEvent {
                                session,
                                previous_status,
                            });
                        }
                    }
                    FsmApplyOutcome::FoldedSubagent {
                        parent_session_id: Some(_),
                    }
                    | FsmApplyOutcome::FilteredTransient { .. } => {
                        any_changed = true;
                    }
                    _ => {}
                }
            }
        }

        drop(adapters_guard);
        if any_changed {
            self.notify_listeners();
        }
        if !transitions.is_empty() {
            let cbs: Vec<StatusTransitionCallback> = self
                .transition_listeners
                .lock()
                .map(|g| g.clone())
                .unwrap_or_default();
            for tr in &transitions {
                for cb in &cbs {
                    cb(tr);
                }
            }
        }
    }

    fn run_watchdog_tick(&self, now_ms: i64) -> Result<ReconcileOutcome, StorageError> {
        let active_ttl_hours = self
            .store
            .get_setting("app_settings")
            .ok()
            .flatten()
            .and_then(|raw| serde_json::from_str::<AppSettings>(&raw).ok())
            .map(|mut s| {
                s.sanitize_appearance();
                s.active_session_ttl_hours
            })
            .unwrap_or(DEFAULT_ACTIVE_SESSION_TTL_HOURS);
        let outcome = {
            let Ok(adapters_guard) = self.adapters.read() else {
                return Ok(ReconcileOutcome::default());
            };
            reconcile_active_sessions_with_ttl(
                &self.store,
                &adapters_guard,
                self.inspector.as_ref(),
                now_ms,
                active_ttl_hours,
            )?
        };
        if outcome.changed_count > 0 {
            for s in &outcome.updated_sessions {
                self.enqueue_auto_summarize(s);
            }
            self.notify_listeners();
        }
        if !outcome.status_transitions.is_empty() {
            let notifiable: Vec<StatusTransitionEvent> = outcome
                .status_transitions
                .iter()
                .filter(|(s, _)| is_notifiable_session(s))
                .map(|(s, prev)| StatusTransitionEvent {
                    session: s.clone(),
                    previous_status: *prev,
                })
                .collect();
            if !notifiable.is_empty() {
                let cbs: Vec<StatusTransitionCallback> = self
                    .transition_listeners
                    .lock()
                    .map(|g| g.clone())
                    .unwrap_or_default();
                for tr in &notifiable {
                    for cb in &cbs {
                        cb(tr);
                    }
                }
            }
        }
        if !outcome.nag_events.is_empty() {
            let cbs: Vec<StaleNagCallback> = self
                .nag_listeners
                .lock()
                .map(|g| g.clone())
                .unwrap_or_default();
            for nag in &outcome.nag_events {
                for cb in &cbs {
                    cb(nag);
                }
            }
        }
        Ok(outcome)
    }
}

pub struct TrackaEngine {
    core: Arc<CoreShared>,
    ingest: IngestServer,
    watchdog_stop: Arc<AtomicBool>,
    watchdog_thread: Option<JoinHandle<()>>,
    llm_worker_thread: Option<JoinHandle<()>>,
}

impl TrackaEngine {
    pub fn start(config: EngineConfig) -> io::Result<Self> {
        Self::start_with_vault(
            config,
            default_adapters(),
            Box::new(OsProcessInspector),
            create_credential_vault(),
        )
    }

    pub fn start_with_custom(
        config: EngineConfig,
        adapters: HashMap<AgentKind, Box<dyn AgentAdapter>>,
        inspector: Box<dyn ProcessInspector>,
    ) -> io::Result<Self> {
        Self::start_with_vault(config, adapters, inspector, create_credential_vault())
    }

    pub fn start_with_vault(
        config: EngineConfig,
        adapters: HashMap<AgentKind, Box<dyn AgentAdapter>>,
        inspector: Box<dyn ProcessInspector>,
        vault: Arc<dyn CredentialVault>,
    ) -> io::Result<Self> {
        let store = match config.db_path {
            Some(ref p) => SessionStore::open(p)
                .map_err(|e| io::Error::new(io::ErrorKind::Other, e.to_string()))?,
            None => SessionStore::open_in_memory()
                .map_err(|e| io::Error::new(io::ErrorKind::Other, e.to_string()))?,
        };

        let _ = store.prune_expired_history(30, now_epoch_ms());
        reconcile_subagent_links_and_ghosts(&store);
        let boot_ttl_hours = store
            .get_setting("app_settings")
            .ok()
            .flatten()
            .and_then(|raw| serde_json::from_str::<AppSettings>(&raw).ok())
            .map(|mut s| {
                s.sanitize_appearance();
                s.active_session_ttl_hours
            })
            .unwrap_or(DEFAULT_ACTIVE_SESSION_TTL_HOURS);
        let _ = auto_archive_inactive_sessions(&store, boot_ttl_hours, now_epoch_ms());
        let data_dir = config.ingest.data_dir.clone();
        let ingest = IngestServer::start(config.ingest)?;
        let official_quota = OfficialQuotaManager::new();
        official_quota.load_from_store(&store);
        let core = Arc::new(CoreShared {
            data_dir,
            custom_home_override: RwLock::new(None),
            store,
            adapters: RwLock::new(adapters),
            inspector,
            vault,
            change_listeners: Mutex::new(Vec::new()),
            nag_listeners: Mutex::new(Vec::new()),
            transition_listeners: Mutex::new(Vec::new()),
            approvals_listeners: Mutex::new(Vec::new()),
            pending_approvals: Mutex::new(HashMap::new()),
            quick_reply: QuickReplyManager::new(),
            telemetry_scan_running: AtomicBool::new(false),
            git_diff_cache: Mutex::new(GitDiffCache::default()),
            official_quota,
            llm_queue: (Mutex::new(VecDeque::with_capacity(LLM_QUEUE_CAPACITY)), Condvar::new()),
            llm_stop: AtomicBool::new(false),
        });
        // Load any declarative community adapters already present in `<data_dir>/adapters/*.json`
        let existing_custom_dir = core.custom_adapters_dir();
        if existing_custom_dir.is_dir() {
            for spec in load_custom_adapters_from_dir(&existing_custom_dir) {
                if let Ok(mut map) = core.adapters.write() {
                    map.entry(AgentKind::Custom(spec.id.clone()))
                        .or_insert_with(|| Box::new(core.build_custom_adapter(spec)));
                }
            }
        }

        let sub_core = Arc::clone(&core);
        ingest.subscribe(Arc::new(move |envelope: &RawHookEnvelope| {
            sub_core.handle_raw_envelope(envelope);
        }));

        let gate_core = Arc::clone(&core);
        ingest.set_approval_gate_handler(Arc::new(move |envelope: &RawHookEnvelope| {
            gate_core.handle_approval_gate_request(envelope)
        }));

        // Immediately replay any hook events spooled while TrackA Desktop was waking up
        for spooled in drain_spool_envelopes_in(&core.data_dir) {
            core.handle_raw_envelope(&spooled);
        }

        let watchdog_stop = Arc::new(AtomicBool::new(false));
        if config.watchdog_interval_ms > 0 {
            let backfill_core = Arc::clone(&core);
            let _ = thread::Builder::new()
                .name("tracka-telemetry-backfill".to_string())
                .spawn(move || {
                    let _ = catch_unwind(AssertUnwindSafe(|| {
                        let roots = default_telemetry_roots();
                        let _ = backfill_core.run_telemetry_scan_exclusive(&roots, now_epoch_ms());
                    }));
                });
        }
        let wd_thread = if config.watchdog_interval_ms > 0 {
            let wd_core = Arc::clone(&core);
            let wd_flag = Arc::clone(&watchdog_stop);
            let interval = Duration::from_millis(config.watchdog_interval_ms);
            Some(
                thread::Builder::new()
                    .name("tracka-watchdog".to_string())
                    .spawn(move || {
                        let mut last_prune_ms = now_epoch_ms();
                        const PRUNE_PERIOD_MS: i64 = 6 * 3_600 * 1_000;
                        while !wd_flag.load(Ordering::Relaxed) {
                            thread::sleep(interval);
                            if wd_flag.load(Ordering::Relaxed) {
                                break;
                            }
                            let now = now_epoch_ms();
                            let _ = catch_unwind(AssertUnwindSafe(|| {
                                // Drain any hook envelopes spooled during brief ingest jitter so no event is orphaned
                                for env in drain_spool_envelopes_in(&wd_core.data_dir) {
                                    wd_core.handle_raw_envelope(&env);
                                }
                                let _ = wd_core.run_watchdog_tick(now);
                                if now.saturating_sub(last_prune_ms) >= PRUNE_PERIOD_MS {
                                    let _ = wd_core.store.prune_expired_history(30, now);
                                    last_prune_ms = now;
                                }
                            }));
                        }
                    })?,
            )
        } else {
            None
        };

        // Single bounded background worker for optional LLM Memory Anchors (capacity 16, deduplicated)
        let llm_core = Arc::clone(&core);
        let llm_worker_thread = Some(
            thread::Builder::new()
                .name("tracka-llm-worker".to_string())
                .spawn(move || {
                    let (lock, cvar) = &llm_core.llm_queue;
                    loop {
                        let next_sid = {
                            let Ok(mut q) = lock.lock() else {
                                break;
                            };
                            loop {
                                if llm_core.llm_stop.load(Ordering::Acquire) {
                                    break None;
                                }
                                let now = Instant::now();
                                if let Some(ready_idx) = q.iter().position(|(_, at)| *at <= now) {
                                    break q.remove(ready_idx).map(|(sid, _)| sid);
                                }
                                if let Some(earliest) = q.iter().map(|(_, at)| *at).min() {
                                    let wait_dur = earliest.saturating_duration_since(now);
                                    q = match cvar.wait_timeout(q, wait_dur) {
                                        Ok((g, _)) => g,
                                        Err(_) => return,
                                    };
                                } else {
                                    q = match cvar.wait(q) {
                                        Ok(g) => g,
                                        Err(_) => return,
                                    };
                                }
                            }
                        };
                        if let Some(sid) = next_sid {
                            let _ = catch_unwind(AssertUnwindSafe(|| {
                                let _ = llm_core.run_llm_summary_job(&sid, false, true);
                            }));
                        } else if llm_core.llm_stop.load(Ordering::Acquire) {
                            break;
                        }
                    }
                })?,
        );

        Ok(Self {
            core,
            ingest,
            watchdog_stop,
            watchdog_thread: wd_thread,
            llm_worker_thread,
        })
    }

    pub fn on_sessions_changed(&self, callback: SessionsChangedCallback) {
        if let Ok(mut list) = self.core.change_listeners.lock() {
            list.push(callback);
        }
    }

    pub fn on_stale_nag(&self, callback: StaleNagCallback) {
        if let Ok(mut list) = self.core.nag_listeners.lock() {
            list.push(callback);
        }
    }

    pub fn on_status_transition(&self, callback: StatusTransitionCallback) {
        if let Ok(mut list) = self.core.transition_listeners.lock() {
            list.push(callback);
        }
    }

    pub fn ingest_envelope(&self, envelope: &RawHookEnvelope) {
        self.core.handle_raw_envelope(envelope);
    }

    pub fn tick_watchdog_now(&self, now_ms: i64) -> Result<ReconcileOutcome, StorageError> {
        self.core.run_watchdog_tick(now_ms)
    }

    pub fn ingest_stats(&self) -> IngestStatsSnapshot {
        self.ingest.stats()
    }

    pub fn recent_raw_events(&self) -> Vec<RawHookEnvelope> {
        self.ingest.recent_events()
    }

    pub fn list_sessions(&self, include_archived: bool) -> Vec<SessionRecord> {
        self.core
            .store
            .list_sessions(include_archived)
            .unwrap_or_default()
    }

    pub fn get_session(&self, session_id: &str) -> Option<SessionRecord> {
        self.core.store.get_session(session_id).ok().flatten()
    }

    pub fn summary_counts(&self) -> SessionSummaryCounts {
        self.core.store.summary_counts().unwrap_or_default()
    }

    pub fn update_user_note(&self, session_id: &str, note: Option<String>) -> Result<(), String> {
        self.core
            .store
            .update_user_note(session_id, note)
            .map_err(|e| e.to_string())?;
        if let Ok(Some(fresh)) = self.core.store.get_session(session_id) {
            self.core.enqueue_auto_summarize(&fresh);
        }
        self.core.notify_listeners();
        Ok(())
    }

    pub fn set_pinned(&self, session_id: &str, pinned: bool) -> Result<(), String> {
        self.core
            .store
            .set_pinned(session_id, pinned)
            .map_err(|e| e.to_string())?;
        self.core.notify_listeners();
        Ok(())
    }

    pub fn set_muted(&self, session_id: &str, muted: bool) -> Result<(), String> {
        self.core
            .store
            .set_muted(session_id, muted)
            .map_err(|e| e.to_string())?;
        self.core.notify_listeners();
        Ok(())
    }

    pub fn get_settings(&self) -> AppSettings {
        let mut settings = self
            .core
            .store
            .get_setting("app_settings")
            .ok()
            .flatten()
            .and_then(|raw| serde_json::from_str::<AppSettings>(&raw).ok())
            .unwrap_or_default();
        settings.sanitize_appearance();
        settings.sanitize_hotkeys_fallback();
        settings
    }

    pub fn update_settings(&self, settings: &AppSettings) -> Result<(), String> {
        let mut clean = settings.clone();
        clean.sanitize_appearance();
        clean.validate_and_normalize_hotkeys()?;
        clean.validate_llm_settings()?;
        let raw = serde_json::to_string(&clean).map_err(|e| e.to_string())?;
        self.core
            .store
            .set_setting("app_settings", &raw)
            .map_err(|e| e.to_string())?;
        if clean.active_session_ttl_hours > 0 {
            if let Ok(n) = auto_archive_inactive_sessions(
                &self.core.store,
                clean.active_session_ttl_hours,
                now_epoch_ms(),
            ) {
                if n > 0 {
                    self.core.notify_listeners();
                }
            }
        }
        Ok(())
    }

    pub fn mark_read(&self, session_id: &str) -> Result<(), String> {
        self.core
            .store
            .mark_read(session_id)
            .map_err(|e| e.to_string())?;
        self.core.notify_listeners();
        Ok(())
    }

    pub fn archive_session(&self, session_id: &str) -> Result<(), String> {
        self.core
            .store
            .archive_session(session_id)
            .map_err(|e| e.to_string())?;
        self.core.notify_listeners();
        Ok(())
    }

    pub fn delete_session(&self, session_id: &str) -> Result<(), String> {
        self.core
            .store
            .delete_session(session_id)
            .map_err(|e| e.to_string())?;
        self.core.notify_listeners();
        Ok(())
    }

    pub fn search_history(
        &self,
        days: u32,
        query: Option<&str>,
        project_filter: Option<&str>,
    ) -> Vec<SessionRecord> {
        self.core
            .store
            .search_history_sessions(days, query, project_filter, now_epoch_ms())
            .unwrap_or_default()
    }

    pub fn export_handoff_markdown(&self, session_id: &str) -> Result<String, String> {
        let session = self
            .get_session(session_id)
            .ok_or_else(|| "未找到该会话".to_string())?;
        Ok(export_session_handoff_markdown(&session))
    }

    pub fn get_usage_report(&self, days: u32) -> UsageReportPayload {
        self.get_usage_report_for_day(days, None)
    }

    pub fn get_usage_report_for_day(
        &self,
        days: u32,
        selected_day_start_ms: Option<i64>,
    ) -> UsageReportPayload {
        let pricing = PricingCatalog::load_from_data_dir(&self.core.data_dir);
        let tz_offset = current_local_tz_offset_ms();
        self.core
            .store
            .query_usage_report_with_day(
                days,
                selected_day_start_ms,
                now_epoch_ms(),
                tz_offset,
                &pricing,
            )
            .unwrap_or_default()
    }

    pub fn get_usage_report_at(
        &self,
        days: u32,
        now_ms: i64,
        tz_offset_ms: i64,
    ) -> UsageReportPayload {
        self.get_usage_report_for_day_at(days, None, now_ms, tz_offset_ms)
    }

    pub fn get_usage_report_for_day_at(
        &self,
        days: u32,
        selected_day_start_ms: Option<i64>,
        now_ms: i64,
        tz_offset_ms: i64,
    ) -> UsageReportPayload {
        let pricing = PricingCatalog::load_from_data_dir(&self.core.data_dir);
        self.core
            .store
            .query_usage_report_with_day(days, selected_day_start_ms, now_ms, tz_offset_ms, &pricing)
            .unwrap_or_default()
    }

    pub fn save_custom_pill_avatar(&self, data_base64: &str) -> Result<String, String> {
        let filename = save_custom_pill_avatar_in(&self.core.data_dir, data_base64)?;
        let mut settings = self.get_settings();
        settings.pill_custom_avatar_file = Some(filename.clone());
        settings.pill_avatar = "custom_image".to_string();
        self.update_settings(&settings)?;
        load_custom_pill_avatar_data_url_in(&self.core.data_dir, Some(&filename))
            .ok_or_else(|| "已保存头像但无法回读".to_string())
    }

    pub fn load_custom_pill_avatar(&self) -> Option<String> {
        let settings = self.get_settings();
        load_custom_pill_avatar_data_url_in(
            &self.core.data_dir,
            settings.pill_custom_avatar_file.as_deref(),
        )
    }

    pub fn clear_custom_pill_avatar(&self) -> Result<AppSettings, String> {
        clear_custom_pill_avatar_in(&self.core.data_dir);
        let mut settings = self.get_settings();
        settings.pill_custom_avatar_file = None;
        if settings.pill_avatar == "custom_image" {
            settings.pill_avatar = default_pill_avatar();
        }
        self.update_settings(&settings)?;
        Ok(self.get_settings())
    }

    pub fn rescan_local_usage_logs(&self) -> usize {
        let roots = default_telemetry_roots();
        self.rescan_usage_logs_in_roots(&roots, now_epoch_ms())
    }

    pub fn rescan_usage_logs_in_roots(
        &self,
        roots: &[(EnvContext, PathBuf)],
        now_ms: i64,
    ) -> usize {
        self.core.run_telemetry_scan_exclusive(roots, now_ms)
    }

    pub fn get_workspace_git_diff(
        &self,
        session_id: &str,
        force_refresh: bool,
    ) -> Result<GitDiffSnapshot, String> {
        let session = self
            .get_session(session_id)
            .ok_or_else(|| "未找到该会话".to_string())?;
        let Some(ws) = session
            .workspace_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return Ok(GitDiffSnapshot {
                is_git_repo: false,
                captured_at_ms: now_epoch_ms(),
                ..GitDiffSnapshot::default()
            });
        };

        if !force_refresh {
            if let Ok(mut cache) = self.core.git_diff_cache.lock() {
                if let Some(hit) = cache.get_fresh(&session.environment, ws) {
                    return Ok(hit);
                }
            }
        }

        let snap = collect_workspace_git_diff(&session.environment, ws)?;
        if let Ok(mut cache) = self.core.git_diff_cache.lock() {
            cache.put(&session.environment, ws, snap.clone());
        }
        Ok(snap)
    }

    pub fn get_file_diff_preview(
        &self,
        session_id: &str,
        rel_path: &str,
    ) -> Result<String, String> {
        let session = self
            .get_session(session_id)
            .ok_or_else(|| "未找到该会话".to_string())?;
        let ws = session
            .workspace_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "该会话未关联本地工作区".to_string())?;
        collect_file_diff_preview(&session.environment, ws, rel_path)
    }

    pub fn resolve_workspace_file_deep_link(
        &self,
        session_id: &str,
        rel_path: &str,
    ) -> Result<String, String> {
        let session = self
            .get_session(session_id)
            .ok_or_else(|| "未找到该会话".to_string())?;
        let ws = session
            .workspace_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "该会话未关联本地工作区".to_string())?;
        let clean_rel = validate_git_rel_path(rel_path, Some(ws))
            .ok_or_else(|| "非法或越界的文件相对路径".to_string())?;

        // Symlink containment guard on native workspaces before opening IDE URI
        if !matches!(session.environment, EnvContext::Wsl { .. }) {
            let ws_path = Path::new(ws);
            if let Ok(canon_ws) = fs::canonicalize(ws_path) {
                let candidate = canon_ws.join(&clean_rel);
                if candidate.exists() {
                    if let Ok(canon_target) = fs::canonicalize(&candidate) {
                        if !canon_target.starts_with(&canon_ws) {
                            return Err("检测到指向工作区外的符号链接，已拒绝打开".to_string());
                        }
                    }
                }
            }
        }

        build_ide_file_deep_link(
            &session.agent,
            session.host_window.host_app.as_deref(),
            &session.environment,
            ws,
            &clean_rel,
        )
        .ok_or_else(|| "无法为该路径构造安全的 IDE 深链".to_string())
    }

    pub fn get_llm_key_status(&self) -> LlmKeyStatus {
        let backend = self.core.vault.backend_name().to_string();
        match self.core.vault.get_api_key(LLM_API_KEY_SLOT) {
            Ok(Some(secret)) if !secret.trim().is_empty() => LlmKeyStatus {
                configured: true,
                masked_hint: Some(mask_api_key(&secret)),
                backend,
            },
            _ => LlmKeyStatus {
                configured: false,
                masked_hint: None,
                backend,
            },
        }
    }

    pub fn set_llm_api_key(&self, api_key: &str) -> Result<LlmKeyStatus, String> {
        self.core
            .vault
            .set_api_key(LLM_API_KEY_SLOT, api_key)
            .map_err(|e| e.to_string())?;
        Ok(self.get_llm_key_status())
    }

    pub fn clear_llm_api_key(&self) -> Result<LlmKeyStatus, String> {
        self.core
            .vault
            .delete_api_key(LLM_API_KEY_SLOT)
            .map_err(|e| e.to_string())?;
        Ok(self.get_llm_key_status())
    }

    pub fn vault_arc(&self) -> Arc<dyn CredentialVault> {
        Arc::clone(&self.core.vault)
    }

    fn resolve_mobile_secret_slot(slot_kind: &str) -> Result<&'static str, String> {
        match slot_kind.trim().to_ascii_lowercase().as_str() {
            "feishu" => Ok(MOBILE_FEISHU_SECRET_SLOT),
            "webhook" => Ok(MOBILE_WEBHOOK_SECRET_SLOT),
            other => Err(format!("不支持的移动端凭据槽位: {other}")),
        }
    }

    pub fn get_mobile_secret_status(&self) -> MobileSecretStatus {
        let backend = self.core.vault.backend_name().to_string();
        let (feishu_configured, feishu_masked_hint) =
            match self.core.vault.get_api_key(MOBILE_FEISHU_SECRET_SLOT) {
                Ok(Some(secret)) if !secret.trim().is_empty() => {
                    (true, Some(mask_api_key(&secret)))
                }
                _ => (false, None),
            };
        let (webhook_configured, webhook_masked_hint) =
            match self.core.vault.get_api_key(MOBILE_WEBHOOK_SECRET_SLOT) {
                Ok(Some(secret)) if !secret.trim().is_empty() => {
                    (true, Some(mask_api_key(&secret)))
                }
                _ => (false, None),
            };
        MobileSecretStatus {
            feishu_configured,
            feishu_masked_hint,
            webhook_configured,
            webhook_masked_hint,
            backend,
        }
    }

    pub fn set_mobile_secret(
        &self,
        slot_kind: &str,
        secret: &str,
    ) -> Result<MobileSecretStatus, String> {
        let slot = Self::resolve_mobile_secret_slot(slot_kind)?;
        let trimmed = secret.trim();
        if trimmed.is_empty() {
            return Err("密钥不能为空".to_string());
        }
        self.core
            .vault
            .set_api_key(slot, trimmed)
            .map_err(|e| e.to_string())?;
        Ok(self.get_mobile_secret_status())
    }

    pub fn clear_mobile_secret(&self, slot_kind: &str) -> Result<MobileSecretStatus, String> {
        let slot = Self::resolve_mobile_secret_slot(slot_kind)?;
        self.core
            .vault
            .delete_api_key(slot)
            .map_err(|e| e.to_string())?;
        Ok(self.get_mobile_secret_status())
    }

    pub fn bind_mobile_feishu_owner(
        &self,
        open_id: &str,
        chat_id: &str,
    ) -> Result<AppSettings, String> {
        let oid = open_id.trim();
        if oid.is_empty() || oid.len() > 128 {
            return Err("无效的飞书用户 open_id".to_string());
        }
        let cid = chat_id.trim();
        let mut settings = self.get_settings();
        settings.mobile_feishu_bound_open_id = Some(oid.to_string());
        settings.mobile_feishu_bound_chat_id = if cid.is_empty() {
            None
        } else {
            Some(cid.to_string())
        };
        self.update_settings(&settings)?;
        Ok(settings)
    }

    pub fn unbind_mobile_feishu_owner(&self) -> Result<AppSettings, String> {
        let mut settings = self.get_settings();
        settings.mobile_feishu_bound_open_id = None;
        settings.mobile_feishu_bound_chat_id = None;
        self.update_settings(&settings)?;
        Ok(settings)
    }

    pub fn test_llm_connection(&self) -> LlmTestResult {
        let settings = self.get_settings();
        test_llm_connection(&settings, self.core.vault.as_ref())
    }

    /// Forces regeneration of a session's 3-line Memory Anchor and persists it to SQLite.
    pub fn refresh_memory_anchor(&self, session_id: &str) -> Result<MemoryAnchor, String> {
        self.core
            .run_llm_summary_job(session_id, true, false)?
            .ok_or_else(|| "未能生成记忆锚点".to_string())
    }

    /// Generates a session's 3-line Memory Anchor ONLY if `source_hash` changed since last summary.
    pub fn summarize_session_if_stale(&self, session_id: &str) -> Result<Option<MemoryAnchor>, String> {
        self.core.run_llm_summary_job(session_id, false, false)
    }

    pub fn generate_smart_handoff(&self, session_id: &str) -> Result<String, String> {
        let session = self
            .get_session(session_id)
            .ok_or_else(|| "未找到该会话".to_string())?;
        let settings = self.get_settings();
        let git_diff = self.get_workspace_git_diff(session_id, false).ok();
        Ok(generate_smart_handoff_prompt(
            &settings,
            self.core.vault.as_ref(),
            &session,
            git_diff.as_ref(),
        ))
    }

    pub fn export_daily_digest(&self, range: &str, use_llm: bool) -> Result<String, String> {
        self.export_daily_digest_at(range, use_llm, now_epoch_ms(), current_local_tz_offset_ms())
    }

    pub fn export_daily_digest_at(
        &self,
        range: &str,
        use_llm: bool,
        now_ms: i64,
        tz_offset_ms: i64,
    ) -> Result<String, String> {
        let pricing = PricingCatalog::load_from_data_dir(&self.core.data_dir);
        let settings = self.get_settings();
        build_daily_digest(
            &self.core.store,
            &pricing,
            &settings,
            self.core.vault.as_ref(),
            range,
            use_llm,
            now_ms,
            tz_offset_ms,
        )
    }

    /// Computes live zero-token Workspace Situation Snapshots with cross-agent file collision detection.
    pub fn get_workspace_briefs(&self) -> Vec<WorkspaceBriefSnapshot> {
        build_workspace_briefs(
            &self.core.store,
            Some(&self.core.git_diff_cache),
            now_epoch_ms(),
        )
    }

    /// Synthesizes selected sessions (or an entire workspace) into a structured 4-part brief cached in SQLite.
    pub fn synthesize_sessions(
        &self,
        session_ids: &[String],
        scope_kind: &str,
        scope_key: &str,
        use_llm: bool,
        force_refresh: bool,
    ) -> Result<CrossSessionSynthesis, String> {
        let settings = self.get_settings();
        synthesize_sessions(
            &self.core.store,
            Some(&self.core.git_diff_cache),
            &settings,
            self.core.vault.as_ref(),
            session_ids,
            scope_kind,
            scope_key,
            use_llm,
            force_refresh,
        )
    }

    /// Exports a merged, secret-scrubbed multi-session handoff prompt (optionally LLM-compressed).
    pub fn export_multi_session_handoff(
        &self,
        session_ids: &[String],
        use_llm: bool,
    ) -> Result<String, String> {
        let settings = self.get_settings();
        build_multi_session_handoff(
            &self.core.store,
            Some(&self.core.git_diff_cache),
            &settings,
            self.core.vault.as_ref(),
            session_ids,
            use_llm,
        )
    }

    pub fn list_recent_syntheses(&self, limit: usize) -> Vec<CrossSessionSynthesis> {
        self.core
            .store
            .list_recent_syntheses(limit)
            .unwrap_or_default()
    }

    pub fn update_session_window_hwnd(&self, session_id: &str, hwnd: usize) -> bool {
        self.core
            .store
            .update_session_window_hwnd(session_id, hwnd)
            .unwrap_or(false)
    }

    pub fn on_approvals_changed(&self, callback: ApprovalsChangedCallback) {
        if let Ok(mut list) = self.core.approvals_listeners.lock() {
            list.push(callback);
        }
    }

    pub fn list_pending_approvals(&self) -> Vec<PendingApprovalView> {
        self.core.snapshot_pending_approvals()
    }

    pub fn resolve_pending_approval(
        &self,
        approval_id: &str,
        decision: ApprovalGateDecision,
        reason: Option<String>,
    ) -> bool {
        self.core
            .resolve_pending_approval_inner(approval_id, decision, reason)
    }

    pub fn get_quick_reply_capabilities(
        &self,
        session_id: &str,
    ) -> Result<QuickReplyCapability, String> {
        let session = self
            .get_session(session_id)
            .ok_or_else(|| "未找到该会话".to_string())?;
        let settings = self.get_settings();
        Ok(self.core.quick_reply.inspect_capabilities(
            &session,
            &settings,
            self.core.inspector.as_ref(),
        ))
    }

    pub fn dispatch_quick_reply(
        &self,
        session_id: &str,
        text: &str,
        route_override: Option<&str>,
        platform: &dyn PlatformBridge,
        status_cb: Option<QuickReplyStatusCallback>,
    ) -> Result<QuickReplyOutcome, String> {
        let session = self
            .get_session(session_id)
            .ok_or_else(|| "未找到该会话".to_string())?;
        let settings = self.get_settings();
        let outcome = self.core.quick_reply.dispatch(
            &session,
            text,
            route_override,
            &settings,
            platform,
            self.core.inspector.as_ref(),
            status_cb,
        )?;
        let _ = self.mark_read(session_id);
        Ok(outcome)
    }

    pub fn cancel_quick_reply(&self, session_id: &str) -> bool {
        self.core.quick_reply.cancel(session_id)
    }

    pub fn get_session_transcript_tail(
        &self,
        session_id: &str,
        max_turns: usize,
    ) -> Result<tracka_protocol::TranscriptTailSnapshot, String> {
        let session = self
            .get_session(session_id)
            .ok_or_else(|| "未找到该会话".to_string())?;
        Ok(crate::transcript_tail::extract_session_transcript_tail(
            &session, max_turns,
        ))
    }

    pub fn get_quota_radar(&self) -> Result<tracka_protocol::QuotaRadarSnapshot, String> {
        let settings = self.get_settings();
        let now_ms = now_epoch_ms();
        let mut snap = self
            .core
            .store
            .query_quota_radar(
                now_ms,
                settings.quota_window_hours,
                &settings.quota_block_caps,
            )
            .map_err(|e| e.to_string())?;
        snap.official_sync_enabled = settings.official_quota_sync_enabled;
        snap.official = self
            .core
            .official_quota
            .snapshot_cached(&settings, now_ms);
        Ok(snap)
    }

    pub fn refresh_official_quota(
        &self,
        force: bool,
    ) -> Result<tracka_protocol::QuotaRadarSnapshot, String> {
        let settings = self.get_settings();
        let official = self.core.official_quota.refresh_enabled(
            &self.core.store,
            &self.core.vault,
            &settings,
            force,
        );
        let now_ms = now_epoch_ms();
        let mut snap = self
            .core
            .store
            .query_quota_radar(
                now_ms,
                settings.quota_window_hours,
                &settings.quota_block_caps,
            )
            .map_err(|e| e.to_string())?;
        snap.official_sync_enabled = settings.official_quota_sync_enabled;
        snap.official = official;
        Ok(snap)
    }

    pub fn get_cursor_quota_token_status(&self) -> LlmKeyStatus {
        let backend = self.core.vault.backend_name().to_string();
        match self.core.vault.get_api_key(CURSOR_SESSION_COOKIE_SLOT) {
            Ok(Some(secret)) if !secret.trim().is_empty() => LlmKeyStatus {
                configured: true,
                masked_hint: Some(mask_api_key(&secret)),
                backend,
            },
            _ => LlmKeyStatus {
                configured: false,
                masked_hint: None,
                backend,
            },
        }
    }

    pub fn set_cursor_quota_token(&self, token: &str) -> Result<LlmKeyStatus, String> {
        let trimmed = token.trim();
        if crate::official_quota::cursor::parse_cursor_session_input(trimmed).is_none() {
            return Err(
                "格式无效：请粘贴完整的 WorkosCursorSessionToken（user_xxx::eyJ...）或 Cursor JWT"
                    .to_string(),
            );
        }
        self.core
            .vault
            .set_api_key(CURSOR_SESSION_COOKIE_SLOT, trimmed)
            .map_err(|e| e.to_string())?;
        Ok(self.get_cursor_quota_token_status())
    }

    pub fn clear_cursor_quota_token(&self) -> Result<LlmKeyStatus, String> {
        self.core
            .vault
            .delete_api_key(CURSOR_SESSION_COOKIE_SLOT)
            .map_err(|e| e.to_string())?;
        Ok(self.get_cursor_quota_token_status())
    }

    pub fn adapters_dir(&self) -> PathBuf {
        self.core.custom_adapters_dir()
    }

    pub fn data_dir(&self) -> &Path {
        &self.core.data_dir
    }

    pub fn drain_spooled_events(&self) -> usize {
        let spooled = drain_spool_envelopes_in(&self.core.data_dir);
        let count = spooled.len();
        for env in &spooled {
            self.core.handle_raw_envelope(env);
        }
        count
    }

    /// Overrides the base HOME directory used by declarative custom adapters (intended for isolated integration tests).
    pub fn set_custom_home_override(&self, home_dir: PathBuf) {
        if let Ok(mut guard) = self.core.custom_home_override.write() {
            *guard = Some(home_dir);
        }
        self.reload_custom_adapters();
    }

    pub fn reload_custom_adapters(&self) -> usize {
        self.core.reload_custom_adapters_into_map()
    }

    pub fn list_community_presets(&self) -> Vec<CommunityPresetStatus> {
        let adapters_guard = self.core.adapters.read().ok();
        builtin_community_presets()
            .into_iter()
            .map(|p| {
                let enabled = adapters_guard
                    .as_ref()
                    .map(|m| m.contains_key(&AgentKind::Custom(p.id.clone())))
                    .unwrap_or(false);
                CommunityPresetStatus {
                    id: p.id,
                    display_name: p.display_name,
                    config_path: p.config_path,
                    enabled,
                }
            })
            .collect()
    }

    pub fn save_custom_adapter_spec(&self, spec: &CustomAdapterSpec) -> Result<DetectReport, String> {
        validate_custom_adapter_spec(spec).map_err(|e| e.to_string())?;
        let dir = self.core.custom_adapters_dir();
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let file_path = dir.join(format!("{}.json", spec.id));
        let mut raw = serde_json::to_string_pretty(spec).map_err(|e| e.to_string())?;
        raw.push('\n');
        fs::write(&file_path, raw.as_bytes()).map_err(|e| e.to_string())?;

        let adapter = self.core.build_custom_adapter(spec.clone());
        let report = adapter
            .detect(&EnvContext::current_native())
            .map_err(|e| e.to_string())?;
        if let Ok(mut map) = self.core.adapters.write() {
            map.insert(AgentKind::Custom(spec.id.clone()), Box::new(adapter));
        }
        Ok(report)
    }

    pub fn enable_community_preset(&self, preset_id: &str) -> Result<DetectReport, String> {
        let spec = builtin_community_presets()
            .into_iter()
            .find(|p| p.id.eq_ignore_ascii_case(preset_id))
            .ok_or_else(|| format!("Unknown community preset: {}", preset_id))?;
        self.save_custom_adapter_spec(&spec)
    }

    pub fn remove_custom_adapter(&self, adapter_id: &str) -> Result<(), String> {
        if !is_valid_identifier(adapter_id) {
            return Err(format!("Invalid adapter id rejected: {}", adapter_id));
        }
        let kind = AgentKind::Custom(adapter_id.to_string());
        if let Ok(map) = self.core.adapters.read() {
            if let Some(adapter) = map.get(&kind) {
                let _ = adapter.uninstall_hooks(&EnvContext::current_native());
            }
        }
        let file_path = self
            .core
            .custom_adapters_dir()
            .join(format!("{}.json", adapter_id));
        let _ = fs::remove_file(file_path);
        if let Ok(mut map) = self.core.adapters.write() {
            map.remove(&kind);
        }
        Ok(())
    }

    pub fn detect_agents(&self) -> Vec<DetectReport> {
        let native_env = EnvContext::current_native();
        let native_order = [
            AgentKind::ClaudeCode,
            AgentKind::Antigravity,
            AgentKind::Cursor,
            AgentKind::CodexCli,
            AgentKind::GeminiCli,
        ];
        let Ok(adapters_guard) = self.core.adapters.read() else {
            return Vec::new();
        };
        let mut reports = Vec::with_capacity(adapters_guard.len() + 3);
        for kind in &native_order {
            if let Some(adapter) = adapters_guard.get(kind) {
                if let Ok(rep) = adapter.detect(&native_env) {
                    reports.push(rep);
                }
            }
        }

        // Also include all loaded declarative Custom adapters (sorted alphabetically)
        let mut custom_kinds: Vec<AgentKind> = adapters_guard
            .keys()
            .filter(|k| matches!(k, AgentKind::Custom(_)))
            .cloned()
            .collect();
        custom_kinds.sort_by(|a, b| a.as_str().cmp(b.as_str()));
        for kind in &custom_kinds {
            if let Some(adapter) = adapters_guard.get(kind) {
                if let Ok(rep) = adapter.detect(&native_env) {
                    reports.push(rep);
                }
            }
        }

        // Cross-subsystem WSL2 scan (CLI agents inside each discovered Linux distro)
        let wsl_cli_agents = [
            AgentKind::ClaudeCode,
            AgentKind::CodexCli,
            AgentKind::GeminiCli,
        ];
        for wsl_info in discover_wsl_distros() {
            let wsl_env = EnvContext::Wsl {
                distro: wsl_info.distro,
            };
            for kind in &wsl_cli_agents {
                if let Some(adapter) = adapters_guard.get(kind) {
                    if let Ok(rep) = adapter.detect(&wsl_env) {
                        reports.push(rep);
                    }
                }
            }
        }

        reports
    }

    pub fn install_agent_hooks(
        &self,
        agent: &AgentKind,
        hook_binary: &Path,
    ) -> Result<DetectReport, String> {
        self.install_agent_hooks_in_env(agent, &EnvContext::current_native(), hook_binary)
    }

    pub fn install_agent_hooks_in_env(
        &self,
        agent: &AgentKind,
        env: &EnvContext,
        hook_binary: &Path,
    ) -> Result<DetectReport, String> {
        let (backup_opt, report) = {
            let adapters_guard = self
                .core
                .adapters
                .read()
                .map_err(|_| "Adapters lock poisoned".to_string())?;
            let adapter = adapters_guard
                .get(agent)
                .ok_or_else(|| format!("Adapter not registered for {}", agent.as_str()))?;
            let bak = adapter
                .install_hooks(env, hook_binary)
                .map_err(|e| e.to_string())?;
            let rep = adapter.detect(env).map_err(|e| e.to_string())?;
            (bak, rep)
        };
        if let (Some(backup_path), Some(target_path)) = (backup_opt, report.config_path.as_ref()) {
            let _ = self
                .core
                .store
                .record_hook_backup(agent, env, target_path, &backup_path);
        }
        Ok(report)
    }

    pub fn list_hook_backups(&self) -> Vec<HookBackupRecord> {
        self.core.store.list_hook_backups().unwrap_or_default()
    }

    pub fn uninstall_agent_hooks(&self, agent: &AgentKind) -> Result<DetectReport, String> {
        self.uninstall_agent_hooks_in_env(agent, &EnvContext::current_native())
    }

    pub fn uninstall_agent_hooks_in_env(
        &self,
        agent: &AgentKind,
        env: &EnvContext,
    ) -> Result<DetectReport, String> {
        let adapters_guard = self
            .core
            .adapters
            .read()
            .map_err(|_| "Adapters lock poisoned".to_string())?;
        let adapter = adapters_guard
            .get(agent)
            .ok_or_else(|| format!("Adapter not registered for {}", agent.as_str()))?;
        adapter.uninstall_hooks(env).map_err(|e| e.to_string())?;
        adapter.detect(env).map_err(|e| e.to_string())
    }

    pub fn shutdown(&mut self) {
        self.core.cancel_all_pending_approvals();
        self.core.quick_reply.cancel_all();
        self.watchdog_stop.store(true, Ordering::SeqCst);
        {
            // Hold `llm_queue` mutex while toggling `llm_stop` + calling `notify_all()`
            // to guarantee zero lost-wakeup deadlocks on ARM64 / Apple Silicon!
            let (lock, cvar) = &self.core.llm_queue;
            let _guard = lock.lock();
            self.core.llm_stop.store(true, Ordering::SeqCst);
            cvar.notify_all();
        }
        self.ingest.shutdown();
        if let Some(h) = self.watchdog_thread.take() {
            let _ = h.join();
        }
        if let Some(h) = self.llm_worker_thread.take() {
            let _ = h.join();
        }
    }
}

impl Drop for TrackaEngine {
    fn drop(&mut self) {
        self.shutdown();
    }
}

pub(crate) fn is_genuine_empty_pid_ghost(rec: &SessionRecord) -> bool {
    rec.session_id.contains(":pid-")
        && rec.transcript_path.is_none()
        && rec.context.tool_call_count <= 1
        && rec.context.modified_files.is_empty()
        && rec.context.goal_source == tracka_protocol::GoalSource::FallbackWorkspace
        && rec.context.last_agent_conclusion.is_none()
        && rec.context.user_note.is_none()
        && rec.context.steps.is_empty()
        && !rec.flags.pinned
        && rec.total_session_tokens == 0
        && !matches!(
            rec.status,
            SessionStatus::WaitingApproval | SessionStatus::WaitingInput | SessionStatus::Error
        )
}

/// Backfills missing `parent_session_id` links for pre-existing Antigravity subagent rows
/// by inspecting line 0 of their transcripts, and silently archives empty `pid-*` ghost shells
/// left behind by transient hook wrappers without a conversation ID.
fn reconcile_subagent_links_and_ghosts(store: &SessionStore) {
    let Ok(all_sessions) = store.list_sessions(true) else {
        return;
    };
    for mut rec in all_sessions {
        let mut changed = false;

        if rec.agent == AgentKind::Antigravity && rec.parent_session_id.is_none() {
            if let Some(ref tp) = rec.transcript_path {
                if let Some((parent_id, role_opt)) = sniff_antigravity_parent_and_role(Path::new(tp))
                {
                    if !store
                        .would_create_parent_cycle(&rec.session_id, &parent_id)
                        .unwrap_or(true)
                    {
                        rec.parent_session_id = Some(parent_id);
                        rec.disambiguation_index = 0;
                        rec.flags.unread = false;
                        if rec.context.goal_source == tracka_protocol::GoalSource::FallbackWorkspace
                            || rec.context.goal.is_none()
                        {
                            if let Some(role) = role_opt {
                                rec.context.goal = Some(role);
                                rec.context.goal_source = tracka_protocol::GoalSource::CleanedPrompt;
                            }
                        }
                        changed = true;
                    }
                }
            }
        }

        if rec.parent_session_id.is_none() {
            if crate::fsm::heal_cursor_workspace_from_molten(&mut rec) {
                changed = true;
            }
            if let Some(native_title) = crate::session_title::resolve_native_session_title(&rec) {
                if rec.session_title.as_deref() != Some(native_title.as_str()) {
                    rec.session_title = Some(native_title.clone());
                    rec.host_window.session_title_hint = Some(native_title);
                    changed = true;
                } else if rec.host_window.session_title_hint.as_deref() != Some(native_title.as_str()) {
                    rec.host_window.session_title_hint = Some(native_title);
                    changed = true;
                }
            }
        }

        if !rec.flags.archived
            && rec.status == SessionStatus::Completed
            && is_genuine_empty_pid_ghost(&rec)
        {
            rec.status = SessionStatus::Archived;
            rec.flags.archived = true;
            rec.flags.unread = false;
            changed = true;
        }

        if changed {
            let _ = store.upsert_session(&rec);
        }
    }
}

fn is_notifiable_session(s: &SessionRecord) -> bool {
    if s.flags.muted || s.flags.archived {
        return false;
    }
    // Folded child subagents never trigger routine Completed/Stalled alerts,
    // EXCEPT when a child is actively blocked on human approval/input or hits an error.
    if s.parent_session_id.is_some() {
        return match s.status {
            SessionStatus::WaitingApproval => {
                s.approval_confidence == Some(ApprovalConfidence::Confirmed)
            }
            SessionStatus::WaitingInput | SessionStatus::Error => true,
            _ => false,
        };
    }
    match s.status {
        SessionStatus::WaitingApproval => {
            s.approval_confidence == Some(ApprovalConfidence::Confirmed)
        }
        SessionStatus::WaitingInput | SessionStatus::Error | SessionStatus::Stalled => true,
        SessionStatus::Completed => s.flags.unread,
        _ => false,
    }
}

pub fn default_adapters() -> HashMap<AgentKind, Box<dyn AgentAdapter>> {
    let mut map: HashMap<AgentKind, Box<dyn AgentAdapter>> = HashMap::new();
    map.insert(AgentKind::ClaudeCode, Box::new(ClaudeCodeAdapter::new()));
    map.insert(AgentKind::Antigravity, Box::new(AntigravityAdapter::new()));
    map.insert(AgentKind::Cursor, Box::new(CursorAdapter::new()));
    map.insert(AgentKind::CodexCli, Box::new(CodexAdapter::new()));
    map.insert(AgentKind::GeminiCli, Box::new(GeminiCliAdapter::new()));
    map
}

pub fn default_phase1_adapters() -> HashMap<AgentKind, Box<dyn AgentAdapter>> {
    default_adapters()
}

