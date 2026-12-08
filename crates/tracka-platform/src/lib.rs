#[cfg(windows)]
mod windows_impl;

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
        let exp = expected_app.trim().to_ascii_lowercase();
        let actual = fg.app_name.trim().to_ascii_lowercase();
        if !exp.is_empty() && !actual.is_empty() && exp != actual {
            // Allow WindowsTerminal / pwsh / powershell / Code / Cursor terminal hosts to cross-match when title matches
            let both_terminals = is_terminal_exe(&exp) && is_terminal_exe(&actual);
            if !both_terminals {
                return false;
            }
        }
    }
    true
}

pub fn is_terminal_exe(exe_lower: &str) -> bool {
    matches!(
        exe_lower,
        "windowsterminal.exe"
            | "powershell.exe"
            | "pwsh.exe"
            | "cmd.exe"
            | "wezterm-gui.exe"
            | "alacritty.exe"
            | "mintty.exe"
            | "warp.exe"
    )
}

/// OS native windowing, foreground hook, and multi-monitor safety abstraction.
pub trait PlatformBridge: Send + Sync {
    fn configure_non_activating_pill(&self, raw_window_handle: usize) -> Result<(), PlatformError>;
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
    fn hide_pill_window(&self, _raw_window_handle: usize) -> Result<(), PlatformError> {
        Ok(())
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
    fn monitor_work_rects(&self) -> Vec<MonitorRect>;

    /// Returns the OS desktop/session surface name when detectable (e.g. `"Default"` on Windows).
    fn current_desktop_name(&self) -> Option<String> {
        None
    }

    fn clamp_to_visible_monitors(&self, x: i32, y: i32, w: u32, h: u32) -> (i32, i32) {
        let monitors = self.monitor_work_rects();
        clamp_rect_to_monitors(&monitors, x, y, w, h)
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
    #[cfg(not(windows))]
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
}
