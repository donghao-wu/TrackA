use serde::Serialize;
use std::env;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use tauri::{
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    AppHandle, Emitter, Manager, PhysicalPosition, State,
};
use tracka_engine::{
    DetectReport, EngineConfig, HookBackupRecord, IngestStatsSnapshot, TrackaEngine,
};
use tracka_protocol::{
    tracka_data_dir, AgentKind, RawHookEnvelope, SessionRecord, SessionSummaryCounts,
    StaleNagEvent,
};

/// Holds an immutable `Arc<TrackaEngine>` (no outer `Mutex`!) so re-entrant listener callbacks
/// invoked during `update_user_note` / `set_pinned` / `mark_read` / `archive_session` can NEVER deadlock.
struct AppState {
    engine: Arc<TrackaEngine>,
}

#[derive(Clone, Serialize)]
struct SessionsPayload {
    sessions: Vec<SessionRecord>,
    counts: SessionSummaryCounts,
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
fn cmd_mark_read(state: State<'_, AppState>, session_id: String) -> Result<(), String> {
    state.engine.mark_read(&session_id)
}

#[tauri::command]
fn cmd_archive_session(state: State<'_, AppState>, session_id: String) -> Result<(), String> {
    state.engine.archive_session(&session_id)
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
    state: State<'_, AppState>,
    agent: String,
) -> Result<DetectReport, String> {
    let hook_bin = stage_stable_hook_binary()?;
    let kind = AgentKind::from_cli_str(&agent);
    state.engine.install_agent_hooks(&kind, &hook_bin)
}

#[tauri::command]
fn cmd_uninstall_agent_hooks(
    state: State<'_, AppState>,
    agent: String,
) -> Result<DetectReport, String> {
    let kind = AgentKind::from_cli_str(&agent);
    state.engine.uninstall_agent_hooks(&kind)
}

#[tauri::command]
fn cmd_toggle_drawer(app: AppHandle) {
    toggle_drawer_window(&app);
}

#[tauri::command]
fn cmd_hide_drawer(app: AppHandle) {
    if let Some(drawer) = app.get_webview_window("drawer") {
        let _ = drawer.hide();
    }
}

fn stage_stable_hook_binary() -> Result<PathBuf, String> {
    let bin_name = if cfg!(windows) {
        "tracka-hook.exe"
    } else {
        "tracka-hook"
    };

    let mut candidates = Vec::new();
    if let Ok(cur_exe) = env::current_exe() {
        if let Some(dir) = cur_exe.parent() {
            candidates.push(dir.join(bin_name));
            if let Some(target_dir) = dir.parent() {
                candidates.push(target_dir.join("release").join(bin_name));
                candidates.push(target_dir.join("debug").join(bin_name));
            }
        }
    }

    let source = candidates
        .into_iter()
        .find(|p| p.exists())
        .ok_or_else(|| format!("{} binary not found next to desktop executable", bin_name))?;

    let data_dir = tracka_data_dir().ok_or_else(|| "TrackA data dir unavailable".to_string())?;
    let bin_dir = data_dir.join("bin");
    fs::create_dir_all(&bin_dir).map_err(|e| e.to_string())?;
    let dest = bin_dir.join(bin_name);
    let _ = fs::copy(&source, &dest);
    if dest.exists() {
        Ok(dest)
    } else {
        Ok(source)
    }
}

fn toggle_pill_window(app: &AppHandle) {
    if let Some(pill) = app.get_webview_window("pill") {
        if pill.is_visible().unwrap_or(false) {
            let _ = pill.hide();
        } else {
            let _ = pill.show();
        }
    }
}

fn toggle_drawer_window(app: &AppHandle) {
    let Some(drawer) = app.get_webview_window("drawer") else {
        return;
    };

    if drawer.is_visible().unwrap_or(false) {
        let _ = drawer.hide();
        return;
    }

    if let Some(pill) = app.get_webview_window("pill") {
        if let (Ok(pos), Ok(size)) = (pill.outer_position(), pill.outer_size()) {
            let target_x = pos.x.max(16);
            let target_y = pos.y + (size.height as i32) + 8;
            let _ = drawer.set_position(PhysicalPosition::new(target_x, target_y));
        }
    }

    let _ = drawer.show();
    let _ = drawer.set_focus();
}

fn setup_system_tray(app: &AppHandle) -> tauri::Result<()> {
    let toggle_drawer_item =
        MenuItem::with_id(app, "toggle_drawer", "Open / Hide Drawer", true, None::<&str>)?;
    let toggle_pill_item =
        MenuItem::with_id(app, "toggle_pill", "Show / Hide Floating Pill", true, None::<&str>)?;
    let quit_item = MenuItem::with_id(app, "quit", "Quit TrackA", true, None::<&str>)?;

    let menu = Menu::with_items(app, &[&toggle_drawer_item, &toggle_pill_item, &quit_item])?;

    let mut builder = TrayIconBuilder::new()
        .tooltip("TrackA - Multi-Agent Session Radar")
        .menu(&menu)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "toggle_drawer" => toggle_drawer_window(app),
            "toggle_pill" => toggle_pill_window(app),
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                toggle_drawer_window(tray.app_handle());
            }
        });

    if let Some(icon) = app.default_window_icon().cloned() {
        builder = builder.icon(icon);
    }

    let _ = builder.build(app)?;
    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .setup(|app| {
            let handle = app.handle().clone();
            setup_system_tray(&handle)?;

            let engine = Arc::new(
                TrackaEngine::start(EngineConfig::default())
                    .map_err(|e| Box::new(e) as Box<dyn std::error::Error>)?,
            );

            let emit_handle = handle.clone();
            let weak_engine = Arc::downgrade(&engine);
            engine.on_sessions_changed(Arc::new(move || {
                if let Some(eng) = weak_engine.upgrade() {
                    let payload = SessionsPayload {
                        sessions: eng.list_sessions(false),
                        counts: eng.summary_counts(),
                    };
                    let _ = emit_handle.emit("sessions:updated", payload);
                }
            }));

            let nag_handle = handle.clone();
            engine.on_stale_nag(Arc::new(move |nag: &StaleNagEvent| {
                let _ = nag_handle.emit("sessions:stale_nag", nag);
            }));

            app.manage(AppState { engine });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            cmd_get_ingest_status,
            cmd_get_recent_events,
            cmd_list_sessions,
            cmd_get_summary_counts,
            cmd_update_user_note,
            cmd_set_pinned,
            cmd_mark_read,
            cmd_archive_session,
            cmd_detect_agents,
            cmd_list_hook_backups,
            cmd_install_agent_hooks,
            cmd_uninstall_agent_hooks,
            cmd_toggle_drawer,
            cmd_hide_drawer
        ])
        .run(tauri::generate_context!())
        .expect("error while running TrackA desktop application");
}
