use serde::Serialize;
use std::env;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tauri::{
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    AppHandle, Emitter, Manager, PhysicalPosition, State,
};
use tracka_engine::{DetectReport, EngineConfig, IngestStatsSnapshot, TrackaEngine};
use tracka_protocol::{
    tracka_data_dir, AgentKind, RawHookEnvelope, SessionRecord, SessionSummaryCounts,
};

struct AppState {
    engine: Arc<Mutex<Option<TrackaEngine>>>,
}

#[derive(Clone, Serialize)]
struct SessionsPayload {
    sessions: Vec<SessionRecord>,
    counts: SessionSummaryCounts,
}

#[tauri::command]
fn cmd_get_ingest_status(state: State<'_, AppState>) -> Option<IngestStatsSnapshot> {
    state
        .engine
        .lock()
        .ok()
        .and_then(|g| g.as_ref().map(|e| e.ingest_stats()))
}

#[tauri::command]
fn cmd_get_recent_events(state: State<'_, AppState>) -> Vec<RawHookEnvelope> {
    state
        .engine
        .lock()
        .ok()
        .and_then(|g| g.as_ref().map(|e| e.recent_raw_events()))
        .unwrap_or_default()
}

#[tauri::command]
fn cmd_list_sessions(state: State<'_, AppState>, include_archived: Option<bool>) -> Vec<SessionRecord> {
    state
        .engine
        .lock()
        .ok()
        .and_then(|g| {
            g.as_ref()
                .map(|e| e.list_sessions(include_archived.unwrap_or(false)))
        })
        .unwrap_or_default()
}

#[tauri::command]
fn cmd_get_summary_counts(state: State<'_, AppState>) -> SessionSummaryCounts {
    state
        .engine
        .lock()
        .ok()
        .and_then(|g| g.as_ref().map(|e| e.summary_counts()))
        .unwrap_or_default()
}

#[tauri::command]
fn cmd_update_user_note(
    state: State<'_, AppState>,
    session_id: String,
    note: Option<String>,
) -> Result<(), String> {
    let guard = state.engine.lock().map_err(|_| "state lock poisoned".to_string())?;
    let engine = guard.as_ref().ok_or_else(|| "engine not initialized".to_string())?;
    engine.update_user_note(&session_id, note)
}

#[tauri::command]
fn cmd_set_pinned(
    state: State<'_, AppState>,
    session_id: String,
    pinned: bool,
) -> Result<(), String> {
    let guard = state.engine.lock().map_err(|_| "state lock poisoned".to_string())?;
    let engine = guard.as_ref().ok_or_else(|| "engine not initialized".to_string())?;
    engine.set_pinned(&session_id, pinned)
}

#[tauri::command]
fn cmd_mark_read(state: State<'_, AppState>, session_id: String) -> Result<(), String> {
    let guard = state.engine.lock().map_err(|_| "state lock poisoned".to_string())?;
    let engine = guard.as_ref().ok_or_else(|| "engine not initialized".to_string())?;
    engine.mark_read(&session_id)
}

#[tauri::command]
fn cmd_archive_session(state: State<'_, AppState>, session_id: String) -> Result<(), String> {
    let guard = state.engine.lock().map_err(|_| "state lock poisoned".to_string())?;
    let engine = guard.as_ref().ok_or_else(|| "engine not initialized".to_string())?;
    engine.archive_session(&session_id)
}

#[tauri::command]
fn cmd_detect_agents(state: State<'_, AppState>) -> Vec<DetectReport> {
    state
        .engine
        .lock()
        .ok()
        .and_then(|g| g.as_ref().map(|e| e.detect_agents()))
        .unwrap_or_default()
}

#[tauri::command]
fn cmd_install_agent_hooks(
    state: State<'_, AppState>,
    agent: String,
) -> Result<DetectReport, String> {
    let hook_bin = stage_stable_hook_binary()?;
    let kind = AgentKind::from_cli_str(&agent);
    let guard = state.engine.lock().map_err(|_| "state lock poisoned".to_string())?;
    let engine = guard.as_ref().ok_or_else(|| "engine not initialized".to_string())?;
    engine.install_agent_hooks(&kind, &hook_bin)
}

#[tauri::command]
fn cmd_uninstall_agent_hooks(
    state: State<'_, AppState>,
    agent: String,
) -> Result<DetectReport, String> {
    let kind = AgentKind::from_cli_str(&agent);
    let guard = state.engine.lock().map_err(|_| "state lock poisoned".to_string())?;
    let engine = guard.as_ref().ok_or_else(|| "engine not initialized".to_string())?;
    engine.uninstall_agent_hooks(&kind)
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

/// Resolves `tracka-hook` executable and stages a copy into `~/.tracka/bin/tracka-hook(.exe)`
/// so installed agent hooks never break if build directories move.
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
            // Also check workspace release dir when running `tauri dev` from `target/debug`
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
    let engine_holder: Arc<Mutex<Option<TrackaEngine>>> = Arc::new(Mutex::new(None));

    tauri::Builder::default()
        .manage(AppState {
            engine: Arc::clone(&engine_holder),
        })
        .setup(move |app| {
            let handle = app.handle().clone();
            setup_system_tray(&handle)?;

            let engine = TrackaEngine::start(EngineConfig::default())
                .map_err(|e| Box::new(e) as Box<dyn std::error::Error>)?;

            let emit_handle = handle.clone();
            let emit_engine_ref = Arc::clone(&engine_holder);
            engine.on_sessions_changed(Arc::new(move || {
                if let Ok(guard) = emit_engine_ref.lock() {
                    if let Some(ref eng) = *guard {
                        let payload = SessionsPayload {
                            sessions: eng.list_sessions(false),
                            counts: eng.summary_counts(),
                        };
                        let _ = emit_handle.emit("sessions:updated", payload);
                    }
                }
            }));

            if let Ok(mut guard) = engine_holder.lock() {
                *guard = Some(engine);
            }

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
            cmd_install_agent_hooks,
            cmd_uninstall_agent_hooks,
            cmd_toggle_drawer,
            cmd_hide_drawer
        ])
        .run(tauri::generate_context!())
        .expect("error while running TrackA desktop application");
}
