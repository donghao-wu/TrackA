#[cfg(target_os = "macos")]
use tauri::{LogicalPosition, LogicalSize};
#[cfg(not(target_os = "macos"))]
use tauri::{PhysicalPosition, PhysicalSize};
use tracka_platform::PlatformBridge;

pub(crate) fn target_scale_for_point(
    win: &tauri::WebviewWindow,
    platform: &dyn PlatformBridge,
    x: i32,
    y: i32,
) -> f64 {
    #[cfg(target_os = "macos")]
    {
        let _ = (win, platform, x, y);
        1.0
    }
    #[cfg(not(target_os = "macos"))]
    {
        platform
            .scale_factor_for_point(x, y)
            .unwrap_or_else(|| window_coord_scale(win))
    }
}

pub(crate) fn window_coord_scale(win: &tauri::WebviewWindow) -> f64 {
    #[cfg(target_os = "macos")]
    {
        let _ = win;
        // On macOS, AppKit / NSScreen MonitorRects and LogicalPosition/LogicalSize share
        // a contiguous global logical-point coordinate space across mixed-DPI displays.
        1.0
    }
    #[cfg(not(target_os = "macos"))]
    {
        win.scale_factor().unwrap_or(1.0)
    }
}

pub(crate) fn window_outer_pos_coords(win: &tauri::WebviewWindow) -> Option<(i32, i32)> {
    let pos = win.outer_position().ok()?;
    #[cfg(target_os = "macos")]
    {
        let scale = win.scale_factor().unwrap_or(1.0);
        let logical = pos.to_logical::<f64>(scale);
        Some((logical.x.round() as i32, logical.y.round() as i32))
    }
    #[cfg(not(target_os = "macos"))]
    {
        Some((pos.x, pos.y))
    }
}

pub(crate) fn window_outer_size_coords(win: &tauri::WebviewWindow) -> Option<(u32, u32)> {
    let size = win.outer_size().ok()?;
    #[cfg(target_os = "macos")]
    {
        let scale = win.scale_factor().unwrap_or(1.0);
        let logical = size.to_logical::<f64>(scale);
        Some((
            logical.width.round().max(1.0) as u32,
            logical.height.round().max(1.0) as u32,
        ))
    }
    #[cfg(not(target_os = "macos"))]
    {
        Some((size.width, size.height))
    }
}

pub(crate) fn set_window_pos_coords(win: &tauri::WebviewWindow, x: i32, y: i32) {
    #[cfg(target_os = "macos")]
    {
        let _ = win.set_position(LogicalPosition::new(x as f64, y as f64));
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = win.set_position(PhysicalPosition::new(x, y));
    }
}

pub(crate) fn set_window_size_coords(win: &tauri::WebviewWindow, w: u32, h: u32) {
    #[cfg(target_os = "macos")]
    {
        let _ = win.set_size(LogicalSize::new(w as f64, h as f64));
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = win.set_size(PhysicalSize::new(w, h));
    }
}

pub(crate) fn native_window_handle(win: &tauri::WebviewWindow) -> Option<usize> {
    #[cfg(windows)]
    {
        win.hwnd().ok().map(|h| h.0 as usize)
    }
    #[cfg(target_os = "macos")]
    {
        win.ns_window().ok().map(|p| p as usize)
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = win;
        None
    }
}


pub(crate) fn pill_is_visible(pill: &tauri::WebviewWindow, platform: &dyn PlatformBridge) -> bool {
    if let Some(handle) = native_window_handle(pill) {
        return platform.is_window_visible(handle);
    }
    pill.is_visible().unwrap_or(false)
}


pub(crate) fn target_monitor_for_window(
    win: &tauri::WebviewWindow,
    platform: &dyn PlatformBridge,
) -> Option<tracka_platform::MonitorRect> {
    let monitors = platform.monitor_work_rects();
    if monitors.is_empty() {
        return None;
    }
    if let (Some((px, py)), Some((pw, ph))) = (
        window_outer_pos_coords(win),
        window_outer_size_coords(win),
    ) {
        let cx = px + (pw as i32) / 2;
        let cy = py + (ph as i32) / 2;
        if let Some(m) = monitors.iter().find(|m| m.contains_point(cx, cy)) {
            return Some(*m);
        }
        if let Some(m) = monitors
            .iter()
            .min_by_key(|m| m.squared_distance_to_point(cx, cy))
        {
            return Some(*m);
        }
    }
    monitors
        .iter()
        .find(|m| m.is_primary)
        .copied()
        .or_else(|| monitors.first().copied())
}

