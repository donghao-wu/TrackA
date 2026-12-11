use crate::state::{AppState, HotkeyAction, InstantJumpResult, TrayHotkeyItems};
use std::str::FromStr;
use std::sync::atomic::Ordering;
use std::sync::{Mutex, RwLock};
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut};
use tracka_engine::{build_enriched_focus_target, AppSettings, InstantJumpDecision};
use tracka_platform::FocusOutcome;
use tracka_protocol::now_epoch_ms;

pub(crate) fn format_hotkey_for_os_label(hotkey: &str) -> String {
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

pub(crate) fn format_tray_hotkey_label(base: &str, hotkey: &str) -> String {
    let formatted = format_hotkey_for_os_label(hotkey);
    if formatted.is_empty() {
        base.to_string()
    } else {
        format!("{} ({})", base, formatted)
    }
}

pub(crate) fn refresh_tray_hotkey_labels(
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

pub(crate) fn restore_registered_hotkeys(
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

pub(crate) fn parse_desired_hotkeys(settings: &AppSettings) -> Result<Vec<(Shortcut, HotkeyAction, String)>, String> {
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
pub(crate) fn apply_global_hotkeys_startup(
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

pub(crate) fn apply_global_hotkeys(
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

pub(crate) fn execute_instant_jump(app: &AppHandle, state: &AppState) -> InstantJumpResult {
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

