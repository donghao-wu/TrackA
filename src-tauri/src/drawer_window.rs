use crate::pill_window::resolve_resting_pill_anchor_rect;
use crate::state::{
    AppState, IslandStageMode, DEFAULT_DRAWER_LOGICAL_H, DEFAULT_DRAWER_LOGICAL_W,
    MIN_DRAWER_LOGICAL_H, MIN_DRAWER_LOGICAL_W,
};
use crate::window_coords::{
    native_window_handle, pill_is_visible, set_window_pos_coords, set_window_size_coords,
    target_monitor_for_window, target_scale_for_point, window_coord_scale, window_outer_pos_coords,
    window_outer_size_coords,
};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager};
use tracka_engine::TrackaEngine;
use tracka_platform::PlatformBridge;
use tracka_protocol::now_epoch_ms;

pub(crate) fn hide_drawer_and_restore_focus(app: &AppHandle) {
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


pub(crate) fn clamp_drawer_size_to_monitor(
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

pub(crate) fn resolve_floating_drawer_physical_size(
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

pub(crate) fn apply_drawer_fullscreen_bounds(drawer: &tauri::WebviewWindow, platform: &dyn PlatformBridge) {
    if let Some(mon) = target_monitor_for_window(drawer, platform) {
        set_window_pos_coords(drawer, mon.left, mon.top);
        set_window_size_coords(drawer, mon.width() as u32, mon.height() as u32);
    }
}


pub(crate) fn anchor_floating_drawer(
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

pub(crate) fn toggle_drawer_window(app: &AppHandle, platform: &dyn PlatformBridge) {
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

