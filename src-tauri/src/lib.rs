use serde::{Deserialize, Serialize};
use std::env;
use std::fs;
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::thread;
use std::time::{Duration, Instant};
#[cfg(target_os = "macos")]
use tauri::{LogicalPosition, LogicalSize, RunEvent};
#[cfg(not(target_os = "macos"))]
use tauri::{PhysicalPosition, PhysicalSize};
use tauri::{
    image::Image,
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    AppHandle, Emitter, Manager, State, WindowEvent,
};
use tauri_plugin_autostart::ManagerExt as AutostartExt;
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutState};
use tauri_plugin_notification::NotificationExt;
use tracka_engine::{
    build_enriched_focus_target, AppSettings, CommunityPresetStatus, DetectReport, EngineConfig,
    HookBackupRecord, IngestStatsSnapshot, InstantJumpDecision, PingPongJumpTracker,
    StatusTransitionEvent, TrackaEngine,
};
use tracka_platform::{
    create_platform_bridge, foreground_matches_session_ex, DockSide, FocusOutcome, ForegroundInfo,
    IslandAnchorX, IslandAnchorY, PlatformBridge,
};
use tracka_protocol::{
    clear_wake_slot_in, is_safe_desktop_executable_path, now_epoch_ms, tracka_data_dir,
    write_launcher_config_in, AgentKind, ApprovalConfidence, ApprovalGateDecision,
    CommandRiskLevel, ContextSnapshot, CrossSessionSynthesis, EnvContext, GitDiffSnapshot,
    GoalSource, HostWindowRef, LauncherConfig, LlmKeyStatus, LlmTestResult, MemoryAnchor,
    PendingApprovalView, QuickReplyCapability, QuickReplyOutcome, QuickReplyStatusEvent,
    RawHookEnvelope, SessionFlags, SessionRecord, SessionStatus, SessionSummaryCounts,
    StaleNagEvent, UsageReportPayload, WorkspaceBriefSnapshot,
};

const DWELL_AUTO_ACK_SECS: u64 = 3;
const MANUAL_QUIT_COOLDOWN_MS: i64 = 60_000;
const PILL_CANONICAL_LOGICAL_W: f64 = 96.0;
const PILL_CALM_LOGICAL_H: f64 = 38.0;
const PILL_ALERT_LOGICAL_W: f64 = 296.0;
const PILL_ALERT_LOGICAL_H: f64 = 44.0;
const DEFAULT_DRAWER_LOGICAL_W: u32 = 488;
const DEFAULT_DRAWER_LOGICAL_H: u32 = 628;
const WIDE_DRAWER_LOGICAL_W: u32 = 900;
const WIDE_DRAWER_LOGICAL_H: u32 = 700;
const MIN_DRAWER_LOGICAL_W: u32 = 380;
const MIN_DRAWER_LOGICAL_H: u32 = 440;

fn target_scale_for_point(
    win: &tauri::WebviewWindow,
    platform: &dyn PlatformBridge,
    x: i32,
    y: i32,
) -> f64 {
    #[cfg(target_os = "macos")]
    {
        let _ = (win, platform, x, y);
        1.0
    }
    #[cfg(not(target_os = "macos"))]
    {
        platform
            .scale_factor_for_point(x, y)
            .unwrap_or_else(|| window_coord_scale(win))
    }
}

fn window_coord_scale(win: &tauri::WebviewWindow) -> f64 {
    #[cfg(target_os = "macos")]
    {
        let _ = win;
        // On macOS, AppKit / NSScreen MonitorRects and LogicalPosition/LogicalSize share
        // a contiguous global logical-point coordinate space across mixed-DPI displays.
        1.0
    }
    #[cfg(not(target_os = "macos"))]
    {
        win.scale_factor().unwrap_or(1.0)
    }
}

fn window_outer_pos_coords(win: &tauri::WebviewWindow) -> Option<(i32, i32)> {
    let pos = win.outer_position().ok()?;
    #[cfg(target_os = "macos")]
    {
        let scale = win.scale_factor().unwrap_or(1.0);
        let logical = pos.to_logical::<f64>(scale);
        Some((logical.x.round() as i32, logical.y.round() as i32))
    }
    #[cfg(not(target_os = "macos"))]
    {
        Some((pos.x, pos.y))
    }
}

fn window_outer_size_coords(win: &tauri::WebviewWindow) -> Option<(u32, u32)> {
    let size = win.outer_size().ok()?;
    #[cfg(target_os = "macos")]
    {
        let scale = win.scale_factor().unwrap_or(1.0);
        let logical = size.to_logical::<f64>(scale);
        Some((
            logical.width.round().max(1.0) as u32,
            logical.height.round().max(1.0) as u32,
        ))
    }
    #[cfg(not(target_os = "macos"))]
    {
        Some((size.width, size.height))
    }
}

fn set_window_pos_coords(win: &tauri::WebviewWindow, x: i32, y: i32) {
    #[cfg(target_os = "macos")]
    {
        let _ = win.set_position(LogicalPosition::new(x as f64, y as f64));
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = win.set_position(PhysicalPosition::new(x, y));
    }
}

fn set_window_size_coords(win: &tauri::WebviewWindow, w: u32, h: u32) {
    #[cfg(target_os = "macos")]
    {
        let _ = win.set_size(LogicalSize::new(w as f64, h as f64));
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = win.set_size(PhysicalSize::new(w, h));
    }
}

fn native_window_handle(win: &tauri::WebviewWindow) -> Option<usize> {
    #[cfg(windows)]
    {
        win.hwnd().ok().map(|h| h.0 as usize)
    }
    #[cfg(target_os = "macos")]
    {
        win.ns_window().ok().map(|p| p as usize)
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = win;
        None
    }
}

fn canonical_calm_physical_dims(scale: f64) -> (u32, u32) {
    (
        (PILL_CANONICAL_LOGICAL_W * scale).round() as u32,
        (PILL_CALM_LOGICAL_H * scale).round() as u32,
    )
}

fn count_distinct_active_agents(engine: &TrackaEngine) -> usize {
    let mut set = std::collections::HashSet::new();
    for s in engine.list_sessions(false) {
        if !s.flags.archived && s.parent_session_id.is_none() {
            set.insert(s.agent.as_str().to_ascii_lowercase());
        }
    }
    set.len()
}

fn desired_pill_physical_dims(
    scale: f64,
    engine: &TrackaEngine,
    platform: &dyn PlatformBridge,
) -> (u32, u32) {
    let settings = engine.get_settings();
    let distinct = count_distinct_active_agents(engine);
    let visible = distinct.min(4);
    let has_overflow = distinct > 4;
    let is_compact = settings.pill_density == "compact";
    let is_alert = should_expand_alert_pill(engine);

    let (logical_w, logical_h) = match settings.pill_style.as_str() {
        // P0-10: 50x50 logical stage gives the 40px orb a clean 5px halo for unclipped status badges
        "orb" => (50.0, 50.0),
        "edge_dock" => (14.0, 68.0),
        "notch_island" => {
            if let Some(notch) = platform.primary_hardware_notch() {
                // Symmetric wings flanking the physical MacBook hardware notch so the avatar
                // sits cleanly on the left wing and agent badges sit cleanly on the right wing.
                let wing_w = if is_compact {
                    46.0
                } else if is_alert {
                    88.0
                } else if visible <= 1 {
                    58.0
                } else {
                    (58.0
                        + ((visible - 1) as f64) * 28.0
                        + if has_overflow { 20.0 } else { 0.0 })
                    .min(116.0)
                };
                ((notch.width as f64) + wing_w * 2.0, (notch.height as f64).max(32.0))
            } else if is_compact {
                (96.0, 32.0)
            } else if is_alert {
                (238.0, 34.0)
            } else if visible == 0 {
                (118.0, 32.0)
            } else {
                let w = 128.0
                    + ((visible - 1) as f64) * 32.0
                    + if has_overflow { 24.0 } else { 0.0 };
                (w.min(238.0), 32.0)
            }
        }
        _ => {
            // Classic floating capsule
            if is_compact {
                if is_alert {
                    (218.0, 40.0)
                } else {
                    (78.0, PILL_CALM_LOGICAL_H)
                }
            } else if is_alert {
                let extra = if visible > 1 {
                    ((visible - 1) as f64) * 32.0 + if has_overflow { 24.0 } else { 0.0 }
                } else {
                    0.0
                };
                (PILL_ALERT_LOGICAL_W + extra, PILL_ALERT_LOGICAL_H)
            } else if visible == 0 {
                (92.0, PILL_CALM_LOGICAL_H)
            } else {
                let w = 110.0
                    + ((visible - 1) as f64) * 36.0
                    + if has_overflow { 26.0 } else { 0.0 };
                (w, PILL_CALM_LOGICAL_H)
            }
        }
    };

    (
        (logical_w * scale).round() as u32,
        (logical_h * scale).round() as u32,
    )
}

fn should_expand_alert_pill(engine: &TrackaEngine) -> bool {
    let counts = engine.summary_counts();
    let settings = engine.get_settings();
    !settings.dnd && (counts.waiting_action + counts.error > 0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HotkeyAction {
    ToggleDrawer,
    InstantJump,
    TogglePill,
}

#[derive(Debug, Clone, Serialize)]
struct InstantJumpResult {
    action: String,
    session_id: Option<String>,
    project_name: Option<String>,
}

struct TrayHotkeyItems {
    status_summary: MenuItem<tauri::Wry>,
    toggle_drawer: MenuItem<tauri::Wry>,
    instant_jump: MenuItem<tauri::Wry>,
    toggle_pill: MenuItem<tauri::Wry>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum IslandStageMode {
    Resting,
    Alert,
    Peek,
    EdgeExpanded,
}

#[derive(Debug, Clone, Serialize)]
struct PillDockInfo {
    dock_edge: Option<&'static str>,
    notch_width: u32,
    notch_height: u32,
}

#[derive(Debug, Clone, Serialize)]
struct IslandStageResponse {
    anchor_x: &'static str,
    anchor_y: &'static str,
    resting_w: u32,
    resting_h: u32,
    stage_w: u32,
    stage_h: u32,
    dock_edge: Option<&'static str>,
    notch_width: u32,
    notch_height: u32,
}

#[derive(Debug, Clone, Serialize)]
struct IslandTransitionPayload {
    event_id: String,
    session: SessionRecord,
    previous_status: Option<SessionStatus>,
    timestamp_ms: i64,
    suppressed_by_focus: bool,
    is_nag: bool,
    waited_ms: Option<i64>,
    is_simulation: bool,
}

struct PillIslandState {
    mode: IslandStageMode,
    resting_rect: Option<(i32, i32, u32, u32)>,
    suppress_move_save_until: Option<Instant>,
    docked_side: Option<DockSide>,
}

impl Default for PillIslandState {
    fn default() -> Self {
        Self {
            mode: IslandStageMode::Resting,
            resting_rect: None,
            suppress_move_save_until: None,
            docked_side: None,
        }
    }
}

struct AppState {
    engine: Arc<TrackaEngine>,
    platform: Arc<dyn PlatformBridge>,
    drawer_pinned: Arc<AtomicBool>,
    drawer_fullscreen: Arc<AtomicBool>,
    drawer_restore_bounds: Arc<Mutex<Option<(i32, i32, u32, u32)>>>,
    user_hid_pill: Arc<AtomicBool>,
    idle_stealth_until_active: Arc<AtomicBool>,
    /// True when a hidden/fullscreen-hidden pill was temporarily popped out to display a Dynamic Island
    /// alert card; cleared and auto-rehidden once the alert dismisses (Decision #2).
    temp_island_reveal: Arc<AtomicBool>,
    hotkey_bindings: Arc<RwLock<Vec<(Shortcut, HotkeyAction)>>>,
    hotkey_recording: Arc<AtomicBool>,
    tray_hotkey_items: Mutex<Option<TrayHotkeyItems>>,
    jump_tracker: Arc<Mutex<PingPongJumpTracker>>,
    last_external_fg: Arc<Mutex<Option<ForegroundInfo>>>,
    island_state: Arc<Mutex<PillIslandState>>,
    island_event_seq: Arc<AtomicU64>,
}

fn format_hotkey_for_os_label(hotkey: &str) -> String {
    let trimmed = hotkey.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    #[cfg(target_os = "macos")]
    {
        trimmed
            .split('+')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|tok| match tok.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => "⌃".to_string(),
                "alt" | "option" => "⌥".to_string(),
                "shift" => "⇧".to_string(),
                "super" | "meta" | "cmd" | "command" | "win" => "⌘".to_string(),
                "enter" | "return" => "↩".to_string(),
                "tab" => "⇥".to_string(),
                "arrowup" => "↑".to_string(),
                "arrowdown" => "↓".to_string(),
                "arrowleft" => "←".to_string(),
                "arrowright" => "→".to_string(),
                _ => tok.to_string(),
            })
            .collect::<Vec<_>>()
            .join("")
    }
    #[cfg(not(target_os = "macos"))]
    {
        trimmed.to_string()
    }
}

fn format_tray_hotkey_label(base: &str, hotkey: &str) -> String {
    let formatted = format_hotkey_for_os_label(hotkey);
    if formatted.is_empty() {
        base.to_string()
    } else {
        format!("{} ({})", base, formatted)
    }
}

fn refresh_tray_hotkey_labels(
    items: &Mutex<Option<TrayHotkeyItems>>,
    settings: &AppSettings,
) {
    if let Ok(guard) = items.lock() {
        if let Some(ref tray_items) = *guard {
            let _ = tray_items.toggle_drawer.set_text(format_tray_hotkey_label(
                "打开 / 收起会话抽屉",
                &settings.hotkey_toggle_drawer,
            ));
            let _ = tray_items.instant_jump.set_text(format_tray_hotkey_label(
                "秒跳最紧急窗口",
                &settings.hotkey_instant_jump,
            ));
            let _ = tray_items.toggle_pill.set_text(format_tray_hotkey_label(
                "显示 / 隐藏悬浮胶囊",
                &settings.hotkey_toggle_pill,
            ));
        }
    }
}

fn restore_registered_hotkeys(
    app: &AppHandle,
    registry: &RwLock<Vec<(Shortcut, HotkeyAction)>>,
) {
    let current: Vec<(Shortcut, HotkeyAction)> = registry
        .read()
        .map(|g| g.clone())
        .unwrap_or_default();
    let mgr = app.global_shortcut();
    let _ = mgr.unregister_all();
    for (sc, _) in &current {
        let _ = mgr.register(*sc);
    }
}

fn parse_desired_hotkeys(settings: &AppSettings) -> Result<Vec<(Shortcut, HotkeyAction, String)>, String> {
    let mut out = Vec::with_capacity(3);
    for (raw, action) in [
        (&settings.hotkey_toggle_drawer, HotkeyAction::ToggleDrawer),
        (&settings.hotkey_instant_jump, HotkeyAction::InstantJump),
        (&settings.hotkey_toggle_pill, HotkeyAction::TogglePill),
    ] {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let sc = Shortcut::from_str(trimmed)
            .map_err(|e| format!("无法解析快捷键 {} ({})", trimmed, e))?;
        out.push((sc, action, trimmed.to_string()));
    }
    Ok(out)
}

/// Best-effort per-key registration at application startup (AUD-04):
/// if one default hotkey conflicts with another OS app, the remaining hotkeys still register cleanly.
fn apply_global_hotkeys_startup(
    app: &AppHandle,
    registry: &RwLock<Vec<(Shortcut, HotkeyAction)>>,
    settings: &AppSettings,
) -> Vec<String> {
    let mgr = app.global_shortcut();
    let _ = mgr.unregister_all();

    let mut active = Vec::with_capacity(3);
    let mut warnings = Vec::new();
    for (raw, action) in [
        (&settings.hotkey_toggle_drawer, HotkeyAction::ToggleDrawer),
        (&settings.hotkey_instant_jump, HotkeyAction::InstantJump),
        (&settings.hotkey_toggle_pill, HotkeyAction::TogglePill),
    ] {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let sc = match Shortcut::from_str(trimmed) {
            Ok(sc) => sc,
            Err(e) => {
                warnings.push(format!("无法解析快捷键 {} ({})", trimmed, e));
                continue;
            }
        };
        if active.iter().any(|(existing, _)| existing == &sc) {
            warnings.push(format!("重复快捷键 {} 已跳过", trimmed));
            continue;
        }
        match mgr.register(sc) {
            Ok(()) => active.push((sc, action)),
            Err(err) => warnings.push(format!(
                "快捷键 {} 注册失败（可能已被其他软件占用: {}）",
                trimmed, err
            )),
        }
    }

    if let Ok(mut guard) = registry.write() {
        *guard = active;
    }
    warnings
}

fn apply_global_hotkeys(
    app: &AppHandle,
    registry: &RwLock<Vec<(Shortcut, HotkeyAction)>>,
    settings: &AppSettings,
) -> Result<(), String> {
    let desired = parse_desired_hotkeys(settings)?;
    let previous: Vec<(Shortcut, HotkeyAction)> = registry
        .read()
        .map(|g| g.clone())
        .unwrap_or_default();

    let mgr = app.global_shortcut();
    let _ = mgr.unregister_all();

    let mut active = Vec::with_capacity(desired.len());
    for (sc, action, label) in desired {
        if let Err(err) = mgr.register(sc) {
            // Roll back to previous working hotkeys so user never ends up without shortcuts
            let _ = mgr.unregister_all();
            for (old_sc, _) in &previous {
                let _ = mgr.register(*old_sc);
            }
            return Err(format!(
                "快捷键 {} 注册失败（可能已被系统或其他软件占用: {}）",
                label, err
            ));
        }
        active.push((sc, action));
    }

    if let Ok(mut guard) = registry.write() {
        *guard = active;
    }
    Ok(())
}

fn execute_instant_jump(app: &AppHandle, state: &AppState) -> InstantJumpResult {
    let sessions = state.engine.list_sessions(false);
    let cur_fg = state.platform.get_foreground_window_info();
    let ext_fg = state
        .last_external_fg
        .lock()
        .ok()
        .and_then(|g| g.clone());

    let decision = {
        let Ok(mut tracker) = state.jump_tracker.lock() else {
            return InstantJumpResult {
                action: "none".to_string(),
                session_id: None,
                project_name: None,
            };
        };
        tracker.decide_next(
            &sessions,
            cur_fg.as_ref(),
            ext_fg.as_ref(),
            std::process::id(),
            now_epoch_ms(),
        )
    };

    match decision {
        InstantJumpDecision::JumpToSession(target) => {
            if !state.drawer_pinned.load(Ordering::Relaxed) {
                if let Some(drawer) = app.get_webview_window("drawer") {
                    let _ = drawer.hide();
                    let _ = app.emit("drawer:visibility_changed", false);
                }
            }
            let enriched = build_enriched_focus_target(&target);
            let outcome = state
                .platform
                .focus_session_window(&enriched)
                .unwrap_or(FocusOutcome::NotFound);
            let _ = state.engine.mark_read(&target.session_id);
            InstantJumpResult {
                action: if outcome == FocusOutcome::NotFound {
                    "not_found".to_string()
                } else {
                    "jumped_to_session".to_string()
                },
                session_id: Some(target.session_id),
                project_name: Some(target.project_name),
            }
        }
        InstantJumpDecision::ReturnToOrigin(origin) => {
            if !state.drawer_pinned.load(Ordering::Relaxed) {
                if let Some(drawer) = app.get_webview_window("drawer") {
                    let _ = drawer.hide();
                    let _ = app.emit("drawer:visibility_changed", false);
                }
            }
            let ok = state
                .platform
                .focus_foreground_window(&origin)
                .unwrap_or(false);
            InstantJumpResult {
                action: if ok {
                    "returned_to_origin".to_string()
                } else {
                    "origin_closed".to_string()
                },
                session_id: None,
                project_name: Some(origin.window_title),
            }
        }
        InstantJumpDecision::NothingToJump => InstantJumpResult {
            action: "none".to_string(),
            session_id: None,
            project_name: None,
        },
    }
}

fn sync_launcher_config(engine: &TrackaEngine, quit_cooldown_until_ms: i64) {
    let Ok(exe) = env::current_exe() else {
        return;
    };
    let canonical = fs::canonicalize(&exe).unwrap_or(exe);
    // Strip `\\?\` verbatim prefix on Windows for clean `CreateProcessW` display while staying local-drive safe
    let clean_str = {
        let s = canonical.to_string_lossy().into_owned();
        if let Some(stripped) = s.strip_prefix(r"\\?\") {
            if !stripped.to_ascii_lowercase().starts_with("unc\\") {
                stripped.to_string()
            } else {
                s
            }
        } else {
            s
        }
    };
    let clean_path = PathBuf::from(&clean_str);
    if !is_safe_desktop_executable_path(&clean_path) {
        return;
    }
    let cfg = LauncherConfig {
        desktop_exe: clean_str,
        auto_wake: engine.get_settings().auto_wake_on_hook,
        quit_cooldown_until_ms,
    };
    let _ = write_launcher_config_in(engine.data_dir(), &cfg);
}

#[derive(Clone, Serialize)]
struct SessionsPayload {
    sessions: Vec<SessionRecord>,
    counts: SessionSummaryCounts,
}

#[derive(Clone, Serialize)]
struct MacosPermissionStatus {
    is_macos: bool,
    accessibility_trusted: bool,
}

#[tauri::command]
fn cmd_get_macos_permissions(state: State<'_, AppState>) -> MacosPermissionStatus {
    MacosPermissionStatus {
        is_macos: cfg!(target_os = "macos"),
        accessibility_trusted: state.platform.macos_accessibility_trusted(),
    }
}

#[tauri::command]
fn cmd_request_macos_accessibility(state: State<'_, AppState>) -> MacosPermissionStatus {
    let trusted = state.platform.request_macos_accessibility_prompt();
    MacosPermissionStatus {
        is_macos: cfg!(target_os = "macos"),
        accessibility_trusted: trusted,
    }
}

#[tauri::command]
fn cmd_open_macos_accessibility_settings(state: State<'_, AppState>) -> Result<bool, String> {
    state
        .platform
        .open_macos_accessibility_settings()
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn cmd_copy_to_clipboard(state: State<'_, AppState>, text: String) -> Result<bool, String> {
    state
        .platform
        .copy_text_to_clipboard(&text)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn cmd_get_ingest_status(state: State<'_, AppState>) -> IngestStatsSnapshot {
    state.engine.ingest_stats()
}

#[tauri::command]
fn cmd_get_recent_events(state: State<'_, AppState>) -> Vec<RawHookEnvelope> {
    state.engine.recent_raw_events()
}

#[tauri::command]
fn cmd_list_sessions(
    state: State<'_, AppState>,
    include_archived: Option<bool>,
) -> Vec<SessionRecord> {
    state
        .engine
        .list_sessions(include_archived.unwrap_or(false))
}

#[tauri::command]
fn cmd_get_summary_counts(state: State<'_, AppState>) -> SessionSummaryCounts {
    state.engine.summary_counts()
}

#[tauri::command]
fn cmd_update_user_note(
    state: State<'_, AppState>,
    session_id: String,
    note: Option<String>,
) -> Result<(), String> {
    state.engine.update_user_note(&session_id, note)
}

#[tauri::command]
fn cmd_set_pinned(
    state: State<'_, AppState>,
    session_id: String,
    pinned: bool,
) -> Result<(), String> {
    state.engine.set_pinned(&session_id, pinned)
}

#[tauri::command]
fn cmd_set_muted(
    state: State<'_, AppState>,
    session_id: String,
    muted: bool,
) -> Result<(), String> {
    state.engine.set_muted(&session_id, muted)
}

#[tauri::command]
fn cmd_mark_read(state: State<'_, AppState>, session_id: String) -> Result<(), String> {
    state.engine.mark_read(&session_id)
}

#[tauri::command]
fn cmd_archive_session(state: State<'_, AppState>, session_id: String) -> Result<(), String> {
    state.engine.archive_session(&session_id)
}

#[tauri::command]
fn cmd_delete_session(state: State<'_, AppState>, session_id: String) -> Result<(), String> {
    state.engine.delete_session(&session_id)
}

#[tauri::command]
fn cmd_search_history(
    state: State<'_, AppState>,
    days: Option<u32>,
    query: Option<String>,
    project: Option<String>,
) -> Vec<SessionRecord> {
    state.engine.search_history(
        days.unwrap_or(30),
        query.as_deref(),
        project.as_deref(),
    )
}

#[tauri::command]
fn cmd_export_handoff_markdown(
    state: State<'_, AppState>,
    session_id: String,
) -> Result<String, String> {
    state.engine.export_handoff_markdown(&session_id)
}

#[tauri::command]
fn cmd_get_usage_report(
    state: State<'_, AppState>,
    days: Option<u32>,
    selected_day_start_ms: Option<i64>,
) -> UsageReportPayload {
    state
        .engine
        .get_usage_report_for_day(days.unwrap_or(1), selected_day_start_ms)
}

#[tauri::command]
async fn cmd_rescan_usage_logs(state: State<'_, AppState>) -> Result<usize, String> {
    let engine = Arc::clone(&state.engine);
    tauri::async_runtime::spawn_blocking(move || engine.rescan_local_usage_logs())
        .await
        .map_err(|e| format!("Token 日志重扫任务异常: {}", e))
}

#[tauri::command]
async fn cmd_get_workspace_git_diff(
    state: State<'_, AppState>,
    session_id: String,
    force_refresh: Option<bool>,
) -> Result<GitDiffSnapshot, String> {
    let engine = Arc::clone(&state.engine);
    let force = force_refresh.unwrap_or(false);
    tauri::async_runtime::spawn_blocking(move || engine.get_workspace_git_diff(&session_id, force))
        .await
        .map_err(|e| format!("Git 变更读取任务异常: {}", e))?
}

#[tauri::command]
async fn cmd_get_file_diff_preview(
    state: State<'_, AppState>,
    session_id: String,
    rel_path: String,
) -> Result<String, String> {
    let engine = Arc::clone(&state.engine);
    tauri::async_runtime::spawn_blocking(move || {
        engine.get_file_diff_preview(&session_id, &rel_path)
    })
    .await
    .map_err(|e| format!("文件 Diff 预览任务异常: {}", e))?
}

#[tauri::command]
fn cmd_open_workspace_file(
    state: State<'_, AppState>,
    session_id: String,
    rel_path: String,
) -> Result<bool, String> {
    let uri = state
        .engine
        .resolve_workspace_file_deep_link(&session_id, &rel_path)?;
    state
        .platform
        .open_deep_link(&uri)
        .map_err(|e| format!("打开 IDE 深链失败: {}", e))
}

#[tauri::command]
fn cmd_get_llm_key_status(state: State<'_, AppState>) -> LlmKeyStatus {
    state.engine.get_llm_key_status()
}

#[tauri::command]
fn cmd_set_llm_api_key(
    state: State<'_, AppState>,
    api_key: String,
) -> Result<LlmKeyStatus, String> {
    state.engine.set_llm_api_key(&api_key)
}

#[tauri::command]
fn cmd_clear_llm_api_key(state: State<'_, AppState>) -> Result<LlmKeyStatus, String> {
    state.engine.clear_llm_api_key()
}

#[tauri::command]
async fn cmd_test_llm_connection(state: State<'_, AppState>) -> Result<LlmTestResult, String> {
    let engine = Arc::clone(&state.engine);
    tauri::async_runtime::spawn_blocking(move || engine.test_llm_connection())
        .await
        .map_err(|e| format!("模型连通性测试任务异常: {}", e))
}

#[tauri::command]
async fn cmd_refresh_memory_anchor(
    state: State<'_, AppState>,
    session_id: String,
) -> Result<MemoryAnchor, String> {
    let engine = Arc::clone(&state.engine);
    tauri::async_runtime::spawn_blocking(move || engine.refresh_memory_anchor(&session_id))
        .await
        .map_err(|e| format!("记忆锚点提炼任务异常: {}", e))?
}

#[tauri::command]
async fn cmd_generate_smart_handoff(
    state: State<'_, AppState>,
    session_id: String,
) -> Result<String, String> {
    let engine = Arc::clone(&state.engine);
    tauri::async_runtime::spawn_blocking(move || engine.generate_smart_handoff(&session_id))
        .await
        .map_err(|e| format!("智能接力压缩任务异常: {}", e))?
}

#[tauri::command]
async fn cmd_export_daily_digest(
    state: State<'_, AppState>,
    range: String,
    use_llm: Option<bool>,
) -> Result<String, String> {
    let engine = Arc::clone(&state.engine);
    let enable_llm = use_llm.unwrap_or(false);
    tauri::async_runtime::spawn_blocking(move || engine.export_daily_digest(&range, enable_llm))
        .await
        .map_err(|e| format!("复盘日报导出任务异常: {}", e))?
}

#[tauri::command]
fn cmd_set_hotkey_recording(app: AppHandle, state: State<'_, AppState>, recording: bool) {
    if recording {
        if !state.hotkey_recording.swap(true, Ordering::SeqCst) {
            let _ = app.global_shortcut().unregister_all();
        }
    } else if state.hotkey_recording.swap(false, Ordering::SeqCst) {
        restore_registered_hotkeys(&app, &state.hotkey_bindings);
    }
}

#[tauri::command]
async fn cmd_jump_to_session(
    app: AppHandle,
    state: State<'_, AppState>,
    session_id: String,
) -> Result<FocusOutcome, String> {
    let session = state
        .engine
        .get_session(&session_id)
        .ok_or_else(|| "Session not found".to_string())?;
    // Hide unpinned drawer BEFORE focusing target window so Windows DWM does not bounce
    // foreground focus back to an unrelated window when closing an always-on-top drawer!
    if !state.drawer_pinned.load(Ordering::Relaxed) {
        if let Some(drawer) = app.get_webview_window("drawer") {
            let _ = drawer.hide();
            let _ = app.emit("drawer:visibility_changed", false);
        }
    }
    let enriched = build_enriched_focus_target(&session);
    let platform = Arc::clone(&state.platform);
    let outcome = tauri::async_runtime::spawn_blocking(move || {
        platform
            .focus_session_window(&enriched)
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("窗口聚焦任务异常: {}", e))??;
    let _ = state.engine.mark_read(&session_id);
    Ok(outcome)
}

#[tauri::command]
async fn cmd_get_workspace_briefs(
    state: State<'_, AppState>,
) -> Result<Vec<WorkspaceBriefSnapshot>, String> {
    let engine = Arc::clone(&state.engine);
    tauri::async_runtime::spawn_blocking(move || engine.get_workspace_briefs())
        .await
        .map_err(|e| format!("工作区态势计算异常: {}", e))
}

#[tauri::command]
async fn cmd_synthesize_sessions(
    state: State<'_, AppState>,
    session_ids: Vec<String>,
    scope_kind: String,
    scope_key: String,
    use_llm: Option<bool>,
    force_refresh: Option<bool>,
) -> Result<CrossSessionSynthesis, String> {
    let engine = Arc::clone(&state.engine);
    let enable_llm = use_llm.unwrap_or(false);
    let force = force_refresh.unwrap_or(false);
    tauri::async_runtime::spawn_blocking(move || {
        engine.synthesize_sessions(&session_ids, &scope_kind, &scope_key, enable_llm, force)
    })
    .await
    .map_err(|e| format!("跨会话综合任务异常: {}", e))?
}

#[tauri::command]
async fn cmd_export_multi_session_handoff(
    state: State<'_, AppState>,
    session_ids: Vec<String>,
    use_llm: Option<bool>,
) -> Result<String, String> {
    let engine = Arc::clone(&state.engine);
    let platform = Arc::clone(&state.platform);
    let enable_llm = use_llm.unwrap_or(false);
    tauri::async_runtime::spawn_blocking(move || {
        let md = engine.export_multi_session_handoff(&session_ids, enable_llm)?;
        let _ = platform.copy_text_to_clipboard(&md);
        Ok(md)
    })
    .await
    .map_err(|e| format!("合并接力导出异常: {}", e))?
}

#[tauri::command]
fn cmd_list_recent_syntheses(
    state: State<'_, AppState>,
    limit: Option<usize>,
) -> Vec<CrossSessionSynthesis> {
    state.engine.list_recent_syntheses(limit.unwrap_or(10))
}

#[tauri::command]
fn cmd_get_quick_reply_capabilities(
    state: State<'_, AppState>,
    session_id: String,
) -> Result<QuickReplyCapability, String> {
    state.engine.get_quick_reply_capabilities(&session_id)
}

#[tauri::command]
async fn cmd_send_quick_reply(
    app: AppHandle,
    state: State<'_, AppState>,
    session_id: String,
    text: String,
    route_override: Option<String>,
) -> Result<QuickReplyOutcome, String> {
    let cap = state.engine.get_quick_reply_capabilities(&session_id)?;
    let will_focus_window = match route_override
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase())
        .as_deref()
    {
        Some("headless_resume") => false,
        Some("focus_and_stage") => true,
        _ => cap.default_route != tracka_protocol::QuickReplyRoute::HeadlessResume,
    };
    if will_focus_window && !state.drawer_pinned.load(Ordering::Relaxed) {
        if let Some(drawer) = app.get_webview_window("drawer") {
            let _ = drawer.hide();
            let _ = app.emit("drawer:visibility_changed", false);
        }
    }

    let engine = Arc::clone(&state.engine);
    let platform = Arc::clone(&state.platform);
    let emit_app = app.clone();
    let status_cb = Arc::new(move |ev: &QuickReplyStatusEvent| {
        let _ = emit_app.emit("quick_reply:status", ev);
    });

    tauri::async_runtime::spawn_blocking(move || {
        engine.dispatch_quick_reply(
            &session_id,
            &text,
            route_override.as_deref(),
            platform.as_ref(),
            Some(status_cb),
        )
    })
    .await
    .map_err(|e| format!("快捷回复派发异常: {}", e))?
}

#[tauri::command]
fn cmd_cancel_quick_reply(state: State<'_, AppState>, session_id: String) -> bool {
    state.engine.cancel_quick_reply(&session_id)
}

#[tauri::command]
fn cmd_list_pending_approvals(state: State<'_, AppState>) -> Vec<PendingApprovalView> {
    state.engine.list_pending_approvals()
}

#[tauri::command]
fn cmd_resolve_pending_approval(
    state: State<'_, AppState>,
    approval_id: String,
    decision: String,
    reason: Option<String>,
) -> bool {
    let parsed = match decision.trim().to_ascii_lowercase().as_str() {
        "allow" => ApprovalGateDecision::Allow,
        "deny" => ApprovalGateDecision::Deny,
        _ => ApprovalGateDecision::Fallback,
    };
    state
        .engine
        .resolve_pending_approval(&approval_id, parsed, reason)
}

#[tauri::command]
fn cmd_get_settings(state: State<'_, AppState>) -> AppSettings {
    state.engine.get_settings()
}

#[tauri::command]
fn cmd_update_settings(
    app: AppHandle,
    state: State<'_, AppState>,
    settings: AppSettings,
) -> Result<AppSettings, String> {
    let prev = state.engine.get_settings();
    // Preserve authoritative window geometry & managed avatar filename from SQLite so UI
    // preference updates never overwrite or teleport a dragged pill or drop the saved avatar.
    let mut merged = AppSettings {
        pill_x: prev.pill_x,
        pill_y: prev.pill_y,
        drawer_width: prev.drawer_width,
        drawer_height: prev.drawer_height,
        pill_custom_avatar_file: prev.pill_custom_avatar_file.clone(),
        ..settings
    };
    merged.sanitize_appearance();
    if let Err(err) = merged
        .validate_and_normalize_hotkeys()
        .and_then(|()| merged.validate_llm_settings())
    {
        if state.hotkey_recording.swap(false, Ordering::SeqCst) {
            restore_registered_hotkeys(&app, &state.hotkey_bindings);
        }
        return Err(err);
    }

    let hotkeys_changed = prev.hotkey_toggle_drawer != merged.hotkey_toggle_drawer
        || prev.hotkey_instant_jump != merged.hotkey_instant_jump
        || prev.hotkey_toggle_pill != merged.hotkey_toggle_pill;

    if hotkeys_changed {
        let res = apply_global_hotkeys(&app, &state.hotkey_bindings, &merged);
        state.hotkey_recording.store(false, Ordering::SeqCst);
        res?;
    }
    if let Err(e) = state.engine.update_settings(&merged) {
        if hotkeys_changed {
            let _ = apply_global_hotkeys(&app, &state.hotkey_bindings, &prev);
        }
        return Err(e);
    }
    let saved = state.engine.get_settings();
    if hotkeys_changed {
        refresh_tray_hotkey_labels(&state.tray_hotkey_items, &saved);
    }

    let pill_style_changed =
        prev.pill_style != saved.pill_style || prev.pill_density != saved.pill_density;

    // Restore pill visibility ONLY when `hide_pill_in_fullscreen` transitions true -> false while hidden
    let pill_currently_hidden = app
        .get_webview_window("pill")
        .map(|p| !pill_is_visible(&p, state.platform.as_ref()))
        .unwrap_or(false);
    if prev.hide_pill_in_fullscreen
        && !saved.hide_pill_in_fullscreen
        && !state.user_hid_pill.load(Ordering::Relaxed)
        && pill_currently_hidden
    {
        show_pill_silently(&app, &state.engine, state.platform.as_ref());
    } else if pill_style_changed {
        reposition_pill_for_style(&app, &state.engine, state.platform.as_ref());
    } else {
        sync_pill_window_bounds(&app, &state.engine, state.platform.as_ref());
    }
    sync_launcher_config(&state.engine, 0);
    let _ = app.emit("settings:updated", &saved);
    refresh_tray_appearance(&app, &state.engine);
    Ok(saved)
}

#[tauri::command]
fn cmd_get_autostart(app: AppHandle) -> bool {
    app.autolaunch().is_enabled().unwrap_or(false)
}

#[tauri::command]
fn cmd_set_autostart(app: AppHandle, enabled: bool) -> Result<bool, String> {
    let mgr = app.autolaunch();
    if enabled {
        mgr.enable().map_err(|e| e.to_string())?;
    } else {
        mgr.disable().map_err(|e| e.to_string())?;
    }
    Ok(mgr.is_enabled().unwrap_or(enabled))
}

#[tauri::command]
fn cmd_set_drawer_pinned(state: State<'_, AppState>, pinned: bool) {
    state.drawer_pinned.store(pinned, Ordering::Relaxed);
}

#[tauri::command]
fn cmd_detect_agents(state: State<'_, AppState>) -> Vec<DetectReport> {
    state.engine.detect_agents()
}

#[tauri::command]
fn cmd_list_hook_backups(state: State<'_, AppState>) -> Vec<HookBackupRecord> {
    state.engine.list_hook_backups()
}

#[tauri::command]
fn cmd_install_agent_hooks(
    app: AppHandle,
    state: State<'_, AppState>,
    agent: String,
    env: Option<String>,
) -> Result<DetectReport, String> {
    let hook_bin = stage_stable_hook_binary(&app)?;
    let kind = AgentKind::from_cli_str(&agent);
    let env_ctx = EnvContext::from_cli_opt(env.as_deref());
    state
        .engine
        .install_agent_hooks_in_env(&kind, &env_ctx, &hook_bin)
}

#[tauri::command]
fn cmd_uninstall_agent_hooks(
    state: State<'_, AppState>,
    agent: String,
    env: Option<String>,
) -> Result<DetectReport, String> {
    let kind = AgentKind::from_cli_str(&agent);
    let env_ctx = EnvContext::from_cli_opt(env.as_deref());
    state.engine.uninstall_agent_hooks_in_env(&kind, &env_ctx)
}

#[tauri::command]
fn cmd_list_community_presets(state: State<'_, AppState>) -> Vec<CommunityPresetStatus> {
    state.engine.list_community_presets()
}

#[tauri::command]
fn cmd_enable_community_preset(
    state: State<'_, AppState>,
    preset_id: String,
) -> Result<DetectReport, String> {
    state.engine.enable_community_preset(&preset_id)
}

#[tauri::command]
fn cmd_remove_custom_adapter(
    state: State<'_, AppState>,
    adapter_id: String,
) -> Result<(), String> {
    state.engine.remove_custom_adapter(&adapter_id)
}

#[tauri::command]
fn cmd_reload_custom_adapters(state: State<'_, AppState>) -> usize {
    state.engine.reload_custom_adapters()
}

#[tauri::command]
fn cmd_get_custom_adapters_dir(state: State<'_, AppState>) -> String {
    state
        .engine
        .adapters_dir()
        .to_string_lossy()
        .replace('\\', "/")
}

#[tauri::command]
fn cmd_toggle_drawer(app: AppHandle, state: State<'_, AppState>) {
    toggle_drawer_window(&app, state.platform.as_ref());
}

fn hide_drawer_and_restore_focus(app: &AppHandle) {
    if let Some(drawer) = app.get_webview_window("drawer") {
        let was_visible = drawer.is_visible().unwrap_or(false);
        let _ = drawer.hide();
        let _ = app.emit("drawer:visibility_changed", false);
        #[cfg(target_os = "macos")]
        if was_visible {
            if let Some(st) = app.try_state::<AppState>() {
                let prev_fg = st
                    .last_external_fg
                    .lock()
                    .ok()
                    .and_then(|g| g.clone());
                if let Some(fg) = prev_fg {
                    let _ = st.platform.focus_foreground_window(&fg);
                }
            }
        }
        #[cfg(not(target_os = "macos"))]
        let _ = was_visible;
    }
}

#[tauri::command]
fn cmd_hide_drawer(app: AppHandle) {
    hide_drawer_and_restore_focus(&app);
}

#[tauri::command]
fn cmd_get_drawer_visible(app: AppHandle) -> bool {
    app.get_webview_window("drawer")
        .and_then(|d| d.is_visible().ok())
        .unwrap_or(false)
}

#[tauri::command]
fn cmd_open_drawer_for_session(app: AppHandle, state: State<'_, AppState>, session_id: String) {
    if let Some(drawer) = app.get_webview_window("drawer") {
        if !drawer.is_visible().unwrap_or(false) {
            toggle_drawer_window(&app, state.platform.as_ref());
        } else if let Some(handle) = native_window_handle(&drawer) {
            if !state.platform.show_and_focus_drawer(handle).unwrap_or(false) {
                let _ = drawer.set_focus();
            }
        } else {
            let _ = drawer.set_focus();
        }
        let _ = app.emit("drawer:focus_session", session_id);
    }
}

#[tauri::command]
fn cmd_save_pill_avatar(
    app: AppHandle,
    state: State<'_, AppState>,
    data_base64: String,
) -> Result<String, String> {
    let data_url = state.engine.save_custom_pill_avatar(&data_base64)?;
    let saved = state.engine.get_settings();
    let _ = app.emit("settings:updated", &saved);
    let _ = app.emit("pill:avatar_updated", &data_url);
    Ok(data_url)
}

#[tauri::command]
fn cmd_load_pill_avatar(state: State<'_, AppState>) -> Option<String> {
    state.engine.load_custom_pill_avatar()
}

#[tauri::command]
fn cmd_clear_pill_avatar(app: AppHandle, state: State<'_, AppState>) -> Result<AppSettings, String> {
    let saved = state.engine.clear_custom_pill_avatar()?;
    let _ = app.emit("settings:updated", &saved);
    let _ = app.emit("pill:avatar_updated", Option::<String>::None);
    Ok(saved)
}

fn build_pill_dock_info(
    pill_style: &str,
    docked_side: Option<DockSide>,
    platform: &dyn PlatformBridge,
) -> PillDockInfo {
    match pill_style {
        "notch_island" => {
            let notch = platform.primary_hardware_notch();
            PillDockInfo {
                dock_edge: Some("top_center"),
                notch_width: notch.map(|n| n.width).unwrap_or(0),
                notch_height: notch.map(|n| n.height).unwrap_or(0),
            }
        }
        "edge_dock" => {
            let side = docked_side.unwrap_or(DockSide::Right);
            PillDockInfo {
                dock_edge: Some(match side {
                    DockSide::Left => "left",
                    DockSide::Right => "right",
                }),
                notch_width: 0,
                notch_height: 0,
            }
        }
        _ => PillDockInfo {
            dock_edge: None,
            notch_width: 0,
            notch_height: 0,
        },
    }
}

#[tauri::command]
fn cmd_get_pill_dock_info(state: State<'_, AppState>) -> PillDockInfo {
    let settings = state.engine.get_settings();
    let docked_side = state
        .island_state
        .lock()
        .ok()
        .and_then(|g| g.docked_side);
    build_pill_dock_info(&settings.pill_style, docked_side, state.platform.as_ref())
}

#[tauri::command]
fn cmd_set_pill_island_bounds(
    app: AppHandle,
    state: State<'_, AppState>,
    mode: IslandStageMode,
    width: u32,
    height: u32,
) -> Result<IslandStageResponse, String> {
    if state.user_hid_pill.load(Ordering::Relaxed)
        && !(mode == IslandStageMode::Alert && state.temp_island_reveal.load(Ordering::Relaxed))
    {
        return Err("悬浮胶囊当前已隐藏".to_string());
    }
    let Some(pill) = app.get_webview_window("pill") else {
        return Err("未找到胶囊窗口".to_string());
    };
    if !pill_is_visible(&pill, state.platform.as_ref()) {
        show_pill_silently(&app, &state.engine, state.platform.as_ref());
    }

    let settings = state.engine.get_settings();
    let scale = window_coord_scale(&pill);
    let hw_notch = if settings.pill_style == "notch_island" {
        state.platform.primary_hardware_notch()
    } else {
        None
    };
    let notch_w = hw_notch.map(|n| n.width).unwrap_or(0);
    let notch_h = hw_notch.map(|n| n.height).unwrap_or(0);

    // On notched MacBooks, reserve `notch_h` at the top of the expanded stage so alert/peek
    // content starts cleanly below the physical camera housing without a single obscured pixel.
    let eff_logical_w = width.clamp(40, 460).max(if notch_w > 0 { notch_w + 92 } else { 40 });
    let eff_logical_h = height.clamp(30, 360).saturating_add(notch_h);
    let stage_w = ((eff_logical_w as f64) * scale).round() as u32;
    let stage_h = ((eff_logical_h as f64) * scale).round() as u32;

    // Query window & monitor geometry OUTSIDE `island_state.lock()` to prevent ABBA deadlock
    // between `island_state` and macOS AppKit `_dispatch_main_q`.
    let existing_resting = state
        .island_state
        .lock()
        .map_err(|_| "island_state lock poisoned".to_string())?
        .resting_rect;
    let measured_rect = if let Some(saved) = existing_resting {
        saved
    } else {
        let cur_pos = window_outer_pos_coords(&pill);
        let cur_sz = window_outer_size_coords(&pill);
        match (cur_pos, cur_sz) {
            (Some((px, py)), Some((pw, ph))) => (px, py, pw, ph),
            _ => compute_pill_initial_bounds(&pill, &state.engine, state.platform.as_ref()),
        }
    };

    let (resting_x, resting_y, resting_w, resting_h, dock_edge) = {
        let mut guard = state
            .island_state
            .lock()
            .map_err(|_| "island_state lock poisoned".to_string())?;
        let base = match guard.resting_rect {
            Some(saved) => saved,
            None => {
                guard.resting_rect = Some(measured_rect);
                measured_rect
            }
        };
        guard.mode = mode;
        guard.suppress_move_save_until = Some(Instant::now() + Duration::from_millis(260));
        let dock_edge = match settings.pill_style.as_str() {
            "notch_island" => Some("top_center"),
            "edge_dock" => Some(match guard.docked_side.unwrap_or(DockSide::Right) {
                DockSide::Left => "left",
                DockSide::Right => "right",
            }),
            _ => None,
        };
        (base.0, base.1, base.2, base.3, dock_edge)
    };

    let force_center = settings.pill_style == "notch_island";
    let allow_flush = settings.pill_style == "notch_island" || settings.pill_style == "edge_dock";
    let geo = state.platform.compute_island_stage(
        resting_x,
        resting_y,
        resting_w,
        resting_h,
        stage_w,
        stage_h,
        force_center,
        allow_flush,
    );

    if let Some(handle) = native_window_handle(&pill) {
        let _ = state
            .platform
            .resize_and_move_non_activating_pill(handle, geo.x, geo.y, geo.w, geo.h);
    } else {
        set_window_pos_coords(&pill, geo.x, geo.y);
        set_window_size_coords(&pill, geo.w, geo.h);
    }

    Ok(IslandStageResponse {
        anchor_x: match geo.anchor_x {
            IslandAnchorX::Left => "left",
            IslandAnchorX::Center => "center",
            IslandAnchorX::Right => "right",
        },
        anchor_y: match geo.anchor_y {
            IslandAnchorY::Top => "top",
            IslandAnchorY::Bottom => "bottom",
        },
        resting_w: ((resting_w as f64) / scale).round() as u32,
        resting_h: ((resting_h as f64) / scale).round() as u32,
        stage_w: ((geo.w as f64) / scale).round() as u32,
        stage_h: ((geo.h as f64) / scale).round() as u32,
        dock_edge,
        notch_width: notch_w,
        notch_height: notch_h,
    })
}

#[tauri::command]
fn cmd_restore_pill_resting_bounds(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<IslandStageResponse, String> {
    let Some(pill) = app.get_webview_window("pill") else {
        return Err("未找到胶囊窗口".to_string());
    };

    let settings = state.engine.get_settings();
    let scale = window_coord_scale(&pill);
    let (target_w, target_h) =
        desired_pill_physical_dims(scale, &state.engine, state.platform.as_ref());

    let (saved_rect, docked_side) = {
        let mut guard = state
            .island_state
            .lock()
            .map_err(|_| "island_state lock poisoned".to_string())?;
        let rect = guard.resting_rect.take();
        guard.mode = IslandStageMode::Resting;
        guard.suppress_move_save_until = Some(Instant::now() + Duration::from_millis(260));
        (rect, guard.docked_side)
    };

    let (rx, ry, next_dock_side) = match settings.pill_style.as_str() {
        "notch_island" => {
            let (nx, ny) = state.platform.compute_notch_island(target_w, target_h);
            (nx, ny, None)
        }
        "edge_dock" => {
            let (bx, by) = saved_rect
                .map(|r| (r.0, r.1))
                .or_else(|| window_outer_pos_coords(&pill))
                .unwrap_or((16, 120));
            let (dx, dy, side) =
                state
                    .platform
                    .compute_edge_dock(bx, by, target_w, target_h, docked_side);
            (dx, dy, Some(side))
        }
        _ => {
            if let Some((ox, oy, ow, oh)) = saved_rect {
                let (nx, ny) = if ow.abs_diff(target_w) <= 2 && oh.abs_diff(target_h) <= 2 {
                    state
                        .platform
                        .clamp_to_visible_monitors(ox, oy, target_w, target_h)
                } else if settings.pill_x.is_some() && settings.pill_y.is_some() {
                    let (ix, iy, _, _) = compute_pill_initial_bounds(
                        &pill,
                        &state.engine,
                        state.platform.as_ref(),
                    );
                    (ix, iy)
                } else {
                    state
                        .platform
                        .compute_morphed_pill_pos(ox, oy, ow, oh, target_w, target_h)
                };
                (nx, ny, None)
            } else {
                let (ix, iy, _, _) =
                    compute_pill_initial_bounds(&pill, &state.engine, state.platform.as_ref());
                (ix, iy, None)
            }
        }
    };

    if let Ok(mut guard) = state.island_state.lock() {
        if let Some(side) = next_dock_side {
            guard.docked_side = Some(side);
        }
    }

    if pill_is_visible(&pill, state.platform.as_ref()) {
        if let Some(handle) = native_window_handle(&pill) {
            let _ = state
                .platform
                .resize_and_move_non_activating_pill(handle, rx, ry, target_w, target_h);
        } else {
            set_window_pos_coords(&pill, rx, ry);
            set_window_size_coords(&pill, target_w, target_h);
        }
    }

    // Decision #2: if the pill was temporarily popped out while hidden (user_hid_pill or fullscreen-hidden)
    // to display a Dynamic Island alert, smoothly re-hide it back to silent state now that the alert closed.
    if state.temp_island_reveal.swap(false, Ordering::Relaxed) {
        let should_rehide_fs = settings.hide_pill_in_fullscreen
            && state
                .platform
                .get_foreground_window_info()
                .map(|fg| fg.is_fullscreen)
                .unwrap_or(false);
        if state.user_hid_pill.load(Ordering::Relaxed) || should_rehide_fs {
            hide_pill_silently(&app, state.platform.as_ref());
        }
    }

    let dock_info = build_pill_dock_info(
        &settings.pill_style,
        next_dock_side.or(docked_side),
        state.platform.as_ref(),
    );

    let logical_w = ((target_w as f64) / scale).round() as u32;
    let logical_h = ((target_h as f64) / scale).round() as u32;
    Ok(IslandStageResponse {
        anchor_x: match dock_info.dock_edge {
            Some("top_center") => "center",
            Some("left") => "left",
            _ => "right",
        },
        anchor_y: "top",
        resting_w: logical_w,
        resting_h: logical_h,
        stage_w: logical_w,
        stage_h: logical_h,
        dock_edge: dock_info.dock_edge,
        notch_width: dock_info.notch_width,
        notch_height: dock_info.notch_height,
    })
}

#[tauri::command]
fn cmd_simulate_island_alert(app: AppHandle, state: State<'_, AppState>, kind: Option<String>) {
    let now = now_epoch_ms();
    let mode = kind
        .as_deref()
        .unwrap_or("approval")
        .trim()
        .to_ascii_lowercase();
    let (status, prev_status, risk, reason, conclusion, agent) = match mode.as_str() {
        "completed" => (
            SessionStatus::Completed,
            Some(SessionStatus::Running),
            None,
            Some("已完成重构并通过全部 48 项单元测试".to_string()),
            Some("已更新 4 个模块并清理遗留警告，可直接审查合入".to_string()),
            AgentKind::ClaudeCode,
        ),
        "high_risk" => (
            SessionStatus::WaitingApproval,
            Some(SessionStatus::Running),
            Some(CommandRiskLevel::High),
            Some("请求执行: git reset --hard HEAD~2 && rm -rf dist/".to_string()),
            None,
            AgentKind::CodexCli,
        ),
        "error" => (
            SessionStatus::Error,
            Some(SessionStatus::Running),
            None,
            Some("编译检查失败：src-tauri/src/lib.rs 存在未解析符号".to_string()),
            None,
            AgentKind::Cursor,
        ),
        _ => (
            SessionStatus::WaitingApproval,
            Some(SessionStatus::Running),
            Some(CommandRiskLevel::Medium),
            Some("请求执行: npm run build && cargo test --workspace".to_string()),
            None,
            AgentKind::ClaudeCode,
        ),
    };

    // Ensure the pill is visible so the user immediately sees the live Dynamic Island morph
    state.user_hid_pill.store(false, Ordering::Relaxed);
    state.temp_island_reveal.store(false, Ordering::Relaxed);
    state.idle_stealth_until_active.store(false, Ordering::Relaxed);
    if let Some(pill) = app.get_webview_window("pill") {
        if !pill_is_visible(&pill, state.platform.as_ref()) {
            show_pill_silently(&app, &state.engine, state.platform.as_ref());
        }
    }

    let seq = state.island_event_seq.fetch_add(1, Ordering::Relaxed) + 1;
    let mock_session = SessionRecord {
        session_id: format!("__sim_island_{seq}"),
        parent_session_id: None,
        active_subagent_count: 0,
        agent,
        environment: EnvContext::current_native(),
        project_name: "TrackA".to_string(),
        session_title: Some("灵动岛状态变形与交互细节".to_string()),
        disambiguation_index: 0,
        workspace_path: None,
        git_branch: Some("main".to_string()),
        model_name: Some("claude-sonnet-4".to_string()),
        status,
        approval_confidence: if status == SessionStatus::WaitingApproval {
            Some(ApprovalConfidence::Confirmed)
        } else {
            None
        },
        risk_level: risk,
        status_reason: reason,
        host_window: HostWindowRef::default(),
        transcript_path: None,
        transcript_offset: 0,
        latest_context_tokens: 42_600,
        total_session_tokens: 128_400,
        memory_anchor: None,
        context: ContextSnapshot {
            goal: Some("优化 TrackA 灵动岛状态变形与交互细节".to_string()),
            goal_source: GoalSource::AgentSummary,
            current_focus: Some("验证非激活全屏灵动岛交互".to_string()),
            steps: Vec::new(),
            tool_call_count: 14,
            modified_files: vec![
                "src/components/PillView.tsx".to_string(),
                "src/components/UsageAnalyticsView.tsx".to_string(),
                "src/styles.css".to_string(),
            ],
            last_tool_call: Some("Bash(cargo test --workspace)".to_string()),
            last_agent_conclusion: conclusion,
            user_note: None,
        },
        flags: SessionFlags {
            pinned: false,
            unread: true,
            muted: false,
            archived: false,
        },
        nag_sent: false,
        created_at_ms: now - 120_000,
        turn_started_at_ms: Some(now - 38_000),
        status_changed_at_ms: now,
        last_heartbeat_at_ms: now,
    };

    let payload = IslandTransitionPayload {
        event_id: format!("sim-{seq}-{now}"),
        session: mock_session,
        previous_status: prev_status,
        timestamp_ms: now,
        suppressed_by_focus: false,
        is_nag: false,
        waited_ms: None,
        is_simulation: true,
    };
    let _ = app.emit("island:transition", payload);
}

#[tauri::command]
fn cmd_get_drawer_fullscreen(state: State<'_, AppState>) -> bool {
    state.drawer_fullscreen.load(Ordering::Relaxed)
}

#[tauri::command]
fn cmd_toggle_drawer_fullscreen(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<bool, String> {
    let Some(drawer) = app.get_webview_window("drawer") else {
        return Err("未找到看板窗口".to_string());
    };

    let entering = !state.drawer_fullscreen.load(Ordering::Relaxed);
    if entering {
        if let (Some((px, py)), Some((pw, ph))) = (
            window_outer_pos_coords(&drawer),
            window_outer_size_coords(&drawer),
        ) {
            if let Ok(mut guard) = state.drawer_restore_bounds.lock() {
                *guard = Some((px, py, pw, ph));
            }
        }
        state.drawer_fullscreen.store(true, Ordering::Relaxed);
        apply_drawer_fullscreen_bounds(&drawer, state.platform.as_ref());
        let _ = app.emit("drawer:fullscreen_changed", true);
        Ok(true)
    } else {
        let saved_bounds = state
            .drawer_restore_bounds
            .lock()
            .ok()
            .and_then(|mut g| g.take());
        if let Some((rx, ry, rw, rh)) = saved_bounds {
            let (cx, cy) = state
                .platform
                .clamp_to_visible_monitors(rx, ry, rw, rh);
            set_window_size_coords(&drawer, rw, rh);
            set_window_pos_coords(&drawer, cx, cy);
        } else {
            let (dw, dh) = resolve_floating_drawer_physical_size(
                &app,
                &drawer,
                &state.engine,
                state.platform.as_ref(),
            );
            set_window_size_coords(&drawer, dw, dh);
            anchor_floating_drawer(&app, &drawer, dw, dh, state.platform.as_ref());
        }
        state.drawer_fullscreen.store(false, Ordering::Relaxed);
        let _ = app.emit("drawer:fullscreen_changed", false);
        Ok(false)
    }
}

#[tauri::command]
fn cmd_set_drawer_size_preset(
    app: AppHandle,
    state: State<'_, AppState>,
    preset: String,
) -> Result<AppSettings, String> {
    let (opt_w, opt_h, target_lw, target_lh) = match preset.trim().to_ascii_lowercase().as_str() {
        "wide" => (
            Some(WIDE_DRAWER_LOGICAL_W),
            Some(WIDE_DRAWER_LOGICAL_H),
            WIDE_DRAWER_LOGICAL_W,
            WIDE_DRAWER_LOGICAL_H,
        ),
        _ => (
            None,
            None,
            DEFAULT_DRAWER_LOGICAL_W,
            DEFAULT_DRAWER_LOGICAL_H,
        ),
    };

    let mut settings = state.engine.get_settings();
    settings.drawer_width = opt_w;
    settings.drawer_height = opt_h;
    state.engine.update_settings(&settings)?;
    let saved = state.engine.get_settings();
    let _ = app.emit("settings:updated", &saved);

    if state.drawer_fullscreen.swap(false, Ordering::Relaxed) {
        if let Ok(mut guard) = state.drawer_restore_bounds.lock() {
            *guard = None;
        }
        let _ = app.emit("drawer:fullscreen_changed", false);
    }

    if let Some(drawer) = app.get_webview_window("drawer") {
        let scale = window_coord_scale(&drawer);
        let raw_pw = ((target_lw as f64) * scale).round() as u32;
        let raw_ph = ((target_lh as f64) * scale).round() as u32;
        let (pw, ph) = clamp_drawer_size_to_monitor(&drawer, raw_pw, raw_ph, state.platform.as_ref());
        set_window_size_coords(&drawer, pw, ph);
        if let Some((px, py)) = window_outer_pos_coords(&drawer) {
            let (cx, cy) = state.platform.clamp_to_visible_monitors(px, py, pw, ph);
            set_window_pos_coords(&drawer, cx, cy);
        } else {
            anchor_floating_drawer(&app, &drawer, pw, ph, state.platform.as_ref());
        }
    }

    Ok(saved)
}

#[tauri::command]
fn cmd_hide_pill(app: AppHandle, state: State<'_, AppState>) {
    state.user_hid_pill.store(true, Ordering::Relaxed);
    state.temp_island_reveal.store(false, Ordering::Relaxed);
    hide_pill_silently(&app, state.platform.as_ref());
}

#[tauri::command]
fn cmd_get_pill_visible(app: AppHandle, state: State<'_, AppState>) -> bool {
    app.get_webview_window("pill")
        .map(|p| pill_is_visible(&p, state.platform.as_ref()))
        .unwrap_or(false)
}

#[tauri::command]
fn cmd_toggle_pill(app: AppHandle, state: State<'_, AppState>) -> bool {
    toggle_pill_window(
        &app,
        &state.engine,
        state.user_hid_pill.as_ref(),
        state.idle_stealth_until_active.as_ref(),
        state.platform.as_ref(),
    );
    app.get_webview_window("pill")
        .map(|p| pill_is_visible(&p, state.platform.as_ref()))
        .unwrap_or(false)
}

#[tauri::command]
fn cmd_instant_jump(app: AppHandle, state: State<'_, AppState>) -> InstantJumpResult {
    execute_instant_jump(&app, &state)
}

#[tauri::command]
fn cmd_snap_pill_position(app: AppHandle, state: State<'_, AppState>) {
    snap_and_save_pill(&app, &state.engine, state.platform.as_ref());
}

fn stage_stable_hook_binary(app: &AppHandle) -> Result<PathBuf, String> {
    let bin_name = if cfg!(windows) {
        "tracka-hook.exe"
    } else {
        "tracka-hook"
    };

    // Collect `(is_release_preferred, path)` candidates from packaged resource_dir AND workspace target dirs
    let mut raw_candidates: Vec<(bool, PathBuf)> = Vec::new();
    if let Ok(res_dir) = app.path().resource_dir() {
        raw_candidates.push((true, res_dir.join(bin_name)));
        raw_candidates.push((true, res_dir.join("bin").join(bin_name)));
    }
    if let Ok(cur_exe) = env::current_exe() {
        if let Some(dir) = cur_exe.parent() {
            let cur_is_release = dir
                .file_name()
                .and_then(|n| n.to_str())
                .map(|n| n.eq_ignore_ascii_case("release"))
                .unwrap_or(false);
            if let Some(target_dir) = dir.parent() {
                raw_candidates.push((true, target_dir.join("release").join(bin_name)));
                raw_candidates.push((false, target_dir.join("debug").join(bin_name)));
            }
            raw_candidates.push((cur_is_release, dir.join(bin_name)));
        }
    }

    let source = raw_candidates
        .into_iter()
        .filter(|(_, p)| p.is_file())
        .max_by_key(|(is_rel, p)| {
            let mtime = fs::metadata(p).and_then(|m| m.modified()).ok();
            // Prefer release binary first; fall back to mtime ordering
            (*is_rel, mtime)
        })
        .map(|(_, p)| p)
        .ok_or_else(|| format!("{} binary not found next to desktop executable", bin_name))?;

    let data_dir = tracka_data_dir().ok_or_else(|| "TrackA data dir unavailable".to_string())?;
    let bin_dir = data_dir.join("bin");
    fs::create_dir_all(&bin_dir).map_err(|e| e.to_string())?;
    let dest = bin_dir.join(bin_name);
    let staging = bin_dir.join(format!("{}.staging", bin_name));
    let prev = bin_dir.join(format!("{}.prev", bin_name));

    // Clean up old `.prev` binary from earlier swaps if no longer locked
    let _ = fs::remove_file(&prev);

    if fs::copy(&source, &staging).is_ok() {
        if dest.exists() && fs::remove_file(&dest).is_err() {
            // Windows allows renaming a currently-executing `.exe` even while locked!
            let _ = fs::rename(&dest, &prev);
        }
        let _ = fs::rename(&staging, &dest);
    } else {
        let _ = fs::copy(&source, &dest);
    }

    if dest.exists() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&dest, fs::Permissions::from_mode(0o755));
        }
        Ok(dest)
    } else {
        Ok(source)
    }
}

fn is_pill_move_save_suppressed(app: &AppHandle) -> bool {
    let Some(st) = app.try_state::<AppState>() else {
        return false;
    };
    let Ok(guard) = st.island_state.lock() else {
        return false;
    };
    if guard.mode != IslandStageMode::Resting {
        return true;
    }
    if let Some(until) = guard.suppress_move_save_until {
        if Instant::now() < until {
            return true;
        }
    }
    false
}

fn mark_pill_programmatic_move(app: &AppHandle) {
    if let Some(st) = app.try_state::<AppState>() {
        if let Ok(mut guard) = st.island_state.lock() {
            guard.suppress_move_save_until = Some(Instant::now() + Duration::from_millis(260));
        }
    }
}

fn reposition_pill_for_style(app: &AppHandle, engine: &TrackaEngine, platform: &dyn PlatformBridge) {
    let Some(pill) = app.get_webview_window("pill") else {
        return;
    };
    let settings = engine.get_settings();
    let probe_pt = window_outer_pos_coords(&pill).or_else(|| settings.pill_x.zip(settings.pill_y));
    let scale = probe_pt
        .map(|(px, py)| target_scale_for_point(&pill, platform, px, py))
        .unwrap_or_else(|| window_coord_scale(&pill));
    let (tw, th) = desired_pill_physical_dims(scale, engine, platform);

    let (tx, ty, next_side) = match settings.pill_style.as_str() {
        "notch_island" => {
            let (nx, ny) = platform.compute_notch_island(tw, th);
            (nx, ny, None)
        }
        "edge_dock" => {
            let (bx, by) = window_outer_pos_coords(&pill)
                .or_else(|| settings.pill_x.zip(settings.pill_y))
                .unwrap_or((16, 120));
            let (dx, dy, side) = platform.compute_edge_dock(bx, by, tw, th, None);
            (dx, dy, Some(side))
        }
        _ => {
            let (ix, iy, _, _) = compute_pill_initial_bounds(&pill, engine, platform);
            (ix, iy, None)
        }
    };

    let mut was_expanded = false;
    if let Some(st) = app.try_state::<AppState>() {
        if let Ok(mut guard) = st.island_state.lock() {
            was_expanded = guard.mode != IslandStageMode::Resting;
            guard.mode = IslandStageMode::Resting;
            guard.resting_rect = None;
            guard.docked_side = next_side;
            guard.suppress_move_save_until = Some(Instant::now() + Duration::from_millis(650));
        }
    }

    if pill_is_visible(&pill, platform) {
        if let Some(handle) = native_window_handle(&pill) {
            let _ = platform.resize_and_move_non_activating_pill(handle, tx, ty, tw, th);
        } else {
            set_window_pos_coords(&pill, tx, ty);
            set_window_size_coords(&pill, tw, th);
        }
    }
    if was_expanded {
        let _ = app.emit("pill:force_resting", ());
    }
    let dock_info = build_pill_dock_info(&settings.pill_style, next_side, platform);
    let _ = app.emit("pill:dock_changed", &dock_info);
}

/// Handles monitor hot-plug / resolution / Dock changes safely even while the Dynamic Island
/// is expanded: rescues off-screen pills onto active monitors without clipping open cards
/// during benign macOS Dock hide/show `visibleFrame` updates.
fn handle_monitor_reconfiguration(
    app: &AppHandle,
    engine: &TrackaEngine,
    platform: &dyn PlatformBridge,
) {
    let Some(pill) = app.get_webview_window("pill") else {
        return;
    };
    let settings = engine.get_settings();
    let mode = app
        .try_state::<AppState>()
        .and_then(|st| st.island_state.lock().ok().map(|g| g.mode))
        .unwrap_or(IslandStageMode::Resting);

    if settings.pill_style == "notch_island" {
        let scale = window_coord_scale(&pill);
        let (tw, th) = desired_pill_physical_dims(scale, engine, platform);
        let (nx, ny) = platform.compute_notch_island(tw, th);
        if mode == IslandStageMode::Resting {
            if let (Some((px, py)), Some((pw, ph))) = (
                window_outer_pos_coords(&pill),
                window_outer_size_coords(&pill),
            ) {
                if px.abs_diff(nx) > 2
                    || py.abs_diff(ny) > 2
                    || pw.abs_diff(tw) > 2
                    || ph.abs_diff(th) > 2
                {
                    reposition_pill_for_style(app, engine, platform);
                }
            }
        } else if let (Some((px, py)), Some((pw, _))) = (
            window_outer_pos_coords(&pill),
            window_outer_size_coords(&pill),
        ) {
            let cur_center_x = px + (pw as i32) / 2;
            let expected_center_x = nx + (tw as i32) / 2;
            if cur_center_x.abs_diff(expected_center_x) > 4 || py.abs_diff(ny) > 4 {
                reposition_pill_for_style(app, engine, platform);
            }
        }
        return;
    }

    if mode != IslandStageMode::Resting {
        if let (Some((px, py)), Some((pw, ph))) = (
            window_outer_pos_coords(&pill),
            window_outer_size_coords(&pill),
        ) {
            let (cx, cy) = platform.clamp_to_visible_monitors(px, py, pw, ph);
            if cx.abs_diff(px) > 2 || cy.abs_diff(py) > 2 {
                // Secondary monitor was unplugged while expanded -> collapse cleanly onto remaining display
                reposition_pill_for_style(app, engine, platform);
            }
        }
        return;
    }

    snap_and_save_pill(app, engine, platform);
}

fn snap_and_save_pill(app: &AppHandle, engine: &TrackaEngine, platform: &dyn PlatformBridge) {
    if is_pill_move_save_suppressed(app) {
        return;
    }
    let Some(pill) = app.get_webview_window("pill") else {
        return;
    };
    if !pill_is_visible(&pill, platform) {
        return;
    }
    let settings_cur = engine.get_settings();
    if let (Some((px, py)), Some((pw, ph))) = (
        window_outer_pos_coords(&pill),
        window_outer_size_coords(&pill),
    ) {
        // Notch-docked island always snaps back to top-center without overwriting saved free-floating coordinates
        if settings_cur.pill_style == "notch_island" {
            let (nx, ny) = platform.compute_notch_island(pw, ph);
            if nx != px || ny != py {
                mark_pill_programmatic_move(app);
                if let Some(handle) = native_window_handle(&pill) {
                    let _ = platform.move_non_activating_pill(handle, nx, ny);
                } else {
                    set_window_pos_coords(&pill, nx, ny);
                }
            }
            let dock_info = build_pill_dock_info("notch_island", None, platform);
            let _ = app.emit("pill:dock_changed", &dock_info);
            return;
        }

        // Edge-dock mode magnetically snaps flush against the nearest left/right monitor bezel
        if settings_cur.pill_style == "edge_dock" {
            let (dx, dy, side) = platform.compute_edge_dock(px, py, pw, ph, None);
            if dx != px || dy != py {
                mark_pill_programmatic_move(app);
                if let Some(handle) = native_window_handle(&pill) {
                    let _ = platform.move_non_activating_pill(handle, dx, dy);
                } else {
                    set_window_pos_coords(&pill, dx, dy);
                }
            }
            if let Some(st) = app.try_state::<AppState>() {
                if let Ok(mut guard) = st.island_state.lock() {
                    guard.docked_side = Some(side);
                }
            }
            let dock_info = build_pill_dock_info("edge_dock", Some(side), platform);
            let _ = app.emit("pill:dock_changed", &dock_info);
            let mut settings = engine.get_settings();
            if settings.pill_x != Some(dx) || settings.pill_y != Some(dy) {
                settings.pill_x = Some(dx);
                settings.pill_y = Some(dy);
                if engine.update_settings(&settings).is_ok() {
                    let _ = app.emit("settings:updated", &engine.get_settings());
                }
            }
            return;
        }

        let (cx, cy) = platform.clamp_to_visible_monitors(px, py, pw, ph);
        // PRD v0.3 §5.1: pushing a classic capsule flush against the left/right monitor bezel snaps it into `edge_dock`
        if settings_cur.pill_style == "capsule" {
            let monitors = platform.monitor_work_rects();
            let mid_x = px + (pw as i32) / 2;
            let mid_y = py + (ph as i32) / 2;
            if let Some(mon) = monitors
                .iter()
                .find(|m| m.contains_point(mid_x, mid_y))
                .or_else(|| monitors.first())
            {
                let flush_left = px <= mon.left + 2;
                let flush_right = px + (pw as i32) >= mon.right - 2;
                if flush_left || flush_right {
                    let side = if flush_left {
                        DockSide::Left
                    } else {
                        DockSide::Right
                    };
                    let mut next_settings = engine.get_settings();
                    next_settings.pill_style = "edge_dock".to_string();
                    next_settings.pill_x = Some(if flush_left { mon.left } else { mon.right - 16 });
                    next_settings.pill_y = Some(cy);
                    if let Some(st) = app.try_state::<AppState>() {
                        if let Ok(mut guard) = st.island_state.lock() {
                            guard.docked_side = Some(side);
                        }
                    }
                    if engine.update_settings(&next_settings).is_ok() {
                        let _ = app.emit("settings:updated", &engine.get_settings());
                        reposition_pill_for_style(app, engine, platform);
                        return;
                    }
                }
            }
        }
        if cx != px || cy != py {
            mark_pill_programmatic_move(app);
            if let Some(handle) = native_window_handle(&pill) {
                let _ = platform.move_non_activating_pill(handle, cx, cy);
            } else {
                set_window_pos_coords(&pill, cx, cy);
            }
        }

        // Canonicalize saved coordinates to calm-pill dimensions for classic capsule mode so right-anchored
        // alert/multi-agent expansion never drifts leftward across app restarts or hide/show cycles.
        let (canon_x, canon_y) = if settings_cur.pill_style == "orb" {
            (cx, cy)
        } else {
            let scale = window_coord_scale(&pill);
            let (calm_w, calm_h) = canonical_calm_physical_dims(scale);
            if pw.abs_diff(calm_w) > 2 || ph.abs_diff(calm_h) > 2 {
                platform.compute_morphed_pill_pos(cx, cy, pw, ph, calm_w, calm_h)
            } else {
                (cx, cy)
            }
        };

        let mut settings = engine.get_settings();
        if settings.pill_x != Some(canon_x) || settings.pill_y != Some(canon_y) {
            settings.pill_x = Some(canon_x);
            settings.pill_y = Some(canon_y);
            if engine.update_settings(&settings).is_ok() {
                let _ = app.emit("settings:updated", &engine.get_settings());
            }
        }
    }
}

fn pill_is_visible(pill: &tauri::WebviewWindow, platform: &dyn PlatformBridge) -> bool {
    if let Some(handle) = native_window_handle(pill) {
        return platform.is_window_visible(handle);
    }
    pill.is_visible().unwrap_or(false)
}

fn compute_pill_initial_bounds(
    pill: &tauri::WebviewWindow,
    engine: &TrackaEngine,
    platform: &dyn PlatformBridge,
) -> (i32, i32, u32, u32) {
    let settings = engine.get_settings();
    let scale = settings
        .pill_x
        .zip(settings.pill_y)
        .map(|(sx, sy)| target_scale_for_point(pill, platform, sx, sy))
        .unwrap_or_else(|| window_coord_scale(pill));
    let (calm_w, calm_h) = canonical_calm_physical_dims(scale);
    let (target_w, target_h) = desired_pill_physical_dims(scale, engine, platform);

    if settings.pill_style == "notch_island" {
        let (nx, ny) = platform.compute_notch_island(target_w, target_h);
        return (nx, ny, target_w, target_h);
    }

    if settings.pill_style == "edge_dock" {
        let (bx, by) = settings.pill_x.zip(settings.pill_y).unwrap_or_else(|| {
            platform
                .monitor_work_rects()
                .first()
                .map(|m| (m.right - target_w as i32, m.top + 140))
                .unwrap_or((1200, 140))
        });
        let (dx, dy, _) = platform.compute_edge_dock(bx, by, target_w, target_h, None);
        return (dx, dy, target_w, target_h);
    }

    if settings.pill_style == "orb" {
        let (bx, by) = if let (Some(sx), Some(sy)) = (settings.pill_x, settings.pill_y) {
            platform.clamp_to_visible_monitors(sx, sy, target_w, target_h)
        } else if let Some(primary) = platform.monitor_work_rects().first() {
            let rx = (primary.right - (target_w as i32) - 24).max(primary.left + 16);
            let ry = primary.top + 48;
            (rx, ry)
        } else {
            (48, 64)
        };
        return (bx, by, target_w, target_h);
    }

    let (base_x, base_y) = if let (Some(sx), Some(sy)) = (settings.pill_x, settings.pill_y) {
        platform.clamp_to_visible_monitors(sx, sy, calm_w, calm_h)
    } else if let Some(primary) = platform.monitor_work_rects().first() {
        let rx = (primary.right - (calm_w as i32) - 24).max(primary.left + 16);
        let ry = primary.top + 48;
        (rx, ry)
    } else {
        (48, 64)
    };

    let (tx, ty) = if target_w.abs_diff(calm_w) > 2 || target_h.abs_diff(calm_h) > 2 {
        platform.compute_morphed_pill_pos(base_x, base_y, calm_w, calm_h, target_w, target_h)
    } else {
        (base_x, base_y)
    };
    (tx, ty, target_w, target_h)
}

/// Dynamically morphs the floating pill OS window between compact idle mode (`92×38`),
/// multi-agent logo+count mode (`110..244×38`), and expanded action-required ticker (`296+×44`),
/// anchored to whichever horizontal monitor edge the pill sits near — strictly non-activating
/// (`SWP_NOACTIVATE` on Windows, `setFrame:display:animate:NO` on macOS) so fullscreen apps never lose focus.
/// Never interrupts an active Dynamic Island expansion (`PillIslandState.mode != Resting`).
fn sync_pill_window_bounds(app: &AppHandle, engine: &TrackaEngine, platform: &dyn PlatformBridge) {
    if let Some(st) = app.try_state::<AppState>() {
        if let Ok(guard) = st.island_state.lock() {
            if guard.mode != IslandStageMode::Resting {
                return;
            }
        }
    }
    let Some(pill) = app.get_webview_window("pill") else {
        return;
    };
    if !pill_is_visible(&pill, platform) {
        return;
    }

    let settings = engine.get_settings();
    let scale = window_coord_scale(&pill);
    let (target_w, target_h) = desired_pill_physical_dims(scale, engine, platform);

    let (Some((cur_x, cur_y)), Some((cur_w, cur_h))) = (
        window_outer_pos_coords(&pill),
        window_outer_size_coords(&pill),
    ) else {
        return;
    };
    if cur_w.abs_diff(target_w) <= 2 && cur_h.abs_diff(target_h) <= 2 {
        return;
    }

    let (nx, ny) = match settings.pill_style.as_str() {
        "notch_island" => platform.compute_notch_island(target_w, target_h),
        "edge_dock" => {
            let pref = app
                .try_state::<AppState>()
                .and_then(|st| st.island_state.lock().ok().and_then(|g| g.docked_side));
            let (dx, dy, _) = platform.compute_edge_dock(cur_x, cur_y, target_w, target_h, pref);
            (dx, dy)
        }
        _ => {
            if settings.pill_x.is_some() && settings.pill_y.is_some() {
                let (ix, iy, _, _) = compute_pill_initial_bounds(&pill, engine, platform);
                (ix, iy)
            } else {
                platform.compute_morphed_pill_pos(
                    cur_x, cur_y, cur_w, cur_h, target_w, target_h,
                )
            }
        }
    };

    mark_pill_programmatic_move(app);
    if let Some(handle) = native_window_handle(&pill) {
        let _ = platform.resize_and_move_non_activating_pill(
            handle,
            nx,
            ny,
            target_w,
            target_h,
        );
        return;
    }

    // Fallback: move leftward first when expanding from right edge to avoid 1-frame overshoot
    if nx < cur_x {
        set_window_pos_coords(&pill, nx, ny);
        set_window_size_coords(&pill, target_w, target_h);
    } else {
        set_window_size_coords(&pill, target_w, target_h);
        set_window_pos_coords(&pill, nx, ny);
    }
}

/// Shows the floating pill WITHOUT stealing foreground focus (Win32 `SW_SHOWNOACTIVATE` /
/// macOS AppKit `orderFrontRegardless`), preventing taskbar popups or Space switches over fullscreen apps.
fn show_pill_silently(app: &AppHandle, engine: &TrackaEngine, platform: &dyn PlatformBridge) {
    let Some(pill) = app.get_webview_window("pill") else {
        return;
    };
    let settings = engine.get_settings();
    let prev_side = app
        .try_state::<AppState>()
        .and_then(|st| st.island_state.lock().ok().and_then(|g| g.docked_side));

    let (mut tx, mut ty, tw, th) = compute_pill_initial_bounds(&pill, engine, platform);
    let next_side = if settings.pill_style == "edge_dock" {
        let (dx, dy, side) = platform.compute_edge_dock(tx, ty, tw, th, prev_side);
        tx = dx;
        ty = dy;
        Some(side)
    } else {
        None
    };

    let mut was_expanded = false;
    if let Some(st) = app.try_state::<AppState>() {
        if let Ok(mut guard) = st.island_state.lock() {
            was_expanded = guard.mode != IslandStageMode::Resting;
            guard.mode = IslandStageMode::Resting;
            guard.resting_rect = None;
            guard.suppress_move_save_until = Some(Instant::now() + Duration::from_millis(650));
            if let Some(side) = next_side {
                guard.docked_side = Some(side);
            }
        }
    }
    if was_expanded {
        let _ = app.emit("pill:force_resting", ());
    }
    let dock_info = build_pill_dock_info(&settings.pill_style, next_side, platform);
    let _ = app.emit("pill:dock_changed", &dock_info);

    if let Some(handle) = native_window_handle(&pill) {
        let _ = platform.resize_and_move_non_activating_pill(handle, tx, ty, tw, th);
        let _ = platform.show_non_activating_pill(handle, tx, ty);
        let _ = app.emit("pill:visibility_changed", true);
        return;
    }
    set_window_size_coords(&pill, tw, th);
    set_window_pos_coords(&pill, tx, ty);
    let _ = pill.show();
    let _ = app.emit("pill:visibility_changed", true);
}

fn hide_pill_silently(app: &AppHandle, platform: &dyn PlatformBridge) {
    let Some(pill) = app.get_webview_window("pill") else {
        return;
    };
    let mut was_expanded = false;
    if let Some(st) = app.try_state::<AppState>() {
        if let Ok(mut guard) = st.island_state.lock() {
            was_expanded = guard.mode != IslandStageMode::Resting;
            guard.mode = IslandStageMode::Resting;
            guard.resting_rect = None;
        }
    }
    if was_expanded {
        let _ = app.emit("pill:force_resting", ());
    }
    if let Some(handle) = native_window_handle(&pill) {
        let _ = platform.hide_pill_window(handle);
        let _ = app.emit("pill:visibility_changed", false);
        return;
    }
    let _ = pill.hide();
    let _ = app.emit("pill:visibility_changed", false);
}

fn toggle_pill_window(
    app: &AppHandle,
    engine: &TrackaEngine,
    user_hid: &AtomicBool,
    idle_stealth: &AtomicBool,
    platform: &dyn PlatformBridge,
) {
    if let Some(st) = app.try_state::<AppState>() {
        st.temp_island_reveal.store(false, Ordering::Relaxed);
    }
    if let Some(pill) = app.get_webview_window("pill") {
        if pill_is_visible(&pill, platform) {
            user_hid.store(true, Ordering::Relaxed);
            idle_stealth.store(false, Ordering::Relaxed);
            hide_pill_silently(app, platform);
        } else {
            user_hid.store(false, Ordering::Relaxed);
            idle_stealth.store(false, Ordering::Relaxed);
            show_pill_silently(app, engine, platform);
        }
    }
}

fn target_monitor_for_window(
    win: &tauri::WebviewWindow,
    platform: &dyn PlatformBridge,
) -> Option<tracka_platform::MonitorRect> {
    let monitors = platform.monitor_work_rects();
    if monitors.is_empty() {
        return None;
    }
    if let (Some((px, py)), Some((pw, ph))) = (
        window_outer_pos_coords(win),
        window_outer_size_coords(win),
    ) {
        let cx = px + (pw as i32) / 2;
        let cy = py + (ph as i32) / 2;
        if let Some(m) = monitors.iter().find(|m| m.contains_point(cx, cy)) {
            return Some(*m);
        }
        if let Some(m) = monitors
            .iter()
            .min_by_key(|m| m.squared_distance_to_point(cx, cy))
        {
            return Some(*m);
        }
    }
    monitors
        .iter()
        .find(|m| m.is_primary)
        .copied()
        .or_else(|| monitors.first().copied())
}

fn clamp_drawer_size_to_monitor(
    drawer: &tauri::WebviewWindow,
    raw_pw: u32,
    raw_ph: u32,
    platform: &dyn PlatformBridge,
) -> (u32, u32) {
    let scale = window_coord_scale(drawer);
    let min_pw = ((MIN_DRAWER_LOGICAL_W as f64) * scale).round() as u32;
    let min_ph = ((MIN_DRAWER_LOGICAL_H as f64) * scale).round() as u32;
    if let Some(mon) = target_monitor_for_window(drawer, platform) {
        let max_pw = ((mon.width() - 16).max(min_pw as i32)) as u32;
        let max_ph = ((mon.height() - 16).max(min_ph as i32)) as u32;
        (raw_pw.clamp(min_pw, max_pw), raw_ph.clamp(min_ph, max_ph))
    } else {
        (raw_pw.max(min_pw), raw_ph.max(min_ph))
    }
}

fn resolve_floating_drawer_physical_size(
    app: &AppHandle,
    drawer: &tauri::WebviewWindow,
    engine: &TrackaEngine,
    platform: &dyn PlatformBridge,
) -> (u32, u32) {
    let settings = engine.get_settings();
    let target_pt = app
        .get_webview_window("pill")
        .filter(|p| pill_is_visible(p, platform))
        .and_then(|p| window_outer_pos_coords(&p))
        .or_else(|| window_outer_pos_coords(drawer));
    let scale = target_pt
        .map(|(px, py)| target_scale_for_point(drawer, platform, px, py))
        .unwrap_or_else(|| window_coord_scale(drawer));
    let lw = settings.drawer_width.unwrap_or(DEFAULT_DRAWER_LOGICAL_W);
    let lh = settings.drawer_height.unwrap_or(DEFAULT_DRAWER_LOGICAL_H);
    let raw_pw = ((lw as f64) * scale).round() as u32;
    let raw_ph = ((lh as f64) * scale).round() as u32;
    clamp_drawer_size_to_monitor(drawer, raw_pw, raw_ph, platform)
}

fn apply_drawer_fullscreen_bounds(drawer: &tauri::WebviewWindow, platform: &dyn PlatformBridge) {
    if let Some(mon) = target_monitor_for_window(drawer, platform) {
        set_window_pos_coords(drawer, mon.left, mon.top);
        set_window_size_coords(drawer, mon.width() as u32, mon.height() as u32);
    }
}

/// Resolves the true resting capsule rectangle `(x, y, w, h)` for anchoring the floating drawer
/// snugly (`8px`) beside the pill — immune to temporary Hover Peek / Dynamic Island Alert expansion
/// (`340x260` / `356x200`) and mid-flight async collapse races.
fn resolve_resting_pill_anchor_rect(
    app: &AppHandle,
    pill: &tauri::WebviewWindow,
    engine: &TrackaEngine,
    platform: &dyn PlatformBridge,
) -> Option<(i32, i32, u32, u32)> {
    if let Some(st) = app.try_state::<AppState>() {
        if let Ok(guard) = st.island_state.lock() {
            if guard.mode != IslandStageMode::Resting {
                if let Some(saved) = guard.resting_rect {
                    return Some(saved);
                }
            }
        }
    }

    let scale = window_coord_scale(pill);
    let (target_w, target_h) = desired_pill_physical_dims(scale, engine, platform);

    if let (Some((px, py)), Some((pw, ph))) = (
        window_outer_pos_coords(pill),
        window_outer_size_coords(pill),
    ) {
        // Guard against IPC race where `cmd_restore_pill_resting_bounds` cleared `resting_rect`
        // moments before the OS window finished shrinking back from Peek/Alert height.
        if ph > target_h + 16 || pw > target_w + 64 {
            let (ix, iy, iw, ih) = compute_pill_initial_bounds(pill, engine, platform);
            return Some((ix, iy, iw, ih));
        }
        return Some((px, py, pw, ph));
    }
    None
}

fn anchor_floating_drawer(
    app: &AppHandle,
    drawer: &tauri::WebviewWindow,
    drawer_w: u32,
    drawer_h: u32,
    platform: &dyn PlatformBridge,
) {
    if let Some(pill) = app.get_webview_window("pill") {
        if pill_is_visible(&pill, platform) {
            let resting_rect = app
                .try_state::<AppState>()
                .and_then(|st| resolve_resting_pill_anchor_rect(app, &pill, &st.engine, platform))
                .or_else(|| {
                    window_outer_pos_coords(&pill)
                        .zip(window_outer_size_coords(&pill))
                        .map(|((px, py), (pw, ph))| (px, py, pw, ph))
                });
            if let Some((px, py, pw, ph)) = resting_rect {
                let (dx, dy) = platform.compute_drawer_anchor(
                    px,
                    py,
                    pw,
                    ph,
                    drawer_w,
                    drawer_h,
                );
                set_window_pos_coords(drawer, dx, dy);
                return;
            }
        }
    }
    let monitors = platform.monitor_work_rects();
    if let Some(primary) = monitors.first() {
        let cx = primary.left + (primary.width() - drawer_w as i32) / 2;
        let cy = primary.top + (primary.height() - drawer_h as i32) / 3;
        set_window_pos_coords(drawer, cx.max(16), cy.max(16));
    }
}

fn toggle_drawer_window(app: &AppHandle, platform: &dyn PlatformBridge) {
    let Some(drawer) = app.get_webview_window("drawer") else {
        return;
    };

    if drawer.is_visible().unwrap_or(false) {
        hide_drawer_and_restore_focus(app);
        return;
    }

    // If Hover Peek or a Dynamic Island alert is currently expanded when opening the full drawer,
    // collapse the pill synchronously back to its resting capsule BEFORE anchoring so there is
    // zero vertical gap or IPC race between Peek collapse and Drawer placement.
    if let Some(st) = app.try_state::<AppState>() {
        let should_collapse = st
            .island_state
            .lock()
            .map(|g| g.mode != IslandStageMode::Resting)
            .unwrap_or(false);
        if should_collapse {
            if let Some(pill) = app.get_webview_window("pill") {
                if let Some((rx, ry, rw, rh)) =
                    resolve_resting_pill_anchor_rect(app, &pill, &st.engine, platform)
                {
                    if let Ok(mut guard) = st.island_state.lock() {
                        guard.mode = IslandStageMode::Resting;
                        guard.resting_rect = None;
                        guard.suppress_move_save_until =
                            Some(Instant::now() + Duration::from_millis(260));
                    }
                    let _ = app.emit("pill:force_resting", ());
                    if pill_is_visible(&pill, platform) {
                        if let Some(handle) = native_window_handle(&pill) {
                            let _ = platform
                                .resize_and_move_non_activating_pill(handle, rx, ry, rw, rh);
                        } else {
                            set_window_pos_coords(&pill, rx, ry);
                            set_window_size_coords(&pill, rw, rh);
                        }
                    }
                }
            }
        }
    }

    if let Some(handle) = native_window_handle(&drawer) {
        let _ = platform.configure_transparent_undecorated_window(handle);
    }

    let is_fs = app
        .try_state::<AppState>()
        .map(|st| st.drawer_fullscreen.load(Ordering::Relaxed))
        .unwrap_or(false);

    if is_fs {
        apply_drawer_fullscreen_bounds(&drawer, platform);
    } else {
        let (dw, dh) = if let Some(st) = app.try_state::<AppState>() {
            resolve_floating_drawer_physical_size(app, &drawer, &st.engine, platform)
        } else {
            window_outer_size_coords(&drawer)
                .unwrap_or((DEFAULT_DRAWER_LOGICAL_W, DEFAULT_DRAWER_LOGICAL_H))
        };
        set_window_size_coords(&drawer, dw, dh);
        anchor_floating_drawer(app, &drawer, dw, dh, platform);
    }

    if let Some(handle) = native_window_handle(&drawer) {
        if platform.show_and_focus_drawer(handle).unwrap_or(false) {
            let _ = app.emit("drawer:visibility_changed", true);
            let _ = app.emit("drawer:shown", now_epoch_ms());
            return;
        }
    }
    let _ = drawer.show();
    let _ = drawer.set_focus();
    let _ = app.emit("drawer:visibility_changed", true);
    let _ = app.emit("drawer:shown", now_epoch_ms());
}

fn emit_island_transition_event(
    app: &AppHandle,
    engine: &TrackaEngine,
    platform: &dyn PlatformBridge,
    session: SessionRecord,
    previous_status: Option<SessionStatus>,
    suppressed_by_focus: bool,
    is_nag: bool,
    waited_ms: Option<i64>,
) {
    let settings = engine.get_settings();
    // Play acoustic cue even in `"native"` notification mode (unless suppressed by focus)
    if !suppressed_by_focus && settings.sound_cues && settings.notification_style == "native" {
        let _ = app.emit("sound:cue", session.status.as_str());
    }
    if settings.notification_style == "native" {
        return;
    }
    if let Some(st) = app.try_state::<AppState>() {
        let was_user_hidden = st.user_hid_pill.load(Ordering::Relaxed);
        let hide_for_fs = settings.hide_pill_in_fullscreen
            && platform
                .get_foreground_window_info()
                .map(|fg| fg.is_fullscreen)
                .unwrap_or(false);
        if suppressed_by_focus {
            // User is already focused on this session window: do not pop out a hidden pill
            if was_user_hidden || hide_for_fs {
                return;
            }
        } else {
            // Decision #2: even when the pill is hidden (`user_hid_pill` or fullscreen-hidden),
            // temporarily float out the Dynamic Island alert card (non-activating), then auto-rehide on dismiss!
            if was_user_hidden || hide_for_fs {
                st.temp_island_reveal.store(true, Ordering::Relaxed);
            }
            if let Some(pill) = app.get_webview_window("pill") {
                if !pill_is_visible(&pill, platform) {
                    st.idle_stealth_until_active.store(false, Ordering::Relaxed);
                    show_pill_silently(app, engine, platform);
                }
            }
        }
    }
    let seq = app
        .try_state::<AppState>()
        .map(|st| st.island_event_seq.fetch_add(1, Ordering::Relaxed) + 1)
        .unwrap_or(1);
    let now = now_epoch_ms();
    let payload = IslandTransitionPayload {
        event_id: format!("tr-{seq}-{now}"),
        session,
        previous_status,
        timestamp_ms: now,
        suppressed_by_focus,
        is_nag,
        waited_ms,
        is_simulation: false,
    };
    let _ = app.emit("island:transition", payload);
}

fn dispatch_status_toast(
    app: &AppHandle,
    engine: &TrackaEngine,
    platform: &dyn PlatformBridge,
    tr: &StatusTransitionEvent,
) {
    let settings = engine.get_settings();
    if settings.dnd {
        return;
    }
    let s = &tr.session;
    if s.status == SessionStatus::Completed && !settings.notify_on_completed {
        return;
    }
    let is_wsl = matches!(s.environment, EnvContext::Wsl { .. });
    // Fine-grained focus suppression: suppress ONLY when exact active window + project/session title matches!
    let focused_on_session = platform
        .get_foreground_window_info()
        .map(|fg| {
            foreground_matches_session_ex(
                &fg,
                s.host_window.host_app.as_deref(),
                &s.project_name,
                s.session_title.as_deref(),
                is_wsl,
            )
        })
        .unwrap_or(false);

    if focused_on_session {
        // Still give a subtle silent rim-glow pulse on the capsule (no card expansion!)
        emit_island_transition_event(
            app,
            engine,
            platform,
            s.clone(),
            tr.previous_status,
            true,
            false,
            None,
        );
        // If user was ALREADY focused on this session window when it finished, schedule 3s dwell auto-ack!
        if s.flags.unread {
            let sid = s.session_id.clone();
            let proj = s.project_name.clone();
            let stitle = s.session_title.clone();
            let host_app = s.host_window.host_app.clone();
            let app_clone = app.clone();
            let _ = thread::Builder::new()
                .name("tracka-inline-dwell-ack".to_string())
                .spawn(move || {
                    thread::sleep(Duration::from_secs(DWELL_AUTO_ACK_SECS));
                    if let Some(st) = app_clone.try_state::<AppState>() {
                        if let Some(cur_fg) = st.platform.get_foreground_window_info() {
                            if foreground_matches_session_ex(
                                &cur_fg,
                                host_app.as_deref(),
                                &proj,
                                stitle.as_deref(),
                                is_wsl,
                            ) {
                                let _ = st.engine.mark_read(&sid);
                            }
                        }
                    }
                });
        }
        return;
    }

    let status_label = match s.status {
        SessionStatus::WaitingApproval => "待审批",
        SessionStatus::WaitingInput => "待回复",
        SessionStatus::Error => "执行异常",
        SessionStatus::Stalled => "疑似卡死",
        SessionStatus::Completed => "已完成",
        _ => return,
    };

    // Trigger True Dynamic Island transition card (unless user explicitly chose native-only notifications)
    emit_island_transition_event(
        app,
        engine,
        platform,
        s.clone(),
        tr.previous_status,
        false,
        false,
        None,
    );

    if settings.notification_style == "island" {
        return;
    }

    let display_name = s
        .session_title
        .as_deref()
        .filter(|t| !t.trim().is_empty())
        .unwrap_or(s.project_name.as_str());
    let idx_suffix = if s.session_title.is_none() && s.disambiguation_index > 0 {
        format!(" #{}", s.disambiguation_index)
    } else {
        String::new()
    };
    let high_risk_prefix = if s.status == SessionStatus::WaitingApproval
        && s.risk_level == Some(CommandRiskLevel::High)
    {
        "[高危审批] "
    } else {
        ""
    };
    let title = format!(
        "{}[{}] {}{} · {}",
        high_risk_prefix,
        s.agent.display_name(),
        display_name,
        idx_suffix,
        status_label
    );

    let body = s
        .status_reason
        .clone()
        .or_else(|| s.context.last_agent_conclusion.clone())
        .or_else(|| s.context.goal.clone())
        .unwrap_or_else(|| "点击 TrackA 查看最新上下文进度".to_string());

    let _ = app.notification().builder().title(title).body(body).show();
}

fn dispatch_nag_toast(
    app: &AppHandle,
    engine: &TrackaEngine,
    platform: &dyn PlatformBridge,
    nag: &StaleNagEvent,
) {
    let settings = engine.get_settings();
    if settings.dnd {
        return;
    }
    // Honor `notify_on_completed == false` for 20-minute Completed-Unread stale nags too!
    if nag.status == SessionStatus::Completed && !settings.notify_on_completed {
        return;
    }
    let session_opt = engine.get_session(&nag.session_id);
    if let Some(ref session) = session_opt {
        let is_wsl = matches!(session.environment, EnvContext::Wsl { .. });
        if let Some(fg) = platform.get_foreground_window_info() {
            if foreground_matches_session_ex(
                &fg,
                session.host_window.host_app.as_deref(),
                &session.project_name,
                session.session_title.as_deref(),
                is_wsl,
            ) {
                let _ = engine.mark_read(&nag.session_id);
                return;
            }
        }
        emit_island_transition_event(
            app,
            engine,
            platform,
            session.clone(),
            Some(session.status),
            false,
            true,
            Some(nag.waited_ms),
        );
    }
    if settings.notification_style == "island" {
        return;
    }
    let mins = (nag.waited_ms / 60_000).max(1);
    let high_risk_prefix = if nag.status == SessionStatus::WaitingApproval
        && nag.risk_level == Some(CommandRiskLevel::High)
    {
        "[高危审批] "
    } else {
        ""
    };
    let title = format!(
        "{}[{}] {} 已搁置 {} 分钟",
        high_risk_prefix,
        nag.agent.display_name(),
        nag.project_name,
        mins
    );
    let body = nag
        .status_reason
        .clone()
        .unwrap_or_else(|| "该会话正在等待你的关注与处理".to_string());
    let _ = app.notification().builder().title(title).body(body).show();
}

/// Renders a crisp anti-aliased radar telemetry icon in pure Rust (zero image-crate bloat):
/// 44x44 (@2x Retina) on macOS menu bar, 32x32 on Windows/Linux tray.
/// Blue = Running, Green = Completed, Amber = Waiting Approval/Input, Crimson = Error, Slate = Idle/DND.
fn generate_tray_status_icon(core_rgb: (u8, u8, u8)) -> Image<'static> {
    #[cfg(target_os = "macos")]
    const DIM: usize = 44;
    #[cfg(not(target_os = "macos"))]
    const DIM: usize = 32;

    let mut rgba = vec![0u8; DIM * DIM * 4];
    let scale = (DIM as f32) / 32.0;
    let center = (DIM as f32 - 1.0) * 0.5;
    let outer_r = 14.2_f32 * scale;
    let border_r = 12.8_f32 * scale;
    let radar_ring_outer = 10.2_f32 * scale;
    let radar_ring_inner = 8.6_f32 * scale;
    let dot_r = 4.6_f32 * scale;
    let aa = 0.8_f32 * scale;

    for y in 0..DIM {
        for x in 0..DIM {
            let dx = x as f32 - center;
            let dy = y as f32 - center;
            let dist = (dx * dx + dy * dy).sqrt();
            let idx = (y * DIM + x) * 4;

            if dist > outer_r + aa {
                continue;
            }
            let outer_alpha = (((outer_r + aa - dist) / aa).clamp(0.0, 1.0) * 255.0) as u8;

            // Monochrome charcoal base `#111113` with subtle `#323238` outer rim
            let (mut r, mut g, mut b) = if dist > border_r {
                (52.0_f32, 52.0_f32, 58.0_f32)
            } else {
                (17.0_f32, 17.0_f32, 19.0_f32)
            };

            // Open concentric radar arc (leaves upper-right aperture like the TrackA emblem)
            let angle = dy.atan2(dx);
            let in_gap = angle > -1.05 && angle < -0.15;
            let ring_pad = 0.5_f32 * scale;
            if !in_gap && dist >= radar_ring_inner - ring_pad && dist <= radar_ring_outer + ring_pad
            {
                let edge = ((dist - (radar_ring_inner - ring_pad))
                    .min((radar_ring_outer + ring_pad) - dist)
                    / scale)
                    .clamp(0.0, 1.0)
                    * 0.58;
                r = r * (1.0 - edge) + (core_rgb.0 as f32) * edge;
                g = g * (1.0 - edge) + (core_rgb.1 as f32) * edge;
                b = b * (1.0 - edge) + (core_rgb.2 as f32) * edge;
            }

            if dist < dot_r + 0.9_f32 * scale {
                let t = ((dot_r + 0.7_f32 * scale - dist) / scale).clamp(0.0, 1.0);
                r = r * (1.0 - t) + (core_rgb.0 as f32) * t;
                g = g * (1.0 - t) + (core_rgb.1 as f32) * t;
                b = b * (1.0 - t) + (core_rgb.2 as f32) * t;
            }

            rgba[idx] = r.round().clamp(0.0, 255.0) as u8;
            rgba[idx + 1] = g.round().clamp(0.0, 255.0) as u8;
            rgba[idx + 2] = b.round().clamp(0.0, 255.0) as u8;
            rgba[idx + 3] = outer_alpha;
        }
    }
    Image::new_owned(rgba, DIM as u32, DIM as u32)
}

/// Compact zero-emoji macOS Menu Bar title rendered beside the status radar icon.
/// Keeps notched MacBook menu bars clutter-free while surfacing live attention & running counts.
pub fn format_macos_tray_title(counts: &SessionSummaryCounts, dnd: bool) -> String {
    if dnd {
        return String::new();
    }
    let urgent = counts.waiting_action + counts.error;
    if urgent > 0 {
        return format!(" {}!", urgent);
    }
    if counts.running > 0 {
        if counts.total_active > counts.running {
            return format!(" {}/{}", counts.running, counts.total_active);
        }
        return format!(" {}", counts.running);
    }
    if counts.total_active > 0 {
        return format!(" {}", counts.total_active);
    }
    String::new()
}

/// Human-readable read-only summary row at the top of the Tray dropdown menu (strict 0 Emoji).
pub fn format_tray_status_summary(counts: &SessionSummaryCounts, dnd: bool) -> String {
    let urgent = counts.waiting_action + counts.error;
    if dnd {
        return format!("勿扰中 · {} 活跃会话", counts.total_active);
    }
    if counts.total_active == 0 {
        return "待命中 · 暂无活跃会话".to_string();
    }
    format!(
        "活跃 {} · 进行中 {} · 待处理 {}",
        counts.total_active, counts.running, urgent
    )
}

fn refresh_tray_appearance(app: &AppHandle, engine: &TrackaEngine) {
    let Some(tray) = app.tray_by_id("main-tray") else {
        return;
    };
    let counts = engine.summary_counts();
    let dnd = engine.get_settings().dnd;
    let rgb = if dnd {
        (113, 113, 122) // DND Zinc Slate
    } else if counts.error > 0 {
        (224, 90, 109) // Error Crimson
    } else if counts.waiting_action > 0 {
        (229, 169, 60) // Waiting Approval/Input Amber
    } else if counts.running > 0 {
        (56, 189, 248) // Running Telemetry Blue
    } else if counts.completed_unread > 0 {
        (61, 166, 120) // Completed Calibrated Green
    } else {
        (100, 116, 139) // Idle Neutral Slate
    };
    let _ = tray.set_icon(Some(generate_tray_status_icon(rgb)));

    #[cfg(target_os = "macos")]
    {
        let title = format_macos_tray_title(&counts, dnd);
        let _ = tray.set_title(Some(title));
    }

    if let Some(st) = app.try_state::<AppState>() {
        if let Ok(guard) = st.tray_hotkey_items.lock() {
            if let Some(ref items) = *guard {
                let _ = items
                    .status_summary
                    .set_text(format_tray_status_summary(&counts, dnd));
            }
        }
    }

    let dnd_tag = if dnd { " [勿扰]" } else { "" };
    let tip = format!(
        "TrackA{} · {} 待处理 · {} 进行中 · {} 已完成",
        dnd_tag,
        counts.waiting_action + counts.error,
        counts.running,
        counts.completed_unread
    );
    let _ = tray.set_tooltip(Some(tip));
}

fn setup_system_tray(
    app: &AppHandle,
    engine: Arc<TrackaEngine>,
    platform: Arc<dyn PlatformBridge>,
    user_hid_pill: Arc<AtomicBool>,
    idle_stealth_until_active: Arc<AtomicBool>,
) -> tauri::Result<TrayHotkeyItems> {
    let init_hotkeys = engine.get_settings();
    let init_counts = engine.summary_counts();

    let status_summary_item = MenuItem::with_id(
        app,
        "status_summary",
        format_tray_status_summary(&init_counts, init_hotkeys.dnd),
        false,
        None::<&str>,
    )?;
    let toggle_drawer_item = MenuItem::with_id(
        app,
        "toggle_drawer",
        format_tray_hotkey_label("打开 / 收起会话抽屉", &init_hotkeys.hotkey_toggle_drawer),
        true,
        None::<&str>,
    )?;
    let instant_jump_item = MenuItem::with_id(
        app,
        "instant_jump",
        format_tray_hotkey_label("秒跳最紧急窗口", &init_hotkeys.hotkey_instant_jump),
        true,
        None::<&str>,
    )?;
    let toggle_pill_item = MenuItem::with_id(
        app,
        "toggle_pill",
        format_tray_hotkey_label("显示 / 隐藏悬浮胶囊", &init_hotkeys.hotkey_toggle_pill),
        true,
        None::<&str>,
    )?;
    let toggle_dnd_item = MenuItem::with_id(
        app,
        "toggle_dnd",
        "切换全局勿扰模式",
        true,
        None::<&str>,
    )?;
    let settings_item = MenuItem::with_id(
        app,
        "open_settings",
        "接入与设置...",
        true,
        None::<&str>,
    )?;
    let quit_item = MenuItem::with_id(app, "quit", "退出 TrackA", true, None::<&str>)?;

    let menu = Menu::with_items(
        app,
        &[
            &status_summary_item,
            &toggle_drawer_item,
            &instant_jump_item,
            &toggle_pill_item,
            &toggle_dnd_item,
            &settings_item,
            &quit_item,
        ],
    )?;

    let menu_platform = Arc::clone(&platform);
    let click_platform = Arc::clone(&platform);
    let menu_engine = Arc::clone(&engine);
    let menu_hid = Arc::clone(&user_hid_pill);
    let menu_stealth = Arc::clone(&idle_stealth_until_active);

    let builder = TrayIconBuilder::with_id("main-tray")
        .icon(generate_tray_status_icon((100, 116, 139)))
        .tooltip("TrackA - Multi-Agent Session Radar")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(move |app, event| match event.id.as_ref() {
            "toggle_drawer" => toggle_drawer_window(app, menu_platform.as_ref()),
            "instant_jump" => {
                if let Some(st) = app.try_state::<AppState>() {
                    let _ = execute_instant_jump(app, &st);
                }
            }
            "toggle_pill" => toggle_pill_window(
                app,
                &menu_engine,
                menu_hid.as_ref(),
                menu_stealth.as_ref(),
                menu_platform.as_ref(),
            ),
            "toggle_dnd" => {
                let mut s = menu_engine.get_settings();
                s.dnd = !s.dnd;
                let _ = menu_engine.update_settings(&s);
                let saved = menu_engine.get_settings();
                let _ = app.emit("settings:updated", &saved);
                sync_pill_window_bounds(app, &menu_engine, menu_platform.as_ref());
                refresh_tray_appearance(app, &menu_engine);
            }
            "open_settings" => {
                if let Some(drawer) = app.get_webview_window("drawer") {
                    if !drawer.is_visible().unwrap_or(false) {
                        toggle_drawer_window(app, menu_platform.as_ref());
                    } else if let Some(handle) = native_window_handle(&drawer) {
                        if !menu_platform.show_and_focus_drawer(handle).unwrap_or(false) {
                            let _ = drawer.set_focus();
                        }
                    } else {
                        let _ = drawer.set_focus();
                    }
                    let _ = app.emit("drawer:switch_tab", "settings");
                }
            }
            "quit" => {
                // Record 60s manual-quit cooldown so ongoing agent tool calls do not immediately respawn TrackA
                sync_launcher_config(&menu_engine, now_epoch_ms() + MANUAL_QUIT_COOLDOWN_MS);
                app.exit(0);
            }
            _ => {}
        })
        .on_tray_icon_event(move |tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                toggle_drawer_window(tray.app_handle(), click_platform.as_ref());
            }
        });

    let _ = builder.build(app)?;
    refresh_tray_appearance(app, &engine);
    Ok(TrayHotkeyItems {
        status_summary: status_summary_item,
        toggle_drawer: toggle_drawer_item,
        instant_jump: instant_jump_item,
        toggle_pill: toggle_pill_item,
    })
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // P0-6: Refuse to start on non-'Default' isolated Windows desktops (e.g. sandbox/headless `exebox-*`)
    // BEFORE acquiring the single-instance lock so an invisible process can never hijack TrackA!
    #[cfg(windows)]
    {
        let probe_platform = create_platform_bridge();
        if let Some(desk) = probe_platform.current_desktop_name() {
            if !desk.eq_ignore_ascii_case("Default") {
                eprintln!(
                    "[TrackA] Refusing to start on isolated Windows desktop '{desk}' (not 'Default') \
                     to avoid holding the single-instance lock invisibly."
                );
                return;
            }
        }
    }

    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, argv, _cwd| {
            let is_background_wake = argv
                .iter()
                .any(|a| a == "--woken-by-hook" || a == "--autostart");
            if let Some(st) = app.try_state::<AppState>() {
                let _ = st.engine.drain_spooled_events();
                if is_background_wake {
                    if st.engine.summary_counts().total_active > 0
                        && !st.user_hid_pill.load(Ordering::Relaxed)
                    {
                        st.idle_stealth_until_active.store(false, Ordering::Relaxed);
                        show_pill_silently(app, &st.engine, st.platform.as_ref());
                    }
                    return;
                }
                // User manually clicked the TrackA shortcut/app icon while already running -> open drawer!
                st.user_hid_pill.store(false, Ordering::Relaxed);
                st.temp_island_reveal.store(false, Ordering::Relaxed);
                st.idle_stealth_until_active.store(false, Ordering::Relaxed);
                if let Some(pill) = app.get_webview_window("pill") {
                    if !pill_is_visible(&pill, st.platform.as_ref()) {
                        show_pill_silently(app, &st.engine, st.platform.as_ref());
                    }
                }
                if let Some(drawer) = app.get_webview_window("drawer") {
                    if drawer.is_visible().unwrap_or(false) {
                        if let Some(handle) = native_window_handle(&drawer) {
                            if !st.platform.show_and_focus_drawer(handle).unwrap_or(false) {
                                let _ = drawer.set_focus();
                            }
                        } else {
                            let _ = drawer.set_focus();
                        }
                    } else {
                        toggle_drawer_window(app, st.platform.as_ref());
                    }
                }
            }
        }))
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            Some(vec!["--autostart"]),
        ))
        .plugin(tauri_plugin_notification::init())
        .setup(|app| {
            #[cfg(target_os = "macos")]
            let _ = app.set_activation_policy(tauri::ActivationPolicy::Accessory);

            let handle = app.handle().clone();
            let platform = create_platform_bridge();
            let drawer_pinned = Arc::new(AtomicBool::new(false));
            let drawer_fullscreen = Arc::new(AtomicBool::new(false));
            let drawer_restore_bounds = Arc::new(Mutex::new(None::<(i32, i32, u32, u32)>));
            let user_hid_pill = Arc::new(AtomicBool::new(false));
            let auto_hidden_fullscreen = Arc::new(AtomicBool::new(false));
            let started_via_autostart = env::args().any(|a| a == "--autostart");

            let engine = Arc::new(
                TrackaEngine::start(EngineConfig::default())
                    .map_err(|e| Box::new(e) as Box<dyn std::error::Error>)?,
            );

            // Clear any wake lock and publish authoritative launcher path + auto-wake preference;
            // also silently keep `~/.tracka/bin/tracka-hook` updated to match this desktop build.
            clear_wake_slot_in(engine.data_dir());
            sync_launcher_config(&engine, 0);
            let _ = stage_stable_hook_binary(&handle);

            let initial_idle_stealth =
                started_via_autostart && engine.summary_counts().total_active == 0;
            let idle_stealth_until_active = Arc::new(AtomicBool::new(initial_idle_stealth));

            if let Some(desk) = platform.current_desktop_name() {
                if !desk.eq_ignore_ascii_case("Default") {
                    eprintln!(
                        "[TrackA] WARNING: Running on isolated desktop '{desk}' (not 'Default'). \
                         Floating pill & tray icon will NOT be visible on your main desktop. \
                         Please launch from a standard Windows Terminal / PowerShell window."
                    );
                }
            }

            let tray_hotkey_items = setup_system_tray(
                &handle,
                Arc::clone(&engine),
                Arc::clone(&platform),
                Arc::clone(&user_hid_pill),
                Arc::clone(&idle_stealth_until_active),
            )?;

            let hotkey_bindings: Arc<RwLock<Vec<(Shortcut, HotkeyAction)>>> =
                Arc::new(RwLock::new(Vec::new()));
            let hotkey_recording = Arc::new(AtomicBool::new(false));
            let jump_tracker = Arc::new(Mutex::new(PingPongJumpTracker::default()));
            let last_external_fg: Arc<Mutex<Option<ForegroundInfo>>> = Arc::new(Mutex::new(None));
            if let Some(init_fg) = platform.get_foreground_window_info() {
                if init_fg.process_id != std::process::id() && init_fg.hwnd != 0 {
                    if let Ok(mut guard) = last_external_fg.lock() {
                        *guard = Some(init_fg);
                    }
                }
            }

            let temp_island_reveal = Arc::new(AtomicBool::new(false));
            // Register AppState BEFORE showing windows, attaching watchers, or draining spooled events
            // so `app.try_state::<AppState>()` is immediately available everywhere during startup.
            app.manage(AppState {
                engine: Arc::clone(&engine),
                platform: Arc::clone(&platform),
                drawer_pinned: Arc::clone(&drawer_pinned),
                drawer_fullscreen: Arc::clone(&drawer_fullscreen),
                drawer_restore_bounds: Arc::clone(&drawer_restore_bounds),
                user_hid_pill: Arc::clone(&user_hid_pill),
                idle_stealth_until_active: Arc::clone(&idle_stealth_until_active),
                temp_island_reveal: Arc::clone(&temp_island_reveal),
                hotkey_bindings: Arc::clone(&hotkey_bindings),
                hotkey_recording: Arc::clone(&hotkey_recording),
                tray_hotkey_items: Mutex::new(Some(tray_hotkey_items)),
                jump_tracker: Arc::clone(&jump_tracker),
                last_external_fg: Arc::clone(&last_external_fg),
                island_state: Arc::new(Mutex::new(PillIslandState::default())),
                island_event_seq: Arc::new(AtomicU64::new(0)),
            });
            refresh_tray_appearance(&handle, &engine);

            // Configure Win32 non-activating pill & clamped screen position WHILE HIDDEN,
            // then reveal strictly via Win32 `SW_SHOWNOACTIVATE` (NEVER Tauri's `SW_SHOW`) so
            // fullscreen videos never lose foreground focus and never pop up the Windows taskbar!
            if let Some(pill) = app.get_webview_window("pill") {
                #[cfg(target_os = "macos")]
                let _ = pill.set_background_color(Some(tauri::window::Color(0, 0, 0, 0)));
                let _ = pill.set_focusable(false);
                if let Some(handle) = native_window_handle(&pill) {
                    let _ = platform.configure_non_activating_pill(handle);
                }
                let settings = engine.get_settings();
                let hide_for_fs = settings.hide_pill_in_fullscreen
                    && platform
                        .get_foreground_window_info()
                        .map(|fg| fg.is_fullscreen)
                        .unwrap_or(false);
                if hide_for_fs {
                    auto_hidden_fullscreen.store(true, Ordering::Relaxed);
                } else if !initial_idle_stealth {
                    show_pill_silently(&handle, &engine, platform.as_ref());
                }

                // Single-thread Condvar debouncer for native Win32 drag completion (`WindowEvent::Moved`, 400ms debounce):
                // saves & clamps pill position with ZERO OS thread storm during high-polling-rate mouse drags (BH-10)!
                let move_signal = Arc::new((Mutex::new(None::<Instant>), Condvar::new()));
                let worker_signal = Arc::clone(&move_signal);
                let move_handle = handle.clone();
                let move_engine = Arc::downgrade(&engine);
                let move_platform = Arc::clone(&platform);
                let _ = thread::Builder::new()
                    .name("tracka-pill-move-debouncer".to_string())
                    .spawn(move || {
                        let (lock, cvar) = &*worker_signal;
                        loop {
                            let mut guard = match lock.lock() {
                                Ok(g) => g,
                                Err(_) => break,
                            };
                            while guard.is_none() {
                                guard = match cvar.wait(guard) {
                                    Ok(g) => g,
                                    Err(_) => return,
                                };
                            }
                            let Some(deadline) = *guard else {
                                continue;
                            };
                            let now = Instant::now();
                            if deadline > now {
                                let wait_dur = deadline - now;
                                let _ = cvar.wait_timeout(guard, wait_dur);
                                continue;
                            }
                            *guard = None;
                            drop(guard);

                            if let Some(eng) = move_engine.upgrade() {
                                snap_and_save_pill(&move_handle, &eng, move_platform.as_ref());
                            } else {
                                break;
                            }
                        }
                    });

                pill.on_window_event(move |event| {
                    if let WindowEvent::Moved(_) = event {
                        let (lock, cvar) = &*move_signal;
                        if let Ok(mut guard) = lock.lock() {
                            *guard = Some(Instant::now() + Duration::from_millis(400));
                            cvar.notify_one();
                        }
                    }
                });
            }

            // Real-time multi-monitor hot-unplug / resolution-change auto-clamp (PRD §3.1.1 & §4.1 F4)
            let mon_handle = handle.clone();
            let mon_engine = Arc::downgrade(&engine);
            let mon_platform = Arc::clone(&platform);
            let _ = platform.start_monitor_watcher(Arc::new(move |_monitors| {
                if let Some(eng) = mon_engine.upgrade() {
                    handle_monitor_reconfiguration(&mon_handle, &eng, mon_platform.as_ref());
                }
            }));

            // Native macOS cursor hover bridge for non-activating floating panels (zero focus theft)
            let hover_handle = handle.clone();
            let _ = platform.start_native_hover_watcher(Arc::new(move |label, ev| {
                let event_name = if label == "drawer" {
                    "drawer:native_hover"
                } else {
                    "pill:native_hover"
                };
                let _ = hover_handle.emit_to(label, event_name, ev);
            }));

            // Auto-hide drawer when clicking outside (unless pinned or fullscreen), persist user-resized
            // floating drawer dimensions (400ms Condvar debounce), and restore hotkeys on blur (AUD-07).
            if let Some(drawer) = app.get_webview_window("drawer") {
                #[cfg(target_os = "macos")]
                let _ = drawer.set_background_color(Some(tauri::window::Color(0, 0, 0, 0)));
                if let Some(handle) = native_window_handle(&drawer) {
                    let _ = platform.configure_transparent_undecorated_window(handle);
                }

                let resize_signal = Arc::new((Mutex::new(None::<Instant>), Condvar::new()));
                let resize_worker_sig = Arc::clone(&resize_signal);
                let resize_handle = handle.clone();
                let resize_engine = Arc::downgrade(&engine);
                let resize_fs_flag = Arc::clone(&drawer_fullscreen);
                let _ = thread::Builder::new()
                    .name("tracka-drawer-resize-debouncer".to_string())
                    .spawn(move || {
                        let (lock, cvar) = &*resize_worker_sig;
                        loop {
                            let mut guard = match lock.lock() {
                                Ok(g) => g,
                                Err(_) => break,
                            };
                            while guard.is_none() {
                                guard = match cvar.wait(guard) {
                                    Ok(g) => g,
                                    Err(_) => return,
                                };
                            }
                            let Some(deadline) = *guard else {
                                continue;
                            };
                            let now = Instant::now();
                            if deadline > now {
                                let _ = cvar.wait_timeout(guard, deadline - now);
                                continue;
                            }
                            *guard = None;
                            drop(guard);

                            if resize_fs_flag.load(Ordering::Relaxed) {
                                continue;
                            }
                            let Some(eng) = resize_engine.upgrade() else {
                                break;
                            };
                            let Some(drw) = resize_handle.get_webview_window("drawer") else {
                                continue;
                            };
                            if !drw.is_visible().unwrap_or(false) {
                                continue;
                            }
                            if let Ok(size) = drw.outer_size() {
                                let scale = drw.scale_factor().unwrap_or(1.0);
                                let lw = ((size.width as f64) / scale)
                                    .round()
                                    .clamp(MIN_DRAWER_LOGICAL_W as f64, 2400.0)
                                    as u32;
                                let lh = ((size.height as f64) / scale)
                                    .round()
                                    .clamp(MIN_DRAWER_LOGICAL_H as f64, 1800.0)
                                    as u32;
                                let mut cur = eng.get_settings();
                                let prev_w = cur.drawer_width.unwrap_or(DEFAULT_DRAWER_LOGICAL_W);
                                let prev_h = cur.drawer_height.unwrap_or(DEFAULT_DRAWER_LOGICAL_H);
                                if prev_w.abs_diff(lw) > 2 || prev_h.abs_diff(lh) > 2 {
                                    cur.drawer_width = Some(lw);
                                    cur.drawer_height = Some(lh);
                                    if eng.update_settings(&cur).is_ok() {
                                        let _ =
                                            resize_handle.emit("settings:updated", &eng.get_settings());
                                    }
                                }
                            }
                        }
                    });

                let drawer_win = drawer.clone();
                let pin_flag = Arc::clone(&drawer_pinned);
                let fs_flag = Arc::clone(&drawer_fullscreen);
                let blur_handle = handle.clone();
                let blur_bindings = Arc::clone(&hotkey_bindings);
                let blur_recording = Arc::clone(&hotkey_recording);
                drawer.on_window_event(move |event| match event {
                    WindowEvent::Focused(false) => {
                        if blur_recording.swap(false, Ordering::SeqCst) {
                            restore_registered_hotkeys(&blur_handle, &blur_bindings);
                        }
                        if !pin_flag.load(Ordering::Relaxed) && !fs_flag.load(Ordering::Relaxed) {
                            let _ = drawer_win.hide();
                            let _ = blur_handle.emit("drawer:visibility_changed", false);
                        }
                    }
                    WindowEvent::Resized(_) => {
                        if !fs_flag.load(Ordering::Relaxed) && drawer_win.is_visible().unwrap_or(false)
                        {
                            let (lock, cvar) = &*resize_signal;
                            if let Ok(mut guard) = lock.lock() {
                                *guard = Some(Instant::now() + Duration::from_millis(400));
                                cvar.notify_one();
                            }
                        }
                    }
                    _ => {}
                });
            }

            let handler_bindings = Arc::clone(&hotkey_bindings);
            let handler_recording = Arc::clone(&hotkey_recording);
            let _ = app.handle().plugin(
                tauri_plugin_global_shortcut::Builder::new()
                    .with_handler(move |app, shortcut, event| {
                        if event.state() != ShortcutState::Pressed {
                            return;
                        }
                        if handler_recording.load(Ordering::SeqCst) {
                            return;
                        }
                        let matched_action = handler_bindings
                            .read()
                            .ok()
                            .and_then(|list| {
                                list.iter()
                                    .find(|(sc, _)| sc == shortcut)
                                    .map(|(_, act)| *act)
                            });
                        let Some(action) = matched_action else {
                            return;
                        };
                        let Some(st) = app.try_state::<AppState>() else {
                            return;
                        };
                        match action {
                            HotkeyAction::ToggleDrawer => {
                                toggle_drawer_window(app, st.platform.as_ref());
                            }
                            HotkeyAction::InstantJump => {
                                let _ = execute_instant_jump(app, &st);
                            }
                            HotkeyAction::TogglePill => {
                                toggle_pill_window(
                                    app,
                                    &st.engine,
                                    st.user_hid_pill.as_ref(),
                                    st.idle_stealth_until_active.as_ref(),
                                    st.platform.as_ref(),
                                );
                            }
                        }
                    })
                    .build(),
            );
            let initial_settings = engine.get_settings();
            for warning in apply_global_hotkeys_startup(&handle, &hotkey_bindings, &initial_settings) {
                eprintln!("[TrackA] Global shortcut startup notice: {warning}");
            }

            // Push live session snapshots + dynamically morph pill & recolor tray icon on changes
            let emit_handle = handle.clone();
            let weak_engine = Arc::downgrade(&engine);
            let emit_platform = Arc::clone(&platform);
            let emit_stealth = Arc::clone(&idle_stealth_until_active);
            let emit_user_hid = Arc::clone(&user_hid_pill);
            let emit_fs_hid = Arc::clone(&auto_hidden_fullscreen);
            engine.on_sessions_changed(Arc::new(move || {
                if let Some(eng) = weak_engine.upgrade() {
                    let counts = eng.summary_counts();
                    // If booted silently via `--autostart` with 0 sessions, reveal pill non-actively
                    // as soon as the first AI session becomes active!
                    if counts.total_active > 0
                        && emit_stealth.swap(false, Ordering::Relaxed)
                        && !emit_user_hid.load(Ordering::Relaxed)
                        && !emit_fs_hid.load(Ordering::Relaxed)
                    {
                        let hide_for_fs = eng.get_settings().hide_pill_in_fullscreen
                            && emit_platform
                                .get_foreground_window_info()
                                .map(|fg| fg.is_fullscreen)
                                .unwrap_or(false);
                        if hide_for_fs {
                            emit_fs_hid.store(true, Ordering::Relaxed);
                        } else {
                            show_pill_silently(&emit_handle, &eng, emit_platform.as_ref());
                        }
                    }
                    let payload = SessionsPayload {
                        sessions: eng.list_sessions(false),
                        counts,
                    };
                    let _ = emit_handle.emit("sessions:updated", payload);
                    sync_pill_window_bounds(&emit_handle, &eng, emit_platform.as_ref());
                    refresh_tray_appearance(&emit_handle, &eng);
                }
            }));

            // Drain any residual spooled events that landed during window setup after listeners attached
            if engine.drain_spooled_events() > 0 {
                refresh_tray_appearance(&handle, &engine);
            }

            // Focus-Aware Native Toast Router on status transitions
            let toast_handle = handle.clone();
            let toast_engine = Arc::downgrade(&engine);
            let toast_platform = Arc::clone(&platform);
            engine.on_status_transition(Arc::new(move |tr: &StatusTransitionEvent| {
                if let Some(eng) = toast_engine.upgrade() {
                    dispatch_status_toast(&toast_handle, &eng, toast_platform.as_ref(), tr);
                }
            }));

            // Stale Nag Toast Router
            let nag_handle = handle.clone();
            let nag_engine = Arc::downgrade(&engine);
            let nag_platform = Arc::clone(&platform);
            engine.on_stale_nag(Arc::new(move |nag: &StaleNagEvent| {
                let _ = nag_handle.emit("sessions:stale_nag", nag);
                if let Some(eng) = nag_engine.upgrade() {
                    dispatch_nag_toast(&nag_handle, &eng, nag_platform.as_ref(), nag);
                }
            }));

            // Remote Approval Gate updates -> broadcast live pending approvals to Pill & Drawer
            let appr_handle = handle.clone();
            engine.on_approvals_changed(Arc::new(move |pending: &[PendingApprovalView]| {
                let _ = appr_handle.emit("approvals:updated", pending);
            }));

            // Win32/macOS Foreground Hook:
            // (1) Optional fullscreen auto-hide/restore for pill
            // (2) Single-thread Condvar 3-second dwell Auto-Acknowledge (0 thread churn on rapid Alt+Tab!)
            let dwell_signal = Arc::new((
                Mutex::new(None::<(Instant, ForegroundInfo)>),
                Condvar::new(),
            ));
            let dwell_worker_sig = Arc::clone(&dwell_signal);
            let dwell_engine = Arc::downgrade(&engine);
            let dwell_platform = Arc::clone(&platform);
            let _ = thread::Builder::new()
                .name("tracka-dwell-ack-worker".to_string())
                .spawn(move || {
                    let (lock, cvar) = &*dwell_worker_sig;
                    loop {
                        let mut guard = match lock.lock() {
                            Ok(g) => g,
                            Err(_) => break,
                        };
                        while guard.is_none() {
                            guard = match cvar.wait(guard) {
                                Ok(g) => g,
                                Err(_) => return,
                            };
                        }
                        let Some((deadline, _)) = guard.as_ref() else {
                            continue;
                        };
                        let now = Instant::now();
                        if *deadline > now {
                            let wait_dur = *deadline - now;
                            let _ = cvar.wait_timeout(guard, wait_dur);
                            continue;
                        }
                        let Some((_, fg_owned)) = guard.take() else {
                            continue;
                        };
                        drop(guard);

                        // Re-verify LIVE foreground window after 3s dwell so a brief glance followed
                        // by switching back to TrackA Drawer or another app NEVER falsely marks read!
                        let Some(live_fg) = dwell_platform.get_foreground_window_info() else {
                            continue;
                        };
                        if live_fg.process_id == std::process::id()
                            || live_fg.hwnd != fg_owned.hwnd
                        {
                            continue;
                        }

                        let Some(eng) = dwell_engine.upgrade() else {
                            break;
                        };
                        for s in eng.list_sessions(false) {
                            let is_wsl = matches!(s.environment, EnvContext::Wsl { .. });
                            if s.flags.unread
                                && foreground_matches_session_ex(
                                    &live_fg,
                                    s.host_window.host_app.as_deref(),
                                    &s.project_name,
                                    s.session_title.as_deref(),
                                    is_wsl,
                                )
                            {
                                let _ = eng.mark_read(&s.session_id);
                            }
                        }
                    }
                });

            let fg_handle = handle.clone();
            let fg_engine = Arc::downgrade(&engine);
            let fg_user_hid = Arc::clone(&user_hid_pill);
            let fg_temp_reveal = Arc::clone(&temp_island_reveal);
            let fg_fs_hidden = Arc::clone(&auto_hidden_fullscreen);
            let fg_platform = Arc::clone(&platform);
            let fg_last_ext = Arc::clone(&last_external_fg);
            let _ = platform.start_foreground_watcher(Arc::new(move |fg: ForegroundInfo| {
                if fg.process_id != std::process::id() && fg.hwnd != 0 {
                    if let Ok(mut ext_guard) = fg_last_ext.lock() {
                        *ext_guard = Some(fg.clone());
                    }
                    // Bind exact OS window handle (`HWND`) to matching active sessions so Jump-to-Session
                    // deterministically returns to the exact IDE/terminal window even across multi-window setups!
                    if let Some(eng) = fg_engine.upgrade() {
                        for s in eng.list_sessions(false) {
                            let is_wsl = matches!(s.environment, EnvContext::Wsl { .. });
                            if foreground_matches_session_ex(
                                &fg,
                                s.host_window.host_app.as_deref(),
                                &s.project_name,
                                s.session_title.as_deref(),
                                is_wsl,
                            ) {
                                let _ = eng.update_session_window_hwnd(&s.session_id, fg.hwnd);
                            }
                        }
                    }
                }
                // (1) Optional fullscreen auto-hide (opt-in via `settings.hide_pill_in_fullscreen`,
                // default false so pill floats non-actively over fullscreen videos without popping taskbar)
                if let Some(eng) = fg_engine.upgrade() {
                    let should_hide_fs = eng.get_settings().hide_pill_in_fullscreen;
                    if let Some(pill) = fg_handle.get_webview_window("pill") {
                        if should_hide_fs && fg.is_fullscreen {
                            // Never interrupt a temporary Dynamic Island alert reveal while it's open
                            if pill_is_visible(&pill, fg_platform.as_ref())
                                && !fg_temp_reveal.load(Ordering::Relaxed)
                            {
                                fg_fs_hidden.store(true, Ordering::Relaxed);
                                hide_pill_silently(&fg_handle, fg_platform.as_ref());
                            }
                        } else if fg_fs_hidden.swap(false, Ordering::Relaxed)
                            && !fg_user_hid.load(Ordering::Relaxed)
                        {
                            show_pill_silently(&fg_handle, &eng, fg_platform.as_ref());
                        }
                    }
                }

                // (2) Schedule 3-second dwell Auto-Acknowledge on single reusable worker thread
                let (lock, cvar) = &*dwell_signal;
                if let Ok(mut guard) = lock.lock() {
                    *guard = Some((Instant::now() + Duration::from_secs(DWELL_AUTO_ACK_SECS), fg));
                    cvar.notify_one();
                }
            }));

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            cmd_get_ingest_status,
            cmd_get_recent_events,
            cmd_get_macos_permissions,
            cmd_request_macos_accessibility,
            cmd_open_macos_accessibility_settings,
            cmd_copy_to_clipboard,
            cmd_list_sessions,
            cmd_get_summary_counts,
            cmd_update_user_note,
            cmd_set_pinned,
            cmd_set_muted,
            cmd_mark_read,
            cmd_archive_session,
            cmd_delete_session,
            cmd_search_history,
            cmd_export_handoff_markdown,
            cmd_get_usage_report,
            cmd_rescan_usage_logs,
            cmd_get_workspace_git_diff,
            cmd_get_file_diff_preview,
            cmd_open_workspace_file,
            cmd_get_llm_key_status,
            cmd_set_llm_api_key,
            cmd_clear_llm_api_key,
            cmd_test_llm_connection,
            cmd_refresh_memory_anchor,
            cmd_generate_smart_handoff,
            cmd_export_daily_digest,
            cmd_set_hotkey_recording,
            cmd_jump_to_session,
            cmd_get_workspace_briefs,
            cmd_synthesize_sessions,
            cmd_export_multi_session_handoff,
            cmd_list_recent_syntheses,
            cmd_get_quick_reply_capabilities,
            cmd_send_quick_reply,
            cmd_cancel_quick_reply,
            cmd_list_pending_approvals,
            cmd_resolve_pending_approval,
            cmd_get_settings,
            cmd_update_settings,
            cmd_get_autostart,
            cmd_set_autostart,
            cmd_set_drawer_pinned,
            cmd_detect_agents,
            cmd_list_hook_backups,
            cmd_install_agent_hooks,
            cmd_uninstall_agent_hooks,
            cmd_list_community_presets,
            cmd_enable_community_preset,
            cmd_remove_custom_adapter,
            cmd_reload_custom_adapters,
            cmd_get_custom_adapters_dir,
            cmd_toggle_drawer,
            cmd_hide_drawer,
            cmd_get_drawer_visible,
            cmd_open_drawer_for_session,
            cmd_get_drawer_fullscreen,
            cmd_toggle_drawer_fullscreen,
            cmd_set_drawer_size_preset,
            cmd_hide_pill,
            cmd_get_pill_visible,
            cmd_toggle_pill,
            cmd_instant_jump,
            cmd_snap_pill_position,
            cmd_get_pill_dock_info,
            cmd_set_pill_island_bounds,
            cmd_restore_pill_resting_bounds,
            cmd_save_pill_avatar,
            cmd_load_pill_avatar,
            cmd_clear_pill_avatar,
            cmd_simulate_island_alert
        ])
        .build(tauri::generate_context!())
        .expect("error while building TrackA desktop application")
        .run(|app, event| {
            #[cfg(target_os = "macos")]
            if let RunEvent::Reopen { .. } = event {
                if let Some(st) = app.try_state::<AppState>() {
                    st.user_hid_pill.store(false, Ordering::Relaxed);
                    st.temp_island_reveal.store(false, Ordering::Relaxed);
                    st.idle_stealth_until_active.store(false, Ordering::Relaxed);
                    if let Some(pill) = app.get_webview_window("pill") {
                        if !pill_is_visible(&pill, st.platform.as_ref()) {
                            show_pill_silently(app, &st.engine, st.platform.as_ref());
                        }
                    }
                    if let Some(drawer) = app.get_webview_window("drawer") {
                        if drawer.is_visible().unwrap_or(false) {
                            if let Some(handle) = native_window_handle(&drawer) {
                                if !st.platform.show_and_focus_drawer(handle).unwrap_or(false) {
                                    let _ = drawer.set_focus();
                                }
                            } else {
                                let _ = drawer.set_focus();
                            }
                        } else {
                            toggle_drawer_window(app, st.platform.as_ref());
                        }
                    }
                }
            }
            let _ = (app, event);
        });
}

#[cfg(test)]
mod tray_format_tests {
    use super::*;

    #[test]
    fn macos_tray_title_and_summary_cover_all_states_with_zero_emoji() {
        let idle = SessionSummaryCounts::default();
        assert_eq!(format_macos_tray_title(&idle, false), "");
        assert_eq!(format_tray_status_summary(&idle, false), "待命中 · 暂无活跃会话");

        let running_subset = SessionSummaryCounts {
            waiting_action: 0,
            running: 1,
            completed_unread: 2,
            error: 0,
            total_active: 3,
        };
        assert_eq!(format_macos_tray_title(&running_subset, false), " 1/3");
        assert_eq!(
            format_tray_status_summary(&running_subset, false),
            "活跃 3 · 进行中 1 · 待处理 0"
        );
        assert_eq!(format_macos_tray_title(&running_subset, true), "");
        assert_eq!(
            format_tray_status_summary(&running_subset, true),
            "勿扰中 · 3 活跃会话"
        );

        let all_running = SessionSummaryCounts {
            waiting_action: 0,
            running: 2,
            completed_unread: 0,
            error: 0,
            total_active: 2,
        };
        assert_eq!(format_macos_tray_title(&all_running, false), " 2");

        let urgent = SessionSummaryCounts {
            waiting_action: 1,
            running: 1,
            completed_unread: 0,
            error: 1,
            total_active: 3,
        };
        assert_eq!(format_macos_tray_title(&urgent, false), " 2!");
        assert_eq!(
            format_tray_status_summary(&urgent, false),
            "活跃 3 · 进行中 1 · 待处理 2"
        );

        let completed_only = SessionSummaryCounts {
            waiting_action: 0,
            running: 0,
            completed_unread: 3,
            error: 0,
            total_active: 3,
        };
        assert_eq!(format_macos_tray_title(&completed_only, false), " 3");
    }
}
