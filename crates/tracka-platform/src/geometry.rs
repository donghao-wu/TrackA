use serde::{Deserialize, Serialize};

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
