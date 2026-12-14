use crate::drawer_window::toggle_drawer_window;
use crate::hotkeys::{execute_instant_jump, format_tray_hotkey_label};
use crate::pill_window::{show_pill_silently, sync_pill_window_bounds, toggle_pill_window};
use crate::state::{
    AppState, IslandTransitionPayload, TrayHotkeyItems, DWELL_AUTO_ACK_SECS,
    MANUAL_QUIT_COOLDOWN_MS,
};
use crate::window_coords::{native_window_handle, pill_is_visible};
use std::env;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;
use tauri::{
    image::Image,
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    AppHandle, Emitter, Manager,
};
use tauri_plugin_notification::NotificationExt;
use tracka_engine::{StatusTransitionEvent, TrackaEngine};
use tracka_platform::{foreground_matches_session_ex, is_likely_fullscreen_game, PlatformBridge};
use tracka_protocol::{
    is_safe_desktop_executable_path, now_epoch_ms, tracka_data_dir, write_launcher_config_in,
    CommandRiskLevel, EnvContext, LauncherConfig, SessionRecord, SessionStatus,
    SessionSummaryCounts, StaleNagEvent,
};

pub(crate) fn sync_launcher_config(engine: &TrackaEngine, quit_cooldown_until_ms: i64) {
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


pub(crate) fn stage_stable_hook_binary(app: &AppHandle) -> Result<PathBuf, String> {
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


/// Returns `true` when Strict Fullscreen Game Guard is active and a fullscreen game is currently
/// foregrounded — suppressing Dynamic Island popups, OS toast overlays, and acoustic hitches so
/// DirectX Independent Flip / MPO is never disrupted.
pub(crate) fn is_fullscreen_game_guarded(
    app: &AppHandle,
    engine: &TrackaEngine,
    platform: &dyn PlatformBridge,
) -> bool {
    if !engine.get_settings().fullscreen_game_guard {
        return false;
    }
    if let Some(st) = app.try_state::<AppState>() {
        if st.in_fullscreen_game.load(Ordering::Relaxed) {
            return true;
        }
    }
    platform
        .get_foreground_window_info()
        .map(|fg| is_likely_fullscreen_game(&fg))
        .unwrap_or(false)
}

pub(crate) fn emit_island_transition_event(
    app: &AppHandle,
    engine: &TrackaEngine,
    platform: &dyn PlatformBridge,
    session: SessionRecord,
    previous_status: Option<SessionStatus>,
    suppressed_by_focus: bool,
    is_nag: bool,
    waited_ms: Option<i64>,
) {
    if is_fullscreen_game_guarded(app, engine, platform) {
        return;
    }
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

pub(crate) fn dispatch_status_toast(
    app: &AppHandle,
    engine: &TrackaEngine,
    platform: &dyn PlatformBridge,
    tr: &StatusTransitionEvent,
) {
    let settings = engine.get_settings();
    if settings.dnd || is_fullscreen_game_guarded(app, engine, platform) {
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

pub(crate) fn dispatch_nag_toast(
    app: &AppHandle,
    engine: &TrackaEngine,
    platform: &dyn PlatformBridge,
    nag: &StaleNagEvent,
) {
    let settings = engine.get_settings();
    if settings.dnd || is_fullscreen_game_guarded(app, engine, platform) {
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

pub(crate) fn refresh_tray_appearance(app: &AppHandle, engine: &TrackaEngine) {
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

pub(crate) fn setup_system_tray(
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
