use std::sync::{Arc, Mutex};
use tauri::{
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    AppHandle, Emitter, Manager, PhysicalPosition, State,
};
use tracka_engine::{IngestConfig, IngestServer, IngestStatsSnapshot};
use tracka_protocol::RawHookEnvelope;

struct AppState {
    ingest: Mutex<Option<IngestServer>>,
}

#[tauri::command]
fn cmd_get_ingest_status(state: State<'_, AppState>) -> Option<IngestStatsSnapshot> {
    state
        .ingest
        .lock()
        .ok()
        .and_then(|guard| guard.as_ref().map(|srv| srv.stats()))
}

#[tauri::command]
fn cmd_get_recent_events(state: State<'_, AppState>) -> Vec<RawHookEnvelope> {
    state
        .ingest
        .lock()
        .ok()
        .and_then(|guard| guard.as_ref().map(|srv| srv.recent_events()))
        .unwrap_or_default()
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

    // Anchor drawer right below pill window if pill is visible.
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
        .manage(AppState {
            ingest: Mutex::new(None),
        })
        .setup(|app| {
            let handle = app.handle().clone();
            setup_system_tray(&handle)?;

            let server = IngestServer::start(IngestConfig::default())
                .map_err(|e| Box::new(e) as Box<dyn std::error::Error>)?;

            let emit_handle = handle.clone();
            server.subscribe(Arc::new(move |envelope: &RawHookEnvelope| {
                let _ = emit_handle.emit("hook:event", envelope);
            }));

            let state = app.state::<AppState>();
            if let Ok(mut guard) = state.ingest.lock() {
                *guard = Some(server);
            };

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            cmd_get_ingest_status,
            cmd_get_recent_events,
            cmd_toggle_drawer,
            cmd_hide_drawer
        ])
        .run(tauri::generate_context!())
        .expect("error while running TrackA desktop application");
}
