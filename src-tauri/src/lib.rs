mod commands;
mod drawer_window;
mod hotkeys;
mod notifications;
mod pill_window;
mod state;
mod window_coords;

pub use notifications::{format_macos_tray_title, format_tray_status_summary};

use drawer_window::toggle_drawer_window;
use hotkeys::{
    apply_global_hotkeys_startup, execute_instant_jump, restore_registered_hotkeys,
};
use notifications::{
    dispatch_nag_toast, dispatch_status_toast, refresh_tray_appearance, setup_system_tray,
    stage_stable_hook_binary, sync_launcher_config,
};
use pill_window::{
    handle_monitor_reconfiguration, hide_pill_silently, show_pill_silently, snap_and_save_pill,
    sync_pill_window_bounds, toggle_pill_window,
};
use state::{
    AppState, HotkeyAction, PillIslandState, SessionsPayload, DEFAULT_DRAWER_LOGICAL_H,
    DEFAULT_DRAWER_LOGICAL_W, DWELL_AUTO_ACK_SECS, MIN_DRAWER_LOGICAL_H, MIN_DRAWER_LOGICAL_W,
};
use window_coords::{native_window_handle, pill_is_visible};
use std::env;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::thread;
use std::time::{Duration, Instant};
#[cfg(target_os = "macos")]
use tauri::RunEvent;
use tauri::{Emitter, Manager, WindowEvent};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutState};
use tracka_engine::{
    EngineConfig, MobileBridgeManager, PingPongJumpTracker, StatusTransitionEvent, TrackaEngine,
};
use tracka_platform::{
    create_platform_bridge, foreground_matches_session_ex, is_likely_fullscreen_game,
    ForegroundInfo,
};
#[cfg(target_os = "macos")]
use tracka_protocol::{is_recent_wake_slot_in, now_epoch_ms};
use tracka_protocol::{clear_wake_slot_in, EnvContext, PendingApprovalView, StaleNagEvent};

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
            let in_fullscreen_game = Arc::new(AtomicBool::new(false));
            let hotkeys_suspended_for_game = Arc::new(AtomicBool::new(false));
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
            let mobile_bridge =
                MobileBridgeManager::start(Arc::clone(&engine), Arc::clone(&platform));
            // Register AppState BEFORE showing windows, attaching watchers, or draining spooled events
            // so `app.try_state::<AppState>()` is immediately available everywhere during startup.
            app.manage(AppState {
                engine: Arc::clone(&engine),
                platform: Arc::clone(&platform),
                mobile_bridge: Arc::clone(&mobile_bridge),
                drawer_pinned: Arc::clone(&drawer_pinned),
                drawer_fullscreen: Arc::clone(&drawer_fullscreen),
                drawer_restore_bounds: Arc::clone(&drawer_restore_bounds),
                user_hid_pill: Arc::clone(&user_hid_pill),
                idle_stealth_until_active: Arc::clone(&idle_stealth_until_active),
                auto_hidden_fullscreen: Arc::clone(&auto_hidden_fullscreen),
                in_fullscreen_game: Arc::clone(&in_fullscreen_game),
                hotkeys_suspended_for_game: Arc::clone(&hotkeys_suspended_for_game),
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
                let init_fg_info = platform.get_foreground_window_info();
                let init_fs_game = settings.fullscreen_game_guard
                    && init_fg_info.as_ref().is_some_and(is_likely_fullscreen_game);
                if init_fs_game {
                    in_fullscreen_game.store(true, Ordering::SeqCst);
                    platform.set_fullscreen_game_active(true);
                }
                let hide_for_fs = init_fs_game
                    || (settings.hide_pill_in_fullscreen
                        && init_fg_info.as_ref().is_some_and(|fg| fg.is_fullscreen));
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
                let blur_hotkeys_suspended = Arc::clone(&hotkeys_suspended_for_game);
                drawer.on_window_event(move |event| match event {
                    WindowEvent::Focused(false) => {
                        if blur_recording.swap(false, Ordering::SeqCst)
                            && !blur_hotkeys_suspended.load(Ordering::SeqCst)
                        {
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
                        if st.in_fullscreen_game.load(Ordering::Relaxed)
                            && st.engine.get_settings().fullscreen_game_guard
                        {
                            return;
                        }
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
            if in_fullscreen_game.load(Ordering::SeqCst)
                && !hotkeys_suspended_for_game.swap(true, Ordering::SeqCst)
            {
                let _ = handle.global_shortcut().unregister_all();
            }

            // Push live session snapshots + dynamically morph pill & recolor tray icon on changes
            let emit_handle = handle.clone();
            let weak_engine = Arc::downgrade(&engine);
            let emit_platform = Arc::clone(&platform);
            let emit_stealth = Arc::clone(&idle_stealth_until_active);
            let emit_user_hid = Arc::clone(&user_hid_pill);
            let emit_fs_hid = Arc::clone(&auto_hidden_fullscreen);
            let emit_in_fs_game = Arc::clone(&in_fullscreen_game);
            engine.on_sessions_changed(Arc::new(move || {
                if let Some(eng) = weak_engine.upgrade() {
                    let counts = eng.summary_counts();
                    let fs_game_active = emit_in_fs_game.load(Ordering::Relaxed)
                        && eng.get_settings().fullscreen_game_guard;
                    // If booted silently via `--autostart` with 0 sessions, reveal pill non-actively
                    // as soon as the first AI session becomes active (unless shielded by Fullscreen Game Guard).
                    if !fs_game_active
                        && counts.total_active > 0
                        && emit_stealth.swap(false, Ordering::Relaxed)
                        && !emit_user_hid.load(Ordering::Relaxed)
                        && !emit_fs_hid.load(Ordering::Relaxed)
                    {
                        let cur_set = eng.get_settings();
                        let fg_info = emit_platform.get_foreground_window_info();
                        let hide_for_fs = (cur_set.fullscreen_game_guard
                            && fg_info.as_ref().is_some_and(is_likely_fullscreen_game))
                            || (cur_set.hide_pill_in_fullscreen
                                && fg_info.as_ref().is_some_and(|fg| fg.is_fullscreen));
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
                    if !fs_game_active {
                        sync_pill_window_bounds(&emit_handle, &eng, emit_platform.as_ref());
                    }
                    refresh_tray_appearance(&emit_handle, &eng);
                }
            }));

            // Drain any residual spooled events that landed during window setup after listeners attached
            if engine.drain_spooled_events() > 0 {
                refresh_tray_appearance(&handle, &engine);
            }

            // Focus-Aware Native Toast Router + Mobile Bridge on status transitions
            let toast_handle = handle.clone();
            let toast_engine = Arc::downgrade(&engine);
            let toast_platform = Arc::clone(&platform);
            let mob_transition = Arc::clone(&mobile_bridge);
            engine.on_status_transition(Arc::new(move |tr: &StatusTransitionEvent| {
                if let Some(eng) = toast_engine.upgrade() {
                    dispatch_status_toast(&toast_handle, &eng, toast_platform.as_ref(), tr);
                }
                mob_transition.notify_status_transition(tr);
            }));

            // Stale Nag Toast Router + Mobile Bridge
            let nag_handle = handle.clone();
            let nag_engine = Arc::downgrade(&engine);
            let nag_platform = Arc::clone(&platform);
            let mob_nag = Arc::clone(&mobile_bridge);
            engine.on_stale_nag(Arc::new(move |nag: &StaleNagEvent| {
                let _ = nag_handle.emit("sessions:stale_nag", nag);
                if let Some(eng) = nag_engine.upgrade() {
                    dispatch_nag_toast(&nag_handle, &eng, nag_platform.as_ref(), nag);
                }
                mob_nag.notify_stale_nag(nag);
            }));

            // Remote Approval Gate updates -> broadcast live pending approvals to Pill, Drawer & Mobile Bridge
            let appr_handle = handle.clone();
            let mob_appr = Arc::clone(&mobile_bridge);
            engine.on_approvals_changed(Arc::new(move |pending: &[PendingApprovalView]| {
                let _ = appr_handle.emit("approvals:updated", pending);
                for ap in pending {
                    mob_appr.notify_pending_approval(ap);
                }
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
            let fg_in_fs_game = Arc::clone(&in_fullscreen_game);
            let fg_hotkeys_suspended = Arc::clone(&hotkeys_suspended_for_game);
            let fg_hotkey_bindings = Arc::clone(&hotkey_bindings);
            let fg_hotkey_recording = Arc::clone(&hotkey_recording);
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
                // (1) Strict Fullscreen Game Guard (default ON) + optional fullscreen video auto-hide:
                // - Fullscreen games (exclusive D3D or borderless) immediately hide the pill (even if
                //   an alert was open), pause hover polling, and release global shortcuts so DirectX
                //   Independent Flip / MPO and in-game key combos (e.g. Shift+Alt+A) are never disrupted.
                // - Non-game fullscreen apps (browsers/videos) keep honoring `hide_pill_in_fullscreen`.
                if let Some(eng) = fg_engine.upgrade() {
                    let cur_settings = eng.get_settings();
                    let is_fs_game =
                        cur_settings.fullscreen_game_guard && is_likely_fullscreen_game(&fg);
                    let was_fs_game = fg_in_fs_game.swap(is_fs_game, Ordering::SeqCst);
                    if is_fs_game != was_fs_game {
                        fg_platform.set_fullscreen_game_active(is_fs_game);
                        if is_fs_game {
                            if !fg_hotkey_recording.load(Ordering::SeqCst)
                                && !fg_hotkeys_suspended.swap(true, Ordering::SeqCst)
                            {
                                let _ = fg_handle.global_shortcut().unregister_all();
                            }
                        } else if fg_hotkeys_suspended.swap(false, Ordering::SeqCst)
                            && !fg_hotkey_recording.load(Ordering::SeqCst)
                        {
                            restore_registered_hotkeys(&fg_handle, &fg_hotkey_bindings);
                        }
                    }

                    let should_hide_fs =
                        is_fs_game || (cur_settings.hide_pill_in_fullscreen && fg.is_fullscreen);
                    if let Some(pill) = fg_handle.get_webview_window("pill") {
                        if should_hide_fs {
                            if is_fs_game {
                                // Strictly shield fullscreen games even if a temporary island alert was open
                                fg_temp_reveal.store(false, Ordering::Relaxed);
                                if pill_is_visible(&pill, fg_platform.as_ref()) {
                                    fg_fs_hidden.store(true, Ordering::Relaxed);
                                    hide_pill_silently(&fg_handle, fg_platform.as_ref());
                                }
                            } else if pill_is_visible(&pill, fg_platform.as_ref())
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
            commands::cmd_get_ingest_status,
            commands::cmd_get_recent_events,
            commands::cmd_get_macos_permissions,
            commands::cmd_request_macos_accessibility,
            commands::cmd_open_macos_accessibility_settings,
            commands::cmd_copy_to_clipboard,
            commands::cmd_get_app_version,
            commands::cmd_check_for_updates,
            commands::cmd_open_release_url,
            commands::cmd_list_sessions,
            commands::cmd_get_summary_counts,
            commands::cmd_update_user_note,
            commands::cmd_set_pinned,
            commands::cmd_set_muted,
            commands::cmd_mark_read,
            commands::cmd_archive_session,
            commands::cmd_delete_session,
            commands::cmd_search_history,
            commands::cmd_export_handoff_markdown,
            commands::cmd_get_usage_report,
            commands::cmd_rescan_usage_logs,
            commands::cmd_get_workspace_git_diff,
            commands::cmd_get_file_diff_preview,
            commands::cmd_open_workspace_file,
            commands::cmd_get_llm_key_status,
            commands::cmd_set_llm_api_key,
            commands::cmd_clear_llm_api_key,
            commands::cmd_test_llm_connection,
            commands::cmd_refresh_memory_anchor,
            commands::cmd_generate_smart_handoff,
            commands::cmd_export_daily_digest,
            commands::cmd_set_hotkey_recording,
            commands::cmd_jump_to_session,
            commands::cmd_get_workspace_briefs,
            commands::cmd_synthesize_sessions,
            commands::cmd_export_multi_session_handoff,
            commands::cmd_list_recent_syntheses,
            commands::cmd_get_quick_reply_capabilities,
            commands::cmd_send_quick_reply,
            commands::cmd_cancel_quick_reply,
            commands::cmd_list_pending_approvals,
            commands::cmd_resolve_pending_approval,
            commands::cmd_get_session_transcript_tail,
            commands::cmd_get_quota_radar,
            commands::cmd_refresh_official_quota,
            commands::cmd_get_cursor_quota_token_status,
            commands::cmd_set_cursor_quota_token,
            commands::cmd_clear_cursor_quota_token,
            commands::cmd_get_mobile_status,
            commands::cmd_get_mobile_secret_status,
            commands::cmd_set_mobile_secret,
            commands::cmd_clear_mobile_secret,
            commands::cmd_generate_mobile_pairing_code,
            commands::cmd_unbind_mobile_feishu,
            commands::cmd_test_mobile_push,
            commands::cmd_get_settings,
            commands::cmd_update_settings,
            commands::cmd_get_autostart,
            commands::cmd_set_autostart,
            commands::cmd_set_drawer_pinned,
            commands::cmd_detect_agents,
            commands::cmd_list_hook_backups,
            commands::cmd_install_agent_hooks,
            commands::cmd_uninstall_agent_hooks,
            commands::cmd_list_community_presets,
            commands::cmd_enable_community_preset,
            commands::cmd_remove_custom_adapter,
            commands::cmd_reload_custom_adapters,
            commands::cmd_get_custom_adapters_dir,
            commands::cmd_toggle_drawer,
            commands::cmd_hide_drawer,
            commands::cmd_get_drawer_visible,
            commands::cmd_open_drawer_for_session,
            commands::cmd_get_drawer_fullscreen,
            commands::cmd_toggle_drawer_fullscreen,
            commands::cmd_set_drawer_size_preset,
            commands::cmd_hide_pill,
            commands::cmd_get_pill_visible,
            commands::cmd_toggle_pill,
            commands::cmd_instant_jump,
            commands::cmd_snap_pill_position,
            commands::cmd_start_pill_drag,
            commands::cmd_get_pill_dock_info,
            commands::cmd_set_pill_island_bounds,
            commands::cmd_restore_pill_resting_bounds,
            commands::cmd_set_pill_key_input,
            commands::cmd_save_pill_avatar,
            commands::cmd_load_pill_avatar,
            commands::cmd_clear_pill_avatar,
            commands::cmd_simulate_island_alert
        ])
        .build(tauri::generate_context!())
        .expect("error while building TrackA desktop application")
        .run(|app, event| {
            #[cfg(target_os = "macos")]
            if let RunEvent::Reopen { .. } = event {
                if let Some(st) = app.try_state::<AppState>() {
                    // Always replay any spooled events first
                    if st.engine.drain_spooled_events() > 0 {
                        refresh_tray_appearance(app, &st.engine);
                    }
                    // Belt-and-suspenders guard against legacy or third-party `open -g -a TrackA.app`
                    // hook auto-wakes: if `wake.lock` was touched within the last 10s, swallow the
                    // Reopen silently and NEVER pop open the full Drawer over the user's work!
                    if is_recent_wake_slot_in(st.engine.data_dir(), now_epoch_ms(), 10_000) {
                        clear_wake_slot_in(st.engine.data_dir());
                        return;
                    }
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

