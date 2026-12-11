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
    FocusedExactSession,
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

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct NativeHoverEvent {
    pub hovered: bool,
    pub x: f64,
    pub y: f64,
}

pub type ForegroundCallback = Arc<dyn Fn(ForegroundInfo) + Send + Sync + 'static>;
pub type MonitorChangeCallback = Arc<dyn Fn(Vec<MonitorRect>) + Send + Sync + 'static>;
pub type NativeHoverCallback = Arc<dyn Fn(&'static str, NativeHoverEvent) + Send + Sync + 'static>;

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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IslandAnchorX {
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IslandAnchorY {
    Top,
    Bottom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DockSide {
    Left,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct IslandStageGeometry {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
    pub anchor_x: IslandAnchorX,
    pub anchor_y: IslandAnchorY,
}

/// Physical display camera housing (hardware notch) bounds on macOS notched MacBooks,
/// expressed in global top-left logical points.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct HardwareNotchGeometry {
    /// Top Y edge of the display containing the hardware notch (0 on primary display).
    pub screen_top: i32,
    /// Horizontal midpoint of the physical camera housing.
    pub center_x: i32,
    /// Width of the physical camera housing in logical points (e.g. ~185pt on 14" MacBook Pro).
    pub width: u32,
    /// Height of the physical camera housing / `safeAreaInsets.top` (e.g. ~32pt).
    pub height: u32,
}

fn find_monitor_for_point(monitors: &[MonitorRect], px: i32, py: i32) -> Option<MonitorRect> {
    if monitors.is_empty() {
        return None;
    }
    monitors
        .iter()
        .find(|m| m.contains_point(px, py))
        .or_else(|| {
            monitors
                .iter()
                .min_by_key(|m| m.squared_distance_to_point(px, py))
        })
        .or_else(|| monitors.iter().find(|m| m.is_primary))
        .or_else(|| monitors.first())
        .copied()
}

/// Computes the exact anchor-preserving transparent stage rectangle for True Dynamic Island morphing:
/// - Anchors horizontally to `Center` (`force_center` for `notch_island`), or whichever half of the
///   monitor the resting pill sits on (`Left` / `Right`), so the resting capsule never drifts;
/// - Expands downward (`Top`) when space allows, otherwise flips upward (`Bottom`);
/// - Clamps strictly inside the owning monitor's work area (`margin = 0` when flush-docked).
#[allow(clippy::too_many_arguments)]
pub fn compute_island_stage_rect(
    monitors: &[MonitorRect],
    resting_x: i32,
    resting_y: i32,
    resting_w: u32,
    resting_h: u32,
    target_w: u32,
    target_h: u32,
    force_center: bool,
    allow_flush_edge: bool,
) -> IslandStageGeometry {
    let tw = target_w.max(resting_w).max(1);
    // Allow `edge_dock` expanded pill (e.g. 136x40) to be shorter than its tall thin 14x68 resting rail
    // instead of bloating the expanded capsule to 68px tall.
    let shrinkable_edge = allow_flush_edge && !force_center && target_h < resting_h;
    let th = if shrinkable_edge {
        target_h.max(1)
    } else {
        target_h.max(resting_h).max(1)
    };
    let cx = resting_x + (resting_w as i32) / 2;
    let cy = resting_y + (resting_h as i32) / 2;
    let Some(mon) = find_monitor_for_point(monitors, cx, cy) else {
        return IslandStageGeometry {
            x: resting_x.max(0),
            y: resting_y.max(0),
            w: tw,
            h: th,
            anchor_x: if force_center {
                IslandAnchorX::Center
            } else {
                IslandAnchorX::Left
            },
            anchor_y: IslandAnchorY::Top,
        };
    };

    let margin = if allow_flush_edge { 0 } else { 8 };
    let effective_top = if allow_flush_edge && force_center && resting_y < mon.top {
        resting_y
    } else {
        mon.top
    };
    let clamped_w = tw.min((mon.width() - margin * 2).max(1) as u32);
    let clamped_h = th.min((mon.bottom - effective_top - margin * 2).max(1) as u32);

    let anchor_x = if force_center {
        IslandAnchorX::Center
    } else if cx >= mon.left + mon.width() / 2 {
        IslandAnchorX::Right
    } else {
        IslandAnchorX::Left
    };

    let raw_x = match anchor_x {
        IslandAnchorX::Left => resting_x,
        IslandAnchorX::Center => resting_x + ((resting_w as i32) - (clamped_w as i32)).div_euclid(2),
        IslandAnchorX::Right => resting_x + (resting_w as i32) - (clamped_w as i32),
    };

    let space_below = mon.bottom - margin - resting_y;
    let space_above = (resting_y + resting_h as i32) - (effective_top + margin);
    let anchor_y = if space_below >= clamped_h as i32 || space_below >= space_above {
        IslandAnchorY::Top
    } else {
        IslandAnchorY::Bottom
    };

    let raw_y = if shrinkable_edge {
        resting_y + ((resting_h as i32) - (clamped_h as i32)).div_euclid(2)
    } else {
        match anchor_y {
            IslandAnchorY::Top => resting_y,
            IslandAnchorY::Bottom => resting_y + (resting_h as i32) - (clamped_h as i32),
        }
    };

    let min_x = mon.left + margin;
    let max_x = (mon.right - (clamped_w as i32) - margin).max(min_x);
    let min_y = effective_top + margin;
    let max_y = (mon.bottom - (clamped_h as i32) - margin).max(min_y);

    IslandStageGeometry {
        x: raw_x.clamp(min_x, max_x),
        y: raw_y.clamp(min_y, max_y),
        w: clamped_w,
        h: clamped_h,
        anchor_x,
        anchor_y,
    }
}

/// Computes flush left/right monitor-edge docking coordinates for `edge_dock` mode.
pub fn compute_edge_dock_rect(
    monitors: &[MonitorRect],
    cur_x: i32,
    cur_y: i32,
    w: u32,
    h: u32,
    preferred_side: Option<DockSide>,
) -> (i32, i32, DockSide) {
    let cx = cur_x + (w as i32) / 2;
    let cy = cur_y + (h as i32) / 2;
    let Some(mon) = find_monitor_for_point(monitors, cx, cy) else {
        let side = preferred_side.unwrap_or(DockSide::Right);
        return (cur_x.max(0), cur_y.max(28), side);
    };
    let side = preferred_side.unwrap_or_else(|| {
        if cx < mon.left + mon.width() / 2 {
            DockSide::Left
        } else {
            DockSide::Right
        }
    });
    let dock_x = match side {
        DockSide::Left => mon.left,
        DockSide::Right => (mon.right - w as i32).max(mon.left),
    };
    let min_y = mon.top + 8;
    let max_y = (mon.bottom - (h as i32) - 8).max(min_y);
    (dock_x, cur_y.clamp(min_y, max_y), side)
}

/// Computes top-center docking coordinates for `notch_island` mode:
/// - On macOS displays with a physical hardware notch (`Some(notch)`), anchors flush to the
///   physical display top (`notch.screen_top`, typically `0`) centered on `notch.center_x`;
/// - On displays without a hardware notch (`None`), anchors flush beneath the menu bar (`mon.top`).
pub fn compute_notch_island_rect_with_notch(
    monitors: &[MonitorRect],
    w: u32,
    h: u32,
    notch: Option<HardwareNotchGeometry>,
) -> (i32, i32) {
    let Some(mon) = monitors
        .iter()
        .find(|m| m.is_primary)
        .or_else(|| monitors.first())
    else {
        return match notch {
            Some(n) if n.width > 0 && n.height > 0 => {
                (n.center_x - (w as i32) / 2, n.screen_top)
            }
            _ => (600, 28),
        };
    };

    if let Some(n) = notch {
        if n.width > 0 && n.height > 0 {
            let max_x = (mon.right - w as i32).max(mon.left);
            let x = (n.center_x - (w as i32) / 2).clamp(mon.left, max_x);
            let max_y = (mon.bottom - h as i32).max(n.screen_top);
            let y = n.screen_top.min(max_y);
            return (x, y);
        }
    }

    let x = mon.left + ((mon.width() - w as i32) / 2).max(0);
    let max_y = (mon.bottom - h as i32).max(mon.top);
    let y = mon.top.min(max_y);
    (x, y)
}

/// Computes top-center docking coordinates flush beneath the primary menu bar (`mon.top`)
/// for `notch_island` mode (non-notched fallback).
pub fn compute_notch_island_rect(monitors: &[MonitorRect], w: u32, h: u32) -> (i32, i32) {
    compute_notch_island_rect_with_notch(monitors, w, h, None)
}

/// Computes tight smart-quadrant anchor coordinates for `drawer` immediately adjacent (`8px` gap)
/// to the resting `pill`, guaranteed strictly inside the owning monitor's work area:
/// - For thin `edge_dock` vertical rails (`pill_w <= 28`), prefers opening horizontally beside the rail.
/// - Otherwise opens `8px` directly below when space fits, `8px` directly above when near the bottom,
///   or `8px` horizontally beside the pill when a tall drawer fits neither strictly below nor above
///   (preventing far-away bottom-clamped drift or covering the pill).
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
        .or_else(|| {
            monitors
                .iter()
                .min_by_key(|m| m.squared_distance_to_point(cx, cy))
        })
        .or_else(|| monitors.iter().find(|m| m.is_primary))
        .unwrap_or(&monitors[0]);

    let gap = 8;
    let margin = 8;
    let dw = drawer_w as i32;
    let dh = drawer_h as i32;
    let pw = pill_w as i32;
    let ph = pill_h as i32;

    let min_x = mon.left + margin;
    let max_x = (mon.right - dw - margin).max(min_x);
    let min_y = mon.top + margin;
    let max_y = (mon.bottom - dh - margin).max(min_y);

    let mid_x = mon.left + mon.width() / 2;
    let side_x = if cx >= mid_x {
        pill_x - dw - gap
    } else {
        pill_x + pw + gap
    };
    let fits_beside = side_x >= min_x && side_x + dw <= mon.right - margin;

    let below_y = pill_y + ph + gap;
    let above_y = pill_y - dh - gap;
    let fits_below = below_y + dh + margin <= mon.bottom;
    let fits_above = above_y >= min_y;

    // Edge-dock vertical rail (`pill_w <= 28`) always opens snugly alongside the rail when space allows
    if pill_w <= 28 && fits_beside {
        let aligned_y = pill_y.clamp(min_y, max_y);
        return (side_x.clamp(min_x, max_x), aligned_y);
    }

    // Horizontal alignment when opening directly below or above the pill:
    // left third -> flush left edge; right third -> flush right edge; center third -> centered on pill
    let left_third = mon.left + mon.width() / 3;
    let right_third = mon.left + (mon.width() * 2) / 3;
    let vert_aligned_x = if cx >= right_third {
        pill_x + pw - dw
    } else if cx <= left_third {
        pill_x
    } else {
        cx - dw / 2
    };

    if fits_below {
        return (vert_aligned_x.clamp(min_x, max_x), below_y.clamp(min_y, max_y));
    }
    if fits_above {
        return (vert_aligned_x.clamp(min_x, max_x), above_y.clamp(min_y, max_y));
    }

    // Tall drawer when pill sits in the vertical middle: open 8px immediately beside the pill
    // instead of dumping the drawer far away at the bottom edge or overlapping the pill!
    if fits_beside {
        let aligned_y = pill_y.clamp(min_y, max_y);
        return (side_x.clamp(min_x, max_x), aligned_y);
    }

    // Narrow-screen fallback: stay vertically as close to the pill as monitor bounds allow
    let dist_below = (below_y.clamp(min_y, max_y) - below_y).abs();
    let dist_above = (above_y.clamp(min_y, max_y) - above_y).abs();
    let fallback_y = if dist_below <= dist_above {
        below_y.clamp(min_y, max_y)
    } else {
        above_y.clamp(min_y, max_y)
    };
    (vert_aligned_x.clamp(min_x, max_x), fallback_y)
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
    {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.contains("%5c") || lower.contains("%00") {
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

    // Segment-level traversal guard: blocks `/../`, `/%2e%2e/`, `/./` while allowing
    // legitimate filenames containing dots such as Next.js `[...slug].tsx`!
    let has_traversal_segment = |path: &str| {
        path.split('/').any(|seg| {
            let s = seg.to_ascii_lowercase();
            matches!(s.as_str(), "." | ".." | "%2e" | "%2e%2e" | "%2e." | ".%2e")
        })
    };
    if has_traversal_segment(rest) {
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

fn is_integrated_terminal_ide(app_norm: &str) -> bool {
    matches!(
        app_norm,
        "vscode"
            | "vscode-insiders"
            | "cursor"
            | "windsurf"
            | "antigravity"
            | "zed"
            | "idea64"
            | "webstorm64"
            | "pycharm64"
            | "goland64"
            | "rider64"
            | "clion64"
    )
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
    foreground_matches_session_ex(fg, host_app, project_name, None, false)
}

/// Extended session foreground matcher that additionally recognizes:
/// - Native `session_title` in window titlebars (e.g. Antigravity / Cursor / Codex chat names)
/// - WSL2 CLI sessions running inside IDE integrated terminals (VS Code / Cursor / Antigravity)
pub fn foreground_matches_session_ex(
    fg: &ForegroundInfo,
    host_app: Option<&str>,
    project_name: &str,
    session_title: Option<&str>,
    is_wsl: bool,
) -> bool {
    let proj_lower = project_name.trim().to_ascii_lowercase();
    let title_cand = session_title
        .map(str::trim)
        .filter(|s| s.chars().count() >= 2)
        .map(|s| s.to_ascii_lowercase());
    let title_lower = fg.window_title.to_ascii_lowercase();
    let proj_matches = proj_lower.chars().count() >= 2 && title_lower.contains(&proj_lower);
    let session_title_matches = title_cand
        .as_deref()
        .is_some_and(|t| title_lower.contains(t));
    if !proj_matches && !session_title_matches {
        return false;
    }
    if let Some(expected_app) = host_app {
        let exp = normalize_app_identity(expected_app);
        let actual = normalize_app_identity(&fg.app_name);
        if !exp.is_empty() && !actual.is_empty() && exp != actual {
            // Allow WindowsTerminal / pwsh / powershell / iTerm / Terminal hosts to cross-match when title matches
            let both_terminals = is_terminal_exe(&exp) && is_terminal_exe(&actual);
            // Allow WSL2 sessions whose default host_app is WindowsTerminal to match IDE integrated terminals
            let wsl_in_ide = is_wsl && is_terminal_exe(&exp) && is_integrated_terminal_ide(&actual);
            if !both_terminals && !wsl_in_ide {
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

/// Validates a captured terminal pane tag (`wezterm:<digits>` or `tmux:%<digits>`) against shell/arg injection.
pub fn parse_valid_terminal_pane(raw: &str) -> Option<(&str, &str)> {
    let trimmed = raw.trim();
    if let Some(id) = trimmed.strip_prefix("wezterm:") {
        if !id.is_empty() && id.len() <= 12 && id.bytes().all(|b| b.is_ascii_digit()) {
            return Some(("wezterm", id));
        }
    } else if let Some(id) = trimmed.strip_prefix("tmux:") {
        if let Some(num) = id.strip_prefix('%') {
            if !num.is_empty() && num.len() <= 12 && num.bytes().all(|b| b.is_ascii_digit()) {
                return Some(("tmux", id));
            }
        }
    }
    None
}

/// OS-agnostic visible window candidate used for deterministic multi-window scoring (v0.4 Bug Fix).
pub struct WindowCandidate<'a> {
    pub hwnd: usize,
    pub pid: u32,
    pub exe_lower: &'a str,
    pub title: &'a str,
}

fn app_identity_compatible(cand_exe: &str, expected_host: &str) -> bool {
    let c = normalize_app_identity(cand_exe);
    let e = normalize_app_identity(expected_host);
    if c.is_empty() || e.is_empty() {
        return false;
    }
    c == e || (is_terminal_exe(&c) && is_terminal_exe(&e))
}

/// Deterministically scores a visible OS window against a session's `HostWindowRef`.
/// Higher score = stronger match (`>= 500` exact window/session match, `100` app-only fallback, `0` unrelated).
pub fn score_window_candidate(
    cand: &WindowCandidate<'_>,
    target: &HostWindowRef,
    ancestor_pids: &[u32],
) -> u32 {
    let host_opt = target
        .host_app
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let cand_norm = normalize_app_identity(cand.exe_lower);
    let app_compat = host_opt
        .map(|h| app_identity_compatible(cand.exe_lower, h))
        .unwrap_or(false);
    let is_dev_or_term = is_integrated_terminal_ide(&cand_norm) || is_terminal_exe(&cand_norm);
    let title_lower = cand.title.to_ascii_lowercase();

    let mut score = 0u32;

    if let Some(expected_hwnd) = target.last_window_hwnd {
        if expected_hwnd != 0
            && cand.hwnd == expected_hwnd
            && (host_opt.is_none() || app_compat)
        {
            score = score.max(1000);
        }
    }

    if !ancestor_pids.is_empty() && ancestor_pids.contains(&cand.pid) {
        score = score.max(820);
    }

    let session_title_hit = target
        .session_title_hint
        .as_deref()
        .map(str::trim)
        .filter(|s| s.chars().count() >= 4)
        .is_some_and(|st| title_lower.contains(&st.to_ascii_lowercase()));

    let ws_hit = target
        .workspace_matcher
        .as_deref()
        .map(str::trim)
        .filter(|s| s.chars().count() >= 2)
        .is_some_and(|ws| title_lower.contains(&ws.to_ascii_lowercase()));

    let mut ancestor_rank: Option<usize> = None;
    for (idx, seg) in target.workspace_ancestors.iter().enumerate() {
        let s = seg.trim();
        if s.chars().count() >= 2 && title_lower.contains(&s.to_ascii_lowercase()) {
            ancestor_rank = Some(idx);
            break;
        }
    }

    if app_compat {
        if session_title_hit {
            score = score.max(740);
        }
        if ws_hit {
            score = score.max(580);
        }
        if let Some(idx) = ancestor_rank {
            score = score.max(460u32.saturating_sub((idx as u32) * 35));
        }
        score = score.max(100);
    } else if host_opt.is_none() && is_dev_or_term {
        if session_title_hit {
            score = score.max(400);
        } else if ws_hit {
            score = score.max(320);
        } else if let Some(idx) = ancestor_rank {
            score = score.max(240u32.saturating_sub((idx as u32) * 25));
        }
    } else if is_dev_or_term && host_opt.is_some_and(|h| is_terminal_exe(h)) {
        // WSL2 CLI running inside IDE integrated terminal (e.g. VS Code / Cursor / Antigravity)
        if session_title_hit {
            score = score.max(380);
        } else if ws_hit {
            score = score.max(300);
        }
    }

    // Small tie-breaker boost when BOTH exact HWND/ancestor AND title agree
    if score >= 500 && session_title_hit {
        score = score.saturating_add(40);
    } else if score >= 500 && ws_hit {
        score = score.saturating_add(20);
    }

    score
}

/// Scores a terminal tab title (Windows Terminal / iTerm2 / Terminal.app) against `HostWindowRef`.
pub fn score_terminal_tab_title(tab_name: &str, target: &HostWindowRef) -> u32 {
    let t = tab_name.trim().to_ascii_lowercase();
    if t.is_empty() {
        return 0;
    }
    if let Some(st) = target
        .session_title_hint
        .as_deref()
        .map(str::trim)
        .filter(|s| s.chars().count() >= 4)
    {
        let st_l = st.to_ascii_lowercase();
        if t == st_l {
            return 500;
        }
        if t.contains(&st_l) {
            return 420;
        }
    }
    if let Some(ws) = target
        .workspace_matcher
        .as_deref()
        .map(str::trim)
        .filter(|s| s.chars().count() >= 2)
    {
        let ws_l = ws.to_ascii_lowercase();
        if t == ws_l {
            return 360;
        }
        if t.contains(&ws_l) {
            return 300;
        }
    }
    for (idx, seg) in target.workspace_ancestors.iter().enumerate() {
        let s = seg.trim();
        if s.chars().count() >= 2 && t.contains(&s.to_ascii_lowercase()) {
            return 220u32.saturating_sub((idx as u32) * 30);
        }
    }
    0
}

fn normalize_accessible_label(raw: &str) -> String {
    raw.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase()
}

fn first_nonempty_normalized_line(raw: &str) -> String {
    raw.lines()
        .map(normalize_accessible_label)
        .find(|line| !line.is_empty())
        .unwrap_or_default()
}

fn strip_trailing_ellipsis(s: &str) -> &str {
    s.trim_end_matches(|c: char| c == '…' || c == '.')
        .trim_end()
}

fn contains_cjk(s: &str) -> bool {
    s.chars().any(|c| {
        matches!(
            c as u32,
            0x4E00..=0x9FFF | 0x3400..=0x4DBF | 0x3040..=0x30FF | 0xAC00..=0xD7AF
        )
    })
}

/// Computes a safe, compact pre-filter substring for Win32 UIA `PropertyConditionFlags_MatchSubstring`
/// so ellipsis-truncated sidebar titles (both Latin and CJK) are still returned for full Rust scoring.
pub fn build_uia_search_needle(session_title_hint: &str) -> Option<String> {
    let trimmed = session_title_hint.trim();
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() < 4 {
        return None;
    }
    let max_len = if contains_cjk(trimmed) { 6 } else { 12 };
    if chars.len() <= max_len {
        Some(trimmed.to_string())
    } else {
        let slice: String = chars[..max_len].iter().collect();
        let clean = slice.trim();
        if clean.chars().count() >= 4 {
            Some(clean.to_string())
        } else {
            Some(trimmed.to_string())
        }
    }
}

fn is_boundary_char(c: char) -> bool {
    !c.is_ascii_alphanumeric()
}

fn contains_with_safe_boundary(haystack: &str, needle: &str) -> bool {
    if needle.chars().count() >= 6 || contains_cjk(needle) {
        return haystack.contains(needle);
    }
    let mut start = 0;
    while let Some(rel) = haystack[start..].find(needle) {
        let abs = start + rel;
        let left_ok = haystack[..abs]
            .chars()
            .next_back()
            .map(is_boundary_char)
            .unwrap_or(true);
        let after = abs + needle.len();
        let right_ok = haystack[after..]
            .chars()
            .next()
            .map(is_boundary_char)
            .unwrap_or(true);
        if left_ok && right_ok {
            return true;
        }
        start = abs + needle.chars().next().map(|c| c.len_utf8()).unwrap_or(1);
    }
    false
}

/// Classifies how strongly an accessible UI label matches `session_title_hint`:
/// - `3`: exact full label or exact first line match
/// - `2`: strong prefix match or ellipsis-truncated prefix match (`"Bank Finance Questions…"` vs `"Bank Finance Questions Answers"`)
/// - `1`: safe substring match (e.g. `"Running · Dongbao · 2m"`)
/// - `0`: no match
pub fn classify_session_label_match(raw_label: &str, session_title_hint: &str) -> u8 {
    let hint = normalize_accessible_label(session_title_hint);
    let hint_chars = hint.chars().count();
    if hint_chars < 4 {
        return 0;
    }
    let label = normalize_accessible_label(raw_label);
    let label_chars = label.chars().count();
    if label_chars < 4 {
        return 0;
    }
    let first_line = first_nonempty_normalized_line(raw_label);

    if label == hint || first_line == hint {
        return 3;
    }

    let min_trunc_chars = if contains_cjk(&hint) { 5 } else { 8 };
    let label_has_ellipsis = label.ends_with('…') || label.ends_with("...");
    let first_has_ellipsis = first_line.ends_with('…') || first_line.ends_with("...");
    let stripped_label = strip_trailing_ellipsis(&label);
    let stripped_first = strip_trailing_ellipsis(&first_line);

    if label.starts_with(&hint) || first_line.starts_with(&hint) {
        return 2;
    }
    if (label_has_ellipsis
        && stripped_label.chars().count() >= min_trunc_chars
        && hint.starts_with(stripped_label))
        || (first_has_ellipsis
            && stripped_first.chars().count() >= min_trunc_chars
            && hint.starts_with(stripped_first))
    {
        return 2;
    }
    if !label_has_ellipsis && label_chars >= 10 && hint.starts_with(&label) {
        return 2;
    }

    if contains_with_safe_boundary(&label, &hint) {
        return 1;
    }

    0
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdeUiZone {
    /// Conversation sidebar or top tab strip (preferred session-switching surface)
    SidebarOrTab,
    /// Main chat/editor content region
    Content,
}

#[derive(Debug, Clone)]
pub struct SessionUiCandidate {
    pub label: String,
    pub zone: IdeUiZone,
    /// Physical bounding rectangle `(left, top, right, bottom)`.
    pub rect: (i32, i32, i32, i32),
    /// True for directly interactive controls (`ListItem`/`TreeItem`/`TabItem`/`Button`/`Hyperlink`/`MenuItem`).
    pub is_interactive: bool,
    /// True for text editors / input boxes (excluded from session-switch clicking).
    pub is_editor: bool,
    /// True when UIA reports the element is scrolled outside the visible viewport.
    pub is_offscreen: bool,
}

/// Classifies an element's bounding rect into `SidebarOrTab` vs `Content` for multi-conversation IDEs.
/// Returns `None` for degenerate/invisible or oversized container rects.
pub fn classify_ide_ui_zone(
    exe_lower: &str,
    win_rect: (i32, i32, i32, i32),
    elem_rect: (i32, i32, i32, i32),
) -> Option<IdeUiZone> {
    let (wl, wt, wr, wb) = win_rect;
    let (el, et, er, eb) = elem_rect;
    let ww = wr - wl;
    let wh = wb - wt;
    let ew = er - el;
    let eh = eb - et;
    if ww <= 0 || wh <= 0 || ew < 4 || eh < 4 || eh > 160 {
        return None;
    }
    if er <= wl || el >= wr || eb <= wt || et >= wb {
        return None;
    }
    let cy = et + eh / 2;

    if cy <= wt + 115 && eh <= 64 {
        return Some(IdeUiZone::SidebarOrTab);
    }

    let norm = normalize_app_identity(exe_lower);
    let left_rel_start = el - wl;
    let left_rel_end = er - wl;
    let left_sidebar_width = ((ww * 25) / 100).clamp(260, 480);
    // Real left-sidebar conversation rows begin close to the left window edge (`<= 140px`)
    // and stay within the sidebar rail (`<= 25%` of window width, capped at 480px) so center/overview
    // cards (e.g. `x = 552` on a 1920px window) are cleanly classified as `Content`.
    let in_left_sidebar = left_rel_start >= 0
        && left_rel_start <= 140
        && left_rel_end <= left_sidebar_width;

    if norm == "antigravity" {
        if in_left_sidebar {
            return Some(IdeUiZone::SidebarOrTab);
        }
        return Some(IdeUiZone::Content);
    }

    let right_rel_start = wr - er;
    let right_rel_end = wr - el;
    let right_sidebar_width = ((ww * 30) / 100).clamp(280, 520);
    let in_right_sidebar = right_rel_start >= 0
        && right_rel_start <= 160
        && right_rel_end <= right_sidebar_width;

    if in_left_sidebar || in_right_sidebar {
        Some(IdeUiZone::SidebarOrTab)
    } else {
        Some(IdeUiZone::Content)
    }
}

/// Checks whether an offscreen/scrolled element lies horizontally inside the true left sidebar rail
/// (excluding offscreen virtualized cards in the main content area such as `x = 307, y = -274`).
pub fn is_in_left_sidebar_column(
    win_rect: (i32, i32, i32, i32),
    elem_rect: (i32, i32, i32, i32),
) -> bool {
    let (wl, _, wr, _) = win_rect;
    let (el, et, er, eb) = elem_rect;
    let ww = wr - wl;
    let ew = er - el;
    let eh = eb - et;
    if ww <= 0 || ew < 4 || eh < 4 || eh > 140 {
        return false;
    }
    let left_rel_start = el - wl;
    let left_rel_end = er - wl;
    let left_sidebar_width = ((ww * 25) / 100).clamp(260, 480);
    left_rel_start >= 0 && left_rel_start <= 140 && left_rel_end <= left_sidebar_width
}

fn rects_represent_same_ui_row(a: (i32, i32, i32, i32), b: (i32, i32, i32, i32)) -> bool {
    let (al, at, ar, ab) = a;
    let (bl, bt, br, bb) = b;
    let overlap_x = al.max(bl) < ar.min(br);
    let overlap_y = at.max(bt) < ab.min(bb);
    if overlap_x && overlap_y {
        return true;
    }
    // Same visual row even when an icon/badge and text sit side-by-side in one sidebar item
    let acy = (at + ab) / 2;
    let bcy = (bt + bb) / 2;
    let close_y = (acy - bcy).abs() <= 20;
    let close_x = (al - br).abs() <= 48 || (bl - ar).abs() <= 48 || overlap_x;
    close_y && close_x
}

/// Selects the best unique IDE UI element matching `session_title_hint`:
/// 1. Excludes editor/textbox nodes.
/// 2. Deduplicates overlapping parent/child matches (e.g. `<button><span>Dongbao</span></button>`) into one row cluster.
/// 3. Strictly prioritizes **onscreen** `SidebarOrTab` matches before offscreen scrolled sidebar items so
///    virtualized offscreen ghosts and main-panel cards never cause false ambiguity.
/// 4. If multiple distinct sidebar rows match equally, attempts to break the tie via `workspace_matcher`,
///    or accepts duplicate identical exact-title entries (e.g. same conversation shown in both Pinned & Recent),
///    while still safely aborting (`None`) on distinct ambiguous labels (`"(1)"` vs `"(2)"`).
/// 5. Falls back to onscreen `Content` ONLY for a unique directly-interactive non-editor control (`height <= 96px`).
pub fn select_best_session_ui_candidate(
    candidates: &[SessionUiCandidate],
    session_title_hint: &str,
    workspace_matcher: Option<&str>,
) -> Option<usize> {
    if session_title_hint.trim().chars().count() < 4 {
        return None;
    }

    #[derive(Clone)]
    struct ScoredHit {
        idx: usize,
        tier: u8,
        zone: IdeUiZone,
        rect: (i32, i32, i32, i32),
        is_interactive: bool,
        is_offscreen: bool,
        ws_hit: bool,
        norm_first_line: String,
        area: i64,
    }

    let ws_norm = workspace_matcher
        .map(str::trim)
        .filter(|s| s.chars().count() >= 2)
        .map(|s| s.to_ascii_lowercase());

    let mut hits: Vec<ScoredHit> = Vec::new();
    for (idx, c) in candidates.iter().enumerate() {
        if c.is_editor {
            continue;
        }
        let tier = classify_session_label_match(&c.label, session_title_hint);
        if tier == 0 {
            continue;
        }
        let w = (c.rect.2 - c.rect.0).max(1) as i64;
        let h = (c.rect.3 - c.rect.1).max(1) as i64;
        let ws_hit = ws_norm
            .as_deref()
            .is_some_and(|w| c.label.to_ascii_lowercase().contains(w));
        hits.push(ScoredHit {
            idx,
            tier,
            zone: c.zone,
            rect: c.rect,
            is_interactive: c.is_interactive,
            is_offscreen: c.is_offscreen,
            ws_hit,
            norm_first_line: first_nonempty_normalized_line(&c.label),
            area: w * h,
        });
    }

    if hits.is_empty() {
        return None;
    }

    // Cluster overlapping parent/child UIA elements inside the same zone into distinct visual rows.
    let pick_unique_in_zone = |zone_hits: &[ScoredHit], require_interactive: bool| -> Option<usize> {
        let filtered: Vec<&ScoredHit> = zone_hits
            .iter()
            .filter(|h| {
                if require_interactive {
                    h.is_interactive && (h.rect.3 - h.rect.1) <= 96
                } else {
                    true
                }
            })
            .collect();
        if filtered.is_empty() {
            return None;
        }

        let mut clusters: Vec<Vec<&ScoredHit>> = Vec::new();
        for h in filtered {
            if let Some(cluster) = clusters
                .iter_mut()
                .find(|cl| cl.iter().any(|m| rects_represent_same_ui_row(m.rect, h.rect)))
            {
                cluster.push(h);
            } else {
                clusters.push(vec![h]);
            }
        }

        let reps: Vec<(&ScoredHit, u8, bool)> = clusters
            .iter()
            .map(|cl| {
                let rep = cl
                    .iter()
                    .copied()
                    .max_by(|a, b| {
                        a.is_interactive
                            .cmp(&b.is_interactive)
                            .then_with(|| a.tier.cmp(&b.tier))
                            .then_with(|| b.area.cmp(&a.area))
                    })
                    .unwrap();
                let best_tier = cl.iter().map(|m| m.tier).max().unwrap_or(0);
                let any_ws = cl.iter().any(|m| m.ws_hit);
                (rep, best_tier, any_ws)
            })
            .collect();

        let top_tier = reps.iter().map(|(_, t, _)| *t).max().unwrap_or(0);
        let top_reps: Vec<(&ScoredHit, bool)> = reps
            .into_iter()
            .filter(|(_, t, _)| *t == top_tier)
            .map(|(r, _, ws)| (r, ws))
            .collect();

        if top_reps.len() == 1 {
            return Some(top_reps[0].0.idx);
        }

        // Tie-breaker 1: workspace_matcher uniquely identifies one of the matching sidebar rows
        let ws_only: Vec<&ScoredHit> = top_reps
            .iter()
            .filter(|(_, ws)| *ws)
            .map(|(r, _)| *r)
            .collect();
        if ws_only.len() == 1 {
            return Some(ws_only[0].idx);
        }

        // Tie-breaker 2: If all top hits are Tier 3 exact matches with identical first line
        // (e.g. the same conversation listed in both Pinned and Workspace sections), pick the topmost row.
        if top_tier == 3 {
            let first = &top_reps[0].0.norm_first_line;
            if !first.is_empty() && top_reps.iter().all(|(r, _)| &r.norm_first_line == first) {
                return top_reps
                    .iter()
                    .min_by_key(|(r, _)| (r.rect.1, r.rect.0))
                    .map(|(r, _)| r.idx);
            }
        }

        None
    };

    // Pass 1: Onscreen sidebar/tab items (highest confidence, immune to scrolled/virtualized ghosts)
    let sidebar_onscreen: Vec<ScoredHit> = hits
        .iter()
        .filter(|h| h.zone == IdeUiZone::SidebarOrTab && !h.is_offscreen)
        .cloned()
        .collect();
    if !sidebar_onscreen.is_empty() {
        return pick_unique_in_zone(&sidebar_onscreen, false);
    }

    // Pass 2: Offscreen scrolled sidebar items (can be scrolled into view via ScrollItemPattern)
    let sidebar_offscreen: Vec<ScoredHit> = hits
        .iter()
        .filter(|h| h.zone == IdeUiZone::SidebarOrTab && h.is_offscreen)
        .cloned()
        .collect();
    if !sidebar_offscreen.is_empty() {
        return pick_unique_in_zone(&sidebar_offscreen, false);
    }

    // Pass 3: Onscreen interactive content controls only (never click arbitrary chat-body text)
    let content_onscreen: Vec<ScoredHit> = hits
        .iter()
        .filter(|h| h.zone == IdeUiZone::Content && !h.is_offscreen)
        .cloned()
        .collect();
    pick_unique_in_zone(&content_onscreen, true)
}

/// Strictly selects a UNIQUE sidebar/tab element matching `session_title_hint` for single-window
/// multi-conversation IDEs (Antigravity / Cursor / VS Code). Returns `None` if hint is too short
/// (`< 4` chars) or if `> 1` elements match ambiguously, preventing accidental mis-clicks.
pub fn select_unique_session_match(candidates: &[String], session_title_hint: &str) -> Option<usize> {
    let hint = normalize_accessible_label(session_title_hint);
    let hint_chars = hint.chars().count();
    if hint_chars < 4 {
        return None;
    }

    let mut exact_hits: Vec<usize> = Vec::new();
    let mut strong_hits: Vec<usize> = Vec::new();

    for (idx, raw) in candidates.iter().enumerate() {
        match classify_session_label_match(raw, session_title_hint) {
            3 => exact_hits.push(idx),
            2 | 1 => strong_hits.push(idx),
            _ => {}
        }
    }

    if exact_hits.len() == 1 {
        return Some(exact_hits[0]);
    }
    if exact_hits.is_empty() && strong_hits.len() == 1 {
        return Some(strong_hits[0]);
    }
    None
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

    #[test]
    fn island_stage_anchors_all_quadrants_and_notch_center_without_clipping() {
        let primary = MonitorRect {
            left: 0,
            top: 28,
            right: 1920,
            bottom: 1040,
            is_primary: true,
        };
        let left_secondary = MonitorRect {
            left: -1440,
            top: 0,
            right: 0,
            bottom: 900,
            is_primary: false,
        };
        let mons = [primary, left_secondary];

        // Top-right resting pill -> anchors Right + Top, preserving exact right & top edges
        let tr = compute_island_stage_rect(&mons, 1790, 48, 110, 38, 356, 158, false, false);
        assert_eq!(tr.anchor_x, IslandAnchorX::Right);
        assert_eq!(tr.anchor_y, IslandAnchorY::Top);
        assert_eq!(tr.x + tr.w as i32, 1790 + 110);
        assert_eq!(tr.y, 48);

        // Bottom-left resting pill -> anchors Left + Bottom, flips upward above bottom edge
        let bl = compute_island_stage_rect(&mons, 24, 980, 110, 38, 356, 158, false, false);
        assert_eq!(bl.anchor_x, IslandAnchorX::Left);
        assert_eq!(bl.anchor_y, IslandAnchorY::Bottom);
        assert_eq!(bl.x, 24);
        assert_eq!(bl.y + bl.h as i32, 980 + 38);

        // Notch top-center island -> symmetric Center + Top expansion
        let (nx, ny) = compute_notch_island_rect(&mons, 156, 32);
        assert_eq!(ny, 28);
        let nc = compute_island_stage_rect(&mons, nx, ny, 156, 32, 356, 158, true, true);
        assert_eq!(nc.anchor_x, IslandAnchorX::Center);
        assert_eq!(nc.anchor_y, IslandAnchorY::Top);
        assert_eq!(nc.y, 28);
        assert_eq!(nc.x + (nc.w as i32) / 2, nx + 78);

        // Negative-coordinate secondary monitor stays cleanly inside [-1440, 0]
        let sec = compute_island_stage_rect(&mons, -1420, 40, 110, 38, 356, 158, false, false);
        assert_eq!(sec.anchor_x, IslandAnchorX::Left);
        assert!(sec.x >= -1440 + 8 && sec.x + sec.w as i32 <= -8);

        // Edge dock snaps flush against nearest screen edge (margin = 0)
        let (dx, dy, side) = compute_edge_dock_rect(&mons, 1850, 320, 12, 64, None);
        assert_eq!(side, DockSide::Right);
        assert_eq!(dx, 1920 - 12);
        assert_eq!(dy, 320);
    }

    #[test]
    fn hardware_notch_island_wraps_physical_notch_at_screen_top_and_expands_without_jumping() {
        let mbp_14 = MonitorRect {
            left: 0,
            top: 33,
            right: 1512,
            bottom: 899,
            is_primary: true,
        };
        let notch = HardwareNotchGeometry {
            screen_top: 0,
            center_x: 756,
            width: 185,
            height: 32,
        };
        let resting_w = notch.width + 108; // 293pt (54pt left wing + 185pt notch + 54pt right wing)
        let resting_h = notch.height; // 32pt

        let (nx, ny) =
            compute_notch_island_rect_with_notch(&[mbp_14], resting_w, resting_h, Some(notch));
        assert_eq!(ny, 0, "must anchor flush at physical screen top (y=0)");
        assert_eq!(
            nx + (resting_w as i32) / 2,
            notch.center_x,
            "resting island must center dead-on physical notch"
        );

        // Expanding into Alert card must remain glued to y=0 (no downward jump to mon.top=33!)
        let expanded = compute_island_stage_rect(
            &[mbp_14],
            nx,
            ny,
            resting_w,
            resting_h,
            356,
            158 + notch.height,
            true,
            true,
        );
        assert_eq!(expanded.anchor_x, IslandAnchorX::Center);
        assert_eq!(expanded.anchor_y, IslandAnchorY::Top);
        assert_eq!(expanded.y, 0, "expanded alert must stay glued to physical screen top");
        assert_eq!(expanded.x + (expanded.w as i32) / 2, notch.center_x);
    }

    #[test]
    fn drawer_anchors_tightly_adjacent_to_pill_below_beside_and_edge_dock() {
        let primary = MonitorRect {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1032,
            is_primary: true,
        };

        // 1. Top-right resting pill (1648, 82, 110x38) + tall 715x774 drawer:
        //    MUST open 8px directly below pill (y = 82 + 38 + 8 = 128), flush right-aligned!
        let (dx1, dy1) =
            compute_drawer_anchor_in_monitors(&[primary], 1648, 82, 110, 38, 715, 774);
        assert_eq!(dy1, 82 + 38 + 8, "drawer must sit 8px directly below resting pill");
        assert_eq!(dx1 + 715, 1648 + 110, "drawer right edge must align flush with right-side pill");

        // 2. Mid-right pill (1648, 350, 110x38) + tall 715x774 drawer (fits neither strictly below nor above):
        //    MUST open 8px immediately to the LEFT of the pill instead of dumping to screen bottom!
        let (dx2, dy2) =
            compute_drawer_anchor_in_monitors(&[primary], 1648, 350, 110, 38, 715, 774);
        assert_eq!(dx2 + 715 + 8, 1648, "tall mid-screen drawer must sit 8px immediately left of pill");
        assert!(dy2 >= 8 && dy2 + 774 <= 1032 - 8);

        // 3. Edge-dock thin vertical rail (1906, 400, 14x64) -> 8px immediately left of rail!
        let (dx3, dy3) =
            compute_drawer_anchor_in_monitors(&[primary], 1906, 400, 14, 64, 520, 620);
        assert_eq!(dx3 + 520 + 8, 1906, "edge_dock drawer must sit 8px immediately left of rail");
        assert!(dy3 >= 8 && dy3 + 620 <= 1032 - 8);

        // 4. Center pill (905, 48, 110x38) -> centered directly beneath pill
        let (dx4, dy4) =
            compute_drawer_anchor_in_monitors(&[primary], 905, 48, 110, 38, 500, 560);
        assert_eq!(dy4, 48 + 38 + 8);
        assert_eq!(dx4 + 250, 905 + 55);
    }
}
