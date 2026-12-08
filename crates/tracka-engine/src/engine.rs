use crate::fsm::{apply_normalized_event, FsmApplyOutcome};
use crate::ingest::{IngestConfig, IngestServer, IngestStatsSnapshot};
use crate::storage::{HookBackupRecord, SessionStore, StorageError};
use crate::watchdog::{
    reconcile_active_sessions, OsProcessInspector, ProcessInspector, ReconcileOutcome,
};
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;
use tracka_adapters::{
    discover_wsl_distros, AgentAdapter, AntigravityAdapter, ClaudeCodeAdapter, CodexAdapter,
    CursorAdapter, DetectReport, GeminiCliAdapter,
};
use serde::{Deserialize, Serialize};
use tracka_protocol::{
    now_epoch_ms, AgentKind, ApprovalConfidence, EnvContext, RawHookEnvelope, SessionRecord,
    SessionStatus, SessionSummaryCounts, StaleNagEvent,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
    #[serde(default)]
    pub dnd: bool,
    #[serde(default = "default_true")]
    pub notify_on_completed: bool,
    /// Optional opt-in: hide floating pill during fullscreen apps/games (default false so
    /// the non-activating pill stays visible over fullscreen videos without popping taskbar!).
    #[serde(default)]
    pub hide_pill_in_fullscreen: bool,
    #[serde(default)]
    pub pill_x: Option<i32>,
    #[serde(default)]
    pub pill_y: Option<i32>,
}

fn default_true() -> bool {
    true
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            dnd: false,
            notify_on_completed: true,
            hide_pill_in_fullscreen: false,
            pill_x: None,
            pill_y: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatusTransitionEvent {
    pub session: SessionRecord,
    pub previous_status: Option<SessionStatus>,
}

pub type SessionsChangedCallback = Arc<dyn Fn() + Send + Sync + 'static>;
pub type StaleNagCallback = Arc<dyn Fn(&StaleNagEvent) + Send + Sync + 'static>;
pub type StatusTransitionCallback = Arc<dyn Fn(&StatusTransitionEvent) + Send + Sync + 'static>;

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

struct CoreShared {
    store: SessionStore,
    adapters: HashMap<AgentKind, Box<dyn AgentAdapter>>,
    inspector: Box<dyn ProcessInspector>,
    change_listeners: Mutex<Vec<SessionsChangedCallback>>,
    nag_listeners: Mutex<Vec<StaleNagCallback>>,
    transition_listeners: Mutex<Vec<StatusTransitionCallback>>,
}

impl CoreShared {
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

    fn handle_raw_envelope(&self, envelope: &RawHookEnvelope) {
        let Some(adapter) = self.adapters.get(&envelope.agent) else {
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

        let mut any_changed = false;
        let mut transitions: Vec<StatusTransitionEvent> = Vec::new();
        for ev in events {
            if let Ok(outcome) = apply_normalized_event(&self.store, adapter.as_ref(), ev) {
                match outcome {
                    FsmApplyOutcome::Updated {
                        session,
                        status_changed,
                        previous_status,
                    } => {
                        any_changed = true;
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
        let outcome =
            reconcile_active_sessions(&self.store, &self.adapters, self.inspector.as_ref(), now_ms)?;
        if outcome.changed_count > 0 {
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
}

impl TrackaEngine {
    pub fn start(config: EngineConfig) -> io::Result<Self> {
        Self::start_with_custom(config, default_adapters(), Box::new(OsProcessInspector))
    }

    pub fn start_with_custom(
        config: EngineConfig,
        adapters: HashMap<AgentKind, Box<dyn AgentAdapter>>,
        inspector: Box<dyn ProcessInspector>,
    ) -> io::Result<Self> {
        let store = match config.db_path {
            Some(ref p) => SessionStore::open(p)
                .map_err(|e| io::Error::new(io::ErrorKind::Other, e.to_string()))?,
            None => SessionStore::open_in_memory()
                .map_err(|e| io::Error::new(io::ErrorKind::Other, e.to_string()))?,
        };

        let ingest = IngestServer::start(config.ingest)?;
        let core = Arc::new(CoreShared {
            store,
            adapters,
            inspector,
            change_listeners: Mutex::new(Vec::new()),
            nag_listeners: Mutex::new(Vec::new()),
            transition_listeners: Mutex::new(Vec::new()),
        });

        let sub_core = Arc::clone(&core);
        ingest.subscribe(Arc::new(move |envelope: &RawHookEnvelope| {
            sub_core.handle_raw_envelope(envelope);
        }));

        let watchdog_stop = Arc::new(AtomicBool::new(false));
        let wd_thread = if config.watchdog_interval_ms > 0 {
            let wd_core = Arc::clone(&core);
            let wd_flag = Arc::clone(&watchdog_stop);
            let interval = Duration::from_millis(config.watchdog_interval_ms);
            Some(
                thread::Builder::new()
                    .name("tracka-watchdog".to_string())
                    .spawn(move || {
                        while !wd_flag.load(Ordering::Relaxed) {
                            thread::sleep(interval);
                            if wd_flag.load(Ordering::Relaxed) {
                                break;
                            }
                            let _ = wd_core.run_watchdog_tick(now_epoch_ms());
                        }
                    })?,
            )
        } else {
            None
        };

        Ok(Self {
            core,
            ingest,
            watchdog_stop,
            watchdog_thread: wd_thread,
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
        self.core
            .store
            .get_setting("app_settings")
            .ok()
            .flatten()
            .and_then(|raw| serde_json::from_str::<AppSettings>(&raw).ok())
            .unwrap_or_default()
    }

    pub fn update_settings(&self, settings: &AppSettings) -> Result<(), String> {
        let raw = serde_json::to_string(settings).map_err(|e| e.to_string())?;
        self.core
            .store
            .set_setting("app_settings", &raw)
            .map_err(|e| e.to_string())?;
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

    pub fn detect_agents(&self) -> Vec<DetectReport> {
        let native_env = EnvContext::current_native();
        let native_order = [
            AgentKind::ClaudeCode,
            AgentKind::Antigravity,
            AgentKind::Cursor,
            AgentKind::CodexCli,
            AgentKind::GeminiCli,
        ];
        let mut reports = Vec::with_capacity(native_order.len() + 3);
        for kind in &native_order {
            if let Some(adapter) = self.core.adapters.get(kind) {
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
                if let Some(adapter) = self.core.adapters.get(kind) {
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
        let adapter = self
            .core
            .adapters
            .get(agent)
            .ok_or_else(|| format!("Adapter not registered for {}", agent.as_str()))?;
        let backup_opt = adapter
            .install_hooks(env, hook_binary)
            .map_err(|e| e.to_string())?;
        let report = adapter.detect(env).map_err(|e| e.to_string())?;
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
        let adapter = self
            .core
            .adapters
            .get(agent)
            .ok_or_else(|| format!("Adapter not registered for {}", agent.as_str()))?;
        adapter.uninstall_hooks(env).map_err(|e| e.to_string())?;
        adapter.detect(env).map_err(|e| e.to_string())
    }

    pub fn shutdown(&mut self) {
        self.watchdog_stop.store(true, Ordering::SeqCst);
        self.ingest.shutdown();
        if let Some(h) = self.watchdog_thread.take() {
            let _ = h.join();
        }
    }
}

impl Drop for TrackaEngine {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn is_notifiable_session(s: &SessionRecord) -> bool {
    if s.flags.muted || s.flags.archived {
        return false;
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
