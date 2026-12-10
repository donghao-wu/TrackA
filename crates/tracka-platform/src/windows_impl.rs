use crate::{
    build_uia_search_needle, classify_ide_ui_zone, is_in_left_sidebar_column,
    parse_valid_terminal_pane, score_terminal_tab_title, score_window_candidate,
    select_best_session_ui_candidate, FocusOutcome, ForegroundCallback, ForegroundInfo, IdeUiZone,
    MonitorChangeCallback, MonitorRect, NativeHoverCallback, NativeHoverEvent, PlatformBridge,
    PlatformError, SessionUiCandidate, WindowCandidate,
};
use std::collections::HashMap;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tracka_protocol::HostWindowRef;
use windows::core::{BOOL, BSTR, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, GlobalFree, HANDLE, HWND, LPARAM, POINT, RECT};
use windows::Win32::System::Variant::VARIANT;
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
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::Ole::CF_UNICODETEXT;
use windows::Win32::System::Threading::{
    AttachThreadInput, GetCurrentThreadId, OpenProcess, QueryFullProcessImageNameW,
    PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationCondition, IUIAutomationElement,
    IUIAutomationInvokePattern, IUIAutomationLegacyIAccessiblePattern,
    IUIAutomationScrollItemPattern, IUIAutomationSelectionItemPattern, IUIAutomationTreeWalker,
    PropertyConditionFlags, PropertyConditionFlags_IgnoreCase,
    PropertyConditionFlags_MatchSubstring, SetWinEventHook, TreeScope_Descendants, HWINEVENTHOOK,
    UIA_ButtonControlTypeId, UIA_ControlTypePropertyId, UIA_DocumentControlTypeId,
    UIA_EditControlTypeId, UIA_HyperlinkControlTypeId, UIA_InvokePatternId,
    UIA_LegacyIAccessiblePatternId, UIA_ListItemControlTypeId, UIA_MenuItemControlTypeId,
    UIA_NamePropertyId, UIA_ScrollItemPatternId, UIA_SelectionItemPatternId,
    UIA_TabItemControlTypeId, UIA_TreeItemControlTypeId, UIA_WindowControlTypeId,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_KEYUP,
    MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEINPUT, VIRTUAL_KEY, VK_CONTROL, VK_V,
};
use windows::Win32::UI::Shell::{
    SHQueryUserNotificationState, ShellExecuteW, QUNS_PRESENTATION_MODE,
    QUNS_RUNNING_D3D_FULL_SCREEN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, EnumWindows, GetAncestor, GetClassNameW, GetCursorPos, GetForegroundWindow,
    GetMessageW, GetWindowLongPtrW, GetWindowRect, GetWindowTextW, GetWindowThreadProcessId,
    IsIconic, IsWindowVisible, IsZoomed, SetCursorPos, SetForegroundWindow, SetTimer,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, WindowFromPoint, EVENT_SYSTEM_FOREGROUND,
    GA_ROOT, GWL_EXSTYLE, GWL_STYLE, HWND_TOPMOST, MONITORINFOF_PRIMARY, MSG, SWP_FRAMECHANGED,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE, SW_HIDE, SW_RESTORE,
    SW_SHOWNOACTIVATE, SW_SHOWNORMAL, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_TIMER,
    WS_CAPTION, WS_EX_APPWINDOW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
};
use windows::Win32::System::StationsAndDesktops::{
    GetThreadDesktop, GetUserObjectInformationW, UOI_NAME,
};

#[derive(Debug, Default)]
pub struct Win32PlatformBridge;

static FOREGROUND_LISTENERS: OnceLock<Mutex<Vec<ForegroundCallback>>> = OnceLock::new();
static MONITOR_LISTENERS: OnceLock<Mutex<Vec<MonitorChangeCallback>>> = OnceLock::new();
static HOVER_LISTENERS: OnceLock<Mutex<Vec<NativeHoverCallback>>> = OnceLock::new();
static WATCHER_STARTED: OnceLock<()> = OnceLock::new();
static HOVER_WATCHER_STARTED: OnceLock<()> = OnceLock::new();
static PILL_HWND_HANDLE: AtomicUsize = AtomicUsize::new(0);
// P0-5: include `window_title` so switching tabs inside Windows Terminal / VS Code / Cursor
// fires foreground change notifications and triggers 3-second Dwell Auto-Ack!
static LAST_WATCHED_STATE: OnceLock<Mutex<(usize, bool, String)>> = OnceLock::new();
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

fn last_watched_state() -> &'static Mutex<(usize, bool, String)> {
    LAST_WATCHED_STATE.get_or_init(|| Mutex::new((0, false, String::new())))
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
    let state_tuple = (info.hwnd, info.is_fullscreen, info.window_title.clone());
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

#[derive(Clone)]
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
                    if raw == 0 {
                        thread::sleep(Duration::from_millis(200));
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

const CREATE_NO_WINDOW_FLAG: u32 = 0x0800_0000;

struct ComScope {
    should_uninit: bool,
}

impl ComScope {
    fn enter() -> Self {
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        Self {
            should_uninit: hr.is_ok(),
        }
    }
}

impl Drop for ComScope {
    fn drop(&mut self) {
        if self.should_uninit {
            unsafe { CoUninitialize() };
        }
    }
}

fn try_activate_terminal_pane(pane_tag: &str) -> bool {
    let Some((kind, id)) = parse_valid_terminal_pane(pane_tag) else {
        return false;
    };
    match kind {
        "wezterm" => {
            let mut cmd = Command::new("wezterm");
            cmd.args(["cli", "activate-pane", "--pane-id", id])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .creation_flags(CREATE_NO_WINDOW_FLAG);
            cmd.status().map(|s| s.success()).unwrap_or(false)
        }
        "tmux" => {
            let mut c1 = Command::new("tmux");
            c1.args(["select-window", "-t", id])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .creation_flags(CREATE_NO_WINDOW_FLAG);
            let ok1 = c1.status().map(|s| s.success()).unwrap_or(false);
            let mut c2 = Command::new("tmux");
            c2.args(["select-pane", "-t", id])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .creation_flags(CREATE_NO_WINDOW_FLAG);
            let ok2 = c2.status().map(|s| s.success()).unwrap_or(false);
            ok1 || ok2
        }
        _ => false,
    }
}

fn uia_select_or_invoke(elem: &IUIAutomationElement) -> bool {
    unsafe {
        if let Ok(pat) =
            elem.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
        {
            if pat.Select().is_ok() {
                return true;
            }
        }
        if let Ok(pat) = elem.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
        {
            if pat.Invoke().is_ok() {
                return true;
            }
        }
        false
    }
}

fn is_direct_interactive_ctrl_type(ctrl_type: windows::Win32::UI::Accessibility::UIA_CONTROLTYPE_ID) -> bool {
    ctrl_type == UIA_ListItemControlTypeId
        || ctrl_type == UIA_TreeItemControlTypeId
        || ctrl_type == UIA_TabItemControlTypeId
        || ctrl_type == UIA_ButtonControlTypeId
        || ctrl_type == UIA_HyperlinkControlTypeId
        || ctrl_type == UIA_MenuItemControlTypeId
}

fn build_interactive_controls_condition(uia: &IUIAutomation) -> Option<IUIAutomationCondition> {
    let types = [
        UIA_ListItemControlTypeId,
        UIA_TreeItemControlTypeId,
        UIA_TabItemControlTypeId,
        UIA_ButtonControlTypeId,
        UIA_HyperlinkControlTypeId,
        UIA_MenuItemControlTypeId,
    ];
    unsafe {
        let mut acc = uia
            .CreatePropertyCondition(UIA_ControlTypePropertyId, &VARIANT::from(types[0].0))
            .ok()?;
        for ct in &types[1..] {
            let next = uia
                .CreatePropertyCondition(UIA_ControlTypePropertyId, &VARIANT::from(ct.0))
                .ok()?;
            acc = uia.CreateOrCondition(&acc, &next).ok()?;
        }
        Some(acc)
    }
}

fn read_uia_element_label(elem: &IUIAutomationElement) -> String {
    unsafe {
        let primary = elem
            .CurrentName()
            .map(|b| b.to_string())
            .unwrap_or_default();
        if !primary.trim().is_empty() {
            return primary;
        }
        if let Ok(legacy) = elem
            .GetCurrentPatternAs::<IUIAutomationLegacyIAccessiblePattern>(
                UIA_LegacyIAccessiblePatternId,
            )
        {
            if let Ok(name) = legacy.CurrentName() {
                let s = name.to_string();
                if !s.trim().is_empty() {
                    return s;
                }
            }
        }
        String::new()
    }
}

fn truncate_diag_label(raw: &str, max_chars: usize) -> String {
    let clean: String = raw
        .replace(['\r', '\n', '\t'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let chars: Vec<char> = clean.chars().collect();
    if chars.len() <= max_chars {
        clean
    } else {
        let mut out: String = chars[..max_chars.saturating_sub(1)].iter().collect();
        out.push('~');
        out
    }
}

fn write_last_jump_diag(lines: &[String]) {
    let Some(home) = std::env::var_os("USERPROFILE") else {
        return;
    };
    let dir = std::path::PathBuf::from(home).join(".tracka");
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("last_jump_diag.txt");
    let ts_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let mut body = format!("ts_ms={ts_ms}\n");
    for line in lines {
        body.push_str(line);
        body.push('\n');
    }
    let _ = std::fs::write(path, body);
}

fn send_win32_left_click_at(cx: i32, cy: i32, expected_hwnd: HWND) -> bool {
    unsafe {
        if GetForegroundWindow() != expected_hwnd {
            return false;
        }
        let hit = WindowFromPoint(POINT { x: cx, y: cy });
        if hit.0.is_null() {
            return false;
        }
        let root_hit = GetAncestor(hit, GA_ROOT);
        if root_hit != expected_hwnd && hit != expected_hwnd {
            return false;
        }

        let mut prev_pt = POINT::default();
        let have_prev = GetCursorPos(&mut prev_pt).is_ok();
        if SetCursorPos(cx, cy).is_err() {
            return false;
        }
        thread::sleep(Duration::from_millis(15));

        if GetForegroundWindow() != expected_hwnd {
            if have_prev {
                let _ = SetCursorPos(prev_pt.x, prev_pt.y);
            }
            return false;
        }

        let down = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: 0,
                    dy: 0,
                    mouseData: 0,
                    dwFlags: MOUSEEVENTF_LEFTDOWN,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        let up = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: 0,
                    dy: 0,
                    mouseData: 0,
                    dwFlags: MOUSEEVENTF_LEFTUP,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        let sent_down = SendInput(&[down], std::mem::size_of::<INPUT>() as i32);
        thread::sleep(Duration::from_millis(12));
        let sent_up = SendInput(&[up], std::mem::size_of::<INPUT>() as i32);
        thread::sleep(Duration::from_millis(12));

        if have_prev {
            let _ = SetCursorPos(prev_pt.x, prev_pt.y);
        }
        sent_down == 1 && sent_up == 1
    }
}

/// Activates a uniquely matched IDE conversation UIA element via:
/// 1. `SelectionItemPattern::Select` on element or up to 3 compact ancestors
/// 2. `InvokePattern::Invoke` on directly interactive controls (`Button`/`ListItem`/`TreeItem`/`TabItem`/`Hyperlink`/`MenuItem`)
/// 3. `LegacyIAccessiblePattern::DoDefaultAction` ONLY when `CurrentDefaultAction` is non-empty
/// 4. Foreground-verified, hit-tested left click at `GetClickablePoint` / rect center (with cursor restoration)
fn activate_uia_session_element(
    walker: &IUIAutomationTreeWalker,
    hwnd: HWND,
    exe_lower: &str,
    session_title_hint: &str,
    win_rect: (i32, i32, i32, i32),
    elem: &IUIAutomationElement,
) -> Option<&'static str> {
    unsafe {
        // Scroll into view first if the sidebar item is scrolled outside the viewport
        let offscreen = elem.CurrentIsOffscreen().map(|b| b.as_bool()).unwrap_or(false);
        if offscreen {
            if let Ok(scroll) =
                elem.GetCurrentPatternAs::<IUIAutomationScrollItemPattern>(UIA_ScrollItemPatternId)
            {
                if scroll.ScrollIntoView().is_ok() {
                    thread::sleep(Duration::from_millis(45));
                }
            }
        }

        let title_before = query_window_title(hwnd);
        let hint_lower = session_title_hint.trim().to_ascii_lowercase();

        // Collect self + up to 3 compact ancestors (stopping before Window / Document / huge panels)
        let mut chain: Vec<IUIAutomationElement> = vec![elem.clone()];
        let mut cur = elem.clone();
        for _ in 0..3 {
            let Ok(parent) = walker.GetParentElement(&cur) else {
                break;
            };
            let pct = parent.CurrentControlType().unwrap_or_default();
            if pct == UIA_WindowControlTypeId || pct == UIA_DocumentControlTypeId {
                break;
            }
            if let Ok(pr) = parent.CurrentBoundingRectangle() {
                if (pr.bottom - pr.top) > 150 {
                    break;
                }
            }
            chain.push(parent.clone());
            cur = parent;
        }

        let mut pattern_used: Option<&'static str> = None;

        for node in &chain {
            if let Ok(pat) = node
                .GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
            {
                if pat.Select().is_ok() {
                    pattern_used = Some("SelectionItem::Select");
                    break;
                }
            }
        }

        if pattern_used.is_none() {
            for node in &chain {
                let ct = node.CurrentControlType().unwrap_or_default();
                if is_direct_interactive_ctrl_type(ct) {
                    if let Ok(pat) =
                        node.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
                    {
                        if pat.Invoke().is_ok() {
                            pattern_used = Some("InvokePattern::Invoke");
                            break;
                        }
                    }
                }
            }
        }

        if pattern_used.is_none() {
            for node in &chain {
                if let Ok(pat) = node.GetCurrentPatternAs::<IUIAutomationLegacyIAccessiblePattern>(
                    UIA_LegacyIAccessiblePatternId,
                ) {
                    let def_act = pat
                        .CurrentDefaultAction()
                        .map(|b| b.to_string())
                        .unwrap_or_default();
                    if !def_act.trim().is_empty() && pat.DoDefaultAction().is_ok() {
                        pattern_used = Some("LegacyIAccessible::DoDefaultAction");
                        break;
                    }
                }
            }
        }

        if let Some(method) = pattern_used {
            // In Antigravity, switching conversations updates the OS window title (`<Title> - <Workspace> - Antigravity`).
            // If a UIA pattern returned S_OK silently without triggering React's pointer/click handler,
            // escalate automatically to a foreground-verified left click on the title-safe left third of the row!
            if exe_lower == "antigravity.exe" && !title_before.to_ascii_lowercase().contains(&hint_lower) {
                thread::sleep(Duration::from_millis(85));
                let title_after = query_window_title(hwnd);
                if title_after != title_before
                    || title_after.to_ascii_lowercase().contains(&hint_lower)
                {
                    return Some(method);
                }
            } else {
                return Some(method);
            }
        }

        // Fallback for React `<div onClick>` / `<div onMouseDown>` items where UIA patterns either do not exist
        // or returned S_OK without switching the view: verify foreground window + non-occluded hit-test,
        // click the title-safe left-third of the row (avoiding right-edge hover action icons like Archive),
        // then restore cursor position.
        let (wl, wt, wr, wb) = win_rect;
        let mut click_pt: Option<(i32, i32)> = None;
        if let Ok(r) = elem.CurrentBoundingRectangle() {
            let ew = r.right - r.left;
            let eh = r.bottom - r.top;
            if ew >= 4 && eh >= 4 && eh <= 140 {
                let safe_dx = (ew / 3).clamp(6, 72).min(ew - 2);
                let cx = r.left + safe_dx;
                let cy = r.top + eh / 2;
                if cx > wl + 2 && cx < wr - 2 && cy > wt + 2 && cy < wb - 2 {
                    click_pt = Some((cx, cy));
                }
            }
        }
        if click_pt.is_none() {
            let mut pt = POINT::default();
            if elem
                .GetClickablePoint(&mut pt)
                .map(|b| b.as_bool())
                .unwrap_or(false)
                && pt.x > wl + 2
                && pt.x < wr - 2
                && pt.y > wt + 2
                && pt.y < wb - 2
            {
                click_pt = Some((pt.x, pt.y));
            }
        }

        if let Some((cx, cy)) = click_pt {
            if send_win32_left_click_at(cx, cy, hwnd) {
                return Some(if pattern_used.is_some() {
                    "PatternThenForegroundClick"
                } else {
                    "ForegroundVerifiedClick"
                });
            }
        }

        pattern_used
    }
}

/// Uses native Win32 UI Automation (`IUIAutomation`) to find and select the exact matching
/// `TabItem` across one or more open `WindowsTerminal.exe` windows (v0.4 Session-Accurate Jump).
fn try_switch_windows_terminal_tab(
    wt_windows: &[EnumWindowEntry],
    target: &HostWindowRef,
) -> Option<HWND> {
    if wt_windows.is_empty() {
        return None;
    }
    let _com = ComScope::enter();
    let uia: IUIAutomation =
        unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()? };
    let tab_cond = unsafe {
        uia.CreatePropertyCondition(
            UIA_ControlTypePropertyId,
            &VARIANT::from(UIA_TabItemControlTypeId.0),
        )
        .ok()?
    };

    let mut best: Option<(u32, HWND, IUIAutomationElement)> = None;
    let deadline = Instant::now() + Duration::from_millis(250);

    for win in wt_windows {
        if Instant::now() >= deadline {
            break;
        }
        let Ok(root) = (unsafe { uia.ElementFromHandle(win.hwnd) }) else {
            continue;
        };
        let Ok(arr) = (unsafe { root.FindAll(TreeScope_Descendants, &tab_cond) }) else {
            continue;
        };
        let len = unsafe { arr.Length().unwrap_or(0) };
        for i in 0..len {
            let Ok(item) = (unsafe { arr.GetElement(i) }) else {
                continue;
            };
            let name = unsafe {
                item.CurrentName()
                    .map(|b| b.to_string())
                    .unwrap_or_default()
            };
            let sc = score_terminal_tab_title(&name, target);
            if sc >= 180 {
                let replace = best.as_ref().map(|(b, _, _)| sc > *b).unwrap_or(true);
                if replace {
                    best = Some((sc, win.hwnd, item));
                }
            }
        }
    }

    let (_score, hwnd, elem) = best?;
    activate_hwnd(hwnd);
    thread::sleep(Duration::from_millis(25));
    if uia_select_or_invoke(&elem) {
        Some(hwnd)
    } else {
        None
    }
}

/// Searches a single-window multi-conversation Electron/Chromium IDE (`Antigravity.exe`, `Cursor.exe`,
/// `Code.exe`, `Windsurf.exe`) via in-process Win32 UI Automation `FindAll` (crossing the root
/// `Document`/WebView boundary at arbitrary React DOM depth) and activates the uniquely matched
/// sidebar/tab conversation item.
fn try_switch_ide_conversation_via_uia(
    hwnd: HWND,
    exe_lower: &str,
    session_title_hint: &str,
    workspace_matcher: Option<&str>,
    already_foreground: bool,
    diag: &mut Vec<String>,
) -> bool {
    let Some(search_needle) = build_uia_search_needle(session_title_hint) else {
        diag.push("uia_skip=hint_too_short".to_string());
        return false;
    };

    let mut wr = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut wr).is_err() } {
        diag.push("uia_skip=get_window_rect_failed".to_string());
        return false;
    }
    let win_rect = (wr.left, wr.top, wr.right, wr.bottom);
    diag.push(format!(
        "uia_probe exe={} hwnd={} win_rect={:?} needle={}",
        exe_lower,
        hwnd.0 as usize,
        win_rect,
        truncate_diag_label(&search_needle, 24)
    ));

    let _com = ComScope::enter();
    let Ok(uia) =
        (unsafe { CoCreateInstance::<_, IUIAutomation>(&CUIAutomation, None, CLSCTX_INPROC_SERVER) })
    else {
        diag.push("uia_err=cocreate_failed".to_string());
        return false;
    };
    let Ok(walker) = (unsafe { uia.ControlViewWalker() }) else {
        diag.push("uia_err=walker_failed".to_string());
        return false;
    };

    let name_cond = unsafe {
        uia.CreatePropertyConditionEx(
            UIA_NamePropertyId,
            &VARIANT::from(BSTR::from(search_needle.as_str())),
            PropertyConditionFlags(
                PropertyConditionFlags_IgnoreCase.0 | PropertyConditionFlags_MatchSubstring.0,
            ),
        )
        .ok()
    };
    let interactive_cond = build_interactive_controls_condition(&uia);

    let deadline = Instant::now() + Duration::from_millis(650);

    let collect_from_array = |arr: &windows::Win32::UI::Accessibility::IUIAutomationElementArray,
                              max_items: i32,
                              out_cands: &mut Vec<SessionUiCandidate>,
                              out_elems: &mut Vec<IUIAutomationElement>| {
        let len = unsafe { arr.Length().unwrap_or(0) }.min(max_items);
        for i in 0..len {
            if Instant::now() >= deadline {
                break;
            }
            let Ok(elem) = (unsafe { arr.GetElement(i) }) else {
                continue;
            };
            let ctrl_type = unsafe { elem.CurrentControlType().unwrap_or_default() };
            if ctrl_type == UIA_WindowControlTypeId || ctrl_type == UIA_DocumentControlTypeId {
                continue;
            }
            let is_editor = ctrl_type == UIA_EditControlTypeId;
            let label = read_uia_element_label(&elem);
            if label.trim().chars().count() < 4 {
                continue;
            }
            let Ok(er) = (unsafe { elem.CurrentBoundingRectangle() }) else {
                continue;
            };
            let rect = (er.left, er.top, er.right, er.bottom);
            let uia_offscreen = unsafe {
                elem.CurrentIsOffscreen()
                    .map(|b| b.as_bool())
                    .unwrap_or(false)
            };
            let rect_outside_win =
                rect.3 <= win_rect.1 || rect.1 >= win_rect.3 || rect.2 <= win_rect.0 || rect.0 >= win_rect.2;
            let is_offscreen = uia_offscreen || rect_outside_win;

            let zone = if !is_offscreen {
                if let Some(z) = classify_ide_ui_zone(exe_lower, win_rect, rect) {
                    z
                } else {
                    continue;
                }
            } else if is_in_left_sidebar_column(win_rect, rect) {
                IdeUiZone::SidebarOrTab
            } else {
                continue;
            };

            out_cands.push(SessionUiCandidate {
                label,
                zone,
                rect,
                is_interactive: is_direct_interactive_ctrl_type(ctrl_type),
                is_editor,
                is_offscreen,
            });
            out_elems.push(elem);
        }
    };

    for attempt in 0..3 {
        if Instant::now() >= deadline {
            break;
        }
        let Ok(root) = (unsafe { uia.ElementFromHandle(hwnd) }) else {
            diag.push(format!("attempt={attempt} err=element_from_handle"));
            return false;
        };

        let mut cands: Vec<SessionUiCandidate> = Vec::new();
        let mut elems: Vec<IUIAutomationElement> = Vec::new();
        let mut name_raw_count: i32 = -1;
        let mut inter_raw_count: i32 = -1;

        // Pass 1: Fast in-process C++ substring match across ALL control types (including React Text/Group/Button)
        if let Some(ref nc) = name_cond {
            if let Ok(arr) = unsafe { root.FindAll(TreeScope_Descendants, nc) } {
                name_raw_count = unsafe { arr.Length().unwrap_or(0) };
                collect_from_array(&arr, 120, &mut cands, &mut elems);
            }
        }
        if !cands.is_empty() {
            let p1_diag: Vec<String> = cands
                .iter()
                .take(10)
                .map(|c| {
                    format!(
                        "{:?}(inter={},off={},rect={:?},lbl={})",
                        c.zone,
                        c.is_interactive,
                        c.is_offscreen,
                        c.rect,
                        truncate_diag_label(&c.label, 24)
                    )
                })
                .collect();
            diag.push(format!("p1_hits={}", p1_diag.join(" | ")));
        }

        // Pass 2: If Pass 1 produced no usable match, probe interactive controls (also detects Chromium lazy AXTree)
        let mut selected =
            select_best_session_ui_candidate(&cands, session_title_hint, workspace_matcher);

        if selected.is_none() {
            if let Some(ref ic) = interactive_cond {
                if let Ok(arr) = unsafe { root.FindAll(TreeScope_Descendants, ic) } {
                    inter_raw_count = unsafe { arr.Length().unwrap_or(0) };
                    if inter_raw_count > 6 {
                        collect_from_array(&arr, 350, &mut cands, &mut elems);
                        selected = select_best_session_ui_candidate(
                            &cands,
                            session_title_hint,
                            workspace_matcher,
                        );
                    }
                }
            }
        }

        diag.push(format!(
            "attempt={attempt} name_raw={name_raw_count} inter_raw={inter_raw_count} cands={} selected={:?}",
            cands.len(),
            selected
        ));

        if let Some(idx) = selected {
            let chosen = &cands[idx];
            diag.push(format!(
                "chosen zone={:?} interactive={} rect={:?} label={}",
                chosen.zone,
                chosen.is_interactive,
                chosen.rect,
                truncate_diag_label(&chosen.label, 36)
            ));
            if !already_foreground {
                let was_iconic = unsafe { IsIconic(hwnd).as_bool() };
                activate_hwnd(hwnd);
                thread::sleep(Duration::from_millis(if was_iconic { 120 } else { 45 }));
            }
            if let Some(method) = activate_uia_session_element(
                &walker,
                hwnd,
                exe_lower,
                session_title_hint,
                win_rect,
                &elems[idx],
            ) {
                diag.push(format!("activated={method}"));
                return true;
            }
            diag.push("activated=failed".to_string());
            return false;
        }

        // Chromium lazy accessibility hydration check: if tree barely had any interactive controls yet,
        // wait briefly for Chromium's AXTree to finish materializing and re-query.
        let ax_still_hydrating = inter_raw_count >= 0 && inter_raw_count <= 6;
        if ax_still_hydrating && attempt < 2 && Instant::now() + Duration::from_millis(150) < deadline
        {
            thread::sleep(Duration::from_millis(140));
            continue;
        }

        // Capture compact sample of visible sidebar labels on miss for instant diagnosis
        let sample: Vec<String> = cands
            .iter()
            .filter(|c| c.zone == IdeUiZone::SidebarOrTab)
            .take(12)
            .map(|c| {
                format!(
                    "[{}@{:?}]",
                    truncate_diag_label(&c.label, 24),
                    (c.rect.0, c.rect.1)
                )
            })
            .collect();
        if !sample.is_empty() {
            diag.push(format!("sidebar_sample={}", sample.join(" ")));
        }
        break;
    }

    false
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
            // Re-assert borderless transparent DWM attributes so Win11 never re-paints a rectangular border on resize/DPI shift
            apply_transparent_borderless_dwm(hwnd);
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

            if score < 300 {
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

        // Tier 4: No matching open window found — try workspace deep-link URI
        if let Some(ref uri) = target.deep_link_uri {
            if open_uri_via_shell(uri) {
                diag.push("outcome=OpenedViaDeepLink(tier4)".to_string());
                write_last_jump_diag(&diag);
                return Ok(FocusOutcome::OpenedViaDeepLink);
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
