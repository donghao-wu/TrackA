#[cfg(windows)]
mod windows_impl;
#[cfg(target_os = "macos")]
mod macos_impl;
pub mod vault;

pub use vault::{
    create_credential_vault, mask_api_key, CredentialVault, MemoryVault, LLM_API_KEY_SLOT,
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
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FocusOutcome {
    FocusedExactWindow,
    OpenedViaDeepLink,
    FocusedFallbackProcessWindow,
    NotFound,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonitorRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    pub is_primary: bool,
}

impl MonitorRect {
    pub fn width(&self) -> i32 {
        (self.right - self.left).max(1)
    }

    pub fn height(&self) -> i32 {
        (self.bottom - self.top).max(1)
    }

    pub fn contains_point(&self, px: i32, py: i32) -> bool {
        px >= self.left && px < self.right && py >= self.top && py < self.bottom
    }

    pub fn squared_distance_to_point(&self, px: i32, py: i32) -> i64 {
        let dx = if px < self.left {
            (self.left - px) as i64
        } else if px > self.right {
            (px - self.right) as i64
        } else {
            0
        };
        let dy = if py < self.top {
            (self.top - py) as i64
        } else if py > self.bottom {
            (py - self.bottom) as i64
        } else {
            0
        };
        dx * dx + dy * dy
    }
}

pub type ForegroundCallback = Arc<dyn Fn(ForegroundInfo) + Send + Sync + 'static>;
pub type MonitorChangeCallback = Arc<dyn Fn(Vec<MonitorRect>) + Send + Sync + 'static>;

/// Pure monitor clamping logic: pulls off-screen coordinates back into the nearest/primary monitor work area.
pub fn clamp_rect_to_monitors(
    monitors: &[MonitorRect],
    x: i32,
    y: i32,
    w: u32,
    h: u32,
) -> (i32, i32) {
    if monitors.is_empty() {
        return (x.max(16), y.max(16));
    }
    let cx = x + (w as i32) / 2;
    let cy = y + (h as i32) / 2;
    let target = monitors
        .iter()
        .find(|m| m.contains_point(cx, cy))
        .or_else(|| {
            monitors
                .iter()
                .min_by_key(|m| m.squared_distance_to_point(cx, cy))
        })
        .or_else(|| monitors.iter().find(|m| m.is_primary))
        .unwrap_or(&monitors[0]);

    let margin = 8;
    let min_x = target.left + margin;
    let max_x = (target.right - (w as i32) - margin).max(min_x);
    let min_y = target.top + margin;
    let max_y = (target.bottom - (h as i32) - margin).max(min_y);

    (x.clamp(min_x, max_x), y.clamp(min_y, max_y))
}

/// Computes the new top-left coordinates when the floating pill dynamically morphs
/// between calm compact size and alert expanded size, anchoring to whichever horizontal
/// edge (left or right) of its monitor the pill is closer to so it never drifts off-screen.
pub fn compute_morphed_pill_rect(
    monitors: &[MonitorRect],
    cur_x: i32,
    cur_y: i32,
    cur_w: u32,
    cur_h: u32,
    target_w: u32,
    target_h: u32,
) -> (i32, i32) {
    let cx = cur_x + (cur_w as i32) / 2;
    let cy = cur_y + (cur_h as i32) / 2;
    let target_mon = monitors
        .iter()
        .find(|m| m.contains_point(cx, cy))
        .or_else(|| {
            monitors
                .iter()
                .min_by_key(|m| m.squared_distance_to_point(cx, cy))
        })
        .or_else(|| monitors.iter().find(|m| m.is_primary))
        .or_else(|| monitors.first());

    let anchor_right = target_mon
        .map(|m| cx >= (m.left + m.right) / 2)
        .unwrap_or(true);

    let raw_x = if anchor_right {
        cur_x + (cur_w as i32) - (target_w as i32)
    } else {
        cur_x
    };
    let raw_y = cur_y + ((cur_h as i32) - (target_h as i32)) / 2;

    clamp_rect_to_monitors(monitors, raw_x, raw_y, target_w, target_h)
}

/// Computes smart quadrant anchor coordinates for `drawer` relative to `pill`, guaranteed inside screen work area.
pub fn compute_drawer_anchor_in_monitors(
    monitors: &[MonitorRect],
    pill_x: i32,
    pill_y: i32,
    pill_w: u32,
    pill_h: u32,
    drawer_w: u32,
    drawer_h: u32,
) -> (i32, i32) {
    if monitors.is_empty() {
        return (pill_x.max(16), pill_y + (pill_h as i32) + 8);
    }
    let cx = pill_x + (pill_w as i32) / 2;
    let cy = pill_y + (pill_h as i32) / 2;
    let mon = monitors
        .iter()
        .find(|m| m.contains_point(cx, cy))
        .or_else(|| monitors.iter().find(|m| m.is_primary))
        .unwrap_or(&monitors[0]);

    let gap = 8;
    let margin = 8;
    let below_y = pill_y + (pill_h as i32) + gap;
    let above_y = pill_y - (drawer_h as i32) - gap;

    let raw_y = if below_y + (drawer_h as i32) + margin <= mon.bottom {
        below_y
    } else if above_y >= mon.top + margin {
        above_y
    } else {
        mon.bottom - (drawer_h as i32) - margin
    };

    // If pill is on the right half of the monitor, align drawer's right edge with pill's right edge.
    let mid_x = mon.left + mon.width() / 2;
    let raw_x = if cx > mid_x {
        pill_x + (pill_w as i32) - (drawer_w as i32)
    } else {
        pill_x
    };

    let min_x = mon.left + margin;
    let max_x = (mon.right - (drawer_w as i32) - margin).max(min_x);
    let min_y = mon.top + margin;
    let max_y = (mon.bottom - (drawer_h as i32) - margin).max(min_y);

    (raw_x.clamp(min_x, max_x), raw_y.clamp(min_y, max_y))
}

/// Strict IDE deep-link scheme & authority allowlist (BH-07 / BH2-05) preventing arbitrary
/// executable launch or third-party IDE extension URI-handler abuse through `ShellExecuteW` / `open`.
/// Only `<scheme>://file/<path>` and `<scheme>://vscode-remote/wsl+<distro>/<path>` are permitted.
pub fn is_allowed_deep_link_uri(uri: &str) -> bool {
    let trimmed = uri.trim();
    if trimmed.is_empty()
        || trimmed.len() > 2048
        || trimmed.bytes().any(|b| {
            b <= 0x20
                || b == b'"'
                || b == b'\''
                || b == b'`'
                || b == b'\\'
                || b == b'?'
                || b == b'#'
                || b == 0x7f
        })
        || trimmed.contains("..")
    {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.contains("%2e%2e")
        || lower.contains("%2e.")
        || lower.contains(".%2e")
        || lower.contains("%5c")
        || lower.contains("%00")
    {
        return false;
    }
    const ALLOWED_SCHEMES: &[&str] = &[
        "cursor",
        "vscode-insiders",
        "vscode",
        "windsurf",
        "antigravity",
    ];
    let Some((scheme, rest)) = trimmed.split_once("://") else {
        return false;
    };
    if !ALLOWED_SCHEMES
        .iter()
        .any(|s| scheme.eq_ignore_ascii_case(s))
    {
        return false;
    }

    let rest_lower = rest.to_ascii_lowercase();
    if let Some(after_file) = rest_lower.strip_prefix("file/") {
        return !after_file.is_empty() && !after_file.starts_with('/');
    }
    if let Some(after_wsl) = rest.strip_prefix("vscode-remote/wsl+") {
        if let Some((distro, rel)) = after_wsl.split_once('/') {
            return tracka_protocol::is_valid_identifier(distro) && !rel.is_empty();
        }
    }
    false
}

fn normalize_app_identity(raw: &str) -> String {
    let lower = raw.trim().to_ascii_lowercase();
    let stem = lower
        .strip_suffix(".exe")
        .or_else(|| lower.strip_suffix(".app"))
        .unwrap_or(&lower);
    match stem {
        "visual studio code" | "code" | "vscode" => "vscode".to_string(),
        "visual studio code - insiders" | "code - insiders" | "code-insiders" => {
            "vscode-insiders".to_string()
        }
        "iterm" | "iterm2" => "iterm2".to_string(),
        "terminal" | "apple_terminal" => "terminal".to_string(),
        "wezterm" | "wezterm-gui" => "wezterm".to_string(),
        other => other.to_string(),
    }
}

/// Fine-grained session match predicate used for both Focus-Aware Notification Suppression
/// and 3-Second Dwell Auto-Acknowledge:
/// requires BOTH app match (when known) AND workspace/project title match so background tabs
/// inside the same terminal window are NEVER falsely suppressed!
pub fn foreground_matches_session(
    fg: &ForegroundInfo,
    host_app: Option<&str>,
    project_name: &str,
) -> bool {
    let proj_lower = project_name.trim().to_ascii_lowercase();
    if proj_lower.len() < 2 {
        return false;
    }
    let title_lower = fg.window_title.to_ascii_lowercase();
    if !title_lower.contains(&proj_lower) {
        return false;
    }
    if let Some(expected_app) = host_app {
        let exp = normalize_app_identity(expected_app);
        let actual = normalize_app_identity(&fg.app_name);
        if !exp.is_empty() && !actual.is_empty() && exp != actual {
            // Allow WindowsTerminal / pwsh / powershell / iTerm / Terminal hosts to cross-match when title matches
            let both_terminals = is_terminal_exe(&exp) && is_terminal_exe(&actual);
            if !both_terminals {
                return false;
            }
        }
    }
    true
}

pub fn is_terminal_exe(exe_lower: &str) -> bool {
    let norm = exe_lower
        .trim()
        .to_ascii_lowercase();
    let stem = norm.strip_suffix(".exe").or_else(|| norm.strip_suffix(".app")).unwrap_or(&norm);
    matches!(
        stem,
        "windowsterminal"
            | "powershell"
            | "pwsh"
            | "cmd"
            | "wezterm-gui"
            | "wezterm"
            | "alacritty"
            | "mintty"
            | "warp"
            | "terminal"
            | "iterm"
            | "iterm2"
            | "ghostty"
            | "kitty"
            | "hyper"
            | "tabby"
            | "rio"
            | "cmux"
    )
}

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
    fn focus_session_window(&self, target: &HostWindowRef) -> Result<FocusOutcome, PlatformError>;
    fn focus_foreground_window(&self, _target: &ForegroundInfo) -> Result<bool, PlatformError> {
        Ok(false)
    }
    fn open_deep_link(&self, _uri: &str) -> Result<bool, PlatformError> {
        Ok(false)
    }
    fn monitor_work_rects(&self) -> Vec<MonitorRect>;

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offscreen_pill_after_monitor_unplug_clamps_back_to_primary() {
        let primary = MonitorRect {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
            is_primary: true,
        };
        // Pill was previously on unplugged secondary monitor at x=2500
        let (nx, ny) = clamp_rect_to_monitors(&[primary], 2500, 100, 236, 42);
        assert_eq!(nx, 1920 - 236 - 8);
        assert_eq!(ny, 100);
    }

    #[test]
    fn drawer_flips_above_and_leftward_near_bottom_right_corner() {
        let primary = MonitorRect {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
            is_primary: true,
        };
        let (dx, dy) =
            compute_drawer_anchor_in_monitors(&[primary], 1670, 980, 236, 42, 420, 560);
        assert!(dx + 420 <= 1920 - 8, "Drawer must not clip right edge: dx={dx}");
        assert!(dy < 980, "Drawer must flip ABOVE pill when near bottom: dy={dy}");
        assert!(dy >= 8);
    }

    #[test]
    fn fine_grained_focus_suppression_distinguishes_same_terminal_different_tab() {
        let fg_tab_a = ForegroundInfo {
            hwnd: 1,
            process_id: 100,
            app_name: "WindowsTerminal.exe".to_string(),
            window_title: "ProjectA - Claude Code".to_string(),
            is_fullscreen: false,
        };
        assert!(foreground_matches_session(
            &fg_tab_a,
            Some("WindowsTerminal.exe"),
            "ProjectA"
        ));
        assert!(
            !foreground_matches_session(&fg_tab_a, Some("WindowsTerminal.exe"), "ProjectB"),
            "Background tab ProjectB in the same WindowsTerminal must NOT be suppressed!"
        );
    }

    #[test]
    fn morphed_pill_expands_leftward_when_docked_right_and_rightward_when_docked_left() {
        let primary = MonitorRect {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
            is_primary: true,
        };
        // Docked near top-right (right edge at 1896): expanding from 118 -> 296 preserves right edge!
        let (rx, ry) =
            compute_morphed_pill_rect(&[primary], 1778, 64, 118, 40, 296, 44);
        assert_eq!(rx + 296, 1778 + 118);
        assert_eq!(ry, 62);

        // Shrinking back from 296 -> 118 restores exact right edge!
        let (sx, sy) =
            compute_morphed_pill_rect(&[primary], rx, ry, 296, 44, 118, 40);
        assert_eq!(sx, 1778);
        assert_eq!(sy, 64);

        // Docked near top-left (x=24): expanding from 118 -> 296 preserves left edge!
        let (lx, _) =
            compute_morphed_pill_rect(&[primary], 24, 64, 118, 40, 296, 44);
        assert_eq!(lx, 24);
    }

    #[test]
    fn canonical_calm_projection_roundtrips_with_zero_drift_across_entire_monitor() {
        let primary = MonitorRect {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
            is_primary: true,
        };
        let (calm_w, calm_h) = (96, 38);
        let (alert_w, alert_h) = (296, 44);

        // Every valid alert position projects to a canonical calm position that re-expands identically
        for ax in 8..=(1920 - alert_w as i32 - 8) {
            let ay = 64;
            let (cx, cy) =
                compute_morphed_pill_rect(&[primary], ax, ay, alert_w, alert_h, calm_w, calm_h);
            let (rx, ry) =
                compute_morphed_pill_rect(&[primary], cx, cy, calm_w, calm_h, alert_w, alert_h);
            assert_eq!(
                (rx, ry),
                (ax, ay),
                "Zero-drift roundtrip failed at alert x={ax}: calm=({cx},{cy}) -> re-expanded=({rx},{ry})"
            );
        }
    }
}
