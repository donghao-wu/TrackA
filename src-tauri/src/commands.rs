use crate::drawer_window::{
    anchor_floating_drawer, apply_drawer_fullscreen_bounds, clamp_drawer_size_to_monitor,
    hide_drawer_and_restore_focus, resolve_floating_drawer_physical_size, toggle_drawer_window,
};
use crate::hotkeys::{
    apply_global_hotkeys, execute_instant_jump, refresh_tray_hotkey_labels,
    restore_registered_hotkeys,
};
use crate::notifications::{
    refresh_tray_appearance, stage_stable_hook_binary, sync_launcher_config,
};
use crate::pill_window::{
    build_pill_dock_info, compute_pill_initial_bounds, desired_pill_physical_dims,
    hide_pill_silently, reposition_pill_for_style, show_pill_silently, snap_and_save_pill_explicit,
    sync_pill_window_bounds, toggle_pill_window,
};
use crate::state::{
    AppState, InstantJumpResult, IslandStageMode, IslandStageResponse, IslandTransitionPayload,
    MacosPermissionStatus, PillDockInfo, DEFAULT_DRAWER_LOGICAL_H, DEFAULT_DRAWER_LOGICAL_W,
    WIDE_DRAWER_LOGICAL_H, WIDE_DRAWER_LOGICAL_W,
};
use crate::window_coords::{
    native_window_handle, pill_is_visible, set_window_pos_coords, set_window_size_coords,
    window_coord_scale, window_outer_pos_coords, window_outer_size_coords,
};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_autostart::ManagerExt as AutostartExt;
use tauri_plugin_global_shortcut::GlobalShortcutExt;
use tracka_engine::{
    build_enriched_focus_target, check_latest_github_release, AppSettings, CommunityPresetStatus,
    DetectReport, HookBackupRecord, IngestStatsSnapshot, UpdateCheckResult,
};
use tracka_platform::{
    is_allowed_release_url, DockSide, FocusOutcome, IslandAnchorX, IslandAnchorY,
};
use tracka_protocol::{
    now_epoch_ms, AgentKind, ApprovalConfidence, ApprovalGateDecision, CommandRiskLevel,
    ContextSnapshot, CrossSessionSynthesis, EnvContext, GitDiffSnapshot, GoalSource, HostWindowRef,
    LlmKeyStatus, LlmTestResult, MemoryAnchor, MobileBridgeStatus, MobilePairingCode,
    MobileSecretStatus, MobileTestResult, PendingApprovalView, QuickReplyCapability,
    QuickReplyOutcome, QuickReplyStatusEvent, QuotaRadarSnapshot, RawHookEnvelope, SessionFlags,
    SessionRecord, SessionStatus, SessionSummaryCounts, TranscriptTailSnapshot, UsageReportPayload,
    WorkspaceBriefSnapshot,
};

#[tauri::command]
pub(crate) fn cmd_get_macos_permissions(state: State<'_, AppState>) -> MacosPermissionStatus {
    MacosPermissionStatus {
        is_macos: cfg!(target_os = "macos"),
        accessibility_trusted: state.platform.macos_accessibility_trusted(),
    }
}

#[tauri::command]
pub(crate) fn cmd_request_macos_accessibility(state: State<'_, AppState>) -> MacosPermissionStatus {
    let trusted = state.platform.request_macos_accessibility_prompt();
    MacosPermissionStatus {
        is_macos: cfg!(target_os = "macos"),
        accessibility_trusted: trusted,
    }
}

#[tauri::command]
pub(crate) fn cmd_open_macos_accessibility_settings(state: State<'_, AppState>) -> Result<bool, String> {
    state
        .platform
        .open_macos_accessibility_settings()
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub(crate) fn cmd_copy_to_clipboard(state: State<'_, AppState>, text: String) -> Result<bool, String> {
    state
        .platform
        .copy_text_to_clipboard(&text)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub(crate) fn cmd_get_app_version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

#[tauri::command]
pub(crate) async fn cmd_check_for_updates() -> Result<UpdateCheckResult, String> {
    tauri::async_runtime::spawn_blocking(move || {
        check_latest_github_release(env!("CARGO_PKG_VERSION"))
    })
    .await
    .map_err(|e| format!("检查更新任务异常: {e}"))
}

#[tauri::command]
pub(crate) fn cmd_open_release_url(
    state: State<'_, AppState>,
    url: String,
) -> Result<bool, String> {
    if !is_allowed_release_url(&url) {
        return Err("仅允许打开官方 TrackA GitHub Releases 页面或安装包链接".to_string());
    }
    state
        .platform
        .open_release_url(&url)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub(crate) fn cmd_get_ingest_status(state: State<'_, AppState>) -> IngestStatsSnapshot {
    state.engine.ingest_stats()
}

#[tauri::command]
pub(crate) fn cmd_get_recent_events(state: State<'_, AppState>) -> Vec<RawHookEnvelope> {
    state.engine.recent_raw_events()
}

#[tauri::command]
pub(crate) fn cmd_list_sessions(
    state: State<'_, AppState>,
    include_archived: Option<bool>,
) -> Vec<SessionRecord> {
    state
        .engine
        .list_sessions(include_archived.unwrap_or(false))
}

#[tauri::command]
pub(crate) fn cmd_get_summary_counts(state: State<'_, AppState>) -> SessionSummaryCounts {
    state.engine.summary_counts()
}

#[tauri::command]
pub(crate) fn cmd_update_user_note(
    state: State<'_, AppState>,
    session_id: String,
    note: Option<String>,
) -> Result<(), String> {
    state.engine.update_user_note(&session_id, note)
}

#[tauri::command]
pub(crate) fn cmd_set_pinned(
    state: State<'_, AppState>,
    session_id: String,
    pinned: bool,
) -> Result<(), String> {
    state.engine.set_pinned(&session_id, pinned)
}

#[tauri::command]
pub(crate) fn cmd_set_muted(
    state: State<'_, AppState>,
    session_id: String,
    muted: bool,
) -> Result<(), String> {
    state.engine.set_muted(&session_id, muted)
}

#[tauri::command]
pub(crate) fn cmd_mark_read(state: State<'_, AppState>, session_id: String) -> Result<(), String> {
    state.engine.mark_read(&session_id)
}

#[tauri::command]
pub(crate) fn cmd_archive_session(state: State<'_, AppState>, session_id: String) -> Result<(), String> {
    state.engine.archive_session(&session_id)
}

#[tauri::command]
pub(crate) fn cmd_delete_session(state: State<'_, AppState>, session_id: String) -> Result<(), String> {
    state.engine.delete_session(&session_id)
}

#[tauri::command]
pub(crate) fn cmd_search_history(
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
pub(crate) fn cmd_export_handoff_markdown(
    state: State<'_, AppState>,
    session_id: String,
) -> Result<String, String> {
    state.engine.export_handoff_markdown(&session_id)
}

#[tauri::command]
pub(crate) fn cmd_get_usage_report(
    state: State<'_, AppState>,
    days: Option<u32>,
    selected_day_start_ms: Option<i64>,
) -> UsageReportPayload {
    state
        .engine
        .get_usage_report_for_day(days.unwrap_or(1), selected_day_start_ms)
}

#[tauri::command]
pub(crate) async fn cmd_rescan_usage_logs(state: State<'_, AppState>) -> Result<usize, String> {
    let engine = Arc::clone(&state.engine);
    tauri::async_runtime::spawn_blocking(move || engine.rescan_local_usage_logs())
        .await
        .map_err(|e| format!("Token 日志重扫任务异常: {}", e))
}

#[tauri::command]
pub(crate) async fn cmd_get_workspace_git_diff(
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
pub(crate) async fn cmd_get_file_diff_preview(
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
pub(crate) fn cmd_open_workspace_file(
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
pub(crate) fn cmd_get_llm_key_status(state: State<'_, AppState>) -> LlmKeyStatus {
    state.engine.get_llm_key_status()
}

#[tauri::command]
pub(crate) fn cmd_set_llm_api_key(
    state: State<'_, AppState>,
    api_key: String,
) -> Result<LlmKeyStatus, String> {
    state.engine.set_llm_api_key(&api_key)
}

#[tauri::command]
pub(crate) fn cmd_clear_llm_api_key(state: State<'_, AppState>) -> Result<LlmKeyStatus, String> {
    state.engine.clear_llm_api_key()
}

#[tauri::command]
pub(crate) async fn cmd_test_llm_connection(state: State<'_, AppState>) -> Result<LlmTestResult, String> {
    let engine = Arc::clone(&state.engine);
    tauri::async_runtime::spawn_blocking(move || engine.test_llm_connection())
        .await
        .map_err(|e| format!("模型连通性测试任务异常: {}", e))
}

#[tauri::command]
pub(crate) async fn cmd_refresh_memory_anchor(
    state: State<'_, AppState>,
    session_id: String,
) -> Result<MemoryAnchor, String> {
    let engine = Arc::clone(&state.engine);
    tauri::async_runtime::spawn_blocking(move || engine.refresh_memory_anchor(&session_id))
        .await
        .map_err(|e| format!("记忆锚点提炼任务异常: {}", e))?
}

#[tauri::command]
pub(crate) async fn cmd_generate_smart_handoff(
    state: State<'_, AppState>,
    session_id: String,
) -> Result<String, String> {
    let engine = Arc::clone(&state.engine);
    tauri::async_runtime::spawn_blocking(move || engine.generate_smart_handoff(&session_id))
        .await
        .map_err(|e| format!("智能接力压缩任务异常: {}", e))?
}

#[tauri::command]
pub(crate) async fn cmd_export_daily_digest(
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
pub(crate) fn cmd_set_hotkey_recording(app: AppHandle, state: State<'_, AppState>, recording: bool) {
    if recording {
        if !state.hotkey_recording.swap(true, Ordering::SeqCst) {
            let _ = app.global_shortcut().unregister_all();
        }
    } else if state.hotkey_recording.swap(false, Ordering::SeqCst)
        && !state.hotkeys_suspended_for_game.load(Ordering::SeqCst)
    {
        restore_registered_hotkeys(&app, &state.hotkey_bindings);
    }
}

#[tauri::command]
pub(crate) async fn cmd_jump_to_session(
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
pub(crate) async fn cmd_get_workspace_briefs(
    state: State<'_, AppState>,
) -> Result<Vec<WorkspaceBriefSnapshot>, String> {
    let engine = Arc::clone(&state.engine);
    tauri::async_runtime::spawn_blocking(move || engine.get_workspace_briefs())
        .await
        .map_err(|e| format!("工作区态势计算异常: {}", e))
}

#[tauri::command]
pub(crate) async fn cmd_synthesize_sessions(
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
pub(crate) async fn cmd_export_multi_session_handoff(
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
pub(crate) fn cmd_list_recent_syntheses(
    state: State<'_, AppState>,
    limit: Option<usize>,
) -> Vec<CrossSessionSynthesis> {
    state.engine.list_recent_syntheses(limit.unwrap_or(10))
}

#[tauri::command]
pub(crate) fn cmd_get_quick_reply_capabilities(
    state: State<'_, AppState>,
    session_id: String,
) -> Result<QuickReplyCapability, String> {
    state.engine.get_quick_reply_capabilities(&session_id)
}

#[tauri::command]
pub(crate) async fn cmd_send_quick_reply(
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
    if will_focus_window {
        if let Some(pill) = app.get_webview_window("pill") {
            if let Some(handle) = native_window_handle(&pill) {
                let _ = state.platform.set_pill_key_input_enabled(handle, false);
            }
        }
        if !state.drawer_pinned.load(Ordering::Relaxed) {
            if let Some(drawer) = app.get_webview_window("drawer") {
                let _ = drawer.hide();
                let _ = app.emit("drawer:visibility_changed", false);
            }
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
pub(crate) fn cmd_cancel_quick_reply(state: State<'_, AppState>, session_id: String) -> bool {
    state.engine.cancel_quick_reply(&session_id)
}

#[tauri::command]
pub(crate) fn cmd_list_pending_approvals(state: State<'_, AppState>) -> Vec<PendingApprovalView> {
    state.engine.list_pending_approvals()
}

#[tauri::command]
pub(crate) fn cmd_resolve_pending_approval(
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
pub(crate) fn cmd_get_quota_radar(
    state: State<'_, AppState>,
) -> Result<QuotaRadarSnapshot, String> {
    state.engine.get_quota_radar()
}

#[tauri::command]
pub(crate) async fn cmd_refresh_official_quota(
    state: State<'_, AppState>,
    force: Option<bool>,
) -> Result<QuotaRadarSnapshot, String> {
    let engine = Arc::clone(&state.engine);
    let force_flag = force.unwrap_or(false);
    tauri::async_runtime::spawn_blocking(move || engine.refresh_official_quota(force_flag))
        .await
        .map_err(|e| format!("同步官方额度异常: {e}"))?
}

#[tauri::command]
pub(crate) fn cmd_get_cursor_quota_token_status(state: State<'_, AppState>) -> LlmKeyStatus {
    state.engine.get_cursor_quota_token_status()
}

#[tauri::command]
pub(crate) fn cmd_set_cursor_quota_token(
    state: State<'_, AppState>,
    token: String,
) -> Result<LlmKeyStatus, String> {
    state.engine.set_cursor_quota_token(&token)
}

#[tauri::command]
pub(crate) fn cmd_clear_cursor_quota_token(
    state: State<'_, AppState>,
) -> Result<LlmKeyStatus, String> {
    state.engine.clear_cursor_quota_token()
}

#[tauri::command]
pub(crate) fn cmd_get_session_transcript_tail(
    state: State<'_, AppState>,
    session_id: String,
    max_turns: Option<usize>,
) -> Result<TranscriptTailSnapshot, String> {
    state
        .engine
        .get_session_transcript_tail(&session_id, max_turns.unwrap_or(4))
}

#[tauri::command]
pub(crate) fn cmd_get_mobile_status(state: State<'_, AppState>) -> MobileBridgeStatus {
    state.mobile_bridge.status()
}

#[tauri::command]
pub(crate) fn cmd_get_mobile_secret_status(state: State<'_, AppState>) -> MobileSecretStatus {
    state.engine.get_mobile_secret_status()
}

#[tauri::command]
pub(crate) fn cmd_set_mobile_secret(
    state: State<'_, AppState>,
    slot: String,
    secret: String,
) -> Result<MobileSecretStatus, String> {
    let status = state.engine.set_mobile_secret(&slot, &secret)?;
    state.mobile_bridge.on_settings_updated();
    Ok(status)
}

#[tauri::command]
pub(crate) fn cmd_clear_mobile_secret(
    state: State<'_, AppState>,
    slot: String,
) -> Result<MobileSecretStatus, String> {
    let status = state.engine.clear_mobile_secret(&slot)?;
    state.mobile_bridge.on_settings_updated();
    Ok(status)
}

#[tauri::command]
pub(crate) fn cmd_generate_mobile_pairing_code(state: State<'_, AppState>) -> MobilePairingCode {
    state.mobile_bridge.generate_pairing_code()
}

#[tauri::command]
pub(crate) fn cmd_unbind_mobile_feishu(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<AppSettings, String> {
    let saved = state.engine.unbind_mobile_feishu_owner()?;
    state.mobile_bridge.on_settings_updated();
    let _ = app.emit("settings:updated", &saved);
    Ok(saved)
}

#[tauri::command]
pub(crate) async fn cmd_test_mobile_push(
    state: State<'_, AppState>,
    channel: String,
) -> Result<MobileTestResult, String> {
    let bridge = Arc::clone(&state.mobile_bridge);
    tauri::async_runtime::spawn_blocking(move || bridge.send_test_push(&channel))
        .await
        .map_err(|e| format!("移动端测试推送执行异常: {e}"))
}

#[tauri::command]
pub(crate) fn cmd_get_settings(state: State<'_, AppState>) -> AppSettings {
    state.engine.get_settings()
}

#[tauri::command]
pub(crate) fn cmd_update_settings(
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
        mobile_feishu_bound_open_id: prev.mobile_feishu_bound_open_id.clone(),
        mobile_feishu_bound_chat_id: prev.mobile_feishu_bound_chat_id.clone(),
        ..settings
    };
    merged.sanitize_appearance();
    if let Err(err) = merged
        .validate_and_normalize_hotkeys()
        .and_then(|()| merged.validate_llm_settings())
        .and_then(|()| merged.validate_mobile_settings())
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

    // Restore pill visibility / hotkeys when fullscreen protection toggles off while hidden
    let pill_currently_hidden = app
        .get_webview_window("pill")
        .map(|p| !pill_is_visible(&p, state.platform.as_ref()))
        .unwrap_or(false);
    let disabled_game_guard = prev.fullscreen_game_guard && !saved.fullscreen_game_guard;
    if disabled_game_guard {
        state.in_fullscreen_game.store(false, Ordering::SeqCst);
        state.platform.set_fullscreen_game_active(false);
        if state.hotkeys_suspended_for_game.swap(false, Ordering::SeqCst)
            && !state.hotkey_recording.load(Ordering::SeqCst)
        {
            restore_registered_hotkeys(&app, &state.hotkey_bindings);
        }
    }
    let released_fs_hide = (prev.hide_pill_in_fullscreen && !saved.hide_pill_in_fullscreen)
        || (disabled_game_guard && state.auto_hidden_fullscreen.swap(false, Ordering::Relaxed));
    if released_fs_hide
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
    let mobile_changed = prev.mobile_bridge_enabled != saved.mobile_bridge_enabled
        || prev.mobile_feishu_enabled != saved.mobile_feishu_enabled
        || prev.mobile_feishu_domain != saved.mobile_feishu_domain
        || prev.mobile_feishu_app_id != saved.mobile_feishu_app_id;
    if mobile_changed {
        state.mobile_bridge.on_settings_updated();
    }
    let _ = app.emit("settings:updated", &saved);
    refresh_tray_appearance(&app, &state.engine);
    Ok(saved)
}

#[tauri::command]
pub(crate) fn cmd_get_autostart(app: AppHandle) -> bool {
    app.autolaunch().is_enabled().unwrap_or(false)
}

#[tauri::command]
pub(crate) fn cmd_set_autostart(app: AppHandle, enabled: bool) -> Result<bool, String> {
    let mgr = app.autolaunch();
    if enabled {
        mgr.enable().map_err(|e| e.to_string())?;
    } else {
        mgr.disable().map_err(|e| e.to_string())?;
    }
    Ok(mgr.is_enabled().unwrap_or(enabled))
}

#[tauri::command]
pub(crate) fn cmd_set_drawer_pinned(state: State<'_, AppState>, pinned: bool) {
    state.drawer_pinned.store(pinned, Ordering::Relaxed);
}

#[tauri::command]
pub(crate) fn cmd_detect_agents(state: State<'_, AppState>) -> Vec<DetectReport> {
    state.engine.detect_agents()
}

#[tauri::command]
pub(crate) fn cmd_list_hook_backups(state: State<'_, AppState>) -> Vec<HookBackupRecord> {
    state.engine.list_hook_backups()
}

#[tauri::command]
pub(crate) fn cmd_install_agent_hooks(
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
pub(crate) fn cmd_uninstall_agent_hooks(
    state: State<'_, AppState>,
    agent: String,
    env: Option<String>,
) -> Result<DetectReport, String> {
    let kind = AgentKind::from_cli_str(&agent);
    let env_ctx = EnvContext::from_cli_opt(env.as_deref());
    state.engine.uninstall_agent_hooks_in_env(&kind, &env_ctx)
}

#[tauri::command]
pub(crate) fn cmd_list_community_presets(state: State<'_, AppState>) -> Vec<CommunityPresetStatus> {
    state.engine.list_community_presets()
}

#[tauri::command]
pub(crate) fn cmd_enable_community_preset(
    state: State<'_, AppState>,
    preset_id: String,
) -> Result<DetectReport, String> {
    state.engine.enable_community_preset(&preset_id)
}

#[tauri::command]
pub(crate) fn cmd_remove_custom_adapter(
    state: State<'_, AppState>,
    adapter_id: String,
) -> Result<(), String> {
    state.engine.remove_custom_adapter(&adapter_id)
}

#[tauri::command]
pub(crate) fn cmd_reload_custom_adapters(state: State<'_, AppState>) -> usize {
    state.engine.reload_custom_adapters()
}

#[tauri::command]
pub(crate) fn cmd_get_custom_adapters_dir(state: State<'_, AppState>) -> String {
    state
        .engine
        .adapters_dir()
        .to_string_lossy()
        .replace('\\', "/")
}

#[tauri::command]
pub(crate) fn cmd_toggle_drawer(app: AppHandle, state: State<'_, AppState>) {
    toggle_drawer_window(&app, state.platform.as_ref());
}


#[tauri::command]
pub(crate) fn cmd_hide_drawer(app: AppHandle) {
    hide_drawer_and_restore_focus(&app);
}

#[tauri::command]
pub(crate) fn cmd_get_drawer_visible(app: AppHandle) -> bool {
    app.get_webview_window("drawer")
        .and_then(|d| d.is_visible().ok())
        .unwrap_or(false)
}

#[tauri::command]
pub(crate) fn cmd_open_drawer_for_session(app: AppHandle, state: State<'_, AppState>, session_id: String) {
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
pub(crate) fn cmd_save_pill_avatar(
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
pub(crate) fn cmd_load_pill_avatar(state: State<'_, AppState>) -> Option<String> {
    state.engine.load_custom_pill_avatar()
}

#[tauri::command]
pub(crate) fn cmd_clear_pill_avatar(app: AppHandle, state: State<'_, AppState>) -> Result<AppSettings, String> {
    let saved = state.engine.clear_custom_pill_avatar()?;
    let _ = app.emit("settings:updated", &saved);
    let _ = app.emit("pill:avatar_updated", Option::<String>::None);
    Ok(saved)
}


#[tauri::command]
pub(crate) fn cmd_get_pill_dock_info(state: State<'_, AppState>) -> PillDockInfo {
    let settings = state.engine.get_settings();
    let docked_side = state
        .island_state
        .lock()
        .ok()
        .and_then(|g| g.docked_side);
    build_pill_dock_info(&settings.pill_style, docked_side, state.platform.as_ref())
}

#[tauri::command]
pub(crate) fn cmd_set_pill_island_bounds(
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
    if state.in_fullscreen_game.load(Ordering::Relaxed)
        && state.engine.get_settings().fullscreen_game_guard
    {
        return Err("全屏游戏防卡顿免打扰生效中".to_string());
    }
    let Some(pill) = app.get_webview_window("pill") else {
        return Err("未找到胶囊窗口".to_string());
    };
    // Hardware cursor verification gate: physically prevent ghost hover-peek / edge-expanded
    // popups whenever the real OS pointer is not resting unoccluded inside the visible pill.
    if matches!(mode, IslandStageMode::Peek | IslandStageMode::EdgeExpanded) {
        if let Some(handle) = native_window_handle(&pill) {
            if state.platform.is_cursor_inside_pill(handle) == Some(false) {
                return Err("指针已移出胶囊区域".to_string());
            }
        }
    }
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
    if let Ok(mut guard) = state.island_state.lock() {
        guard.active_anchor = Some((geo.anchor_x, geo.anchor_y));
        guard.suppress_move_save_until = Some(Instant::now() + Duration::from_millis(650));
    }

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
pub(crate) fn cmd_restore_pill_resting_bounds(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<IslandStageResponse, String> {
    let Some(pill) = app.get_webview_window("pill") else {
        return Err("未找到胶囊窗口".to_string());
    };
    if let Some(handle) = native_window_handle(&pill) {
        let _ = state.platform.set_pill_key_input_enabled(handle, false);
    }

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
        guard.active_anchor = None;
        guard.mode = IslandStageMode::Resting;
        guard.suppress_move_save_until = Some(Instant::now() + Duration::from_millis(650));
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
pub(crate) fn cmd_set_pill_key_input(
    app: AppHandle,
    state: State<'_, AppState>,
    enabled: bool,
) -> Result<(), String> {
    if let Some(pill) = app.get_webview_window("pill") {
        if let Some(handle) = native_window_handle(&pill) {
            state
                .platform
                .set_pill_key_input_enabled(handle, enabled)
                .map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

#[tauri::command]
pub(crate) fn cmd_simulate_island_alert(app: AppHandle, state: State<'_, AppState>, kind: Option<String>) {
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
pub(crate) fn cmd_get_drawer_fullscreen(state: State<'_, AppState>) -> bool {
    state.drawer_fullscreen.load(Ordering::Relaxed)
}

#[tauri::command]
pub(crate) fn cmd_toggle_drawer_fullscreen(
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
pub(crate) fn cmd_set_drawer_size_preset(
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
pub(crate) fn cmd_hide_pill(app: AppHandle, state: State<'_, AppState>) {
    state.user_hid_pill.store(true, Ordering::Relaxed);
    state.temp_island_reveal.store(false, Ordering::Relaxed);
    hide_pill_silently(&app, state.platform.as_ref());
}

#[tauri::command]
pub(crate) fn cmd_get_pill_visible(app: AppHandle, state: State<'_, AppState>) -> bool {
    app.get_webview_window("pill")
        .map(|p| pill_is_visible(&p, state.platform.as_ref()))
        .unwrap_or(false)
}

#[tauri::command]
pub(crate) fn cmd_toggle_pill(app: AppHandle, state: State<'_, AppState>) -> bool {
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
pub(crate) fn cmd_instant_jump(app: AppHandle, state: State<'_, AppState>) -> InstantJumpResult {
    execute_instant_jump(&app, &state)
}

#[tauri::command]
pub(crate) fn cmd_snap_pill_position(app: AppHandle, state: State<'_, AppState>) {
    snap_and_save_pill_explicit(&app, &state.engine, state.platform.as_ref());
}

#[tauri::command]
pub(crate) async fn cmd_start_pill_drag(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<bool, String> {
    let Some(pill) = app.get_webview_window("pill") else {
        return Ok(false);
    };
    let Some(handle) = native_window_handle(&pill) else {
        return Ok(false);
    };
    let platform = Arc::clone(&state.platform);
    let engine = Arc::clone(&state.engine);
    let island_state = Arc::clone(&state.island_state);
    let app_clone = app.clone();

    tauri::async_runtime::spawn_blocking(move || {
        if let Ok(mut guard) = island_state.lock() {
            guard.is_dragging = true;
        }
        let handled = platform.drag_non_activating_pill(handle).unwrap_or(false);
        if let Ok(mut guard) = island_state.lock() {
            guard.is_dragging = false;
        }
        if handled {
            snap_and_save_pill_explicit(&app_clone, &engine, platform.as_ref());
        }
        Ok(handled)
    })
    .await
    .map_err(|e| format!("胶囊拖拽异常: {e}"))?
}

