use crate::windows_uia::{
    truncate_diag_label, try_activate_terminal_pane, try_switch_ide_conversation_via_uia,
    try_switch_windows_terminal_tab, write_last_jump_diag,
};
use crate::{
    score_window_candidate, FocusOutcome, ForegroundCallback, ForegroundInfo,
    MonitorChangeCallback, MonitorRect, NativeHoverCallback, NativeHoverEvent, PlatformBridge,
    PlatformError, WindowCandidate,
};
use std::collections::HashMap;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};
use tracka_protocol::HostWindowRef;
use windows::core::{BOOL, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, GlobalFree, HANDLE, HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Dwm::{
    DwmEnableBlurBehindWindow, DwmGetWindowAttribute, DwmSetWindowAttribute, DWMSBT_NONE,
    DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE, DWMWA_EXTENDED_FRAME_BOUNDS, DWMWA_SYSTEMBACKDROP_TYPE,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND, DWM_BB_BLURREGION, DWM_BB_ENABLE,
    DWM_BLURBEHIND,
};
use windows::Win32::Graphics::Gdi::{
    CreateRectRgn, DeleteObject, EnumDisplayMonitors, GetMonitorInfoW, MonitorFromPoint,
    MonitorFromWindow, HDC, HMONITOR, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::Ole::CF_UNICODETEXT;
use windows::Win32::System::StationsAndDesktops::{
    GetThreadDesktop, GetUserObjectInformationW, UOI_NAME,
};
use windows::Win32::System::Threading::{
    AttachThreadInput, GetCurrentThreadId, OpenProcess, QueryFullProcessImageNameW,
    PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Accessibility::{SetWinEventHook, HWINEVENTHOOK};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP,
    VIRTUAL_KEY, VK_CONTROL, VK_LBUTTON, VK_RBUTTON, VK_V,
};
use windows::Win32::UI::Shell::{
    SHQueryUserNotificationState, ShellExecuteW, QUNS_PRESENTATION_MODE,
    QUNS_RUNNING_D3D_FULL_SCREEN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, EnumWindows, GetClassNameW, GetCursorPos, GetForegroundWindow, GetMessageW,
    GetSystemMetrics, GetWindowLongPtrW, GetWindowRect, GetWindowTextW, GetWindowThreadProcessId,
    IsIconic, IsWindowVisible, IsZoomed, SetForegroundWindow, SetTimer, SetWindowLongPtrW,
    SetWindowPos, ShowWindow, EVENT_SYSTEM_FOREGROUND, GWL_EXSTYLE, GWL_STYLE, HWND_TOPMOST,
    MONITORINFOF_PRIMARY, MSG, SM_SWAPBUTTON, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOOWNERZORDER, SWP_NOSIZE, SW_HIDE, SW_RESTORE, SW_SHOWNOACTIVATE, SW_SHOWNORMAL,
    WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_TIMER, WS_CAPTION, WS_EX_APPWINDOW,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
};

#[derive(Debug, Default)]
pub struct Win32PlatformBridge;

static FOREGROUND_LISTENERS: OnceLock<Mutex<Vec<ForegroundCallback>>> = OnceLock::new();
static MONITOR_LISTENERS: OnceLock<Mutex<Vec<MonitorChangeCallback>>> = OnceLock::new();
static HOVER_LISTENERS: OnceLock<Mutex<Vec<NativeHoverCallback>>> = OnceLock::new();
static WATCHER_STARTED: OnceLock<()> = OnceLock::new();
static HOVER_WATCHER_STARTED: OnceLock<()> = OnceLock::new();
static PILL_HWND_HANDLE: AtomicUsize = AtomicUsize::new(0);
static FULLSCREEN_GAME_ACTIVE: AtomicBool = AtomicBool::new(false);
static LAST_PILL_DWM_DPI: AtomicU32 = AtomicU32::new(0);
// P0-5: include `window_title` and exclusive-fullscreen flag so switching tabs or entering D3D
// exclusive fullscreen fires foreground change notifications promptly.
static LAST_WATCHED_STATE: OnceLock<Mutex<(usize, bool, bool, String)>> = OnceLock::new();
static LAST_MONITOR_RECTS: OnceLock<Mutex<Vec<MonitorRect>>> = OnceLock::new();

fn listeners_vec() -> &'static Mutex<Vec<ForegroundCallback>> {
    FOREGROUND_LISTENERS.get_or_init(|| Mutex::new(Vec::new()))
}

fn monitor_listeners_vec() -> &'static Mutex<Vec<MonitorChangeCallback>> {
    MONITOR_LISTENERS.get_or_init(|| Mutex::new(Vec::new()))
}

fn hover_listeners_vec() -> &'static Mutex<Vec<NativeHoverCallback>> {
    HOVER_LISTENERS.get_or_init(|| Mutex::new(Vec::new()))
}

fn last_watched_state() -> &'static Mutex<(usize, bool, bool, String)> {
    LAST_WATCHED_STATE.get_or_init(|| Mutex::new((0, false, false, String::new())))
}

fn last_monitor_rects() -> &'static Mutex<Vec<MonitorRect>> {
    LAST_MONITOR_RECTS.get_or_init(|| Mutex::new(Vec::new()))
}

fn collect_monitor_work_rects() -> Vec<MonitorRect> {
    let mut rects: Vec<MonitorRect> = Vec::new();
    unsafe {
        let ptr = &mut rects as *mut Vec<MonitorRect> as isize;
        let _ = EnumDisplayMonitors(None, None, Some(enum_monitors_proc), LPARAM(ptr));
    }
    rects.sort_by_key(|m| !m.is_primary);
    rects
}

fn check_and_dispatch_monitor_changes() {
    let current = collect_monitor_work_rects();
    if current.is_empty() {
        return;
    }
    let changed = if let Ok(mut prev) = last_monitor_rects().lock() {
        if prev.is_empty() {
            *prev = current.clone();
            false
        } else if *prev != current {
            *prev = current.clone();
            true
        } else {
            false
        }
    } else {
        false
    };

    if changed {
        let cbs: Vec<MonitorChangeCallback> = monitor_listeners_vec()
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        for cb in cbs {
            cb(current.clone());
        }
    }
}

fn ensure_win32_watcher_thread() {
    WATCHER_STARTED.get_or_init(|| {
        if let Ok(mut prev) = last_monitor_rects().lock() {
            *prev = collect_monitor_work_rects();
        }
        let _ = thread::Builder::new()
            .name("tracka-win32-focus-hook".to_string())
            .spawn(|| unsafe {
                let hook = SetWinEventHook(
                    EVENT_SYSTEM_FOREGROUND,
                    EVENT_SYSTEM_FOREGROUND,
                    None,
                    Some(foreground_event_proc),
                    0,
                    0,
                    WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
                );
                if hook.is_invalid() {
                    return;
                }
                let _ = SetTimer(None, 0, 600, None);
                let mut msg = MSG::default();
                while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                    if msg.message == WM_TIMER {
                        let fg = GetForegroundWindow();
                        dispatch_foreground_info(fg, false);
                        check_and_dispatch_monitor_changes();
                    }
                }
            });
    });
}

fn dispatch_foreground_info(hwnd: HWND, force_if_same_hwnd: bool) {
    if hwnd.0.is_null() {
        return;
    }
    let Some(info) = query_window_info(hwnd) else {
        return;
    };
    if info.process_id == std::process::id() {
        return;
    }
    let state_tuple = (
        info.hwnd,
        info.is_fullscreen,
        info.is_exclusive_fullscreen,
        info.window_title.clone(),
    );
    if let Ok(mut last) = last_watched_state().lock() {
        if !force_if_same_hwnd && *last == state_tuple {
            return;
        }
        *last = state_tuple;
    }
    let cbs: Vec<ForegroundCallback> = listeners_vec()
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default();
    for cb in cbs {
        cb(info.clone());
    }
}

unsafe extern "system" fn foreground_event_proc(
    _hook: HWINEVENTHOOK,
    _event: u32,
    hwnd: HWND,
    _id_object: i32,
    _id_child: i32,
    _event_thread: u32,
    _event_time: u32,
) {
    dispatch_foreground_info(hwnd, true);
}

fn query_exe_name_for_pid(pid: u32) -> String {
    if pid == 0 {
        return String::new();
    }
    unsafe {
        let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return String::new();
        };
        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_FORMAT(0),
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(handle);
        if !ok || len == 0 {
            return String::new();
        }
        let full = String::from_utf16_lossy(&buf[..len as usize]);
        full.rsplit(['\\', '/']).next().unwrap_or(&full).to_string()
    }
}

pub(crate) fn query_window_title(hwnd: HWND) -> String {
    unsafe {
        let mut buf = [0u16; 512];
        let len = GetWindowTextW(hwnd, &mut buf);
        if len <= 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..len as usize])
    }
}

fn query_window_class(hwnd: HWND) -> String {
    unsafe {
        let mut buf = [0u16; 128];
        let len = GetClassNameW(hwnd, &mut buf);
        if len <= 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..len as usize])
    }
}

/// Returns `(is_fullscreen, is_exclusive_d3d_fullscreen)`.
fn is_window_fullscreen(hwnd: HWND) -> (bool, bool) {
    unsafe {
        // 1) Official Windows Shell state for exclusive D3D fullscreen games & presentations
        if let Ok(state) = SHQueryUserNotificationState() {
            if state == QUNS_RUNNING_D3D_FULL_SCREEN {
                return (true, true);
            }
            if state == QUNS_PRESENTATION_MODE {
                return (true, false);
            }
        }

        let class = query_window_class(hwnd);
        if matches!(
            class.as_str(),
            "Progman"
                | "WorkerW"
                | "Shell_TrayWnd"
                | "Shell_SecondaryTrayWnd"
                | "NotifyIconOverflowWindow"
        ) {
            return (false, false);
        }
        // Maximized desktop apps (IDEs, browsers, terminals) have `WS_CAPTION` + `IsZoomed == true`
        // — never misclassify them as fullscreen even on secondary/auto-hide monitors!
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
        let has_caption = (style & (WS_CAPTION.0 as isize)) != 0;
        if IsZoomed(hwnd).as_bool() && has_caption {
            return (false, false);
        }

        // Prefer DWM extended frame bounds (excludes invisible Windows 11 drop-shadow borders)
        let mut wrect = RECT::default();
        let got_dwm = DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut wrect as *mut RECT as *mut core::ffi::c_void,
            std::mem::size_of::<RECT>() as u32,
        )
        .is_ok();
        if !got_dwm && GetWindowRect(hwnd, &mut wrect).is_err() {
            return (false, false);
        }
        if (wrect.right - wrect.left) < 640 || (wrect.bottom - wrect.top) < 480 {
            return (false, false);
        }
        let hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(hmon, &mut mi).as_bool() {
            return (false, false);
        }
        let m = mi.rcMonitor;
        // Allow ±1px tolerance so Unity/Unreal borderless games sized `(W, H-1)` to avoid
        // legacy DWM exclusive-flip issues are still accurately detected as fullscreen.
        let covers_monitor = wrect.left <= m.left + 1
            && wrect.top <= m.top + 1
            && wrect.right >= m.right - 1
            && wrect.bottom >= m.bottom - 1;

        // Browser HTML5 video fullscreen / F11 / video players / borderless fullscreen games:
        // cover the full `rcMonitor` (including taskbar area) AND strip `WS_CAPTION` (or are not zoomed).
        (covers_monitor && (!has_caption || !IsZoomed(hwnd).as_bool()), false)
    }
}

fn query_window_info(hwnd: HWND) -> Option<ForegroundInfo> {
    if hwnd.0.is_null() {
        return None;
    }
    unsafe {
        let mut pid: u32 = 0;
        let _ = GetWindowThreadProcessId(hwnd, Some(&mut pid));
        let app_name = query_exe_name_for_pid(pid);
        let window_title = query_window_title(hwnd);
        let (is_fullscreen, is_exclusive_fullscreen) = is_window_fullscreen(hwnd);
        Some(ForegroundInfo {
            hwnd: hwnd.0 as usize,
            process_id: pid,
            app_name,
            window_title,
            is_fullscreen,
            is_exclusive_fullscreen,
        })
    }
}

#[derive(Clone)]
pub(crate) struct EnumWindowEntry {
    pub(crate) hwnd: HWND,
    pub(crate) pid: u32,
    pub(crate) exe_lower: String,
    pub(crate) title: String,
}

unsafe extern "system" fn enum_windows_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    if !IsWindowVisible(hwnd).as_bool() {
        return BOOL(1);
    }
    let title = query_window_title(hwnd);
    if title.trim().is_empty() {
        return BOOL(1);
    }
    let mut pid: u32 = 0;
    let _ = GetWindowThreadProcessId(hwnd, Some(&mut pid));
    let exe_lower = query_exe_name_for_pid(pid).to_ascii_lowercase();
    let list = &mut *(lparam.0 as *mut Vec<EnumWindowEntry>);
    list.push(EnumWindowEntry {
        hwnd,
        pid,
        exe_lower,
        title,
    });
    BOOL(1)
}

fn enumerate_visible_windows() -> Vec<EnumWindowEntry> {
    let mut list = Vec::with_capacity(64);
    unsafe {
        let ptr = &mut list as *mut Vec<EnumWindowEntry> as isize;
        let _ = EnumWindows(Some(enum_windows_proc), LPARAM(ptr));
    }
    list
}

fn collect_ancestor_pids(start_pid: u32) -> Vec<u32> {
    let mut chain = vec![start_pid];
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return chain;
        };
        let mut table: HashMap<u32, u32> = HashMap::with_capacity(256);
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        if Process32FirstW(snap, &mut entry).is_ok() {
            loop {
                table.insert(entry.th32ProcessID, entry.th32ParentProcessID);
                if Process32NextW(snap, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);

        let mut cur = start_pid;
        for _ in 0..8 {
            let Some(&ppid) = table.get(&cur) else {
                break;
            };
            if ppid == 0 || ppid == cur || chain.contains(&ppid) {
                break;
            }
            chain.push(ppid);
            cur = ppid;
        }
    }
    chain
}

pub(crate) fn activate_hwnd(hwnd: HWND) -> bool {
    unsafe {
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        if SetForegroundWindow(hwnd).as_bool() {
            return true;
        }
        // Fallback: briefly attach input thread to foreground window to satisfy Win32 focus lock
        let fg = GetForegroundWindow();
        let cur_tid = GetCurrentThreadId();
        let fg_tid = if !fg.0.is_null() {
            GetWindowThreadProcessId(fg, None)
        } else {
            0
        };
        if fg_tid != 0 && fg_tid != cur_tid {
            let attached = AttachThreadInput(cur_tid, fg_tid, true).as_bool();
            let _ = BringWindowToTop(hwnd);
            let ok = SetForegroundWindow(hwnd).as_bool();
            if attached {
                let _ = AttachThreadInput(cur_tid, fg_tid, false);
            }
            return ok;
        }
        let _ = BringWindowToTop(hwnd);
        SetForegroundWindow(hwnd).as_bool()
    }
}

fn open_uri_via_shell(uri: &str) -> bool {
    if !crate::is_allowed_deep_link_uri(uri) {
        return false;
    }
    let op_wide: Vec<u16> = OsStr::new("open").encode_wide().chain(Some(0)).collect();
    let uri_wide: Vec<u16> = OsStr::new(uri).encode_wide().chain(Some(0)).collect();
    unsafe {
        let res = ShellExecuteW(
            None,
            PCWSTR(op_wide.as_ptr()),
            PCWSTR(uri_wide.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
        (res.0 as isize) > 32
    }
}

unsafe extern "system" fn enum_monitors_proc(
    hmon: HMONITOR,
    _hdc: HDC,
    _rect: *mut RECT,
    lparam: LPARAM,
) -> BOOL {
    let mut mi = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if GetMonitorInfoW(hmon, &mut mi).as_bool() {
        let out = &mut *(lparam.0 as *mut Vec<MonitorRect>);
        out.push(MonitorRect {
            left: mi.rcWork.left,
            top: mi.rcWork.top,
            right: mi.rcWork.right,
            bottom: mi.rcWork.bottom,
            is_primary: (mi.dwFlags & MONITORINFOF_PRIMARY) != 0,
        });
    }
    BOOL(1)
}

/// Eliminates Windows 11 DWM's 1px rectangular/rounded frame border (`DWMWA_BORDER_COLOR`),
/// disables system Mica/Acrylic plates (`DWMSBT_NONE`), and re-anchors empty-region
/// `DwmEnableBlurBehindWindow` per-pixel alpha transparency after any `SWP_FRAMECHANGED` update.
unsafe fn apply_transparent_borderless_dwm(hwnd: HWND) {
    let border_none: u32 = DWMWA_COLOR_NONE;
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_BORDER_COLOR,
        &border_none as *const u32 as *const core::ffi::c_void,
        std::mem::size_of::<u32>() as u32,
    );
    let corner_pref = DWMWCP_DONOTROUND;
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_WINDOW_CORNER_PREFERENCE,
        &corner_pref as *const _ as *const core::ffi::c_void,
        std::mem::size_of_val(&corner_pref) as u32,
    );
    let backdrop_none = DWMSBT_NONE;
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_SYSTEMBACKDROP_TYPE,
        &backdrop_none as *const _ as *const core::ffi::c_void,
        std::mem::size_of_val(&backdrop_none) as u32,
    );

    let region = CreateRectRgn(0, 0, -1, -1);
    let bb = DWM_BLURBEHIND {
        dwFlags: DWM_BB_ENABLE | DWM_BB_BLURREGION,
        fEnable: BOOL(1),
        hRgnBlur: region,
        fTransitionOnMaximized: BOOL(0),
    };
    let _ = DwmEnableBlurBehindWindow(hwnd, &bb);
    if !region.is_invalid() {
        let _ = DeleteObject(region.into());
    }
}

/// Applies DWM borderless transparency on the pill HWND ONLY on initial setup or when the window's
/// monitor DPI changes — avoiding costly `DwmEnableBlurBehindWindow` compositor flushes on every
/// routine Dynamic Island expand/collapse resize.
unsafe fn ensure_pill_dwm_for_current_dpi(hwnd: HWND, force: bool) {
    let dpi = GetDpiForWindow(hwnd).max(96);
    let prev = LAST_PILL_DWM_DPI.load(Ordering::Relaxed);
    if force || prev != dpi {
        apply_transparent_borderless_dwm(hwnd);
        LAST_PILL_DWM_DPI.store(dpi, Ordering::Relaxed);
    }
}

fn ensure_win32_hover_watcher_thread() {
    HOVER_WATCHER_STARTED.get_or_init(|| {
        let _ = thread::Builder::new()
            .name("tracka-win32-hover-bridge".to_string())
            .spawn(|| {
                let mut prev_hovered = false;
                let mut prev_x: i32 = i32::MIN;
                let mut prev_y: i32 = i32::MIN;
                loop {
                    let raw = PILL_HWND_HANDLE.load(Ordering::Relaxed);
                    if raw == 0 || FULLSCREEN_GAME_ACTIVE.load(Ordering::Relaxed) {
                        if prev_hovered {
                            prev_hovered = false;
                            prev_x = i32::MIN;
                            prev_y = i32::MIN;
                            let cbs: Vec<NativeHoverCallback> = hover_listeners_vec()
                                .lock()
                                .map(|g| g.clone())
                                .unwrap_or_default();
                            for cb in cbs {
                                cb("pill", NativeHoverEvent { hovered: false, x: -1.0, y: -1.0 });
                            }
                        }
                        thread::sleep(Duration::from_millis(250));
                        continue;
                    }
                    let hwnd = HWND(raw as *mut core::ffi::c_void);
                    let visible = unsafe { IsWindowVisible(hwnd).as_bool() };
                    if !visible {
                        if prev_hovered {
                            prev_hovered = false;
                            prev_x = i32::MIN;
                            prev_y = i32::MIN;
                            let cbs: Vec<NativeHoverCallback> = hover_listeners_vec()
                                .lock()
                                .map(|g| g.clone())
                                .unwrap_or_default();
                            for cb in cbs {
                                cb("pill", NativeHoverEvent { hovered: false, x: -1.0, y: -1.0 });
                            }
                        }
                        thread::sleep(Duration::from_millis(200));
                        continue;
                    }

                    let mut rect = RECT::default();
                    let mut pt = POINT::default();
                    let ok = unsafe {
                        GetWindowRect(hwnd, &mut rect).is_ok() && GetCursorPos(&mut pt).is_ok()
                    };
                    if ok {
                        let inside = pt.x >= rect.left
                            && pt.x < rect.right
                            && pt.y >= rect.top
                            && pt.y < rect.bottom;
                        let local_px_x = pt.x - rect.left;
                        let local_px_y = pt.y - rect.top;
                        let changed = inside != prev_hovered
                            || (inside && (local_px_x != prev_x || local_px_y != prev_y));
                        if changed {
                            prev_hovered = inside;
                            prev_x = local_px_x;
                            prev_y = local_px_y;
                            let dpi = unsafe { GetDpiForWindow(hwnd) };
                            let scale = if dpi >= 96 { (dpi as f64) / 96.0 } else { 1.0 };
                            let ev = if inside {
                                NativeHoverEvent {
                                    hovered: true,
                                    x: (local_px_x as f64) / scale,
                                    y: (local_px_y as f64) / scale,
                                }
                            } else {
                                NativeHoverEvent {
                                    hovered: false,
                                    x: -1.0,
                                    y: -1.0,
                                }
                            };
                            let cbs: Vec<NativeHoverCallback> = hover_listeners_vec()
                                .lock()
                                .map(|g| g.clone())
                                .unwrap_or_default();
                            for cb in cbs {
                                cb("pill", ev);
                            }
                        }
                    }
                    thread::sleep(Duration::from_millis(if prev_hovered { 45 } else { 85 }));
                }
            });
    });
}

fn write_win32_clipboard_utf16(text: &str) -> Result<bool, PlatformError> {
    let mut wide: Vec<u16> = OsStr::new(text).encode_wide().collect();
    wide.push(0);
    let byte_len = wide.len() * std::mem::size_of::<u16>();

    unsafe {
        let mut opened = false;
        for _ in 0..4 {
            if OpenClipboard(None).is_ok() {
                opened = true;
                break;
            }
            thread::sleep(Duration::from_millis(8));
        }
        if !opened {
            return Err(PlatformError::WindowOp("无法打开 Windows 剪贴板".to_string()));
        }

        let _ = EmptyClipboard();
        let Ok(hmem) = GlobalAlloc(GMEM_MOVEABLE, byte_len) else {
            let _ = CloseClipboard();
            return Err(PlatformError::WindowOp("剪贴板内存分配失败".to_string()));
        };
        let ptr = GlobalLock(hmem) as *mut u16;
        if ptr.is_null() {
            let _ = GlobalFree(Some(hmem));
            let _ = CloseClipboard();
            return Err(PlatformError::WindowOp("剪贴板内存锁定失败".to_string()));
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
        let _ = GlobalUnlock(hmem);

        if SetClipboardData(CF_UNICODETEXT.0 as u32, Some(HANDLE(hmem.0))).is_err() {
            let _ = GlobalFree(Some(hmem));
            let _ = CloseClipboard();
            return Err(PlatformError::WindowOp("写入 Windows 剪贴板失败".to_string()));
        }
        let _ = CloseClipboard();
    }
    Ok(true)
}

fn send_win32_ctrl_v() -> bool {
    let make_key = |vk: VIRTUAL_KEY, key_up: bool| -> INPUT {
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: 0,
                    dwFlags: if key_up {
                        KEYEVENTF_KEYUP
                    } else {
                        Default::default()
                    },
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        }
    };
    let inputs = [
        make_key(VK_CONTROL, false),
        make_key(VK_V, false),
        make_key(VK_V, true),
        make_key(VK_CONTROL, true),
    ];
    let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
    sent == inputs.len() as u32
}

impl PlatformBridge for Win32PlatformBridge {
    fn configure_transparent_undecorated_window(
        &self,
        raw_window_handle: usize,
    ) -> Result<(), PlatformError> {
        if raw_window_handle == 0 {
            return Err(PlatformError::WindowOp("null HWND".to_string()));
        }
        unsafe {
            let hwnd = HWND(raw_window_handle as *mut core::ffi::c_void);
            apply_transparent_borderless_dwm(hwnd);
        }
        Ok(())
    }

    fn configure_non_activating_pill(&self, raw_window_handle: usize) -> Result<(), PlatformError> {
        if raw_window_handle == 0 {
            return Err(PlatformError::WindowOp("null HWND".to_string()));
        }
        PILL_HWND_HANDLE.store(raw_window_handle, Ordering::Relaxed);
        unsafe {
            let hwnd = HWND(raw_window_handle as *mut core::ffi::c_void);
            let cur_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            let new_style = (cur_style & !(WS_EX_APPWINDOW.0 as isize))
                | (WS_EX_NOACTIVATE.0 as isize)
                | (WS_EX_TOOLWINDOW.0 as isize)
                | (WS_EX_TOPMOST.0 as isize);
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, new_style);
            let _ = SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
            ensure_pill_dwm_for_current_dpi(hwnd, true);
        }
        Ok(())
    }

    fn show_non_activating_pill(
        &self,
        raw_window_handle: usize,
        x: i32,
        y: i32,
    ) -> Result<(), PlatformError> {
        if raw_window_handle == 0 {
            return Err(PlatformError::WindowOp("null HWND".to_string()));
        }
        PILL_HWND_HANDLE.store(raw_window_handle, Ordering::Relaxed);
        unsafe {
            let hwnd = HWND(raw_window_handle as *mut core::ffi::c_void);
            let cur_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            let new_style = (cur_style & !(WS_EX_APPWINDOW.0 as isize))
                | (WS_EX_NOACTIVATE.0 as isize)
                | (WS_EX_TOOLWINDOW.0 as isize)
                | (WS_EX_TOPMOST.0 as isize);
            let style_changed = new_style != cur_style;
            if style_changed {
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, new_style);
            }
            let swp_flags = if style_changed {
                SWP_FRAMECHANGED | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER
            } else {
                SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER
            };
            let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), x, y, 0, 0, swp_flags);
            ensure_pill_dwm_for_current_dpi(hwnd, style_changed);
            // Strictly use SW_SHOWNOACTIVATE (never Tauri's SW_SHOW) so fullscreen videos
            // never lose foreground focus and Windows Explorer never pops up the taskbar!
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
        Ok(())
    }

    fn move_non_activating_pill(
        &self,
        raw_window_handle: usize,
        x: i32,
        y: i32,
    ) -> Result<(), PlatformError> {
        if raw_window_handle == 0 {
            return Err(PlatformError::WindowOp("null HWND".to_string()));
        }
        unsafe {
            let hwnd = HWND(raw_window_handle as *mut core::ffi::c_void);
            let _ = SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                x,
                y,
                0,
                0,
                SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
            );
        }
        Ok(())
    }

    fn drag_non_activating_pill(&self, raw_window_handle: usize) -> Result<bool, PlatformError> {
        if raw_window_handle == 0 {
            return Ok(false);
        }
        let hwnd = HWND(raw_window_handle as *mut core::ffi::c_void);
        let (start_mx, start_my, start_wx, start_wy, primary_vk) = unsafe {
            if !IsWindowVisible(hwnd).as_bool() {
                return Ok(false);
            }
            let mut pt = POINT::default();
            let mut rect = RECT::default();
            if GetCursorPos(&mut pt).is_err() || GetWindowRect(hwnd, &mut rect).is_err() {
                return Ok(false);
            }
            let vk = if GetSystemMetrics(SM_SWAPBUTTON) != 0 {
                VK_RBUTTON.0 as i32
            } else {
                VK_LBUTTON.0 as i32
            };
            (pt.x, pt.y, rect.left, rect.top, vk)
        };

        let mut last_pos = (start_wx, start_wy);
        let safety_deadline = Instant::now() + Duration::from_secs(30);

        while Instant::now() < safety_deadline {
            let pressed = unsafe { (GetAsyncKeyState(primary_vk) as u16 & 0x8000) != 0 };
            if !pressed {
                break;
            }
            let mut pt = POINT::default();
            if unsafe { GetCursorPos(&mut pt).is_ok() } {
                let nx = start_wx + (pt.x - start_mx);
                let ny = start_wy + (pt.y - start_my);
                if (nx, ny) != last_pos {
                    last_pos = (nx, ny);
                    unsafe {
                        let _ = SetWindowPos(
                            hwnd,
                            Some(HWND_TOPMOST),
                            nx,
                            ny,
                            0,
                            0,
                            SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
                        );
                    }
                }
            }
            thread::sleep(Duration::from_millis(8));
        }

        Ok(true)
    }

    fn resize_and_move_non_activating_pill(
        &self,
        raw_window_handle: usize,
        x: i32,
        y: i32,
        width: u32,
        height: u32,
    ) -> Result<(), PlatformError> {
        if raw_window_handle == 0 {
            return Err(PlatformError::WindowOp("null HWND".to_string()));
        }
        PILL_HWND_HANDLE.store(raw_window_handle, Ordering::Relaxed);
        unsafe {
            let hwnd = HWND(raw_window_handle as *mut core::ffi::c_void);
            let _ = SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                x,
                y,
                width as i32,
                height as i32,
                SWP_NOACTIVATE | SWP_NOOWNERZORDER,
            );
            // Only re-assert borderless DWM attributes on cross-DPI monitor transitions so routine
            // expand/collapse animations never trigger synchronous DWM blur-behind rebuilds.
            ensure_pill_dwm_for_current_dpi(hwnd, false);
        }
        Ok(())
    }

    fn hide_pill_window(&self, raw_window_handle: usize) -> Result<(), PlatformError> {
        if raw_window_handle == 0 {
            return Ok(());
        }
        unsafe {
            let hwnd = HWND(raw_window_handle as *mut core::ffi::c_void);
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
        Ok(())
    }

    fn is_window_visible(&self, raw_window_handle: usize) -> bool {
        if raw_window_handle == 0 {
            return false;
        }
        unsafe {
            let hwnd = HWND(raw_window_handle as *mut core::ffi::c_void);
            IsWindowVisible(hwnd).as_bool()
        }
    }

    fn get_foreground_window_info(&self) -> Option<ForegroundInfo> {
        unsafe {
            let hwnd = GetForegroundWindow();
            query_window_info(hwnd)
        }
    }

    fn start_foreground_watcher(&self, callback: ForegroundCallback) -> Result<(), PlatformError> {
        if let Ok(mut list) = listeners_vec().lock() {
            list.push(callback);
        }
        ensure_win32_watcher_thread();
        Ok(())
    }

    fn start_monitor_watcher(&self, callback: MonitorChangeCallback) -> Result<(), PlatformError> {
        if let Ok(mut list) = monitor_listeners_vec().lock() {
            list.push(callback);
        }
        ensure_win32_watcher_thread();
        Ok(())
    }

    fn start_native_hover_watcher(&self, callback: NativeHoverCallback) -> Result<(), PlatformError> {
        if let Ok(mut list) = hover_listeners_vec().lock() {
            list.push(callback);
        }
        ensure_win32_hover_watcher_thread();
        Ok(())
    }

    fn copy_text_to_clipboard(&self, text: &str) -> Result<bool, PlatformError> {
        write_win32_clipboard_utf16(text)
    }

    fn scale_factor_for_point(&self, x: i32, y: i32) -> Option<f64> {
        unsafe {
            let hmon = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
            if hmon.is_invalid() {
                return None;
            }
            let mut dpi_x: u32 = 96;
            let mut dpi_y: u32 = 96;
            if GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y).is_ok()
                && dpi_x >= 96
            {
                Some(((dpi_x as f64) / 96.0).clamp(1.0, 4.0))
            } else {
                None
            }
        }
    }

    fn focus_session_window(&self, target: &HostWindowRef) -> Result<FocusOutcome, PlatformError> {
        let mut diag: Vec<String> = vec![format!(
            "target host_app={:?} ws={:?} hint={:?} last_hwnd={:?}",
            target.host_app,
            target.workspace_matcher,
            target
                .session_title_hint
                .as_deref()
                .map(|s| truncate_diag_label(s, 32)),
            target.last_window_hwnd
        )];

        let pane_switched = target
            .terminal_pane_id
            .as_deref()
            .is_some_and(try_activate_terminal_pane);

        let windows = enumerate_visible_windows();
        let ancestors = target
            .agent_pid
            .map(collect_ancestor_pids)
            .unwrap_or_default();

        // Tier 1: If target belongs to Windows Terminal (or a terminal with Windows Terminal open),
        // search ALL open Windows Terminal tabs via Win32 UI Automation first so background tabs win!
        let host_is_terminal = target
            .host_app
            .as_deref()
            .map(|h| crate::is_terminal_exe(h))
            .unwrap_or(false);
        if host_is_terminal || target.host_app.is_none() {
            let wt_windows: Vec<EnumWindowEntry> = windows
                .iter()
                .filter(|w| w.exe_lower == "windowsterminal.exe")
                .cloned()
                .collect();
            if !wt_windows.is_empty()
                && (target.session_title_hint.is_some()
                    || target.workspace_matcher.is_some()
                    || !target.workspace_ancestors.is_empty())
            {
                if let Some(wt_hwnd) = try_switch_windows_terminal_tab(&wt_windows, target) {
                    diag.push(format!("wt_tab_switched hwnd={}", wt_hwnd.0 as usize));
                    diag.push("outcome=FocusedExactSession".to_string());
                    write_last_jump_diag(&diag);
                    return Ok(FocusOutcome::FocusedExactSession);
                }
            }
        }

        // Tier 2: Score EVERY visible window deterministically (HWND > Ancestor PID > Session Title > Workspace > Ancestor Folder > App Fallback)
        let mut scored_windows: Vec<(u32, &EnumWindowEntry)> = Vec::new();
        for w in &windows {
            let cand = WindowCandidate {
                hwnd: w.hwnd.0 as usize,
                pid: w.pid,
                exe_lower: &w.exe_lower,
                title: &w.title,
            };
            let sc = score_window_candidate(&cand, target, &ancestors);
            if sc > 0 {
                scored_windows.push((sc, w));
            }
        }
        scored_windows.sort_by(|a, b| b.0.cmp(&a.0));

        if let Some(&(score, win)) = scored_windows.first() {
            diag.push(format!(
                "best_win exe={} hwnd={} score={} title={}",
                win.exe_lower,
                win.hwnd.0 as usize,
                score,
                truncate_diag_label(&win.title, 40)
            ));

            let is_agent_app_window = matches!(
                win.exe_lower.as_str(),
                "cursor.exe" | "antigravity.exe"
            );
            if score < 300 && !is_agent_app_window {
                if let Some(ref uri) = target.deep_link_uri {
                    if open_uri_via_shell(uri) {
                        diag.push("outcome=OpenedViaDeepLink".to_string());
                        write_last_jump_diag(&diag);
                        return Ok(FocusOutcome::OpenedViaDeepLink);
                    }
                }
            }

            let was_iconic = unsafe { IsIconic(win.hwnd).as_bool() };
            activate_hwnd(win.hwnd);

            if pane_switched {
                diag.push("outcome=FocusedExactSession(pane)".to_string());
                write_last_jump_diag(&diag);
                return Ok(FocusOutcome::FocusedExactSession);
            }

            // Tier 3: For multi-conversation IDEs (Antigravity / Cursor / VS Code / Windsurf),
            // switch to the exact conversation via Win32 UI Automation across the focused window
            // (and up to 2 sibling windows of the same IDE in case the conversation lives in another window).
            let is_multi_conv_ide = matches!(
                win.exe_lower.as_str(),
                "antigravity.exe" | "cursor.exe" | "code.exe" | "windsurf.exe"
            );
            if is_multi_conv_ide {
                if let Some(ref st) = target.session_title_hint {
                    // Brief DWM settle after bringing the IDE to foreground so UIA rects & hit-test are current
                    thread::sleep(Duration::from_millis(if was_iconic { 120 } else { 45 }));

                    if try_switch_ide_conversation_via_uia(
                        win.hwnd,
                        &win.exe_lower,
                        st,
                        target.workspace_matcher.as_deref(),
                        true,
                        &mut diag,
                    ) {
                        diag.push("outcome=FocusedExactSession(uia)".to_string());
                        write_last_jump_diag(&diag);
                        return Ok(FocusOutcome::FocusedExactSession);
                    }

                    // Check up to 2 sibling windows of the same IDE (multi-window setups)
                    let mut sibling_checked = 0usize;
                    for &(_, sib) in scored_windows.iter().skip(1) {
                        if sib.exe_lower != win.exe_lower || sib.hwnd == win.hwnd {
                            continue;
                        }
                        if sibling_checked >= 2 {
                            break;
                        }
                        sibling_checked += 1;
                        if try_switch_ide_conversation_via_uia(
                            sib.hwnd,
                            &sib.exe_lower,
                            st,
                            target.workspace_matcher.as_deref(),
                            false,
                            &mut diag,
                        ) {
                            diag.push("outcome=FocusedExactSession(uia_sibling)".to_string());
                            write_last_jump_diag(&diag);
                            return Ok(FocusOutcome::FocusedExactSession);
                        }
                    }

                    // Honest outcome: if window title literally contains the distinct session title,
                    // that exact session is already active; otherwise report FocusedExactWindow.
                    let win_title_has_hint = st.trim().chars().count() >= 4
                        && win
                            .title
                            .to_ascii_lowercase()
                            .contains(&st.trim().to_ascii_lowercase());
                    let outcome = if win_title_has_hint {
                        FocusOutcome::FocusedExactSession
                    } else if score >= 300 {
                        FocusOutcome::FocusedExactWindow
                    } else {
                        FocusOutcome::FocusedFallbackProcessWindow
                    };
                    diag.push(format!("outcome={outcome:?}(ide_no_uia_switch)"));
                    write_last_jump_diag(&diag);
                    return Ok(outcome);
                }
            }

            let outcome = if score >= 740 {
                FocusOutcome::FocusedExactSession
            } else if score >= 300 {
                FocusOutcome::FocusedExactWindow
            } else {
                FocusOutcome::FocusedFallbackProcessWindow
            };
            diag.push(format!("outcome={outcome:?}"));
            write_last_jump_diag(&diag);
            return Ok(outcome);
        }

        // Tier 4: No matching open window found — try workspace deep-link URI,
        // or for Cursor launch Cursor.exe directly (no folder arg) so Cursor 3.0 opens Agents Window!
        if let Some(ref uri) = target.deep_link_uri {
            if open_uri_via_shell(uri) {
                diag.push("outcome=OpenedViaDeepLink(tier4)".to_string());
                write_last_jump_diag(&diag);
                return Ok(FocusOutcome::OpenedViaDeepLink);
            }
        }
        if target
            .host_app
            .as_deref()
            .is_some_and(|h| h.to_ascii_lowercase().contains("cursor"))
        {
            if let Some(local_appdata) = std::env::var_os("LOCALAPPDATA") {
                let cursor_exe = std::path::PathBuf::from(local_appdata)
                    .join("Programs")
                    .join("cursor")
                    .join("Cursor.exe");
                if cursor_exe.is_file() {
                    if std::process::Command::new(&cursor_exe)
                        .stdin(std::process::Stdio::null())
                        .stdout(std::process::Stdio::null())
                        .stderr(std::process::Stdio::null())
                        .spawn()
                        .is_ok()
                    {
                        diag.push("outcome=OpenedCursorAgentApp(tier4)".to_string());
                        write_last_jump_diag(&diag);
                        return Ok(FocusOutcome::OpenedViaDeepLink);
                    }
                }
            }
        }

        diag.push("outcome=NotFound".to_string());
        write_last_jump_diag(&diag);
        Ok(FocusOutcome::NotFound)
    }

    fn send_paste_shortcut_if_foreground(
        &self,
        expected_host_app: Option<&str>,
        expected_hwnd: Option<usize>,
    ) -> Result<bool, PlatformError> {
        // Brief settle delay after OS window activation before verifying active foreground window
        thread::sleep(Duration::from_millis(170));
        let Some(fg) = self.get_foreground_window_info() else {
            return Ok(false);
        };
        if fg.process_id == std::process::id() {
            return Ok(false);
        }
        let hwnd_ok = expected_hwnd.is_some_and(|h| h != 0 && fg.hwnd == h);
        let app_ok = expected_host_app
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .is_some_and(|exp| {
                let fg_low = fg.app_name.to_ascii_lowercase();
                let exp_low = exp.to_ascii_lowercase();
                fg_low == exp_low
                    || (crate::is_terminal_exe(&fg_low) && crate::is_terminal_exe(&exp_low))
            });
        if !hwnd_ok && !app_ok {
            return Ok(false);
        }
        Ok(send_win32_ctrl_v())
    }

    fn focus_foreground_window(&self, target: &ForegroundInfo) -> Result<bool, PlatformError> {
        if target.hwnd == 0 || target.process_id == std::process::id() {
            return Ok(false);
        }
        unsafe {
            let hwnd = HWND(target.hwnd as *mut core::ffi::c_void);
            if !IsWindowVisible(hwnd).as_bool() {
                return Ok(false);
            }
            Ok(activate_hwnd(hwnd))
        }
    }

    fn open_deep_link(&self, uri: &str) -> Result<bool, PlatformError> {
        if !crate::is_allowed_deep_link_uri(uri) {
            return Ok(false);
        }
        Ok(open_uri_via_shell(uri))
    }

    fn open_release_url(&self, url: &str) -> Result<bool, PlatformError> {
        if !crate::is_allowed_release_url(url) {
            return Ok(false);
        }
        Ok(open_uri_via_shell(url))
    }

    fn monitor_work_rects(&self) -> Vec<MonitorRect> {
        collect_monitor_work_rects()
    }

    fn current_desktop_name(&self) -> Option<String> {
        unsafe {
            let hdesk = GetThreadDesktop(GetCurrentThreadId()).ok()?;
            let mut buf = [0u16; 128];
            let mut needed: u32 = 0;
            GetUserObjectInformationW(
                windows::Win32::Foundation::HANDLE(hdesk.0),
                UOI_NAME,
                Some(buf.as_mut_ptr() as *mut core::ffi::c_void),
                (buf.len() * 2) as u32,
                Some(&mut needed),
            )
            .ok()?;
            let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            let name = String::from_utf16_lossy(&buf[..len]);
            if name.is_empty() {
                None
            } else {
                Some(name)
            }
        }
    }

    fn user_idle_secs(&self) -> Option<u64> {
        use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};

        #[link(name = "kernel32")]
        extern "system" {
            fn GetTickCount() -> u32;
        }

        unsafe {
            let mut info = LASTINPUTINFO {
                cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
                dwTime: 0,
            };
            if GetLastInputInfo(&mut info).as_bool() {
                let now_ticks = GetTickCount();
                let idle_ms = now_ticks.wrapping_sub(info.dwTime) as u64;
                Some(idle_ms / 1000)
            } else {
                None
            }
        }
    }

    fn set_fullscreen_game_active(&self, active: bool) {
        FULLSCREEN_GAME_ACTIVE.store(active, Ordering::Relaxed);
    }
}
