pub mod geometry;
pub mod matching;
#[cfg(windows)]
mod windows_impl;
#[cfg(windows)]
mod windows_uia;
#[cfg(target_os = "macos")]
mod macos_impl;
pub mod vault;

pub use geometry::{
    clamp_rect_to_monitors, compute_drawer_anchor_in_monitors, compute_edge_dock_rect,
    compute_island_stage_rect, compute_morphed_pill_rect, compute_notch_island_rect,
    compute_notch_island_rect_with_notch, DockSide, HardwareNotchGeometry, IslandAnchorX,
    IslandAnchorY, IslandStageGeometry, MonitorRect,
};
pub use matching::{
    build_uia_search_needle, classify_ide_ui_zone, classify_session_label_match,
    foreground_matches_session, foreground_matches_session_ex, is_allowed_deep_link_uri,
    is_allowed_release_url, is_cursor_agents_window_title, is_in_left_sidebar_column,
    is_likely_fullscreen_game, is_terminal_exe,
    parse_valid_terminal_pane, score_terminal_tab_title, score_window_candidate,
    select_best_session_ui_candidate, select_unique_session_match, IdeUiZone,
    SessionUiCandidate, WindowCandidate,
};
#[cfg(target_os = "macos")]
pub(crate) use matching::{is_integrated_terminal_ide, normalize_app_identity};
pub use vault::{
    create_credential_vault, mask_api_key, CredentialVault, MemoryVault,
    CURSOR_SESSION_COOKIE_SLOT, LLM_API_KEY_SLOT, MOBILE_FEISHU_SECRET_SLOT,
    MOBILE_WEBHOOK_SECRET_SLOT,
};

use serde::{Deserialize, Serialize};
use std::sync::Arc;
use thiserror::Error;
use tracka_protocol::HostWindowRef;

#[derive(Debug, Error)]
pub enum PlatformError {
    #[error("OS window operation failed: {0}")]
    WindowOp(String),
    #[error("Target window not found")]
    NotFound,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ForegroundInfo {
    pub hwnd: usize,
    pub process_id: u32,
    pub app_name: String,
    pub window_title: String,
    pub is_fullscreen: bool,
    /// True when Windows reports `QUNS_RUNNING_D3D_FULL_SCREEN` (exclusive Direct3D game).
    #[serde(default)]
    pub is_exclusive_fullscreen: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FocusOutcome {
    FocusedExactSession,
    FocusedExactWindow,
    OpenedViaDeepLink,
    FocusedFallbackProcessWindow,
    NotFound,
}


#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct NativeHoverEvent {
    pub hovered: bool,
    pub x: f64,
    pub y: f64,
}

pub type ForegroundCallback = Arc<dyn Fn(ForegroundInfo) + Send + Sync + 'static>;
pub type MonitorChangeCallback = Arc<dyn Fn(Vec<MonitorRect>) + Send + Sync + 'static>;
pub type NativeHoverCallback = Arc<dyn Fn(&'static str, NativeHoverEvent) + Send + Sync + 'static>;


/// OS native windowing, foreground hook, and multi-monitor safety abstraction.
pub trait PlatformBridge: Send + Sync {
    fn configure_non_activating_pill(&self, raw_window_handle: usize) -> Result<(), PlatformError>;
    /// Strips OS DWM window borders / system backdrops and preserves per-pixel alpha transparency
    /// for custom-shaped transparent HUD windows (`pill` and `drawer`).
    fn configure_transparent_undecorated_window(
        &self,
        _raw_window_handle: usize,
    ) -> Result<(), PlatformError> {
        Ok(())
    }
    fn show_non_activating_pill(
        &self,
        raw_window_handle: usize,
        x: i32,
        y: i32,
    ) -> Result<(), PlatformError> {
        let _ = (x, y);
        self.configure_non_activating_pill(raw_window_handle)
    }
    fn move_non_activating_pill(
        &self,
        _raw_window_handle: usize,
        _x: i32,
        _y: i32,
    ) -> Result<(), PlatformError> {
        Ok(())
    }
    fn resize_and_move_non_activating_pill(
        &self,
        _raw_window_handle: usize,
        _x: i32,
        _y: i32,
        _width: u32,
        _height: u32,
    ) -> Result<(), PlatformError> {
        Ok(())
    }
    fn hide_pill_window(&self, _raw_window_handle: usize) -> Result<(), PlatformError> {
        Ok(())
    }
    /// Temporarily enables or disables keyboard focus routing into the non-activating pill window
    /// (used on macOS `NSPanel` only while an inline Dynamic Island text input is open).
    fn set_pill_key_input_enabled(
        &self,
        _raw_window_handle: usize,
        _enabled: bool,
    ) -> Result<(), PlatformError> {
        Ok(())
    }
    /// Runs a synchronous non-activating mouse-drag loop until the primary mouse button is released.
    /// Returns `Ok(true)` when handled natively (macOS 125Hz CoreGraphics loop, avoiding `NSApp.currentEvent`
    /// async XPC drops on `NonactivatingPanel`), or `Ok(false)` to use Tauri's native window drag.
    fn drag_non_activating_pill(&self, _raw_window_handle: usize) -> Result<bool, PlatformError> {
        Ok(false)
    }
    /// Hardware-verified check of whether the live OS cursor is currently resting unoccluded inside
    /// the pill window with no mouse buttons pressed (used to physically prevent ghost hover-peek popups).
    /// Returns `None` on platforms without an out-of-band cursor verifier.
    fn is_cursor_inside_pill(&self, _raw_window_handle: usize) -> Option<bool> {
        None
    }
    /// Shows and focuses the drawer window on the current Space without triggering an OS Space switch
    /// (returns `Ok(true)` when handled natively, e.g. macOS Nonactivating NSPanel).
    fn show_and_focus_drawer(&self, _raw_window_handle: usize) -> Result<bool, PlatformError> {
        Ok(false)
    }
    fn is_window_visible(&self, _raw_window_handle: usize) -> bool {
        true
    }
    fn get_foreground_window_info(&self) -> Option<ForegroundInfo>;
    fn start_foreground_watcher(&self, callback: ForegroundCallback) -> Result<(), PlatformError>;
    fn start_monitor_watcher(&self, _callback: MonitorChangeCallback) -> Result<(), PlatformError> {
        Ok(())
    }
    /// Starts a lightweight OS cursor hover bridge for non-activating floating panels
    /// (macOS `NSPanel` where AppKit/WebKit suppresses `mouseMoved` while `!NSApp.isActive`).
    fn start_native_hover_watcher(&self, _callback: NativeHoverCallback) -> Result<(), PlatformError> {
        Ok(())
    }
    fn focus_session_window(&self, target: &HostWindowRef) -> Result<FocusOutcome, PlatformError>;
    fn focus_foreground_window(&self, _target: &ForegroundInfo) -> Result<bool, PlatformError> {
        Ok(false)
    }
    fn open_deep_link(&self, _uri: &str) -> Result<bool, PlatformError> {
        Ok(false)
    }
    fn open_release_url(&self, _url: &str) -> Result<bool, PlatformError> {
        Ok(false)
    }
    fn monitor_work_rects(&self) -> Vec<MonitorRect>;

    /// Returns the effective DPI scale factor (`dpi / 96.0`) of the monitor containing `(x, y)`
    /// in physical coordinates (used on Windows mixed-DPI multi-monitor setups before moving a window).
    fn scale_factor_for_point(&self, _x: i32, _y: i32) -> Option<f64> {
        None
    }

    /// Detects the primary display's physical camera notch (macOS 12+ `NSScreen.safeAreaInsets`).
    /// Returns `None` on non-notched screens and non-macOS platforms.
    fn primary_hardware_notch(&self) -> Option<HardwareNotchGeometry> {
        None
    }

    /// Returns the OS desktop/session surface name when detectable (e.g. `"Default"` on Windows).
    fn current_desktop_name(&self) -> Option<String> {
        None
    }

    /// Returns whether macOS Accessibility permission is granted (always `true` on non-macOS).
    fn macos_accessibility_trusted(&self) -> bool {
        true
    }

    /// Triggers the native macOS Accessibility prompt if not yet granted (no-op returning `true` on non-macOS).
    fn request_macos_accessibility_prompt(&self) -> bool {
        true
    }

    /// Opens macOS System Settings -> Privacy & Security -> Accessibility.
    fn open_macos_accessibility_settings(&self) -> Result<bool, PlatformError> {
        Ok(false)
    }

    /// Native OS clipboard write fallback (e.g. `/usr/bin/pbcopy` on macOS when WKWebView blocks async clipboard).
    fn copy_text_to_clipboard(&self, _text: &str) -> Result<bool, PlatformError> {
        Ok(false)
    }

    /// Safely sends Ctrl+V (Windows) / Cmd+V (macOS) ONLY after verifying the active foreground
    /// window matches `expected_host_app` or `expected_hwnd`. Never sends Enter.
    fn send_paste_shortcut_if_foreground(
        &self,
        _expected_host_app: Option<&str>,
        _expected_hwnd: Option<usize>,
    ) -> Result<bool, PlatformError> {
        Ok(false)
    }

    fn clamp_to_visible_monitors(&self, x: i32, y: i32, w: u32, h: u32) -> (i32, i32) {
        let monitors = self.monitor_work_rects();
        clamp_rect_to_monitors(&monitors, x, y, w, h)
    }

    fn compute_morphed_pill_pos(
        &self,
        cur_x: i32,
        cur_y: i32,
        cur_w: u32,
        cur_h: u32,
        target_w: u32,
        target_h: u32,
    ) -> (i32, i32) {
        let monitors = self.monitor_work_rects();
        compute_morphed_pill_rect(&monitors, cur_x, cur_y, cur_w, cur_h, target_w, target_h)
    }

    fn compute_drawer_anchor(
        &self,
        pill_x: i32,
        pill_y: i32,
        pill_w: u32,
        pill_h: u32,
        drawer_w: u32,
        drawer_h: u32,
    ) -> (i32, i32) {
        let monitors = self.monitor_work_rects();
        compute_drawer_anchor_in_monitors(
            &monitors, pill_x, pill_y, pill_w, pill_h, drawer_w, drawer_h,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn compute_island_stage(
        &self,
        resting_x: i32,
        resting_y: i32,
        resting_w: u32,
        resting_h: u32,
        target_w: u32,
        target_h: u32,
        force_center: bool,
        allow_flush_edge: bool,
    ) -> IslandStageGeometry {
        let monitors = self.monitor_work_rects();
        compute_island_stage_rect(
            &monitors,
            resting_x,
            resting_y,
            resting_w,
            resting_h,
            target_w,
            target_h,
            force_center,
            allow_flush_edge,
        )
    }

    fn compute_edge_dock(
        &self,
        cur_x: i32,
        cur_y: i32,
        w: u32,
        h: u32,
        preferred_side: Option<DockSide>,
    ) -> (i32, i32, DockSide) {
        let monitors = self.monitor_work_rects();
        compute_edge_dock_rect(&monitors, cur_x, cur_y, w, h, preferred_side)
    }

    fn compute_notch_island(&self, w: u32, h: u32) -> (i32, i32) {
        let monitors = self.monitor_work_rects();
        let notch = self.primary_hardware_notch();
        compute_notch_island_rect_with_notch(&monitors, w, h, notch)
    }

    /// Returns seconds elapsed since the last OS keyboard/mouse input (for opt-in AFK mobile push).
    fn user_idle_secs(&self) -> Option<u64> {
        None
    }

    /// Notifies platform background helpers (e.g. Win32 hover bridge) whether a fullscreen game
    /// is currently protected by Fullscreen Game Guard so hover polling pauses with zero overhead.
    fn set_fullscreen_game_active(&self, _active: bool) {}
}

#[derive(Debug, Default)]
pub struct NoopPlatformBridge;

impl PlatformBridge for NoopPlatformBridge {
    fn configure_non_activating_pill(
        &self,
        _raw_window_handle: usize,
    ) -> Result<(), PlatformError> {
        Ok(())
    }

    fn get_foreground_window_info(&self) -> Option<ForegroundInfo> {
        None
    }

    fn start_foreground_watcher(
        &self,
        _callback: ForegroundCallback,
    ) -> Result<(), PlatformError> {
        Ok(())
    }

    fn focus_session_window(&self, _target: &HostWindowRef) -> Result<FocusOutcome, PlatformError> {
        Ok(FocusOutcome::NotFound)
    }

    fn monitor_work_rects(&self) -> Vec<MonitorRect> {
        Vec::new()
    }
}

pub fn create_platform_bridge() -> Arc<dyn PlatformBridge> {
    #[cfg(windows)]
    {
        Arc::new(windows_impl::Win32PlatformBridge::default())
    }
    #[cfg(target_os = "macos")]
    {
        Arc::new(macos_impl::MacosPlatformBridge::default())
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        Arc::new(NoopPlatformBridge)
    }
}
