use crate::{
    FocusOutcome, ForegroundCallback, ForegroundInfo, MonitorChangeCallback, MonitorRect,
    PlatformBridge, PlatformError,
};
use std::collections::HashMap;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::sync::{Mutex, OnceLock};
use std::thread;
use tracka_protocol::HostWindowRef;
use windows::core::{BOOL, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, RECT};
use windows::Win32::Graphics::Dwm::{
    DwmEnableBlurBehindWindow, DwmGetWindowAttribute, DwmSetWindowAttribute, DWMSBT_NONE,
    DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE, DWMWA_EXTENDED_FRAME_BOUNDS, DWMWA_SYSTEMBACKDROP_TYPE,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND, DWM_BB_BLURREGION, DWM_BB_ENABLE,
    DWM_BLURBEHIND,
};
use windows::Win32::Graphics::Gdi::{
    CreateRectRgn, DeleteObject, EnumDisplayMonitors, GetMonitorInfoW, MonitorFromWindow, HDC,
    HMONITOR, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{
    AttachThreadInput, GetCurrentThreadId, OpenProcess, QueryFullProcessImageNameW,
    PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Accessibility::{SetWinEventHook, HWINEVENTHOOK};
use windows::Win32::UI::Shell::{
    SHQueryUserNotificationState, ShellExecuteW, QUNS_PRESENTATION_MODE,
    QUNS_RUNNING_D3D_FULL_SCREEN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, EnumWindows, GetClassNameW, GetForegroundWindow, GetMessageW,
    GetWindowLongPtrW, GetWindowRect, GetWindowTextW, GetWindowThreadProcessId, IsIconic,
    IsWindowVisible, IsZoomed, SetForegroundWindow, SetTimer, SetWindowLongPtrW, SetWindowPos,
    ShowWindow, EVENT_SYSTEM_FOREGROUND, GWL_EXSTYLE, GWL_STYLE, HWND_TOPMOST,
    MONITORINFOF_PRIMARY, MSG, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER,
    SWP_NOSIZE, SW_HIDE,
    SW_RESTORE, SW_SHOWNOACTIVATE, SW_SHOWNORMAL, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_TIMER, WS_CAPTION, WS_EX_APPWINDOW, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
};
use windows::Win32::System::StationsAndDesktops::{
    GetThreadDesktop, GetUserObjectInformationW, UOI_NAME,
};

#[derive(Debug, Default)]
pub struct Win32PlatformBridge;

static FOREGROUND_LISTENERS: OnceLock<Mutex<Vec<ForegroundCallback>>> = OnceLock::new();
static MONITOR_LISTENERS: OnceLock<Mutex<Vec<MonitorChangeCallback>>> = OnceLock::new();
static WATCHER_STARTED: OnceLock<()> = OnceLock::new();
static LAST_WATCHED_STATE: OnceLock<Mutex<(usize, bool)>> = OnceLock::new();
static LAST_MONITOR_RECTS: OnceLock<Mutex<Vec<MonitorRect>>> = OnceLock::new();

fn listeners_vec() -> &'static Mutex<Vec<ForegroundCallback>> {
    FOREGROUND_LISTENERS.get_or_init(|| Mutex::new(Vec::new()))
}

fn monitor_listeners_vec() -> &'static Mutex<Vec<MonitorChangeCallback>> {
    MONITOR_LISTENERS.get_or_init(|| Mutex::new(Vec::new()))
}

fn last_watched_state() -> &'static Mutex<(usize, bool)> {
    LAST_WATCHED_STATE.get_or_init(|| Mutex::new((0, false)))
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
    let state_pair = (info.hwnd, info.is_fullscreen);
    if let Ok(mut last) = last_watched_state().lock() {
        if !force_if_same_hwnd && *last == state_pair {
            return;
        }
        *last = state_pair;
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

fn query_window_title(hwnd: HWND) -> String {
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

fn is_window_fullscreen(hwnd: HWND) -> bool {
    unsafe {
        // 1) Official Windows Shell state for exclusive D3D fullscreen games & presentations
        if let Ok(state) = SHQueryUserNotificationState() {
            if state == QUNS_RUNNING_D3D_FULL_SCREEN || state == QUNS_PRESENTATION_MODE {
                return true;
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
            return false;
        }
        // Maximized desktop apps (IDEs, browsers, terminals) have `WS_CAPTION` + `IsZoomed == true`
        // — never misclassify them as fullscreen even on secondary/auto-hide monitors!
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
        let has_caption = (style & (WS_CAPTION.0 as isize)) != 0;
        if IsZoomed(hwnd).as_bool() && has_caption {
            return false;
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
            return false;
        }
        if (wrect.right - wrect.left) < 640 || (wrect.bottom - wrect.top) < 480 {
            return false;
        }
        let hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(hmon, &mut mi).as_bool() {
            return false;
        }
        let m = mi.rcMonitor;
        let covers_monitor = wrect.left <= m.left
            && wrect.top <= m.top
            && wrect.right >= m.right
            && wrect.bottom >= m.bottom;

        // Browser HTML5 video fullscreen / F11 / video players / borderless fullscreen games:
        // cover the full `rcMonitor` (including taskbar area) AND strip `WS_CAPTION` (or are not zoomed).
        covers_monitor && (!has_caption || !IsZoomed(hwnd).as_bool())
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
        let is_fullscreen = is_window_fullscreen(hwnd);
        Some(ForegroundInfo {
            hwnd: hwnd.0 as usize,
            process_id: pid,
            app_name,
            window_title,
            is_fullscreen,
        })
    }
}

struct EnumWindowEntry {
    hwnd: HWND,
    pid: u32,
    exe_lower: String,
    title: String,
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

fn activate_hwnd(hwnd: HWND) -> bool {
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
            apply_transparent_borderless_dwm(hwnd);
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
                x,
                y,
                0,
                0,
                SWP_FRAMECHANGED | SWP_NOSIZE | SWP_NOACTIVATE,
            );
            apply_transparent_borderless_dwm(hwnd);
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

    fn focus_session_window(&self, target: &HostWindowRef) -> Result<FocusOutcome, PlatformError> {
        let windows = enumerate_visible_windows();
        let host_lower = target
            .host_app
            .as_deref()
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty());
        let ws_lower = target
            .workspace_matcher
            .as_deref()
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| s.len() >= 2);

        // Tier 1: Exact App + Workspace Title Match (most accurate across multi-window IDEs & terminals)
        if let Some(ref ws) = ws_lower {
            if let Some(ref host) = host_lower {
                if let Some(win) = windows.iter().find(|w| {
                    (w.exe_lower == *host
                        || (crate::is_terminal_exe(&w.exe_lower) && crate::is_terminal_exe(host)))
                        && w.title.to_ascii_lowercase().contains(ws)
                }) {
                    activate_hwnd(win.hwnd);
                    return Ok(FocusOutcome::FocusedExactWindow);
                }
            }
            // Also match title across known dev IDEs/terminals even if host_app was unknown
            if let Some(win) = windows.iter().find(|w| {
                let is_dev_app = matches!(
                    w.exe_lower.as_str(),
                    "cursor.exe" | "code.exe" | "antigravity.exe"
                ) || crate::is_terminal_exe(&w.exe_lower);
                is_dev_app && w.title.to_ascii_lowercase().contains(ws)
            }) {
                activate_hwnd(win.hwnd);
                return Ok(FocusOutcome::FocusedExactWindow);
            }
        }

        // Tier 2: IDE Deep-Link URI (e.g., `cursor://file/D:/Coding/App`)
        if let Some(ref uri) = target.deep_link_uri {
            if open_uri_via_shell(uri) {
                return Ok(FocusOutcome::OpenedViaDeepLink);
            }
        }

        // Tier 3: Process Ancestor Tree HWND or Host App fallback
        if let Some(agent_pid) = target.agent_pid {
            let ancestors = collect_ancestor_pids(agent_pid);
            if let Some(win) = windows.iter().find(|w| ancestors.contains(&w.pid)) {
                activate_hwnd(win.hwnd);
                return Ok(FocusOutcome::FocusedFallbackProcessWindow);
            }
        }

        if let Some(ref host) = host_lower {
            if let Some(win) = windows.iter().find(|w| w.exe_lower == *host) {
                activate_hwnd(win.hwnd);
                return Ok(FocusOutcome::FocusedFallbackProcessWindow);
            }
            if crate::is_terminal_exe(host) {
                if let Some(win) = windows
                    .iter()
                    .find(|w| crate::is_terminal_exe(&w.exe_lower))
                {
                    activate_hwnd(win.hwnd);
                    return Ok(FocusOutcome::FocusedFallbackProcessWindow);
                }
            }
        }

        Ok(FocusOutcome::NotFound)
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
}
