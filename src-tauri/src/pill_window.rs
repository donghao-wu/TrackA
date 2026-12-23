use crate::state::{
    AppState, IslandStageMode, PillDockInfo, PILL_ALERT_LOGICAL_H, PILL_ALERT_LOGICAL_W,
    PILL_CALM_LOGICAL_H, PILL_CANONICAL_LOGICAL_W,
};
use crate::window_coords::{
    native_window_handle, pill_is_visible, set_window_pos_coords, set_window_size_coords,
    target_scale_for_point, window_coord_scale, window_outer_pos_coords, window_outer_size_coords,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager};
use tracka_engine::TrackaEngine;
use tracka_platform::{DockSide, IslandAnchorX, IslandAnchorY, PlatformBridge};

pub(crate) fn canonical_calm_physical_dims(scale: f64) -> (u32, u32) {
    (
        (PILL_CANONICAL_LOGICAL_W * scale).round() as u32,
        (PILL_CALM_LOGICAL_H * scale).round() as u32,
    )
}

pub(crate) fn count_distinct_active_agents(engine: &TrackaEngine) -> usize {
    let mut set = std::collections::HashSet::new();
    for s in engine.list_sessions(false) {
        if !s.flags.archived && s.parent_session_id.is_none() {
            set.insert(s.agent.as_str().to_ascii_lowercase());
        }
    }
    set.len()
}

pub(crate) fn desired_pill_physical_dims(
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

pub(crate) fn should_expand_alert_pill(engine: &TrackaEngine) -> bool {
    let counts = engine.summary_counts();
    let settings = engine.get_settings();
    !settings.dnd && (counts.waiting_action + counts.error > 0)
}


pub(crate) fn build_pill_dock_info(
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


pub(crate) fn is_pill_move_save_suppressed(app: &AppHandle) -> bool {
    let Some(st) = app.try_state::<AppState>() else {
        return false;
    };
    let Ok(guard) = st.island_state.lock() else {
        return false;
    };
    if guard.is_dragging || guard.mode != IslandStageMode::Resting {
        return true;
    }
    if let Some(until) = guard.suppress_move_save_until {
        if Instant::now() < until {
            return true;
        }
    }
    false
}

pub(crate) fn mark_pill_programmatic_move(app: &AppHandle) {
    if let Some(st) = app.try_state::<AppState>() {
        if let Ok(mut guard) = st.island_state.lock() {
            guard.suppress_move_save_until = Some(Instant::now() + Duration::from_millis(260));
        }
    }
}

pub(crate) fn reposition_pill_for_style(app: &AppHandle, engine: &TrackaEngine, platform: &dyn PlatformBridge) {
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
            guard.active_anchor = None;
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
pub(crate) fn handle_monitor_reconfiguration(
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

pub(crate) fn snap_and_save_pill(
    app: &AppHandle,
    engine: &TrackaEngine,
    platform: &dyn PlatformBridge,
) {
    snap_and_save_pill_inner(app, engine, platform, false);
}

pub(crate) fn snap_and_save_pill_explicit(
    app: &AppHandle,
    engine: &TrackaEngine,
    platform: &dyn PlatformBridge,
) {
    snap_and_save_pill_inner(app, engine, platform, true);
}

fn snap_and_save_pill_inner(
    app: &AppHandle,
    engine: &TrackaEngine,
    platform: &dyn PlatformBridge,
    explicit_user_drag: bool,
) {
    if !explicit_user_drag && is_pill_move_save_suppressed(app) {
        return;
    }
    let Some(pill) = app.get_webview_window("pill") else {
        return;
    };
    if !pill_is_visible(&pill, platform) {
        return;
    }
    let (cur_mode, saved_resting, saved_anchor) = app
        .try_state::<AppState>()
        .and_then(|st| {
            st.island_state
                .lock()
                .ok()
                .map(|g| (g.mode, g.resting_rect, g.active_anchor))
        })
        .unwrap_or((IslandStageMode::Resting, None, None));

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
            let scale = window_coord_scale(&pill);
            let (rw, rh) = desired_pill_physical_dims(scale, engine, platform);
            let (rail_dx, rail_dy, _) =
                platform.compute_edge_dock(dx, dy, rw, rh, Some(side));
            if let Some(st) = app.try_state::<AppState>() {
                if let Ok(mut guard) = st.island_state.lock() {
                    guard.docked_side = Some(side);
                    if guard.mode != IslandStageMode::Resting {
                        guard.resting_rect = Some((rail_dx, rail_dy, rw, rh));
                        guard.active_anchor = Some((
                            match side {
                                DockSide::Left => IslandAnchorX::Left,
                                DockSide::Right => IslandAnchorX::Right,
                            },
                            IslandAnchorY::Top,
                        ));
                    }
                }
            }
            let dock_info = build_pill_dock_info("edge_dock", Some(side), platform);
            let _ = app.emit("pill:dock_changed", &dock_info);
            let mut settings = engine.get_settings();
            if settings.pill_x != Some(rail_dx) || settings.pill_y != Some(rail_dy) {
                settings.pill_x = Some(rail_dx);
                settings.pill_y = Some(rail_dy);
                if engine.update_settings(&settings).is_ok() {
                    let _ = app.emit("settings:updated", &engine.get_settings());
                }
            }
            return;
        }

        let (cx, cy) = platform.clamp_to_visible_monitors(px, py, pw, ph);

        // When dragging an expanded Peek / Alert card (`cur_mode != Resting`), translate its
        // saved `resting_rect` by the exact new stage coordinates so collapsing settles at the
        // new dropped position instead of snapping back to the pre-drag spot!
        if cur_mode != IslandStageMode::Resting {
            if cx != px || cy != py {
                mark_pill_programmatic_move(app);
                if let Some(handle) = native_window_handle(&pill) {
                    let _ = platform.move_non_activating_pill(handle, cx, cy);
                } else {
                    set_window_pos_coords(&pill, cx, cy);
                }
            }
            let scale = window_coord_scale(&pill);
            let (rw, rh) = saved_resting
                .map(|r| (r.2, r.3))
                .unwrap_or_else(|| desired_pill_physical_dims(scale, engine, platform));
            let (ax, ay) = saved_anchor.unwrap_or((IslandAnchorX::Right, IslandAnchorY::Top));
            let raw_rx = match ax {
                IslandAnchorX::Left => cx,
                IslandAnchorX::Center => cx + ((pw as i32) - (rw as i32)).div_euclid(2),
                IslandAnchorX::Right => cx + (pw as i32) - (rw as i32),
            };
            let raw_ry = match ay {
                IslandAnchorY::Top => cy,
                IslandAnchorY::Bottom => cy + (ph as i32) - (rh as i32),
            };
            let (new_rx, new_ry) = platform.clamp_to_visible_monitors(raw_rx, raw_ry, rw, rh);

            if let Some(st) = app.try_state::<AppState>() {
                if let Ok(mut guard) = st.island_state.lock() {
                    guard.resting_rect = Some((new_rx, new_ry, rw, rh));
                }
            }

            let (canon_x, canon_y) = if settings_cur.pill_style == "orb" {
                (new_rx, new_ry)
            } else {
                let (calm_w, calm_h) = canonical_calm_physical_dims(scale);
                if rw.abs_diff(calm_w) > 2 || rh.abs_diff(calm_h) > 2 {
                    platform.compute_morphed_pill_pos(new_rx, new_ry, rw, rh, calm_w, calm_h)
                } else {
                    (new_rx, new_ry)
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
            return;
        }

        // PRD v0.3 §5.1: pushing a resting classic capsule flush against the left/right monitor bezel snaps it into `edge_dock`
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


pub(crate) fn compute_pill_initial_bounds(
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
pub(crate) fn sync_pill_window_bounds(app: &AppHandle, engine: &TrackaEngine, platform: &dyn PlatformBridge) {
    if let Some(st) = app.try_state::<AppState>() {
        if st.in_fullscreen_game.load(Ordering::Relaxed)
            && engine.get_settings().fullscreen_game_guard
        {
            return;
        }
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
pub(crate) fn show_pill_silently(app: &AppHandle, engine: &TrackaEngine, platform: &dyn PlatformBridge) {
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
            guard.active_anchor = None;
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

pub(crate) fn hide_pill_silently(app: &AppHandle, platform: &dyn PlatformBridge) {
    let Some(pill) = app.get_webview_window("pill") else {
        return;
    };
    let mut was_expanded = false;
    if let Some(st) = app.try_state::<AppState>() {
        if let Ok(mut guard) = st.island_state.lock() {
            was_expanded = guard.mode != IslandStageMode::Resting;
            guard.mode = IslandStageMode::Resting;
            guard.resting_rect = None;
            guard.active_anchor = None;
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

pub(crate) fn toggle_pill_window(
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


/// Resolves the true resting capsule rectangle `(x, y, w, h)` for anchoring the floating drawer
/// snugly (`8px`) beside the pill — immune to temporary Hover Peek / Dynamic Island Alert expansion
/// (`340x260` / `356x200`) and mid-flight async collapse races.
pub(crate) fn resolve_resting_pill_anchor_rect(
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

