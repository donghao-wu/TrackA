use crate::{
    classify_ide_ui_zone, is_in_left_sidebar_column, is_integrated_terminal_ide,
    normalize_app_identity, score_window_candidate, select_best_session_ui_candidate, FocusOutcome,
    ForegroundCallback, ForegroundInfo, HardwareNotchGeometry, IdeUiZone, MonitorChangeCallback,
    MonitorRect, NativeHoverCallback, NativeHoverEvent, PlatformBridge, PlatformError,
    SessionUiCandidate, WindowCandidate,
};
use objc2::rc::autoreleasepool;
use objc2::runtime::{AnyClass, AnyObject, Bool};
use objc2::{msg_send, Encode, Encoding};
use std::collections::hash_map::DefaultHasher;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::hash::{Hash, Hasher};
use std::io::Write;
use std::mem;
use std::process::{Command, Stdio};
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::Duration;
use tracka_protocol::HostWindowRef;

#[derive(Debug, Default)]
pub struct MacosPlatformBridge;

// ---------------------------------------------------------------------------
// CoreGraphics / AppKit Geometry & Objective-C ABI types
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct CGPoint {
    pub x: f64,
    pub y: f64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct CGSize {
    pub width: f64,
    pub height: f64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct CGRect {
    pub origin: CGPoint,
    pub size: CGSize,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct NSEdgeInsets {
    pub top: f64,
    pub left: f64,
    pub bottom: f64,
    pub right: f64,
}

unsafe impl Encode for CGPoint {
    const ENCODING: Encoding = Encoding::Struct("CGPoint", &[f64::ENCODING, f64::ENCODING]);
}

unsafe impl Encode for CGSize {
    const ENCODING: Encoding = Encoding::Struct("CGSize", &[f64::ENCODING, f64::ENCODING]);
}

unsafe impl Encode for CGRect {
    const ENCODING: Encoding = Encoding::Struct("CGRect", &[CGPoint::ENCODING, CGSize::ENCODING]);
}

unsafe impl Encode for NSEdgeInsets {
    const ENCODING: Encoding = Encoding::Struct(
        "NSEdgeInsets",
        &[f64::ENCODING, f64::ENCODING, f64::ENCODING, f64::ENCODING],
    );
}

// AppKit NSWindowStyleMask bitflags
const NS_WINDOW_STYLE_MASK_BORDERLESS: usize = 0;
const NS_WINDOW_STYLE_MASK_RESIZABLE: usize = 1 << 3;
const NS_WINDOW_STYLE_MASK_NONACTIVATING_PANEL: usize = 1 << 7;

// AppKit NSWindowCollectionBehavior bitflags
const NS_WINDOW_COLLECTION_BEHAVIOR_CAN_JOIN_ALL_SPACES: usize = 1 << 0;
const NS_WINDOW_COLLECTION_BEHAVIOR_STATIONARY: usize = 1 << 4;
const NS_WINDOW_COLLECTION_BEHAVIOR_IGNORES_CYCLE: usize = 1 << 6;
const NS_WINDOW_COLLECTION_BEHAVIOR_FULL_SCREEN_AUXILIARY: usize = 1 << 8;

// AppKit window levels & activation options
const NS_STATUS_WINDOW_LEVEL: isize = 25;
// One level above the macOS status bar (25) and menu bar (24), yet far below
// NSPopUpMenuWindowLevel (101), so notch-docked islands seamlessly wrap the physical
// MacBook camera housing without hiding dropdown menus.
const NS_PILL_NOTCH_WINDOW_LEVEL: isize = NS_STATUS_WINDOW_LEVEL + 1;
const NS_APPLICATION_ACTIVATION_POLICY_REGULAR: isize = 0;
const NS_APPLICATION_ACTIVATE_IGNORING_OTHER_APPS: usize = 1 << 1;

// CoreFoundation / CoreGraphics / Accessibility constants
type CFTypeRef = *const c_void;
type CFStringRef = *const c_void;
type CFArrayRef = *const c_void;
type CFDictionaryRef = *const c_void;
type CFBooleanRef = *const c_void;
type CFNumberRef = *const c_void;
type AXUIElementRef = *const c_void;

const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
const K_CF_NUMBER_SINT32_TYPE: isize = 3;
const K_CF_NUMBER_SINT64_TYPE: isize = 4;
const K_CG_WINDOW_LIST_OPTION_ON_SCREEN_ONLY: u32 = 1 << 0;
const K_CG_WINDOW_LIST_EXCLUDE_DESKTOP_ELEMENTS: u32 = 1 << 4;
const K_CG_DISPLAY_BEGIN_CONFIGURATION_FLAG: u32 = 1 << 0;
const K_CG_HID_EVENT_TAP: u32 = 0;
const K_CG_EVENT_LEFT_MOUSE_DOWN: u32 = 1;
const K_CG_EVENT_LEFT_MOUSE_UP: u32 = 2;
const K_CG_MOUSE_BUTTON_LEFT: u32 = 0;
const K_CG_MOUSE_BUTTON_RIGHT: u32 = 1;
const K_CG_EVENT_FLAG_MASK_COMMAND: u64 = 0x0010_0000;
const K_CG_EVENT_SOURCE_STATE_COMBINED_SESSION_STATE: i32 = 0;
const K_CG_ANY_INPUT_EVENT_TYPE: u32 = u32::MAX;
const K_VK_ANSI_V: u16 = 9;
const K_AX_ERROR_SUCCESS: i32 = 0;
const K_AX_VALUE_TYPE_CGPOINT: u32 = 1;
const K_AX_VALUE_TYPE_CGSIZE: u32 = 2;

// libproc constants (verified against macOS SDK <sys/proc_info.h>)
const PROC_PIDTBSDINFO: c_int = 3;

#[repr(C)]
struct ProcBsdInfo {
    pbi_flags: u32,
    pbi_status: u32,
    pbi_xstatus: u32,
    pbi_pid: u32,
    pbi_ppid: u32,
    pbi_uid: u32,
    pbi_gid: u32,
    pbi_ruid: u32,
    pbi_rgid: u32,
    pbi_svuid: u32,
    pbi_svgid: u32,
    rfu_1: u32,
    pbi_comm: [u8; 16],
    pbi_name: [u8; 32],
    pbi_nfiles: u32,
    pbi_pgid: u32,
    pbi_pjobc: u32,
    e_tdev: u32,
    e_tpgid: u32,
    pbi_nice: i32,
    pbi_start_tvsec: u64,
    pbi_start_tvusec: u64,
}

#[link(name = "AppKit", kind = "framework")]
extern "C" {
    static NSApp: *mut AnyObject;
}

extern "C" {
    fn objc_getClass(name: *const c_char) -> *const c_void;
    fn objc_allocateClassPair(
        superclass: *const c_void,
        name: *const c_char,
        extra_bytes: usize,
    ) -> *mut c_void;
    fn objc_registerClassPair(cls: *mut c_void);
    fn class_addMethod(
        cls: *mut c_void,
        sel: *const c_void,
        imp: *const c_void,
        types: *const c_char,
    ) -> u8;
    fn sel_registerName(name: *const c_char) -> *const c_void;
    fn object_setClass(obj: *mut c_void, cls: *const c_void) -> *const c_void;
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    static kCFBooleanTrue: CFBooleanRef;
    static kCFBooleanFalse: CFBooleanRef;
    static kCFTypeDictionaryKeyCallBacks: c_void;
    static kCFTypeDictionaryValueCallBacks: c_void;

    fn CFRetain(cf: CFTypeRef) -> CFTypeRef;
    fn CFRelease(cf: CFTypeRef);
    fn CFGetTypeID(cf: CFTypeRef) -> usize;
    fn CFStringGetTypeID() -> usize;
    fn CFBooleanGetTypeID() -> usize;
    fn CFArrayGetTypeID() -> usize;
    fn CFDictionaryGetTypeID() -> usize;
    fn CFNumberGetTypeID() -> usize;

    fn CFStringCreateWithCString(
        alloc: CFTypeRef,
        c_str: *const c_char,
        encoding: u32,
    ) -> CFStringRef;
    fn CFStringGetLength(the_string: CFStringRef) -> isize;
    fn CFStringGetMaximumSizeForEncoding(length: isize, encoding: u32) -> isize;
    fn CFStringGetCString(
        the_string: CFStringRef,
        buffer: *mut c_char,
        buffer_size: isize,
        encoding: u32,
    ) -> u8;

    fn CFBooleanGetValue(boolean: CFBooleanRef) -> u8;
    fn CFNumberGetValue(number: CFNumberRef, the_type: isize, value_ptr: *mut c_void) -> u8;

    fn CFArrayGetCount(the_array: CFArrayRef) -> isize;
    fn CFArrayGetValueAtIndex(the_array: CFArrayRef, idx: isize) -> CFTypeRef;

    fn CFDictionaryCreate(
        allocator: CFTypeRef,
        keys: *const CFTypeRef,
        values: *const CFTypeRef,
        num_values: isize,
        key_callbacks: *const c_void,
        value_callbacks: *const c_void,
    ) -> CFDictionaryRef;
    fn CFDictionaryGetValue(the_dict: CFDictionaryRef, key: CFTypeRef) -> CFTypeRef;
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGGetActiveDisplayList(
        max_displays: u32,
        active_displays: *mut u32,
        display_count: *mut u32,
    ) -> i32;
    fn CGMainDisplayID() -> u32;
    fn CGDisplayBounds(display: u32) -> CGRect;
    fn CGWindowListCopyWindowInfo(option: u32, relative_to_window: u32) -> CFArrayRef;
    fn CGRectMakeWithDictionaryRepresentation(dict: CFDictionaryRef, rect: *mut CGRect) -> u8;
    fn CGDisplayRegisterReconfigurationCallback(
        callback: extern "C" fn(u32, u32, *mut c_void),
        user_info: *mut c_void,
    ) -> i32;
    fn CGEventCreate(source: CFTypeRef) -> CFTypeRef;
    fn CGEventGetLocation(event: CFTypeRef) -> CGPoint;
    fn CGEventCreateKeyboardEvent(
        source: CFTypeRef,
        virtual_key: u16,
        key_down: bool,
    ) -> CFTypeRef;
    fn CGEventSetFlags(event: CFTypeRef, flags: u64);
    fn CGEventCreateMouseEvent(
        source: CFTypeRef,
        mouse_type: u32,
        mouse_cursor_position: CGPoint,
        mouse_button: u32,
    ) -> CFTypeRef;
    fn CGEventPost(tap: u32, event: CFTypeRef);
    fn CGWarpMouseCursorPosition(new_cursor_position: CGPoint) -> i32;
    fn CGEventSourceSecondsSinceLastEventType(state_id: i32, event_type: u32) -> f64;
    fn CGEventSourceButtonState(state_id: i32, button: u32) -> u8;
}

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    static kAXTrustedCheckOptionPrompt: CFStringRef;
    fn AXIsProcessTrusted() -> u8;
    fn AXIsProcessTrustedWithOptions(options: CFDictionaryRef) -> u8;
    fn AXUIElementCreateApplication(pid: i32) -> AXUIElementRef;
    fn AXUIElementCopyAttributeValue(
        element: AXUIElementRef,
        attribute: CFStringRef,
        value: *mut CFTypeRef,
    ) -> i32;
    fn AXUIElementSetAttributeValue(
        element: AXUIElementRef,
        attribute: CFStringRef,
        value: CFTypeRef,
    ) -> i32;
    fn AXUIElementPerformAction(element: AXUIElementRef, action: CFStringRef) -> i32;
    fn AXValueGetValue(value: CFTypeRef, the_type: u32, value_ptr: *mut c_void) -> u8;
}

#[link(name = "proc")]
extern "C" {
    fn proc_pidinfo(
        pid: c_int,
        flavor: c_int,
        arg: u64,
        buffer: *mut c_void,
        buffersize: c_int,
    ) -> c_int;
}

extern "C" {
    fn pthread_main_np() -> c_int;
    static _dispatch_main_q: c_void;
    fn dispatch_sync_f(
        queue: *const c_void,
        context: *mut c_void,
        work: extern "C" fn(*mut c_void),
    );
}

// ---------------------------------------------------------------------------
// RAII CoreFoundation & Main-Thread Dispatch Helpers
// ---------------------------------------------------------------------------

struct CfOwned(CFTypeRef);

impl CfOwned {
    fn new(ptr: CFTypeRef) -> Option<Self> {
        if ptr.is_null() {
            None
        } else {
            Some(Self(ptr))
        }
    }

    fn as_ptr(&self) -> CFTypeRef {
        self.0
    }
}

impl Drop for CfOwned {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                CFRelease(self.0);
            }
        }
    }
}

fn cfstring_from_str(s: &str) -> Option<CfOwned> {
    let cstr = CString::new(s).ok()?;
    let ptr = unsafe { CFStringCreateWithCString(ptr::null(), cstr.as_ptr(), K_CF_STRING_ENCODING_UTF8) };
    CfOwned::new(ptr)
}

unsafe fn cfstring_to_rust(cf: CFTypeRef) -> Option<String> {
    if cf.is_null() || CFGetTypeID(cf) != CFStringGetTypeID() {
        return None;
    }
    let len = CFStringGetLength(cf);
    if len <= 0 {
        return Some(String::new());
    }
    let max_size = CFStringGetMaximumSizeForEncoding(len, K_CF_STRING_ENCODING_UTF8) + 1;
    if max_size <= 0 || max_size > 1_048_576 {
        return None;
    }
    let mut buf = vec![0u8; max_size as usize];
    let ok = CFStringGetCString(
        cf,
        buf.as_mut_ptr() as *mut c_char,
        max_size,
        K_CF_STRING_ENCODING_UTF8,
    );
    if ok == 0 {
        return None;
    }
    let nul = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    Some(String::from_utf8_lossy(&buf[..nul]).into_owned())
}

unsafe fn cfnumber_to_i64(cf: CFTypeRef) -> Option<i64> {
    if cf.is_null() || CFGetTypeID(cf) != CFNumberGetTypeID() {
        return None;
    }
    let mut val: i64 = 0;
    if CFNumberGetValue(cf, K_CF_NUMBER_SINT64_TYPE, &mut val as *mut i64 as *mut c_void) != 0 {
        return Some(val);
    }
    let mut v32: i32 = 0;
    if CFNumberGetValue(cf, K_CF_NUMBER_SINT32_TYPE, &mut v32 as *mut i32 as *mut c_void) != 0 {
        return Some(v32 as i64);
    }
    None
}

unsafe fn nsstring_to_rust(ns_str: *mut AnyObject) -> Option<String> {
    if ns_str.is_null() {
        return None;
    }
    let utf8: *const c_char = msg_send![ns_str, UTF8String];
    if utf8.is_null() {
        return None;
    }
    Some(CStr::from_ptr(utf8).to_string_lossy().into_owned())
}

fn is_main_thread() -> bool {
    unsafe { pthread_main_np() != 0 }
}

fn is_nsapp_running() -> bool {
    unsafe {
        if NSApp.is_null() {
            return false;
        }
        autoreleasepool(|_| {
            let running: Bool = msg_send![NSApp, isRunning];
            running.as_bool()
        })
    }
}

/// Runs `f` strictly on the macOS AppKit main thread:
/// - Immediately if already on the main thread;
/// - Synchronously via GCD `_dispatch_main_q` when `NSApp` is actively running;
/// - Returns `None` without deadlocking if invoked from a headless worker thread (e.g. `cargo test`).
fn run_on_main_sync<R: Send, F: FnOnce() -> R + Send>(f: F) -> Option<R> {
    if is_main_thread() {
        return Some(autoreleasepool(|_| f()));
    }
    if !is_nsapp_running() {
        return None;
    }

    struct Context<F, R> {
        func: Option<F>,
        result: Option<R>,
    }

    extern "C" fn trampoline<F, R>(raw: *mut c_void)
    where
        F: FnOnce() -> R,
    {
        let ctx = unsafe { &mut *(raw as *mut Context<F, R>) };
        if let Some(func) = ctx.func.take() {
            ctx.result = Some(autoreleasepool(|_| func()));
        }
    }

    let mut ctx = Context {
        func: Some(f),
        result: None,
    };
    unsafe {
        dispatch_sync_f(
            &_dispatch_main_q as *const c_void,
            &mut ctx as *mut Context<F, R> as *mut c_void,
            trampoline::<F, R>,
        );
    }
    ctx.result
}

// ---------------------------------------------------------------------------
// Pure Coordinate Conversion & App Matching Helpers (Unit-Tested!)
// ---------------------------------------------------------------------------

/// Converts an AppKit bottom-left `visibleFrame` (logical points) into TrackA's
/// top-left logical point `MonitorRect` (matching Tauri `LogicalPosition` / `LogicalSize`).
pub(crate) fn appkit_rect_to_top_left_monitor_rect(
    primary_height: f64,
    visible: CGRect,
    is_primary: bool,
) -> MonitorRect {
    let left = visible.origin.x.round() as i32;
    let right = (visible.origin.x + visible.size.width).round() as i32;
    let top = (primary_height - (visible.origin.y + visible.size.height)).round() as i32;
    let bottom = (primary_height - visible.origin.y).round() as i32;
    MonitorRect {
        left,
        top,
        right: right.max(left + 1),
        bottom: bottom.max(top + 1),
        is_primary,
    }
}

/// Converts a top-left logical point window rectangle into AppKit bottom-left `CGRect`.
pub(crate) fn top_left_rect_to_appkit_rect(
    primary_height: f64,
    x: i32,
    y: i32,
    w: u32,
    h: u32,
) -> CGRect {
    CGRect {
        origin: CGPoint {
            x: x as f64,
            y: primary_height - (y as f64 + h as f64),
        },
        size: CGSize {
            width: w as f64,
            height: h as f64,
        },
    }
}

pub(crate) fn normalize_macos_app_name(raw_host: &str) -> &str {
    let trimmed = raw_host
        .trim()
        .trim_end_matches(".app")
        .trim_end_matches(".exe");
    match trimmed.to_ascii_lowercase().as_str() {
        "code" | "vscode" | "visual studio code" => "Visual Studio Code",
        "code - insiders" | "code-insiders" | "visual studio code - insiders" => {
            "Visual Studio Code - Insiders"
        }
        "cursor" => "Cursor",
        "windsurf" => "Windsurf",
        "antigravity" => "Antigravity",
        "zed" => "Zed",
        "iterm" | "iterm2" => "iTerm",
        "terminal" | "apple_terminal" => "Terminal",
        "wezterm" | "wezterm-gui" => "WezTerm",
        "alacritty" => "Alacritty",
        "warp" => "Warp",
        "ghostty" => "Ghostty",
        "kitty" => "kitty",
        _ => trimmed,
    }
}

/// Maps a normalized macOS app hint to known macOS bundle IDs for reliable matching
/// (e.g., VS Code's binary is named `Electron` / `Code`, while its bundle ID is `com.microsoft.VSCode`).
pub(crate) fn known_bundle_ids_for_app_hint(hint: &str) -> &'static [&'static str] {
    match hint.trim().to_ascii_lowercase().as_str() {
        "visual studio code" | "code" | "vscode" => &["com.microsoft.vscode"],
        "visual studio code - insiders" | "code - insiders" | "code-insiders" => {
            &["com.microsoft.vscodeinsiders"]
        }
        "cursor" => &["com.todesktop.230313mzl4w4u92", "com.cursor.cursor"],
        "windsurf" => &["com.exafunction.windsurf", "com.codeium.windsurf"],
        "antigravity" => &["com.google.antigravity", "dev.antigravity"],
        "zed" => &["dev.zed.zed", "dev.zed.zed-preview"],
        "iterm" | "iterm2" => &["com.googlecode.iterm2"],
        "terminal" | "apple_terminal" => &["com.apple.terminal"],
        "warp" => &["dev.warp.warp-stable", "dev.warp.warp-preview"],
        "ghostty" => &["com.mitchellh.ghostty"],
        "wezterm" | "wezterm-gui" => &["com.github.wez.wezterm"],
        "alacritty" => &["org.alacritty", "io.alacritty"],
        "kitty" => &["net.kovidgoyal.kitty"],
        _ => &[],
    }
}

pub(crate) fn app_matches_hint(app_name: &str, bundle_id: &str, app_hint: &str) -> bool {
    let hint_trimmed = app_hint.trim();
    if hint_trimmed.is_empty() {
        return true;
    }
    let norm_hint = normalize_macos_app_name(hint_trimmed).to_ascii_lowercase();
    let name_lower = app_name.trim().to_ascii_lowercase();
    let norm_actual = normalize_macos_app_name(app_name).to_ascii_lowercase();
    let bundle_lower = bundle_id.trim().to_ascii_lowercase();

    if norm_actual == norm_hint || name_lower == norm_hint {
        return true;
    }
    if !bundle_lower.is_empty() {
        for expected_bid in known_bundle_ids_for_app_hint(&norm_hint) {
            if bundle_lower == *expected_bid || bundle_lower.contains(expected_bid) {
                return true;
            }
        }
        if norm_hint.len() >= 4 && bundle_lower.contains(&norm_hint.replace(' ', "")) {
            return true;
        }
    }
    if crate::is_terminal_exe(&norm_hint) && crate::is_terminal_exe(&name_lower) {
        return true;
    }
    !name_lower.is_empty() && (name_lower.contains(&norm_hint) || norm_hint.contains(&name_lower))
}

pub(crate) fn is_known_dev_app(app_name: &str, bundle_id: &str) -> bool {
    let name_lower = app_name.trim().to_ascii_lowercase();
    let bundle_lower = bundle_id.trim().to_ascii_lowercase();
    if crate::is_terminal_exe(&name_lower) {
        return true;
    }
    matches!(
        normalize_macos_app_name(app_name).to_ascii_lowercase().as_str(),
        "visual studio code"
            | "visual studio code - insiders"
            | "cursor"
            | "windsurf"
            | "antigravity"
            | "zed"
    ) || bundle_lower.contains("vscode")
        || bundle_lower.contains("todesktop.230313mzl4w4u92")
        || bundle_lower.contains("windsurf")
        || bundle_lower.contains("antigravity")
        || bundle_lower.contains("iterm2")
        || bundle_lower.contains("apple.terminal")
        || bundle_lower.contains("warp")
        || bundle_lower.contains("ghostty")
        || bundle_lower.contains("wezterm")
        || bundle_lower.contains("alacritty")
        || bundle_lower.contains("kitty")
        || bundle_lower.contains("zed")
}

fn synthetic_window_id(pid: u32, title: &str) -> usize {
    let mut hasher = DefaultHasher::new();
    pid.hash(&mut hasher);
    title.hash(&mut hasher);
    (hasher.finish() as usize).max(1)
}

// ---------------------------------------------------------------------------
// Native Multi-Monitor Work Rects (NSScreen + CoreGraphics Fallback)
// ---------------------------------------------------------------------------

fn primary_screen_height_main() -> f64 {
    unsafe {
        if let Some(cls) = AnyClass::get(c"NSScreen") {
            let screens: *mut AnyObject = msg_send![cls, screens];
            if !screens.is_null() {
                let count: usize = msg_send![screens, count];
                if count > 0 {
                    let primary: *mut AnyObject = msg_send![screens, objectAtIndex: 0usize];
                    if !primary.is_null() {
                        let frame: CGRect = msg_send![primary, frame];
                        if frame.size.height > 0.0 {
                            return frame.size.height;
                        }
                    }
                }
            }
        }
        let main_bounds = CGDisplayBounds(CGMainDisplayID());
        if main_bounds.size.height > 0.0 {
            main_bounds.size.height
        } else {
            900.0
        }
    }
}

fn query_monitors_via_nsscreen_main() -> Vec<MonitorRect> {
    let mut out = Vec::new();
    unsafe {
        let Some(cls) = AnyClass::get(c"NSScreen") else {
            return out;
        };
        let screens: *mut AnyObject = msg_send![cls, screens];
        if screens.is_null() {
            return out;
        }
        let count: usize = msg_send![screens, count];
        if count == 0 {
            return out;
        }
        let primary: *mut AnyObject = msg_send![screens, objectAtIndex: 0usize];
        if primary.is_null() {
            return out;
        }
        let primary_frame: CGRect = msg_send![primary, frame];
        let primary_h = primary_frame.size.height;
        if primary_h <= 0.0 {
            return out;
        }

        for idx in 0..count {
            let scr: *mut AnyObject = msg_send![screens, objectAtIndex: idx];
            if scr.is_null() {
                continue;
            }
            let visible: CGRect = msg_send![scr, visibleFrame];
            if visible.size.width > 0.0 && visible.size.height > 0.0 {
                out.push(appkit_rect_to_top_left_monitor_rect(
                    primary_h,
                    visible,
                    idx == 0,
                ));
            }
        }
    }
    out
}

fn query_monitors_via_coregraphics() -> Vec<MonitorRect> {
    let mut displays = [0u32; 16];
    let mut count: u32 = 0;
    let err = unsafe {
        CGGetActiveDisplayList(displays.len() as u32, displays.as_mut_ptr(), &mut count)
    };
    if err != 0 || count == 0 {
        return vec![MonitorRect {
            left: 0,
            top: 28,
            right: 1440,
            bottom: 900,
            is_primary: true,
        }];
    }
    let main_id = unsafe { CGMainDisplayID() };
    let mut out = Vec::with_capacity(count as usize);
    for &did in &displays[..count as usize] {
        let bounds = unsafe { CGDisplayBounds(did) };
        if bounds.size.width <= 0.0 || bounds.size.height <= 0.0 {
            continue;
        }
        let is_primary = did == main_id;
        let menu_bar_inset = if is_primary { 28 } else { 0 };
        let left = bounds.origin.x.round() as i32;
        let top = bounds.origin.y.round() as i32 + menu_bar_inset;
        let right = (bounds.origin.x + bounds.size.width).round() as i32;
        let bottom = (bounds.origin.y + bounds.size.height).round() as i32;
        out.push(MonitorRect {
            left,
            top,
            right: right.max(left + 1),
            bottom: bottom.max(top + 1),
            is_primary,
        });
    }
    out.sort_by_key(|m| !m.is_primary);
    out
}

fn query_monitor_work_rects() -> Vec<MonitorRect> {
    if let Some(rects) = run_on_main_sync(query_monitors_via_nsscreen_main) {
        if !rects.is_empty() {
            return rects;
        }
    }
    query_monitors_via_coregraphics()
}

pub(crate) fn compute_hardware_notch_from_screen_metrics(
    frame: CGRect,
    insets: NSEdgeInsets,
    aux_left: CGRect,
    aux_right: CGRect,
) -> Option<HardwareNotchGeometry> {
    if frame.size.width <= 0.0 || frame.size.height <= 0.0 || insets.top < 12.0 {
        return None;
    }
    let height = insets.top.round().clamp(24.0, 48.0) as u32;
    let has_aux = aux_left.size.width > 0.0
        && aux_right.size.width > 0.0
        && aux_right.origin.x > aux_left.origin.x + aux_left.size.width;
    let (width, center_x) = if has_aux {
        let notch_left = aux_left.origin.x + aux_left.size.width;
        let notch_right = aux_right.origin.x;
        let w = (notch_right - notch_left).round().clamp(80.0, 360.0) as u32;
        let cx = ((notch_left + notch_right) * 0.5).round() as i32;
        (w, cx)
    } else {
        let cx = (frame.origin.x + frame.size.width * 0.5).round() as i32;
        (184, cx)
    };
    Some(HardwareNotchGeometry {
        screen_top: 0,
        center_x,
        width,
        height,
    })
}

fn query_primary_hardware_notch_main() -> Option<HardwareNotchGeometry> {
    unsafe {
        let cls = AnyClass::get(c"NSScreen")?;
        let screens: *mut AnyObject = msg_send![cls, screens];
        if screens.is_null() {
            return None;
        }
        let count: usize = msg_send![screens, count];
        if count == 0 {
            return None;
        }
        let primary: *mut AnyObject = msg_send![screens, objectAtIndex: 0usize];
        if primary.is_null() {
            return None;
        }
        let sel_insets = sel_registerName(c"safeAreaInsets".as_ptr());
        let has_insets: Bool = msg_send![primary, respondsToSelector: sel_insets];
        if !has_insets.as_bool() {
            return None;
        }
        let frame: CGRect = msg_send![primary, frame];
        let insets: NSEdgeInsets = msg_send![primary, safeAreaInsets];
        if insets.top < 12.0 {
            return None;
        }
        let sel_aux_l = sel_registerName(c"auxiliaryTopLeftArea".as_ptr());
        let sel_aux_r = sel_registerName(c"auxiliaryTopRightArea".as_ptr());
        let has_aux_l: Bool = msg_send![primary, respondsToSelector: sel_aux_l];
        let has_aux_r: Bool = msg_send![primary, respondsToSelector: sel_aux_r];
        let aux_l = if has_aux_l.as_bool() {
            msg_send![primary, auxiliaryTopLeftArea]
        } else {
            CGRect::default()
        };
        let aux_r = if has_aux_r.as_bool() {
            msg_send![primary, auxiliaryTopRightArea]
        } else {
            CGRect::default()
        };
        compute_hardware_notch_from_screen_metrics(frame, insets, aux_l, aux_r)
    }
}

fn query_primary_hardware_notch() -> Option<HardwareNotchGeometry> {
    run_on_main_sync(query_primary_hardware_notch_main).flatten()
}

// ---------------------------------------------------------------------------
// Native NSWindow Non-Activating HUD Styling & Atomic Frame Control
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Native NSPanel Conversion (macOS All-Spaces & Fullscreen Auxiliary Support)
// ---------------------------------------------------------------------------
//
// macOS WindowServer (`SkyLight`) restricts ordinary `NSWindow` instances from floating
// over native Fullscreen App Spaces, even with `CanJoinAllSpaces | FullScreenAuxiliary`.
// Converting Tao's borderless `NSWindow` (520 bytes) to a lightweight `NSPanel` subclass
// (identical 520-byte base layout) with `NSWindowStyleMaskNonactivatingPanel` lets both
// `pill` and `drawer` follow seamlessly across ALL Desktops and Fullscreen Spaces without
// ever stealing focus or triggering Space switches.

static PILL_KEY_INPUT_ENABLED: AtomicBool = AtomicBool::new(false);

extern "C" fn panel_return_no(_this: *mut c_void, _cmd: *const c_void) -> u8 {
    0
}

extern "C" fn panel_return_yes(_this: *mut c_void, _cmd: *const c_void) -> u8 {
    1
}

/// Allows `TrackaPillPanel` to stay strictly non-key during normal HUD hover/click operation
/// (`0`, zero focus theft) while temporarily accepting keyboard input (`1`) ONLY when the user
/// opens an inline Quick Reply or Remote Approval reason box inside Dynamic Island.
extern "C" fn pill_panel_can_become_key(_this: *mut c_void, _cmd: *const c_void) -> u8 {
    u8::from(PILL_KEY_INPUT_ENABLED.load(Ordering::Acquire))
}

/// Allows `TrackaPillPanel` to sit flush at physical screen top (`y = 0`) over the menu bar
/// / MacBook hardware camera notch without AppKit clamping it down to `visibleFrame.top`.
extern "C" fn panel_constrain_frame_rect(
    _this: *mut c_void,
    _cmd: *const c_void,
    frame_rect: CGRect,
    _screen: *mut c_void,
) -> CGRect {
    frame_rect
}

fn register_panel_subclass(name: &CStr, can_become_key: bool) -> *const c_void {
    unsafe {
        let existing = objc_getClass(name.as_ptr());
        if !existing.is_null() {
            return existing;
        }
        let superclass = objc_getClass(c"NSPanel".as_ptr());
        if superclass.is_null() {
            return ptr::null();
        }
        let cls = objc_allocateClassPair(superclass, name.as_ptr(), 0);
        if cls.is_null() {
            return objc_getClass(name.as_ptr());
        }
        let sel_main = sel_registerName(c"canBecomeMainWindow".as_ptr());
        let sel_key = sel_registerName(c"canBecomeKeyWindow".as_ptr());
        let types = c"B@:".as_ptr();
        class_addMethod(cls, sel_main, panel_return_no as *const c_void, types);
        let key_imp = if can_become_key {
            panel_return_yes as *const c_void
        } else {
            pill_panel_can_become_key as *const c_void
        };
        class_addMethod(cls, sel_key, key_imp, types);
        if !can_become_key {
            let sel_constrain = sel_registerName(c"constrainFrameRect:toScreen:".as_ptr());
            let rect_types = c"{CGRect={CGPoint=dd}{CGSize=dd}}@:{CGRect={CGPoint=dd}{CGSize=dd}}@".as_ptr();
            class_addMethod(
                cls,
                sel_constrain,
                panel_constrain_frame_rect as *const c_void,
                rect_types,
            );
        }
        objc_registerClassPair(cls);
        cls as *const c_void
    }
}

fn pill_panel_class() -> *const c_void {
    static CLS: OnceLock<usize> = OnceLock::new();
    *CLS.get_or_init(|| register_panel_subclass(c"TrackaPillPanel", false) as usize) as *const c_void
}

fn drawer_panel_class() -> *const c_void {
    static CLS: OnceLock<usize> = OnceLock::new();
    *CLS.get_or_init(|| register_panel_subclass(c"TrackaDrawerPanel", true) as usize) as *const c_void
}

unsafe fn ensure_converted_to_panel_main(ns_win: *mut AnyObject, target_cls: *const c_void) {
    if ns_win.is_null() || target_cls.is_null() {
        return;
    }
    // Check `isKindOfClass:` rather than exact pointer equality so dynamic KVO subclasses
    // (`NSKVONotifying_Tracka*Panel`) created by AppKit/WebKit are never clobbered.
    let target_any = target_cls as *const AnyClass;
    let already_panel: Bool = msg_send![ns_win, isKindOfClass: target_any];
    if !already_panel.as_bool() {
        let _ = object_setClass(ns_win as *mut c_void, target_cls);
    }
}

unsafe fn find_wkwebview_recursive_main(
    view: *mut AnyObject,
    wk_cls: *const AnyClass,
) -> *mut AnyObject {
    if view.is_null() || wk_cls.is_null() {
        return ptr::null_mut();
    }
    let is_wk: Bool = msg_send![view, isKindOfClass: wk_cls];
    if is_wk.as_bool() {
        return view;
    }
    let subviews: *mut AnyObject = msg_send![view, subviews];
    if subviews.is_null() {
        return ptr::null_mut();
    }
    let count: usize = msg_send![subviews, count];
    for idx in 0..count {
        let sub: *mut AnyObject = msg_send![subviews, objectAtIndex: idx];
        let found = find_wkwebview_recursive_main(sub, wk_cls);
        if !found.is_null() {
            return found;
        }
    }
    ptr::null_mut()
}

/// Routes `firstResponder` directly to the embedded `WKWebView` (or `contentView` fallback)
/// so keyboard shortcuts (`Esc`, `/`, `j`/`k`) and text inputs work immediately after
/// `setStyleMask:` or showing a non-activating panel.
unsafe fn focus_webview_first_responder_main(ns_win: *mut AnyObject) {
    if ns_win.is_null() {
        return;
    }
    let content_view: *mut AnyObject = msg_send![ns_win, contentView];
    if content_view.is_null() {
        return;
    }
    let mut target = content_view;
    if let Some(wk_cls) = AnyClass::get(c"WKWebView") {
        let found = find_wkwebview_recursive_main(content_view, wk_cls as *const AnyClass);
        if !found.is_null() {
            target = found;
        }
    }
    let _: Bool = msg_send![ns_win, makeFirstResponder: target];
}

static ACTIVE_PILL_NSWINDOW: OnceLock<Mutex<Option<usize>>> = OnceLock::new();
static ACTIVE_DRAWER_NSWINDOW: OnceLock<Mutex<Option<usize>>> = OnceLock::new();

fn active_pill_slot() -> &'static Mutex<Option<usize>> {
    ACTIVE_PILL_NSWINDOW.get_or_init(|| Mutex::new(None))
}

fn active_drawer_slot() -> &'static Mutex<Option<usize>> {
    ACTIVE_DRAWER_NSWINDOW.get_or_init(|| Mutex::new(None))
}

fn track_pill_handle(handle: Option<usize>) {
    if let Ok(mut guard) = active_pill_slot().lock() {
        *guard = handle;
    }
}

fn track_drawer_handle(handle: Option<usize>) {
    if let Ok(mut guard) = active_drawer_slot().lock() {
        *guard = handle;
    }
}

fn ensure_pill_visible_on_active_space() {
    let handle_opt = active_pill_slot().lock().ok().and_then(|g| *g);
    let Some(raw) = handle_opt else {
        return;
    };
    if raw == 0 {
        return;
    }
    let _ = run_on_main_sync(move || unsafe {
        let ns_win = raw as *mut AnyObject;
        let vis: Bool = msg_send![ns_win, isVisible];
        if vis.as_bool() {
            let _: () = msg_send![ns_win, orderFrontRegardless];
        }
    });
}

unsafe fn clear_view_and_webview_backgrounds_main(
    view: *mut AnyObject,
    clear_color: *mut AnyObject,
    wk_cls: *const AnyClass,
    num_no: *mut AnyObject,
    key_draws_bg: *mut AnyObject,
    sel_set_under_page: *const c_void,
) {
    if view.is_null() {
        return;
    }
    let layer: *mut AnyObject = msg_send![view, layer];
    if !layer.is_null() {
        let _: () = msg_send![layer, setOpaque: Bool::NO];
        let null_cg: *const c_void = ptr::null();
        let _: () = msg_send![layer, setBackgroundColor: null_cg];
    }

    if !wk_cls.is_null() {
        let is_wk: Bool = msg_send![view, isKindOfClass: wk_cls];
        if is_wk.as_bool() {
            if !num_no.is_null() && !key_draws_bg.is_null() {
                let _: () = msg_send![view, setValue: num_no, forKey: key_draws_bg];
            }
            if !clear_color.is_null() && !sel_set_under_page.is_null() {
                let responds: Bool = msg_send![view, respondsToSelector: sel_set_under_page];
                if responds.as_bool() {
                    let _: () = msg_send![view, setUnderPageBackgroundColor: clear_color];
                }
            }
        }
    }

    let subviews: *mut AnyObject = msg_send![view, subviews];
    if !subviews.is_null() {
        let count: usize = msg_send![subviews, count];
        for idx in 0..count {
            let sub: *mut AnyObject = msg_send![subviews, objectAtIndex: idx];
            clear_view_and_webview_backgrounds_main(
                sub,
                clear_color,
                wk_cls,
                num_no,
                key_draws_bg,
                sel_set_under_page,
            );
        }
    }
}

unsafe fn apply_transparent_base_main(ns_win: *mut AnyObject) {
    let _: () = msg_send![ns_win, setOpaque: Bool::NO];
    let clear: *mut AnyObject = AnyClass::get(c"NSColor")
        .map(|cls_color| msg_send![cls_color, clearColor])
        .unwrap_or(ptr::null_mut());
    if !clear.is_null() {
        let _: () = msg_send![ns_win, setBackgroundColor: clear];
    }
    let _: () = msg_send![ns_win, setHasShadow: Bool::NO];
    let _: () = msg_send![ns_win, invalidateShadow];
    let _: () = msg_send![ns_win, setHidesOnDeactivate: Bool::NO];
    let _: () = msg_send![ns_win, setTitlebarAppearsTransparent: Bool::YES];

    let content_view: *mut AnyObject = msg_send![ns_win, contentView];
    if !content_view.is_null() {
        let superview: *mut AnyObject = msg_send![content_view, superview];
        let root_view = if !superview.is_null() {
            superview
        } else {
            content_view
        };
        let wk_cls = AnyClass::get(c"WKWebView")
            .map(|c| c as *const AnyClass)
            .unwrap_or(ptr::null());
        let num_no: *mut AnyObject = AnyClass::get(c"NSNumber")
            .map(|cls_num| msg_send![cls_num, numberWithBool: Bool::NO])
            .unwrap_or(ptr::null_mut());
        let key_draws_bg: *mut AnyObject = AnyClass::get(c"NSString")
            .map(|cls_str| msg_send![cls_str, stringWithUTF8String: c"drawsBackground".as_ptr()])
            .unwrap_or(ptr::null_mut());
        let sel_set_under_page = sel_registerName(c"setUnderPageBackgroundColor:".as_ptr());
        clear_view_and_webview_backgrounds_main(
            root_view,
            clear,
            wk_cls,
            num_no,
            key_draws_bg,
            sel_set_under_page,
        );
    }
}

unsafe fn apply_pill_style_main(ns_win: *mut AnyObject) {
    ensure_converted_to_panel_main(ns_win, pill_panel_class());
    let style_mask = NS_WINDOW_STYLE_MASK_BORDERLESS | NS_WINDOW_STYLE_MASK_NONACTIVATING_PANEL;
    let cur_mask: usize = msg_send![ns_win, styleMask];
    if cur_mask != style_mask {
        let _: () = msg_send![ns_win, setStyleMask: style_mask];
    }
    let _: () = msg_send![ns_win, setFloatingPanel: Bool::YES];
    let _: () = msg_send![ns_win, setWorksWhenModal: Bool::YES];
    let _: () = msg_send![ns_win, setIgnoresMouseEvents: Bool::NO];
    let _: () = msg_send![ns_win, setAcceptsMouseMovedEvents: Bool::YES];
    apply_transparent_base_main(ns_win);
    let _: () = msg_send![ns_win, setLevel: NS_PILL_NOTCH_WINDOW_LEVEL];
    // CanJoinAllSpaces + FullScreenAuxiliary + NonactivatingPanel lets the pill follow across
    // ALL Desktop Spaces and float over native macOS Fullscreen Spaces without stealing focus.
    let behavior = NS_WINDOW_COLLECTION_BEHAVIOR_CAN_JOIN_ALL_SPACES
        | NS_WINDOW_COLLECTION_BEHAVIOR_FULL_SCREEN_AUXILIARY
        | NS_WINDOW_COLLECTION_BEHAVIOR_STATIONARY
        | NS_WINDOW_COLLECTION_BEHAVIOR_IGNORES_CYCLE;
    let _: () = msg_send![ns_win, setCollectionBehavior: behavior];
}

unsafe fn apply_drawer_style_main(ns_win: *mut AnyObject) {
    ensure_converted_to_panel_main(ns_win, drawer_panel_class());
    let style_mask = NS_WINDOW_STYLE_MASK_BORDERLESS
        | NS_WINDOW_STYLE_MASK_RESIZABLE
        | NS_WINDOW_STYLE_MASK_NONACTIVATING_PANEL;
    let cur_mask: usize = msg_send![ns_win, styleMask];
    if cur_mask != style_mask {
        let _: () = msg_send![ns_win, setStyleMask: style_mask];
        focus_webview_first_responder_main(ns_win);
    }
    let _: () = msg_send![ns_win, setFloatingPanel: Bool::YES];
    let _: () = msg_send![ns_win, setBecomesKeyOnlyIfNeeded: Bool::NO];
    let _: () = msg_send![ns_win, setWorksWhenModal: Bool::YES];
    let _: () = msg_send![ns_win, setIgnoresMouseEvents: Bool::NO];
    let _: () = msg_send![ns_win, setAcceptsMouseMovedEvents: Bool::YES];
    apply_transparent_base_main(ns_win);
    let _: () = msg_send![ns_win, setLevel: NS_STATUS_WINDOW_LEVEL];
    // Use CanJoinAllSpaces + FullScreenAuxiliary so the drawer opens right on top of the active
    // Desktop or Fullscreen Space AND follows seamlessly across Spaces when pinned open.
    let behavior = NS_WINDOW_COLLECTION_BEHAVIOR_CAN_JOIN_ALL_SPACES
        | NS_WINDOW_COLLECTION_BEHAVIOR_FULL_SCREEN_AUXILIARY
        | NS_WINDOW_COLLECTION_BEHAVIOR_IGNORES_CYCLE;
    let _: () = msg_send![ns_win, setCollectionBehavior: behavior];
}

// ---------------------------------------------------------------------------
// Native In-Process Foreground Detection (NSWorkspace + AXUIElement + CGWindowList)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct RunningAppEntry {
    pid: i32,
    name: String,
    bundle_id: String,
}

fn list_running_regular_apps_main() -> Vec<RunningAppEntry> {
    unsafe {
        let mut out = Vec::new();
        let Some(cls_ws) = AnyClass::get(c"NSWorkspace") else {
            return out;
        };
        let ws: *mut AnyObject = msg_send![cls_ws, sharedWorkspace];
        if ws.is_null() {
            return out;
        }
        let apps: *mut AnyObject = msg_send![ws, runningApplications];
        if apps.is_null() {
            return out;
        }
        let count: usize = msg_send![apps, count];
        for i in 0..count {
            let app: *mut AnyObject = msg_send![apps, objectAtIndex: i];
            if app.is_null() {
                continue;
            }
            let policy: isize = msg_send![app, activationPolicy];
            if policy != NS_APPLICATION_ACTIVATION_POLICY_REGULAR {
                continue;
            }
            let pid: i32 = msg_send![app, processIdentifier];
            if pid <= 0 {
                continue;
            }
            let name_obj: *mut AnyObject = msg_send![app, localizedName];
            let bundle_obj: *mut AnyObject = msg_send![app, bundleIdentifier];
            let name = nsstring_to_rust(name_obj).unwrap_or_default();
            let bundle_id = nsstring_to_rust(bundle_obj).unwrap_or_default();
            out.push(RunningAppEntry {
                pid,
                name,
                bundle_id,
            });
        }
        out
    }
}

fn list_running_regular_apps() -> Vec<RunningAppEntry> {
    run_on_main_sync(list_running_regular_apps_main).unwrap_or_default()
}

fn query_frontmost_running_app_main() -> Option<RunningAppEntry> {
    unsafe {
        let cls_ws = AnyClass::get(c"NSWorkspace")?;
        let ws: *mut AnyObject = msg_send![cls_ws, sharedWorkspace];
        if ws.is_null() {
            return None;
        }
        let front: *mut AnyObject = msg_send![ws, frontmostApplication];
        if front.is_null() {
            return None;
        }
        let pid: i32 = msg_send![front, processIdentifier];
        if pid <= 0 {
            return None;
        }
        let name_obj: *mut AnyObject = msg_send![front, localizedName];
        let bundle_obj: *mut AnyObject = msg_send![front, bundleIdentifier];
        Some(RunningAppEntry {
            pid,
            name: nsstring_to_rust(name_obj).unwrap_or_default(),
            bundle_id: nsstring_to_rust(bundle_obj).unwrap_or_default(),
        })
    }
}

fn query_frontmost_running_app() -> Option<RunningAppEntry> {
    run_on_main_sync(query_frontmost_running_app_main).flatten()
}

fn query_ax_focused_window_title_and_fullscreen(pid: i32) -> (Option<String>, Option<bool>) {
    if unsafe { AXIsProcessTrusted() } == 0 {
        return (None, None);
    }
    let Some(app_ax) = CfOwned::new(unsafe { AXUIElementCreateApplication(pid) }) else {
        return (None, None);
    };
    let Some(k_focused) = cfstring_from_str("AXFocusedWindow") else {
        return (None, None);
    };
    let Some(k_windows) = cfstring_from_str("AXWindows") else {
        return (None, None);
    };
    let Some(k_title) = cfstring_from_str("AXTitle") else {
        return (None, None);
    };
    let Some(k_fullscreen) = cfstring_from_str("AXFullScreen") else {
        return (None, None);
    };

    let mut win_ref: CFTypeRef = ptr::null();
    let rc = unsafe { AXUIElementCopyAttributeValue(app_ax.as_ptr(), k_focused.as_ptr(), &mut win_ref) };
    let owned_win = if rc == K_AX_ERROR_SUCCESS && !win_ref.is_null() {
        CfOwned::new(win_ref)
    } else {
        let mut wins_ref: CFTypeRef = ptr::null();
        let rc2 = unsafe { AXUIElementCopyAttributeValue(app_ax.as_ptr(), k_windows.as_ptr(), &mut wins_ref) };
        if rc2 == K_AX_ERROR_SUCCESS && !wins_ref.is_null() {
            let _wins_guard = CfOwned::new(wins_ref);
            unsafe {
                if CFGetTypeID(wins_ref) == CFArrayGetTypeID() && CFArrayGetCount(wins_ref) > 0 {
                    let first = CFArrayGetValueAtIndex(wins_ref, 0);
                    // Borrowed element from CFArray; query directly before `_wins_guard` drops.
                    let title = query_ax_string_attr(first, k_title.as_ptr());
                    let fs = query_ax_bool_attr(first, k_fullscreen.as_ptr());
                    return (title, fs);
                }
            }
        }
        None
    };

    let Some(win) = owned_win else {
        return (None, None);
    };
    let title = unsafe { query_ax_string_attr(win.as_ptr(), k_title.as_ptr()) };
    let fs = unsafe { query_ax_bool_attr(win.as_ptr(), k_fullscreen.as_ptr()) };
    (title, fs)
}

unsafe fn query_ax_string_attr(elem: AXUIElementRef, attr: CFStringRef) -> Option<String> {
    let mut val: CFTypeRef = ptr::null();
    if AXUIElementCopyAttributeValue(elem, attr, &mut val) != K_AX_ERROR_SUCCESS || val.is_null() {
        return None;
    }
    let _guard = CfOwned::new(val);
    cfstring_to_rust(val)
}

unsafe fn query_ax_bool_attr(elem: AXUIElementRef, attr: CFStringRef) -> Option<bool> {
    let mut val: CFTypeRef = ptr::null();
    if AXUIElementCopyAttributeValue(elem, attr, &mut val) != K_AX_ERROR_SUCCESS || val.is_null() {
        return None;
    }
    let _guard = CfOwned::new(val);
    if CFGetTypeID(val) == CFBooleanGetTypeID() {
        Some(CFBooleanGetValue(val) != 0)
    } else {
        None
    }
}

unsafe fn query_ax_rect(
    elem: AXUIElementRef,
    k_pos: CFStringRef,
    k_size: CFStringRef,
) -> Option<(i32, i32, i32, i32)> {
    let mut pos_val: CFTypeRef = ptr::null();
    if AXUIElementCopyAttributeValue(elem, k_pos, &mut pos_val) != K_AX_ERROR_SUCCESS
        || pos_val.is_null()
    {
        return None;
    }
    let _pos_guard = CfOwned::new(pos_val);
    let mut pt = CGPoint::default();
    if AXValueGetValue(
        pos_val,
        K_AX_VALUE_TYPE_CGPOINT,
        &mut pt as *mut CGPoint as *mut c_void,
    ) == 0
    {
        return None;
    }

    let mut size_val: CFTypeRef = ptr::null();
    if AXUIElementCopyAttributeValue(elem, k_size, &mut size_val) != K_AX_ERROR_SUCCESS
        || size_val.is_null()
    {
        return None;
    }
    let _size_guard = CfOwned::new(size_val);
    let mut sz = CGSize::default();
    if AXValueGetValue(
        size_val,
        K_AX_VALUE_TYPE_CGSIZE,
        &mut sz as *mut CGSize as *mut c_void,
    ) == 0
    {
        return None;
    }
    if !pt.x.is_finite() || !pt.y.is_finite() || !sz.width.is_finite() || !sz.height.is_finite() {
        return None;
    }
    Some((
        pt.x.round() as i32,
        pt.y.round() as i32,
        (pt.x + sz.width).round() as i32,
        (pt.y + sz.height).round() as i32,
    ))
}

/// Checks CoreGraphics on-screen windows for `pid` to recover window title (when available)
/// and detect fullscreen coverage even without Accessibility permission.
fn query_cg_window_fallback(pid: i32) -> (Option<String>, bool) {
    let Some(list) = CfOwned::new(unsafe {
        CGWindowListCopyWindowInfo(
            K_CG_WINDOW_LIST_OPTION_ON_SCREEN_ONLY | K_CG_WINDOW_LIST_EXCLUDE_DESKTOP_ELEMENTS,
            0,
        )
    }) else {
        return (None, false);
    };
    let Some(k_pid) = cfstring_from_str("kCGWindowOwnerPID") else {
        return (None, false);
    };
    let Some(k_layer) = cfstring_from_str("kCGWindowLayer") else {
        return (None, false);
    };
    let Some(k_name) = cfstring_from_str("kCGWindowName") else {
        return (None, false);
    };
    let Some(k_bounds) = cfstring_from_str("kCGWindowBounds") else {
        return (None, false);
    };

    // Collect full display bounds once to detect borderless / video fullscreen accurately
    let mut displays = [0u32; 16];
    let mut disp_count: u32 = 0;
    let disp_bounds: Vec<CGRect> = unsafe {
        if CGGetActiveDisplayList(displays.len() as u32, displays.as_mut_ptr(), &mut disp_count) == 0
        {
            displays[..disp_count as usize]
                .iter()
                .map(|&d| CGDisplayBounds(d))
                .collect()
        } else {
            Vec::new()
        }
    };

    unsafe {
        if CFGetTypeID(list.as_ptr()) != CFArrayGetTypeID() {
            return (None, false);
        }
        let count = CFArrayGetCount(list.as_ptr());
        for idx in 0..count {
            let dict = CFArrayGetValueAtIndex(list.as_ptr(), idx);
            if dict.is_null() || CFGetTypeID(dict) != CFDictionaryGetTypeID() {
                continue;
            }
            let owner_pid = cfnumber_to_i64(CFDictionaryGetValue(dict, k_pid.as_ptr())).unwrap_or(-1);
            if owner_pid != pid as i64 {
                continue;
            }
            let layer = cfnumber_to_i64(CFDictionaryGetValue(dict, k_layer.as_ptr())).unwrap_or(-1);
            if layer != 0 {
                continue;
            }
            let title = cfstring_to_rust(CFDictionaryGetValue(dict, k_name.as_ptr()))
                .filter(|s| !s.trim().is_empty());

            let mut is_fs = false;
            let bounds_val = CFDictionaryGetValue(dict, k_bounds.as_ptr());
            if !bounds_val.is_null() && CFGetTypeID(bounds_val) == CFDictionaryGetTypeID() {
                let mut rect = CGRect::default();
                if CGRectMakeWithDictionaryRepresentation(bounds_val, &mut rect) != 0
                    && rect.size.width >= 640.0
                    && rect.size.height >= 480.0
                {
                    // Fullscreen windows cover the ENTIRE display (including top menu bar area)
                    for db in &disp_bounds {
                        if (rect.origin.x - db.origin.x).abs() <= 2.0
                            && (rect.origin.y - db.origin.y).abs() <= 2.0
                            && (rect.size.width - db.size.width).abs() <= 2.0
                            && (rect.size.height - db.size.height).abs() <= 2.0
                        {
                            is_fs = true;
                            break;
                        }
                    }
                }
            }
            return (title, is_fs);
        }
    }
    (None, false)
}

fn query_foreground_native() -> Option<ForegroundInfo> {
    let front = query_frontmost_running_app()?;
    let pid_u32 = front.pid as u32;
    let (ax_title, ax_fs) = query_ax_focused_window_title_and_fullscreen(front.pid);
    let (cg_title, cg_fs) = if ax_title.is_none() || ax_fs.is_none() {
        query_cg_window_fallback(front.pid)
    } else {
        (None, false)
    };

    let window_title = ax_title
        .filter(|s| !s.trim().is_empty())
        .or(cg_title)
        .unwrap_or_default();
    let is_fullscreen = ax_fs.unwrap_or(false) || cg_fs;
    let app_name = if front.name.is_empty() {
        front.bundle_id
    } else {
        front.name
    };
    let hwnd = synthetic_window_id(pid_u32, &window_title);

    Some(ForegroundInfo {
        hwnd,
        process_id: pid_u32,
        app_name,
        window_title,
        is_fullscreen,
        is_exclusive_fullscreen: false,
    })
}

// ---------------------------------------------------------------------------
// Background Event Watcher (Display Reconfig Callback + Zero-Subprocess FG Poll)
// ---------------------------------------------------------------------------

static FG_LISTENERS: OnceLock<Mutex<Vec<ForegroundCallback>>> = OnceLock::new();
static MON_LISTENERS: OnceLock<Mutex<Vec<MonitorChangeCallback>>> = OnceLock::new();
static HOVER_LISTENERS: OnceLock<Mutex<Vec<NativeHoverCallback>>> = OnceLock::new();
static WATCHER_STARTED: OnceLock<()> = OnceLock::new();
static HOVER_WATCHER_STARTED: OnceLock<()> = OnceLock::new();
static DISPLAYS_DIRTY: AtomicBool = AtomicBool::new(false);

fn fg_listeners() -> &'static Mutex<Vec<ForegroundCallback>> {
    FG_LISTENERS.get_or_init(|| Mutex::new(Vec::new()))
}

fn mon_listeners() -> &'static Mutex<Vec<MonitorChangeCallback>> {
    MON_LISTENERS.get_or_init(|| Mutex::new(Vec::new()))
}

fn hover_listeners() -> &'static Mutex<Vec<NativeHoverCallback>> {
    HOVER_LISTENERS.get_or_init(|| Mutex::new(Vec::new()))
}

/// Reads the live cursor position in Quartz top-left logical points with zero permissions
/// and zero AppKit main-thread contention.
pub(crate) fn query_cursor_top_left_cg() -> Option<(f64, f64)> {
    let ev = CfOwned::new(unsafe { CGEventCreate(ptr::null()) })?;
    let pt = unsafe { CGEventGetLocation(ev.as_ptr()) };
    if pt.x.is_finite() && pt.y.is_finite() {
        Some((pt.x, pt.y))
    } else {
        None
    }
}

/// Converts an AppKit bottom-left window frame to top-left logical `(x, y, w, h)` matching `CGEventGetLocation`.
pub(crate) fn appkit_window_frame_to_top_left(
    primary_h: f64,
    frame: CGRect,
) -> (f64, f64, f64, f64) {
    (
        frame.origin.x,
        primary_h - (frame.origin.y + frame.size.height),
        frame.size.width,
        frame.size.height,
    )
}

#[derive(Debug, Clone, Copy)]
struct PanelHoverBoundsSnapshot {
    app_is_active: bool,
    pill: Option<(f64, f64, f64, f64)>,
    drawer: Option<(f64, f64, f64, f64)>,
}

fn query_panel_hover_bounds() -> Option<PanelHoverBoundsSnapshot> {
    let pill_raw = active_pill_slot().lock().ok().and_then(|g| *g).unwrap_or(0);
    let drawer_raw = active_drawer_slot().lock().ok().and_then(|g| *g).unwrap_or(0);
    if pill_raw == 0 && drawer_raw == 0 {
        return None;
    }
    run_on_main_sync(move || unsafe {
        let app_is_active = if !NSApp.is_null() {
            let active: Bool = msg_send![NSApp, isActive];
            active.as_bool()
        } else {
            false
        };
        let primary_h = primary_screen_height_main();
        let query_one = |raw: usize| -> Option<(f64, f64, f64, f64)> {
            if raw == 0 {
                return None;
            }
            let win = raw as *mut AnyObject;
            let vis: Bool = msg_send![win, isVisible];
            if !vis.as_bool() {
                return None;
            }
            let frame: CGRect = msg_send![win, frame];
            if frame.size.width <= 0.0 || frame.size.height <= 0.0 {
                return None;
            }
            Some(appkit_window_frame_to_top_left(primary_h, frame))
        };
        PanelHoverBoundsSnapshot {
            app_is_active,
            pill: query_one(pill_raw),
            drawer: query_one(drawer_raw),
        }
    })
}

/// Hit-tests `(mx, my)` against the pill window rect, trimming the 3pt outer transparent
/// padding on resting classic/orb/notch capsules so invisible margins never trigger hover,
/// while keeping flush `edge_dock` rails (`w <= 30`) and expanded Peek/Alert cards (`h > 60`) exact.
pub(crate) fn point_in_pill_hit_rect(
    mx: f64,
    my: f64,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
) -> bool {
    if w <= 0.0 || h <= 0.0 {
        return false;
    }
    let inset = if w > 30.0 && h > 24.0 && h <= 60.0 {
        3.0
    } else {
        0.0
    };
    mx >= x + inset && mx <= x + w - inset && my >= y + inset && my <= y + h - inset
}

/// Returns `true` if TrackA's visible drawer or any higher-layer macOS system overlay
/// (e.g. menu bar dropdowns at layer 101, Spotlight, Control Center) covers `(mx, my)`.
fn is_point_covered_above_pill(
    mx: f64,
    my: f64,
    drawer_rect: Option<(f64, f64, f64, f64)>,
) -> bool {
    if let Some((dx, dy, dw, dh)) = drawer_rect {
        if mx >= dx && mx <= dx + dw && my >= dy && my <= dy + dh {
            return true;
        }
    }
    let Some(list) = CfOwned::new(unsafe {
        CGWindowListCopyWindowInfo(
            K_CG_WINDOW_LIST_OPTION_ON_SCREEN_ONLY | K_CG_WINDOW_LIST_EXCLUDE_DESKTOP_ELEMENTS,
            0,
        )
    }) else {
        return false;
    };
    let (Some(k_layer), Some(k_bounds), Some(k_pid)) = (
        cfstring_from_str("kCGWindowLayer"),
        cfstring_from_str("kCGWindowBounds"),
        cfstring_from_str("kCGWindowOwnerPID"),
    ) else {
        return false;
    };
    let self_pid = std::process::id() as i64;
    unsafe {
        if CFGetTypeID(list.as_ptr()) != CFArrayGetTypeID() {
            return false;
        }
        let count = CFArrayGetCount(list.as_ptr());
        for idx in 0..count {
            let dict = CFArrayGetValueAtIndex(list.as_ptr(), idx);
            if dict.is_null() || CFGetTypeID(dict) != CFDictionaryGetTypeID() {
                continue;
            }
            let layer = cfnumber_to_i64(CFDictionaryGetValue(dict, k_layer.as_ptr())).unwrap_or(0);
            if layer <= NS_PILL_NOTCH_WINDOW_LEVEL as i64 {
                continue;
            }
            let owner_pid =
                cfnumber_to_i64(CFDictionaryGetValue(dict, k_pid.as_ptr())).unwrap_or(-1);
            if owner_pid == self_pid {
                continue;
            }
            let bounds_val = CFDictionaryGetValue(dict, k_bounds.as_ptr());
            if bounds_val.is_null() || CFGetTypeID(bounds_val) != CFDictionaryGetTypeID() {
                continue;
            }
            let mut rect = CGRect::default();
            if CGRectMakeWithDictionaryRepresentation(bounds_val, &mut rect) != 0
                && rect.size.width > 1.0
                && rect.size.height > 1.0
                && mx >= rect.origin.x
                && mx <= rect.origin.x + rect.size.width
                && my >= rect.origin.y
                && my <= rect.origin.y + rect.size.height
            {
                return true;
            }
        }
    }
    false
}

fn any_primary_mouse_button_down() -> bool {
    unsafe {
        CGEventSourceButtonState(
            K_CG_EVENT_SOURCE_STATE_COMBINED_SESSION_STATE,
            K_CG_MOUSE_BUTTON_LEFT,
        ) != 0
            || CGEventSourceButtonState(
                K_CG_EVENT_SOURCE_STATE_COMBINED_SESSION_STATE,
                K_CG_MOUSE_BUTTON_RIGHT,
            ) != 0
    }
}

fn ensure_macos_hover_watcher_thread() {
    HOVER_WATCHER_STARTED.get_or_init(|| {
        let _ = thread::Builder::new()
            .name("tracka-macos-hover-bridge".to_string())
            .spawn(|| {
                let mut last_cursor: Option<(f64, f64)> = None;
                let mut pill_inside = false;
                let mut pill_last_local: (f64, f64) = (-1.0, -1.0);
                let mut drawer_inside = false;
                let mut drawer_last_local: (f64, f64) = (-1.0, -1.0);
                let mut idle_ticks: u32 = 0;

                loop {
                    thread::sleep(Duration::from_millis(33));
                    let Some((mx, my)) = query_cursor_top_left_cg() else {
                        continue;
                    };
                    let cursor_moved = match last_cursor {
                        Some((lx, ly)) => (mx - lx).abs() >= 0.5 || (my - ly).abs() >= 0.5,
                        None => true,
                    };
                    if cursor_moved {
                        last_cursor = Some((mx, my));
                        idle_ticks = 0;
                    } else {
                        idle_ticks = idle_ticks.saturating_add(1);
                        // When cursor is stationary, only re-check every ~165ms if currently hovered
                        // (so programmatic window hide/collapse cleanly emits hovered=false).
                        if !(pill_inside || drawer_inside) || idle_ticks % 5 != 0 {
                            continue;
                        }
                    }

                    let Some(snap) = query_panel_hover_bounds() else {
                        continue;
                    };

                    let mut events: Vec<(&'static str, NativeHoverEvent)> = Vec::new();

                    // Pill is non-key / non-activating -> authoritative single source of hover truth on macOS.
                    // Never initiate a NEW hover enter while the user is dragging/selecting in another app
                    // or while a system popup/dropdown/drawer covers the pill.
                    let next_pill = snap.pill.and_then(|(x, y, w, h)| {
                        if !point_in_pill_hit_rect(mx, my, x, y, w, h) {
                            return None;
                        }
                        if !pill_inside && any_primary_mouse_button_down() {
                            return None;
                        }
                        if is_point_covered_above_pill(mx, my, snap.drawer) {
                            return None;
                        }
                        Some((mx - x, my - y))
                    });
                    match next_pill {
                        Some((lx, ly)) => {
                            let moved_enough = !pill_inside
                                || (lx - pill_last_local.0).abs() >= 2.0
                                || (ly - pill_last_local.1).abs() >= 2.0;
                            if moved_enough {
                                pill_inside = true;
                                pill_last_local = (lx, ly);
                                events.push((
                                    "pill",
                                    NativeHoverEvent {
                                        hovered: true,
                                        x: lx,
                                        y: ly,
                                    },
                                ));
                            }
                        }
                        None => {
                            if pill_inside {
                                pill_inside = false;
                                pill_last_local = (-1.0, -1.0);
                                events.push((
                                    "pill",
                                    NativeHoverEvent {
                                        hovered: false,
                                        x: -1.0,
                                        y: -1.0,
                                    },
                                ));
                            }
                        }
                    }

                    // Drawer: when NSApp is active, native WebKit :hover/mouseenter runs at 120fps;
                    // when !NSApp.isActive (e.g. pinned drawer or macOS cooperative activation),
                    // bridge cursor hover cleanly so tooltips and hover highlights never go dead!
                    let next_drawer = if !snap.app_is_active {
                        snap.drawer.and_then(|(x, y, w, h)| {
                            if mx >= x && mx <= x + w && my >= y && my <= y + h {
                                Some((mx - x, my - y))
                            } else {
                                None
                            }
                        })
                    } else {
                        None
                    };
                    match next_drawer {
                        Some((lx, ly)) => {
                            let moved_enough = !drawer_inside
                                || (lx - drawer_last_local.0).abs() >= 2.0
                                || (ly - drawer_last_local.1).abs() >= 2.0;
                            if moved_enough {
                                drawer_inside = true;
                                drawer_last_local = (lx, ly);
                                events.push((
                                    "drawer",
                                    NativeHoverEvent {
                                        hovered: true,
                                        x: lx,
                                        y: ly,
                                    },
                                ));
                            }
                        }
                        None => {
                            if drawer_inside {
                                drawer_inside = false;
                                drawer_last_local = (-1.0, -1.0);
                                events.push((
                                    "drawer",
                                    NativeHoverEvent {
                                        hovered: false,
                                        x: -1.0,
                                        y: -1.0,
                                    },
                                ));
                            }
                        }
                    }

                    if !events.is_empty() {
                        let cbs = hover_listeners()
                            .lock()
                            .map(|g| g.clone())
                            .unwrap_or_default();
                        for (label, ev) in events {
                            for cb in &cbs {
                                cb(label, ev);
                            }
                        }
                    }
                }
            });
    });
}

extern "C" fn display_reconfig_callback(_display: u32, flags: u32, _user_info: *mut c_void) {
    if (flags & K_CG_DISPLAY_BEGIN_CONFIGURATION_FLAG) == 0 {
        DISPLAYS_DIRTY.store(true, Ordering::Release);
    }
}

fn ensure_macos_watcher_thread() {
    WATCHER_STARTED.get_or_init(|| {
        unsafe {
            let _ = CGDisplayRegisterReconfigurationCallback(
                display_reconfig_callback,
                ptr::null_mut(),
            );
        }
        let _ = thread::Builder::new()
            .name("tracka-macos-focus-watcher".to_string())
            .spawn(|| {
                let mut last_sig: Option<(u32, String, String, bool)> = None;
                let mut last_monitors = query_monitor_work_rects();
                let mut tick: u32 = 0;

                loop {
                    thread::sleep(Duration::from_millis(600));
                    tick = tick.wrapping_add(1);

                    if let Some(fg) = query_foreground_native() {
                        if fg.process_id != std::process::id() {
                            let sig = (
                                fg.process_id,
                                fg.app_name.clone(),
                                fg.window_title.clone(),
                                fg.is_fullscreen,
                            );
                            if last_sig.as_ref() != Some(&sig) {
                                let space_or_app_changed = last_sig
                                    .as_ref()
                                    .map(|prev| prev.0 != sig.0 || prev.3 != sig.3)
                                    .unwrap_or(false);
                                last_sig = Some(sig);
                                if space_or_app_changed {
                                    ensure_pill_visible_on_active_space();
                                }
                                let cbs = fg_listeners()
                                    .lock()
                                    .map(|g| g.clone())
                                    .unwrap_or_default();
                                for cb in cbs {
                                    cb(fg.clone());
                                }
                            }
                        }
                    }

                    // React immediately on CoreGraphics display reconfiguration, plus periodic 4.2s safeguard
                    let dirty = DISPLAYS_DIRTY.swap(false, Ordering::AcqRel);
                    if dirty || tick % 7 == 0 {
                        let cur_mons = query_monitor_work_rects();
                        if !cur_mons.is_empty() && cur_mons != last_monitors {
                            last_monitors = cur_mons.clone();
                            let cbs = mon_listeners()
                                .lock()
                                .map(|g| g.clone())
                                .unwrap_or_default();
                            for cb in cbs {
                                cb(cur_mons.clone());
                            }
                        }
                    }
                }
            });
    });
}

// ---------------------------------------------------------------------------
// Native Window Focusing (AXUIElement + NSRunningApplication + libproc)
// ---------------------------------------------------------------------------

fn activate_running_app_by_pid(pid: i32) -> bool {
    if pid <= 0 {
        return false;
    }
    autoreleasepool(|_| unsafe {
        let Some(cls) = AnyClass::get(c"NSRunningApplication") else {
            return false;
        };
        let app: *mut AnyObject = msg_send![cls, runningApplicationWithProcessIdentifier: pid];
        if app.is_null() {
            return false;
        }
        let ok: Bool = msg_send![
            app,
            activateWithOptions: NS_APPLICATION_ACTIVATE_IGNORING_OTHER_APPS
        ];
        ok.as_bool()
    })
}

unsafe fn raise_specific_ax_window(pid: i32, win: AXUIElementRef) {
    if let Some(k_minimized) = cfstring_from_str("AXMinimized") {
        if query_ax_bool_attr(win, k_minimized.as_ptr()) == Some(true) {
            let _ = AXUIElementSetAttributeValue(win, k_minimized.as_ptr(), kCFBooleanFalse);
        }
    }
    if let Some(k_main) = cfstring_from_str("AXMain") {
        let _ = AXUIElementSetAttributeValue(win, k_main.as_ptr(), kCFBooleanTrue);
    }
    if let Some(k_raise) = cfstring_from_str("AXRaise") {
        let _ = AXUIElementPerformAction(win, k_raise.as_ptr());
    }
    let _ = activate_running_app_by_pid(pid);
}

fn try_raise_ax_window_for_pid(pid: i32, title_needle_lower: &str) -> bool {
    if title_needle_lower.is_empty() || unsafe { AXIsProcessTrusted() } == 0 {
        return false;
    }
    let Some(app_ax) = CfOwned::new(unsafe { AXUIElementCreateApplication(pid) }) else {
        return false;
    };
    let Some(k_windows) = cfstring_from_str("AXWindows") else {
        return false;
    };
    let Some(k_title) = cfstring_from_str("AXTitle") else {
        return false;
    };

    let mut wins_ref: CFTypeRef = ptr::null();
    let rc = unsafe {
        AXUIElementCopyAttributeValue(app_ax.as_ptr(), k_windows.as_ptr(), &mut wins_ref)
    };
    if rc != K_AX_ERROR_SUCCESS || wins_ref.is_null() {
        return false;
    }
    let _wins_guard = CfOwned::new(wins_ref);
    unsafe {
        if CFGetTypeID(wins_ref) != CFArrayGetTypeID() {
            return false;
        }
        let count = CFArrayGetCount(wins_ref);
        for idx in 0..count {
            let win = CFArrayGetValueAtIndex(wins_ref, idx);
            if win.is_null() {
                continue;
            }
            let Some(title) = query_ax_string_attr(win, k_title.as_ptr()) else {
                continue;
            };
            if !title.to_ascii_lowercase().contains(title_needle_lower) {
                continue;
            }
            raise_specific_ax_window(pid, win);
            return true;
        }
    }
    false
}

/// Verifies that `(cx, cy)` hits an unoccluded onscreen window owned by `expected_pid`
/// in Quartz front-to-back z-order before synthesizing a left click.
fn point_hits_onscreen_window_of_pid(cx: i32, cy: i32, expected_pid: i32) -> bool {
    let Some(list) = CfOwned::new(unsafe {
        CGWindowListCopyWindowInfo(
            K_CG_WINDOW_LIST_OPTION_ON_SCREEN_ONLY | K_CG_WINDOW_LIST_EXCLUDE_DESKTOP_ELEMENTS,
            0,
        )
    }) else {
        return false;
    };
    let (Some(k_pid), Some(k_bounds)) = (
        cfstring_from_str("kCGWindowOwnerPID"),
        cfstring_from_str("kCGWindowBounds"),
    ) else {
        return false;
    };
    let px = cx as f64;
    let py = cy as f64;
    unsafe {
        if CFGetTypeID(list.as_ptr()) != CFArrayGetTypeID() {
            return false;
        }
        let count = CFArrayGetCount(list.as_ptr());
        for idx in 0..count {
            let dict = CFArrayGetValueAtIndex(list.as_ptr(), idx);
            if dict.is_null() || CFGetTypeID(dict) != CFDictionaryGetTypeID() {
                continue;
            }
            let bounds_val = CFDictionaryGetValue(dict, k_bounds.as_ptr());
            if bounds_val.is_null() || CFGetTypeID(bounds_val) != CFDictionaryGetTypeID() {
                continue;
            }
            let mut rect = CGRect::default();
            if CGRectMakeWithDictionaryRepresentation(bounds_val, &mut rect) == 0
                || rect.size.width <= 1.0
                || rect.size.height <= 1.0
            {
                continue;
            }
            if px >= rect.origin.x
                && px < rect.origin.x + rect.size.width
                && py >= rect.origin.y
                && py < rect.origin.y + rect.size.height
            {
                let owner_pid =
                    cfnumber_to_i64(CFDictionaryGetValue(dict, k_pid.as_ptr())).unwrap_or(-1);
                return owner_pid == expected_pid as i64;
            }
        }
    }
    false
}

fn send_macos_left_click_at(cx: i32, cy: i32, expected_pid: i32) -> bool {
    if query_frontmost_running_app().map(|a| a.pid) != Some(expected_pid) {
        return false;
    }
    if !point_hits_onscreen_window_of_pid(cx, cy, expected_pid) {
        return false;
    }
    let prev_cursor = query_cursor_top_left_cg();
    let pt = CGPoint {
        x: cx as f64,
        y: cy as f64,
    };
    let Some(down) = CfOwned::new(unsafe {
        CGEventCreateMouseEvent(
            ptr::null(),
            K_CG_EVENT_LEFT_MOUSE_DOWN,
            pt,
            K_CG_MOUSE_BUTTON_LEFT,
        )
    }) else {
        return false;
    };
    let Some(up) = CfOwned::new(unsafe {
        CGEventCreateMouseEvent(
            ptr::null(),
            K_CG_EVENT_LEFT_MOUSE_UP,
            pt,
            K_CG_MOUSE_BUTTON_LEFT,
        )
    }) else {
        return false;
    };
    unsafe {
        CGEventPost(K_CG_HID_EVENT_TAP, down.as_ptr());
        thread::sleep(Duration::from_millis(12));
        CGEventPost(K_CG_HID_EVENT_TAP, up.as_ptr());
        thread::sleep(Duration::from_millis(12));
        if let Some((ox, oy)) = prev_cursor {
            let _ = CGWarpMouseCursorPosition(CGPoint { x: ox, y: oy });
        }
    }
    true
}

fn send_macos_cmd_v() -> bool {
    let Some(down) =
        CfOwned::new(unsafe { CGEventCreateKeyboardEvent(ptr::null(), K_VK_ANSI_V, true) })
    else {
        return false;
    };
    let Some(up) =
        CfOwned::new(unsafe { CGEventCreateKeyboardEvent(ptr::null(), K_VK_ANSI_V, false) })
    else {
        return false;
    };
    unsafe {
        CGEventSetFlags(down.as_ptr(), K_CG_EVENT_FLAG_MASK_COMMAND);
        CGEventSetFlags(up.as_ptr(), K_CG_EVENT_FLAG_MASK_COMMAND);
        CGEventPost(K_CG_HID_EVENT_TAP, down.as_ptr());
        thread::sleep(Duration::from_millis(10));
        CGEventPost(K_CG_HID_EVENT_TAP, up.as_ptr());
    }
    true
}

/// Uses macOS `AXUIElement` (`AXManualAccessibility` for Electron/Chromium IDEs) + TrackA's shared
/// sidebar/tab geometric disambiguator (`select_best_session_ui_candidate`) to switch directly to
/// the target conversation row inside a single-window multi-conversation IDE (Antigravity / Cursor / VS Code).
fn try_switch_ax_ide_session_in_window(
    pid: i32,
    app_ax: AXUIElementRef,
    win_ax: AXUIElementRef,
    exe_norm: &str,
    session_title_hint: &str,
    workspace_matcher: Option<&str>,
) -> bool {
    if session_title_hint.trim().chars().count() < 2 || unsafe { AXIsProcessTrusted() } == 0 {
        return false;
    }

    // Wake Chromium / Electron lazy Accessibility tree (`AXManualAccessibility = true`)
    if let Some(k_manual) = cfstring_from_str("AXManualAccessibility") {
        unsafe {
            let _ = AXUIElementSetAttributeValue(app_ax, k_manual.as_ptr(), kCFBooleanTrue);
        }
    }

    let (
        Some(k_children),
        Some(k_role),
        Some(k_title),
        Some(k_desc),
        Some(k_value),
        Some(k_pos),
        Some(k_size),
        Some(k_press),
        Some(k_confirm),
    ) = (
        cfstring_from_str("AXChildren"),
        cfstring_from_str("AXRole"),
        cfstring_from_str("AXTitle"),
        cfstring_from_str("AXDescription"),
        cfstring_from_str("AXValue"),
        cfstring_from_str("AXPosition"),
        cfstring_from_str("AXSize"),
        cfstring_from_str("AXPress"),
        cfstring_from_str("AXConfirm"),
    ) else {
        return false;
    };

    let Some(win_rect) = (unsafe { query_ax_rect(win_ax, k_pos.as_ptr(), k_size.as_ptr()) }) else {
        return false;
    };
    let (wl, wt, wr, wb) = win_rect;
    let ww = wr - wl;
    let wh = wb - wt;
    if ww <= 100 || wh <= 100 {
        return false;
    }

    let left_prune_limit = wl + ((ww * 30) / 100).clamp(280, 500);
    let right_prune_limit = wr - ((ww * 32) / 100).clamp(300, 540);
    let top_prune_limit = wt + 125;

    struct ArenaNode {
        elem: CfOwned,
        parent: Option<usize>,
        rect: Option<(i32, i32, i32, i32)>,
        is_interactive: bool,
    }

    let deadline = std::time::Instant::now() + Duration::from_millis(550);

    for attempt in 0..3 {
        if std::time::Instant::now() >= deadline {
            break;
        }
        let Some(win_retained) = CfOwned::new(unsafe { CFRetain(win_ax) }) else {
            return false;
        };
        let mut arena: Vec<ArenaNode> = Vec::with_capacity(256);
        arena.push(ArenaNode {
            elem: win_retained,
            parent: None,
            rect: Some(win_rect),
            is_interactive: false,
        });

        let mut queue: std::collections::VecDeque<(usize, u8)> = std::collections::VecDeque::new();
        queue.push_back((0, 0));

        let mut cands: Vec<SessionUiCandidate> = Vec::new();
        let mut cand_arena_idx: Vec<usize> = Vec::new();
        let mut interactive_seen: usize = 0;

        while let Some((node_idx, depth)) = queue.pop_front() {
            if std::time::Instant::now() >= deadline || arena.len() >= 1100 {
                break;
            }
            let elem_ptr = arena[node_idx].elem.as_ptr();

            let mut children_ref: CFTypeRef = ptr::null();
            let rc = unsafe {
                AXUIElementCopyAttributeValue(elem_ptr, k_children.as_ptr(), &mut children_ref)
            };
            if rc != K_AX_ERROR_SUCCESS || children_ref.is_null() {
                continue;
            }
            let _children_guard = CfOwned::new(children_ref);
            let count = unsafe {
                if CFGetTypeID(children_ref) == CFArrayGetTypeID() {
                    CFArrayGetCount(children_ref)
                } else {
                    0
                }
            };

            for i in 0..count {
                if arena.len() >= 1100 || std::time::Instant::now() >= deadline {
                    break;
                }
                let child = unsafe { CFArrayGetValueAtIndex(children_ref, i) };
                if child.is_null() {
                    continue;
                }
                let role =
                    unsafe { query_ax_string_attr(child, k_role.as_ptr()) }.unwrap_or_default();
                let is_editor = matches!(
                    role.as_str(),
                    "AXTextArea" | "AXTextField" | "AXComboBox"
                );
                let is_interactive = matches!(
                    role.as_str(),
                    "AXButton"
                        | "AXRow"
                        | "AXOutlineRow"
                        | "AXCell"
                        | "AXRadioButton"
                        | "AXTabGroup"
                        | "AXLink"
                        | "AXMenuItem"
                        | "AXPopUpButton"
                );
                if is_interactive {
                    interactive_seen += 1;
                }

                let rect_opt = unsafe { query_ax_rect(child, k_pos.as_ptr(), k_size.as_ptr()) };
                let Some(retained) = CfOwned::new(unsafe { CFRetain(child) }) else {
                    continue;
                };
                let cur_idx = arena.len();
                arena.push(ArenaNode {
                    elem: retained,
                    parent: Some(node_idx),
                    rect: rect_opt,
                    is_interactive,
                });

                if let Some(rect) = rect_opt {
                    let label = unsafe {
                        query_ax_string_attr(child, k_title.as_ptr())
                            .filter(|s| !s.trim().is_empty())
                            .or_else(|| {
                                query_ax_string_attr(child, k_desc.as_ptr())
                                    .filter(|s| !s.trim().is_empty())
                            })
                            .or_else(|| {
                                if role == "AXStaticText" {
                                    query_ax_string_attr(child, k_value.as_ptr())
                                        .filter(|s| !s.trim().is_empty())
                                } else {
                                    None
                                }
                            })
                    }
                    .unwrap_or_default();

                    if label.trim().chars().count() >= 2 {
                        let rect_outside_win =
                            rect.3 <= wt || rect.1 >= wb || rect.2 <= wl || rect.0 >= wr;
                        let zone_opt = if !rect_outside_win {
                            classify_ide_ui_zone(exe_norm, win_rect, rect)
                        } else if is_in_left_sidebar_column(win_rect, rect) {
                            Some(IdeUiZone::SidebarOrTab)
                        } else {
                            None
                        };
                        if let Some(zone) = zone_opt {
                            cands.push(SessionUiCandidate {
                                label,
                                zone,
                                rect,
                                is_interactive,
                                is_editor,
                                is_offscreen: rect_outside_win,
                            });
                            cand_arena_idx.push(cur_idx);
                        }
                    }
                }

                if !is_editor && depth < 16 {
                    // Geometric subtree pruning: skip descending into huge middle editor/chat-body
                    // containers that cannot overlap the top tab strip or left/right sidebars.
                    let should_descend = match rect_opt {
                        Some((el, et, er, eb)) if er > el && eb > et => {
                            let overlaps_top = et <= top_prune_limit;
                            let overlaps_left = el <= left_prune_limit;
                            let overlaps_right =
                                exe_norm != "antigravity" && er >= right_prune_limit;
                            overlaps_top || overlaps_left || overlaps_right
                        }
                        _ => true,
                    };
                    if should_descend {
                        queue.push_back((cur_idx, depth + 1));
                    }
                }
            }
        }

        if let Some(best_cand_idx) =
            select_best_session_ui_candidate(&cands, session_title_hint, workspace_matcher)
        {
            let chosen_rect = cands[best_cand_idx].rect;
            let mut chain_indices: Vec<usize> = Vec::with_capacity(4);
            let mut walk = Some(cand_arena_idx[best_cand_idx]);
            for _ in 0..4 {
                let Some(idx) = walk else {
                    break;
                };
                if idx == 0 {
                    break;
                }
                if let Some(r) = arena[idx].rect {
                    if (r.3 - r.1) > 150 {
                        break;
                    }
                }
                chain_indices.push(idx);
                walk = arena[idx].parent;
            }

            unsafe {
                raise_specific_ax_window(pid, win_ax);
            }
            thread::sleep(Duration::from_millis(45));

            let title_before =
                unsafe { query_ax_string_attr(win_ax, k_title.as_ptr()) }.unwrap_or_default();
            let hint_lower = session_title_hint.trim().to_ascii_lowercase();

            let mut action_ok = false;
            for &idx in &chain_indices {
                let ptr = arena[idx].elem.as_ptr();
                let rc_press = unsafe { AXUIElementPerformAction(ptr, k_press.as_ptr()) };
                if rc_press == K_AX_ERROR_SUCCESS {
                    action_ok = true;
                    break;
                }
                if arena[idx].is_interactive {
                    let rc_conf = unsafe { AXUIElementPerformAction(ptr, k_confirm.as_ptr()) };
                    if rc_conf == K_AX_ERROR_SUCCESS {
                        action_ok = true;
                        break;
                    }
                }
            }

            if action_ok {
                if exe_norm == "antigravity"
                    && !title_before.to_ascii_lowercase().contains(&hint_lower)
                {
                    thread::sleep(Duration::from_millis(85));
                    let title_after = unsafe { query_ax_string_attr(win_ax, k_title.as_ptr()) }
                        .unwrap_or_default();
                    if title_after != title_before
                        || title_after.to_ascii_lowercase().contains(&hint_lower)
                    {
                        return true;
                    }
                } else {
                    return true;
                }
            }

            // Fallback for React `<div onClick>` sidebar items: foreground-verified, hit-tested left click
            // on the title-safe left third of the row (avoiding right-edge hover action icons), then restore cursor.
            let ew = chosen_rect.2 - chosen_rect.0;
            let eh = chosen_rect.3 - chosen_rect.1;
            if ew >= 4 && eh >= 4 && eh <= 140 {
                let safe_dx = (ew / 3).clamp(6, 72).min(ew - 2);
                let cx = chosen_rect.0 + safe_dx;
                let cy = chosen_rect.1 + eh / 2;
                if cx > wl + 2 && cx < wr - 2 && cy > wt + 2 && cy < wb - 2 {
                    if send_macos_left_click_at(cx, cy, pid) {
                        return true;
                    }
                }
            }
            return action_ok;
        }

        // Wait briefly for Electron/Chromium lazy AX hydration on first enable
        if interactive_seen <= 6
            && attempt < 2
            && std::time::Instant::now() + Duration::from_millis(140) < deadline
        {
            thread::sleep(Duration::from_millis(130));
            continue;
        }
        break;
    }

    false
}

/// Walks parent PIDs via macOS `libproc` (`PROC_PIDTBSDINFO`) with zero subprocesses.
pub(crate) fn collect_ancestor_pids_libproc(start_pid: u32) -> Vec<u32> {
    let mut chain = Vec::with_capacity(10);
    if start_pid == 0 {
        return chain;
    }
    let mut cur = start_pid;
    for _ in 0..10 {
        if cur <= 1 || chain.contains(&cur) {
            break;
        }
        chain.push(cur);
        let mut info: ProcBsdInfo = unsafe { mem::zeroed() };
        let written = unsafe {
            proc_pidinfo(
                cur as c_int,
                PROC_PIDTBSDINFO,
                0,
                &mut info as *mut ProcBsdInfo as *mut c_void,
                mem::size_of::<ProcBsdInfo>() as c_int,
            )
        };
        if written <= 0 || info.pbi_ppid <= 1 || info.pbi_ppid == cur {
            break;
        }
        cur = info.pbi_ppid;
    }
    chain
}

// ---------------------------------------------------------------------------
// PlatformBridge Implementation
// ---------------------------------------------------------------------------

impl PlatformBridge for MacosPlatformBridge {
    fn configure_non_activating_pill(&self, raw_window_handle: usize) -> Result<(), PlatformError> {
        if raw_window_handle == 0 {
            return Err(PlatformError::WindowOp("null NSWindow pointer".to_string()));
        }
        track_pill_handle(Some(raw_window_handle));
        let _ = run_on_main_sync(move || unsafe {
            apply_pill_style_main(raw_window_handle as *mut AnyObject);
        });
        Ok(())
    }

    fn configure_transparent_undecorated_window(
        &self,
        raw_window_handle: usize,
    ) -> Result<(), PlatformError> {
        if raw_window_handle == 0 {
            return Err(PlatformError::WindowOp("null NSWindow pointer".to_string()));
        }
        track_drawer_handle(Some(raw_window_handle));
        let _ = run_on_main_sync(move || unsafe {
            apply_drawer_style_main(raw_window_handle as *mut AnyObject);
        });
        Ok(())
    }

    fn show_non_activating_pill(
        &self,
        raw_window_handle: usize,
        x: i32,
        y: i32,
    ) -> Result<(), PlatformError> {
        if raw_window_handle == 0 {
            return Err(PlatformError::WindowOp("null NSWindow pointer".to_string()));
        }
        track_pill_handle(Some(raw_window_handle));
        let _ = run_on_main_sync(move || unsafe {
            let ns_win = raw_window_handle as *mut AnyObject;
            apply_pill_style_main(ns_win);
            let cur_frame: CGRect = msg_send![ns_win, frame];
            let primary_h = primary_screen_height_main();
            let next_frame = top_left_rect_to_appkit_rect(
                primary_h,
                x,
                y,
                cur_frame.size.width.round().max(1.0) as u32,
                cur_frame.size.height.round().max(1.0) as u32,
            );
            let _: () = msg_send![ns_win, setFrame: next_frame, display: Bool::YES, animate: Bool::NO];
            // Strictly orderFrontRegardless (NEVER makeKeyAndOrderFront) -> ZERO focus theft!
            let _: () = msg_send![ns_win, orderFrontRegardless];
            // Re-clear backing layers AFTER orderFrontRegardless once NSNextStepFrame allocates its CALayer
            apply_transparent_base_main(ns_win);
        });
        Ok(())
    }

    fn move_non_activating_pill(
        &self,
        raw_window_handle: usize,
        x: i32,
        y: i32,
    ) -> Result<(), PlatformError> {
        if raw_window_handle == 0 {
            return Err(PlatformError::WindowOp("null NSWindow pointer".to_string()));
        }
        let _ = run_on_main_sync(move || unsafe {
            let ns_win = raw_window_handle as *mut AnyObject;
            let cur_frame: CGRect = msg_send![ns_win, frame];
            let primary_h = primary_screen_height_main();
            let next_frame = top_left_rect_to_appkit_rect(
                primary_h,
                x,
                y,
                cur_frame.size.width.round().max(1.0) as u32,
                cur_frame.size.height.round().max(1.0) as u32,
            );
            let _: () = msg_send![ns_win, setFrame: next_frame, display: Bool::YES, animate: Bool::NO];
        });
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
            return Err(PlatformError::WindowOp("null NSWindow pointer".to_string()));
        }
        let _ = run_on_main_sync(move || unsafe {
            let ns_win = raw_window_handle as *mut AnyObject;
            let primary_h = primary_screen_height_main();
            let next_frame = top_left_rect_to_appkit_rect(primary_h, x, y, width, height);
            let _: () = msg_send![ns_win, setFrame: next_frame, display: Bool::YES, animate: Bool::NO];
            // Re-assert clear window backing & drop cached rectangular shadow after every morph resize
            let _: () = msg_send![ns_win, setOpaque: Bool::NO];
            if let Some(cls_color) = AnyClass::get(c"NSColor") {
                let clear: *mut AnyObject = msg_send![cls_color, clearColor];
                if !clear.is_null() {
                    let _: () = msg_send![ns_win, setBackgroundColor: clear];
                }
            }
            let _: () = msg_send![ns_win, setHasShadow: Bool::NO];
            let _: () = msg_send![ns_win, invalidateShadow];
        });
        Ok(())
    }

    fn hide_pill_window(&self, raw_window_handle: usize) -> Result<(), PlatformError> {
        PILL_KEY_INPUT_ENABLED.store(false, Ordering::Release);
        if raw_window_handle == 0 {
            return Ok(());
        }
        track_pill_handle(None);
        let _ = run_on_main_sync(move || unsafe {
            let ns_win = raw_window_handle as *mut AnyObject;
            let is_key: Bool = msg_send![ns_win, isKeyWindow];
            if is_key.as_bool() {
                let _: () = msg_send![ns_win, resignKeyWindow];
            }
            let nil: *const AnyObject = ptr::null();
            let _: () = msg_send![ns_win, orderOut: nil];
        });
        Ok(())
    }

    fn set_pill_key_input_enabled(
        &self,
        raw_window_handle: usize,
        enabled: bool,
    ) -> Result<(), PlatformError> {
        PILL_KEY_INPUT_ENABLED.store(enabled, Ordering::Release);
        if raw_window_handle == 0 {
            return Ok(());
        }
        let _ = run_on_main_sync(move || unsafe {
            let ns_win = raw_window_handle as *mut AnyObject;
            let vis: Bool = msg_send![ns_win, isVisible];
            if !vis.as_bool() {
                return;
            }
            if enabled {
                let _: () = msg_send![ns_win, makeKeyWindow];
                focus_webview_first_responder_main(ns_win);
            } else {
                let is_key: Bool = msg_send![ns_win, isKeyWindow];
                if is_key.as_bool() {
                    let _: () = msg_send![ns_win, resignKeyWindow];
                }
            }
        });
        Ok(())
    }

    fn drag_non_activating_pill(&self, raw_window_handle: usize) -> Result<bool, PlatformError> {
        if raw_window_handle == 0 {
            return Ok(false);
        }
        let Some((start_mx, start_my)) = query_cursor_top_left_cg() else {
            return Ok(false);
        };
        let Some((start_wx, start_wy)) = run_on_main_sync(move || unsafe {
            let ns_win = raw_window_handle as *mut AnyObject;
            let vis: Bool = msg_send![ns_win, isVisible];
            if !vis.as_bool() {
                return None;
            }
            let frame: CGRect = msg_send![ns_win, frame];
            let primary_h = primary_screen_height_main();
            let (wx, wy, _, _) = appkit_window_frame_to_top_left(primary_h, frame);
            Some((wx, wy))
        })
        .flatten()
        else {
            return Ok(false);
        };

        let mut last_pos = (start_wx.round() as i32, start_wy.round() as i32);
        let safety_deadline = std::time::Instant::now() + Duration::from_secs(30);

        while std::time::Instant::now() < safety_deadline {
            let pressed = unsafe {
                CGEventSourceButtonState(
                    K_CG_EVENT_SOURCE_STATE_COMBINED_SESSION_STATE,
                    K_CG_MOUSE_BUTTON_LEFT,
                ) != 0
            };
            if !pressed {
                break;
            }
            if let Some((mx, my)) = query_cursor_top_left_cg() {
                let nx = (start_wx + (mx - start_mx)).round() as i32;
                let ny = (start_wy + (my - start_my)).round() as i32;
                if (nx, ny) != last_pos {
                    last_pos = (nx, ny);
                    let _ = run_on_main_sync(move || unsafe {
                        let ns_win = raw_window_handle as *mut AnyObject;
                        let cur_frame: CGRect = msg_send![ns_win, frame];
                        let primary_h = primary_screen_height_main();
                        let next_origin = CGPoint {
                            x: nx as f64,
                            y: primary_h - (ny as f64 + cur_frame.size.height),
                        };
                        let _: () = msg_send![ns_win, setFrameOrigin: next_origin];
                    });
                }
            }
            thread::sleep(Duration::from_millis(8));
        }

        Ok(true)
    }

    fn is_cursor_inside_pill(&self, raw_window_handle: usize) -> Option<bool> {
        if raw_window_handle == 0 {
            return Some(false);
        }
        if any_primary_mouse_button_down() {
            return Some(false);
        }
        let (mx, my) = query_cursor_top_left_cg()?;
        let drawer_raw = active_drawer_slot().lock().ok().and_then(|g| *g).unwrap_or(0);
        let rects = run_on_main_sync(move || unsafe {
            let primary_h = primary_screen_height_main();
            let query_one = |raw: usize| -> Option<(f64, f64, f64, f64)> {
                if raw == 0 {
                    return None;
                }
                let win = raw as *mut AnyObject;
                let vis: Bool = msg_send![win, isVisible];
                if !vis.as_bool() {
                    return None;
                }
                let frame: CGRect = msg_send![win, frame];
                if frame.size.width <= 0.0 || frame.size.height <= 0.0 {
                    return None;
                }
                Some(appkit_window_frame_to_top_left(primary_h, frame))
            };
            (query_one(raw_window_handle), query_one(drawer_raw))
        })?;
        let Some((x, y, w, h)) = rects.0 else {
            return Some(false);
        };
        if !point_in_pill_hit_rect(mx, my, x, y, w, h) {
            return Some(false);
        }
        if is_point_covered_above_pill(mx, my, rects.1) {
            return Some(false);
        }
        Some(true)
    }

    fn show_and_focus_drawer(&self, raw_window_handle: usize) -> Result<bool, PlatformError> {
        if raw_window_handle == 0 {
            return Err(PlatformError::WindowOp("null NSWindow pointer".to_string()));
        }
        track_drawer_handle(Some(raw_window_handle));
        let handled = run_on_main_sync(move || unsafe {
            let ns_win = raw_window_handle as *mut AnyObject;
            apply_drawer_style_main(ns_win);
            let nil: *const AnyObject = ptr::null();
            // Activate our Accessory NSApp so WKWebView immediately receives native 120fps
            // CSS `:hover`, `mouseenter`, and `<HudTooltip>` events with ZERO clicks required.
            // Because TrackA runs with `ActivationPolicy::Accessory` and `TrackaDrawerPanel` is
            // an `NSPanel` with `CanJoinAllSpaces | FullScreenAuxiliary`, macOS keeps the drawer
            // overlaid on the current Desktop or Fullscreen Space without switching Spaces.
            if !NSApp.is_null() {
                let sel_act = sel_registerName(c"activate".as_ptr());
                let responds_act: Bool = msg_send![NSApp, respondsToSelector: sel_act];
                if responds_act.as_bool() {
                    let _: () = msg_send![NSApp, activate];
                }
                let _: () = msg_send![NSApp, activateIgnoringOtherApps: Bool::YES];
            }
            let _: () = msg_send![ns_win, orderFrontRegardless];
            let _: () = msg_send![ns_win, makeKeyAndOrderFront: nil];
            let _: () = msg_send![ns_win, makeKeyWindow];
            apply_transparent_base_main(ns_win);
            focus_webview_first_responder_main(ns_win);
            true
        })
        .unwrap_or(false);
        Ok(handled)
    }

    fn is_window_visible(&self, raw_window_handle: usize) -> bool {
        if raw_window_handle == 0 {
            return false;
        }
        run_on_main_sync(move || unsafe {
            let ns_win = raw_window_handle as *mut AnyObject;
            let vis: Bool = msg_send![ns_win, isVisible];
            vis.as_bool()
        })
        .unwrap_or(false)
    }

    fn get_foreground_window_info(&self) -> Option<ForegroundInfo> {
        query_foreground_native()
    }

    fn start_foreground_watcher(&self, callback: ForegroundCallback) -> Result<(), PlatformError> {
        if let Ok(mut list) = fg_listeners().lock() {
            list.push(callback);
        }
        ensure_macos_watcher_thread();
        Ok(())
    }

    fn start_monitor_watcher(&self, callback: MonitorChangeCallback) -> Result<(), PlatformError> {
        if let Ok(mut list) = mon_listeners().lock() {
            list.push(callback);
        }
        ensure_macos_watcher_thread();
        Ok(())
    }

    fn start_native_hover_watcher(&self, callback: NativeHoverCallback) -> Result<(), PlatformError> {
        if let Ok(mut list) = hover_listeners().lock() {
            list.push(callback);
        }
        ensure_macos_hover_watcher_thread();
        Ok(())
    }

    fn focus_session_window(&self, target: &HostWindowRef) -> Result<FocusOutcome, PlatformError> {
        let pane_switched = target
            .terminal_pane_id
            .as_deref()
            .and_then(crate::parse_valid_terminal_pane)
            .is_some_and(|(kind, id)| match kind {
                "wezterm" => Command::new("wezterm")
                    .args(["cli", "activate-pane", "--pane-id", id])
                    .status()
                    .map(|s| s.success())
                    .unwrap_or(false),
                "tmux" => {
                    let ok1 = Command::new("tmux")
                        .args(["select-window", "-t", id])
                        .status()
                        .map(|s| s.success())
                        .unwrap_or(false);
                    let ok2 = Command::new("tmux")
                        .args(["select-pane", "-t", id])
                        .status()
                        .map(|s| s.success())
                        .unwrap_or(false);
                    ok1 || ok2
                }
                _ => false,
            });

        let app_hint = target
            .host_app
            .as_deref()
            .map(normalize_macos_app_name)
            .unwrap_or("");

        // Build prioritized search needles: session_title_hint first, then exact workspace, then ancestor folders
        let mut needles: Vec<String> = Vec::new();
        if let Some(st) = target
            .session_title_hint
            .as_deref()
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| s.chars().count() >= 4)
        {
            needles.push(st);
        }
        if let Some(ws) = target
            .workspace_matcher
            .as_deref()
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| s.len() >= 2)
        {
            if !needles.contains(&ws) {
                needles.push(ws);
            }
        }
        for anc in &target.workspace_ancestors {
            let a = anc.trim().to_ascii_lowercase();
            if a.len() >= 2 && !needles.contains(&a) {
                needles.push(a);
            }
        }

        // iTerm2 / Terminal.app multi-tab selection via safe AppleScript argv (iterates all prioritized needles!)
        if (app_hint.eq_ignore_ascii_case("iTerm")
            || app_hint.eq_ignore_ascii_case("iTerm2")
            || app_hint.eq_ignore_ascii_case("Terminal"))
            && !needles.is_empty()
        {
            let script = if app_hint.eq_ignore_ascii_case("Terminal") {
                "on run argv\ntell application \"Terminal\"\nrepeat with q in argv\nset needle to contents of q\nrepeat with w in windows\nrepeat with t in tabs of w\nif (custom title of t) contains needle or (name of w) contains needle then\nset selected of t to true\nset index of w to 1\nactivate\nreturn \"ok\"\nend if\nend repeat\nend repeat\nend repeat\nend tell\nreturn \"miss\"\nend run"
            } else {
                "on run argv\ntell application \"iTerm2\"\nrepeat with q in argv\nset needle to contents of q\nrepeat with w in windows\nrepeat with t in tabs of w\nrepeat with s in sessions of t\nif (name of s) contains needle then\nselect t\nselect w\nactivate\nreturn \"ok\"\nend if\nend repeat\nend repeat\nend repeat\nend repeat\nend tell\nreturn \"miss\"\nend run"
            };
            if let Ok(out) = Command::new("/usr/bin/osascript")
                .args(["-e", script, "--"])
                .args(&needles)
                .output()
            {
                if out.status.success() && String::from_utf8_lossy(&out.stdout).trim() == "ok" {
                    return Ok(FocusOutcome::FocusedExactSession);
                }
            }
        }

        let running = list_running_regular_apps();
        let ancestor_pids = target
            .agent_pid
            .map(collect_ancestor_pids_libproc)
            .unwrap_or_default();

        // Tier 1: Deterministic multi-window AX scoring (`score_window_candidate`) + Electron/IDE
        // in-window conversation sidebar switching (`try_switch_ax_ide_session_in_window`)
        if unsafe { AXIsProcessTrusted() } != 0 {
            struct AxWinCand {
                score: u32,
                pid: i32,
                exe_norm: String,
                title: String,
                app_ax: CfOwned,
                win_ax: CfOwned,
            }

            let mut scored_wins: Vec<AxWinCand> = Vec::new();
            if let (Some(k_windows), Some(k_title)) =
                (cfstring_from_str("AXWindows"), cfstring_from_str("AXTitle"))
            {
                for app in &running {
                    let matches_app = (!app_hint.is_empty()
                        && app_matches_hint(&app.name, &app.bundle_id, app_hint))
                        || is_known_dev_app(&app.name, &app.bundle_id)
                        || ancestor_pids.contains(&(app.pid as u32));
                    if !matches_app {
                        continue;
                    }
                    let Some(app_ax) = CfOwned::new(unsafe { AXUIElementCreateApplication(app.pid) })
                    else {
                        continue;
                    };
                    let mut wins_ref: CFTypeRef = ptr::null();
                    let rc = unsafe {
                        AXUIElementCopyAttributeValue(
                            app_ax.as_ptr(),
                            k_windows.as_ptr(),
                            &mut wins_ref,
                        )
                    };
                    if rc != K_AX_ERROR_SUCCESS || wins_ref.is_null() {
                        continue;
                    }
                    let _wins_guard = CfOwned::new(wins_ref);
                    let count = unsafe {
                        if CFGetTypeID(wins_ref) == CFArrayGetTypeID() {
                            CFArrayGetCount(wins_ref)
                        } else {
                            0
                        }
                    };
                    let exe_norm = normalize_app_identity(normalize_macos_app_name(&app.name));
                    for idx in 0..count {
                        let win = unsafe { CFArrayGetValueAtIndex(wins_ref, idx) };
                        if win.is_null() {
                            continue;
                        }
                        let title = unsafe { query_ax_string_attr(win, k_title.as_ptr()) }
                            .unwrap_or_default();
                        let hwnd = synthetic_window_id(app.pid as u32, &title);
                        let sc = score_window_candidate(
                            &WindowCandidate {
                                hwnd,
                                pid: app.pid as u32,
                                exe_lower: &exe_norm,
                                title: &title,
                            },
                            target,
                            &ancestor_pids,
                        );
                        if sc == 0 {
                            continue;
                        }
                        if let (Some(app_ret), Some(win_ret)) = (
                            CfOwned::new(unsafe { CFRetain(app_ax.as_ptr()) }),
                            CfOwned::new(unsafe { CFRetain(win) }),
                        ) {
                            scored_wins.push(AxWinCand {
                                score: sc,
                                pid: app.pid,
                                exe_norm: exe_norm.clone(),
                                title,
                                app_ax: app_ret,
                                win_ax: win_ret,
                            });
                        }
                    }
                }
            }

            scored_wins.sort_by(|a, b| b.score.cmp(&a.score));

            let session_hint_opt = target
                .session_title_hint
                .as_deref()
                .map(str::trim)
                .filter(|s| s.chars().count() >= 4);

            // 1a) Try exact session-level switch on top-scoring IDE windows first
            if let Some(st_hint) = session_hint_opt {
                let st_lower = st_hint.to_ascii_lowercase();
                for cand in scored_wins.iter().take(3) {
                    if cand.title.to_ascii_lowercase().contains(&st_lower) && cand.score >= 380 {
                        unsafe {
                            raise_specific_ax_window(cand.pid, cand.win_ax.as_ptr());
                        }
                        return Ok(FocusOutcome::FocusedExactSession);
                    }
                    if is_integrated_terminal_ide(&cand.exe_norm)
                        && try_switch_ax_ide_session_in_window(
                            cand.pid,
                            cand.app_ax.as_ptr(),
                            cand.win_ax.as_ptr(),
                            &cand.exe_norm,
                            st_hint,
                            target.workspace_matcher.as_deref(),
                        )
                    {
                        return Ok(FocusOutcome::FocusedExactSession);
                    }
                }
            }

            // 1b) Otherwise raise highest-scoring exact workspace/HWND/ancestor window
            if let Some(best) = scored_wins.first() {
                if best.score >= 300 {
                    unsafe {
                        raise_specific_ax_window(best.pid, best.win_ax.as_ptr());
                    }
                    let exact_session = pane_switched
                        || session_hint_opt
                            .is_some_and(|st| best.title.to_ascii_lowercase().contains(&st.to_ascii_lowercase()));
                    return Ok(if exact_session {
                        FocusOutcome::FocusedExactSession
                    } else {
                        FocusOutcome::FocusedExactWindow
                    });
                }
            }
        }

        // Tier 2: Strict allowlisted IDE Deep Link URI (`cursor://file/...`, `vscode://file/...`, etc.)
        if let Some(ref uri) = target.deep_link_uri {
            if crate::is_allowed_deep_link_uri(uri) {
                if let Ok(st) = Command::new("/usr/bin/open").arg(uri).status() {
                    if st.success() {
                        return Ok(FocusOutcome::OpenedViaDeepLink);
                    }
                }
            }
        }

        // Tier 3: Process Ancestor Tree PID -> owning GUI app activation (via libproc, 0 subprocesses)
        if let Some(agent_pid) = target.agent_pid {
            let ancestors = collect_ancestor_pids_libproc(agent_pid);
            for anc_pid in ancestors {
                if let Some(app) = running.iter().find(|a| a.pid as u32 == anc_pid) {
                    for needle in &needles {
                        if try_raise_ax_window_for_pid(app.pid, needle) {
                            return Ok(if pane_switched {
                                FocusOutcome::FocusedExactSession
                            } else {
                                FocusOutcome::FocusedExactWindow
                            });
                        }
                    }
                    if activate_running_app_by_pid(app.pid) {
                        return Ok(if pane_switched {
                            FocusOutcome::FocusedExactSession
                        } else {
                            FocusOutcome::FocusedFallbackProcessWindow
                        });
                    }
                }
            }
        }

        // Tier 4: Host app activation (running bundle/name match first, then `open -a`)
        if !app_hint.is_empty() {
            if let Some(app) = running
                .iter()
                .find(|a| app_matches_hint(&a.name, &a.bundle_id, app_hint))
            {
                if activate_running_app_by_pid(app.pid) {
                    return Ok(if pane_switched {
                        FocusOutcome::FocusedExactSession
                    } else {
                        FocusOutcome::FocusedFallbackProcessWindow
                    });
                }
            }
            if let Ok(st) = Command::new("/usr/bin/open").arg("-a").arg(app_hint).status() {
                if st.success() {
                    return Ok(if pane_switched {
                        FocusOutcome::FocusedExactSession
                    } else {
                        FocusOutcome::FocusedFallbackProcessWindow
                    });
                }
            }
        }

        Ok(FocusOutcome::NotFound)
    }

    fn send_paste_shortcut_if_foreground(
        &self,
        expected_host_app: Option<&str>,
        _expected_hwnd: Option<usize>,
    ) -> Result<bool, PlatformError> {
        if !self.macos_accessibility_trusted() {
            return Ok(false);
        }
        std::thread::sleep(std::time::Duration::from_millis(180));
        let Some(fg) = self.get_foreground_window_info() else {
            return Ok(false);
        };
        if fg.process_id == std::process::id() {
            return Ok(false);
        }
        let app_ok = expected_host_app
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .is_some_and(|exp| app_matches_hint(&fg.app_name, "", exp));
        if !app_ok {
            return Ok(false);
        }
        Ok(send_macos_cmd_v())
    }

    fn focus_foreground_window(&self, target: &ForegroundInfo) -> Result<bool, PlatformError> {
        if target.process_id == std::process::id() {
            return Ok(false);
        }
        let pid_i32 = target.process_id as i32;
        if pid_i32 > 0 {
            let needle = target.window_title.trim().to_ascii_lowercase();
            if !needle.is_empty() && try_raise_ax_window_for_pid(pid_i32, &needle) {
                return Ok(true);
            }
            if activate_running_app_by_pid(pid_i32) {
                return Ok(true);
            }
        }
        let app_hint = normalize_macos_app_name(&target.app_name);
        if !app_hint.is_empty() {
            if let Ok(st) = Command::new("/usr/bin/open").arg("-a").arg(app_hint).status() {
                if st.success() {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    fn open_deep_link(&self, uri: &str) -> Result<bool, PlatformError> {
        if !crate::is_allowed_deep_link_uri(uri) {
            return Ok(false);
        }
        if let Ok(st) = Command::new("/usr/bin/open").arg(uri).status() {
            return Ok(st.success());
        }
        Ok(false)
    }

    fn open_release_url(&self, url: &str) -> Result<bool, PlatformError> {
        if !crate::is_allowed_release_url(url) {
            return Ok(false);
        }
        if let Ok(st) = Command::new("/usr/bin/open").arg(url).status() {
            return Ok(st.success());
        }
        Ok(false)
    }

    fn monitor_work_rects(&self) -> Vec<MonitorRect> {
        query_monitor_work_rects()
    }

    fn primary_hardware_notch(&self) -> Option<HardwareNotchGeometry> {
        query_primary_hardware_notch()
    }

    fn macos_accessibility_trusted(&self) -> bool {
        unsafe { AXIsProcessTrusted() != 0 }
    }

    fn request_macos_accessibility_prompt(&self) -> bool {
        unsafe {
            let keys: [CFTypeRef; 1] = [kAXTrustedCheckOptionPrompt];
            let vals: [CFTypeRef; 1] = [kCFBooleanTrue];
            let dict = CFDictionaryCreate(
                ptr::null(),
                keys.as_ptr(),
                vals.as_ptr(),
                1,
                &kCFTypeDictionaryKeyCallBacks,
                &kCFTypeDictionaryValueCallBacks,
            );
            let _guard = CfOwned::new(dict);
            AXIsProcessTrustedWithOptions(dict) != 0
        }
    }

    fn open_macos_accessibility_settings(&self) -> Result<bool, PlatformError> {
        let status = Command::new("/usr/bin/open")
            .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility")
            .status()
            .map_err(|e| PlatformError::WindowOp(format!("无法打开 macOS 辅助功能设置: {e}")))?;
        Ok(status.success())
    }

    fn copy_text_to_clipboard(&self, text: &str) -> Result<bool, PlatformError> {
        let mut child = Command::new("/usr/bin/pbcopy")
            .env("LC_CTYPE", "UTF-8")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| PlatformError::WindowOp(format!("调用 pbcopy 失败: {e}")))?;
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(text.as_bytes());
        }
        let st = child
            .wait()
            .map_err(|e| PlatformError::WindowOp(format!("pbcopy 退出异常: {e}")))?;
        Ok(st.success())
    }

    fn user_idle_secs(&self) -> Option<u64> {
        let secs = unsafe {
            CGEventSourceSecondsSinceLastEventType(
                K_CG_EVENT_SOURCE_STATE_COMBINED_SESSION_STATE,
                K_CG_ANY_INPUT_EVENT_TYPE,
            )
        };
        if secs.is_finite() && secs >= 0.0 {
            Some(secs.floor() as u64)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appkit_visible_frame_converts_to_top_left_logical_monitor_rect_and_roundtrips() {
        // 14-inch MacBook Pro (logical 1512x982, 38pt notch menu bar, 70pt Dock)
        let primary_h = 982.0;
        let visible = CGRect {
            origin: CGPoint { x: 0.0, y: 70.0 },
            size: CGSize {
                width: 1512.0,
                height: 874.0,
            },
        };
        let mon = appkit_rect_to_top_left_monitor_rect(primary_h, visible, true);
        assert_eq!(
            mon,
            MonitorRect {
                left: 0,
                top: 38,
                right: 1512,
                bottom: 912,
                is_primary: true,
            }
        );

        // Secondary 1080p display to the right of primary, aligned at bottom (AppKit y=0..1080)
        let sec_visible = CGRect {
            origin: CGPoint { x: 1512.0, y: 0.0 },
            size: CGSize {
                width: 1920.0,
                height: 1055.0,
            },
        };
        let sec = appkit_rect_to_top_left_monitor_rect(primary_h, sec_visible, false);
        assert_eq!(sec.left, 1512);
        assert_eq!(sec.right, 3432);
        assert_eq!(sec.top, -73);
        assert_eq!(sec.bottom, 982);
        assert!(!sec.is_primary);

        // Window placed at top-left (1390, 64) size 96x38 -> AppKit y = 982 - (64 + 38) = 880
        let appkit = top_left_rect_to_appkit_rect(primary_h, 1390, 64, 96, 38);
        assert_eq!(appkit.origin.x, 1390.0);
        assert_eq!(appkit.origin.y, 880.0);
        assert_eq!(appkit.size.width, 96.0);
        assert_eq!(appkit.size.height, 38.0);
    }

    #[test]
    fn macos_app_matching_handles_vscode_electron_and_bundle_ids() {
        assert!(app_matches_hint("Code", "com.microsoft.VSCode", "Visual Studio Code"));
        assert!(app_matches_hint("Electron", "com.microsoft.VSCode", "vscode"));
        assert!(app_matches_hint("Cursor", "com.todesktop.230313mzl4w4u92", "Cursor"));
        assert!(app_matches_hint("iTerm2", "com.googlecode.iterm2", "Terminal"));
        assert!(app_matches_hint("Ghostty", "com.mitchellh.ghostty", "Warp"));
        assert!(!app_matches_hint("Safari", "com.apple.Safari", "Cursor"));
        assert!(is_known_dev_app("Code", "com.microsoft.VSCode"));
        assert!(is_known_dev_app("Antigravity", "com.google.antigravity"));
    }

    #[test]
    fn libproc_collects_current_process_and_parent_chain_without_subprocess() {
        let self_pid = std::process::id();
        let chain = collect_ancestor_pids_libproc(self_pid);
        assert!(!chain.is_empty());
        assert_eq!(chain[0], self_pid);
        assert!(chain.len() >= 2, "Expected at least self + parent PID in macOS ancestor chain: {chain:?}");
    }

    #[test]
    fn monitor_work_rects_returns_non_empty_valid_bounds_in_headless_test() {
        let rects = query_monitor_work_rects();
        assert!(!rects.is_empty());
        assert!(rects[0].width() > 300);
        assert!(rects[0].height() > 200);
    }

    #[test]
    fn nspanel_subclasses_register_cleanly_for_all_spaces_and_fullscreen() {
        assert!(!pill_panel_class().is_null());
        assert!(!drawer_panel_class().is_null());
        assert_ne!(pill_panel_class(), drawer_panel_class());

        // Pill panel must default to non-key (`0`) and toggle cleanly ONLY while inline input is active
        PILL_KEY_INPUT_ENABLED.store(false, Ordering::Release);
        assert_eq!(pill_panel_can_become_key(ptr::null_mut(), ptr::null()), 0);
        PILL_KEY_INPUT_ENABLED.store(true, Ordering::Release);
        assert_eq!(pill_panel_can_become_key(ptr::null_mut(), ptr::null()), 1);
        PILL_KEY_INPUT_ENABLED.store(false, Ordering::Release);
        assert_eq!(pill_panel_can_become_key(ptr::null_mut(), ptr::null()), 0);
    }

    #[test]
    fn cg_cursor_and_window_frame_top_left_conversion_align_for_hover() {
        // Window at top-left (2000, 90) size 110x38 on primary height 1080 -> AppKit y = 1080 - 128 = 952
        let frame = top_left_rect_to_appkit_rect(1080.0, 2000, 90, 110, 38);
        let (x, y, w, h) = appkit_window_frame_to_top_left(1080.0, frame);
        assert_eq!((x, y, w, h), (2000.0, 90.0, 110.0, 38.0));
        // CGEvent cursor & idle queries should succeed cleanly without Accessibility prompts
        assert!(query_cursor_top_left_cg().is_some());
        assert!(MacosPlatformBridge.user_idle_secs().is_some());

        // Resting pill hit-rect trims 3pt outer transparent padding while keeping edge-dock & expanded cards exact
        assert!(!point_in_pill_hit_rect(100.5, 100.5, 100.0, 100.0, 110.0, 38.0));
        assert!(point_in_pill_hit_rect(105.0, 118.0, 100.0, 100.0, 110.0, 38.0));
        assert!(point_in_pill_hit_rect(0.0, 120.0, 0.0, 100.0, 14.0, 68.0));
        assert!(point_in_pill_hit_rect(100.5, 100.5, 100.0, 100.0, 344.0, 220.0));
    }

    #[test]
    fn hardware_notch_metrics_parse_macbook_pro_14_and_reject_non_notched() {
        let frame = CGRect {
            origin: CGPoint { x: 0.0, y: 0.0 },
            size: CGSize {
                width: 1512.0,
                height: 982.0,
            },
        };
        let aux_l = CGRect {
            origin: CGPoint { x: 0.0, y: 950.0 },
            size: CGSize {
                width: 663.0,
                height: 32.0,
            },
        };
        let aux_r = CGRect {
            origin: CGPoint { x: 848.0, y: 950.0 },
            size: CGSize {
                width: 664.0,
                height: 32.0,
            },
        };
        let insets = NSEdgeInsets {
            top: 32.0,
            left: 0.0,
            bottom: 0.0,
            right: 0.0,
        };
        let parsed = compute_hardware_notch_from_screen_metrics(frame, insets, aux_l, aux_r)
            .expect("notched 14-inch MBP must produce HardwareNotchGeometry");
        assert_eq!(parsed.screen_top, 0);
        assert_eq!(parsed.width, 185);
        assert_eq!(parsed.height, 32);
        assert_eq!(parsed.center_x, 756);

        // Non-notched external display (safeAreaInsets.top == 0) returns None
        assert_eq!(
            compute_hardware_notch_from_screen_metrics(
                frame,
                NSEdgeInsets::default(),
                CGRect::default(),
                CGRect::default(),
            ),
            None
        );
    }
}
