use crate::{
    FocusOutcome, ForegroundCallback, ForegroundInfo, MonitorChangeCallback, MonitorRect,
    PlatformBridge, PlatformError,
};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::process::Command;
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::Duration;
use tracka_protocol::HostWindowRef;

#[derive(Debug, Default)]
pub struct MacosPlatformBridge;

static FG_LISTENERS: OnceLock<Mutex<Vec<ForegroundCallback>>> = OnceLock::new();
static MON_LISTENERS: OnceLock<Mutex<Vec<MonitorChangeCallback>>> = OnceLock::new();
static WATCHER_STARTED: OnceLock<()> = OnceLock::new();

fn fg_listeners() -> &'static Mutex<Vec<ForegroundCallback>> {
    FG_LISTENERS.get_or_init(|| Mutex::new(Vec::new()))
}

fn mon_listeners() -> &'static Mutex<Vec<MonitorChangeCallback>> {
    MON_LISTENERS.get_or_init(|| Mutex::new(Vec::new()))
}

fn synthetic_window_id(pid: u32, title: &str) -> usize {
    let mut hasher = DefaultHasher::new();
    pid.hash(&mut hasher);
    title.hash(&mut hasher);
    (hasher.finish() as usize).max(1)
}

pub(crate) fn parse_foreground_osascript_output(raw: &str) -> Option<ForegroundInfo> {
    let line = raw.trim();
    if line.is_empty() {
        return None;
    }
    let mut parts = line.splitn(4, '\t');
    let pid_str = parts.next()?.trim();
    let app_name = parts.next()?.trim().to_string();
    let is_fs_str = parts.next().unwrap_or("false").trim();
    let window_title = parts.next().unwrap_or("").trim().to_string();

    let process_id = pid_str.parse::<u32>().ok()?;
    let is_fullscreen = is_fs_str.eq_ignore_ascii_case("true");
    let hwnd = synthetic_window_id(process_id, &window_title);

    Some(ForegroundInfo {
        hwnd,
        process_id,
        app_name,
        window_title,
        is_fullscreen,
    })
}

pub(crate) fn parse_finder_desktop_bounds(raw: &str) -> Option<MonitorRect> {
    let nums: Vec<i32> = raw
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|s| !s.is_empty())
        .filter_map(|s| s.parse::<i32>().ok())
        .collect();
    if nums.len() >= 4 && nums[2] > nums[0] && nums[3] > nums[1] {
        // Reserve 28px at top for macOS menu bar
        let top = (nums[1] + 28).min(nums[3] - 1);
        Some(MonitorRect {
            left: nums[0],
            top,
            right: nums[2],
            bottom: nums[3],
            is_primary: true,
        })
    } else {
        None
    }
}

pub(crate) fn normalize_macos_app_name(raw_host: &str) -> &str {
    let trimmed = raw_host.trim().trim_end_matches(".app").trim_end_matches(".exe");
    match trimmed.to_ascii_lowercase().as_str() {
        "code" | "code - insiders" | "vscode" => "Visual Studio Code",
        "cursor" => "Cursor",
        "windsurf" => "Windsurf",
        "antigravity" => "Antigravity",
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

fn query_foreground_via_osascript() -> Option<ForegroundInfo> {
    let script = r#"
tell application "System Events"
    set frontProc to first application process whose frontmost is true
    set procId to unix id of frontProc
    set appName to name of frontProc
    set winTitle to ""
    set isFs to false
    try
        if (count of windows of frontProc) > 0 then
            set frontWin to front window of frontProc
            set winTitle to name of frontWin
            try
                set isFs to value of attribute "AXFullScreen" of frontWin
            end try
        end if
    end try
    return (procId as text) & tab & appName & tab & (isFs as text) & tab & winTitle
end tell
"#;
    let out = Command::new("/usr/bin/osascript")
        .arg("-e")
        .arg(script)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    parse_foreground_osascript_output(&text)
}

fn query_monitor_work_rects() -> Vec<MonitorRect> {
    let out = Command::new("/usr/bin/osascript")
        .arg("-e")
        .arg("tell application \"Finder\" to get bounds of window of desktop")
        .output()
        .ok();
    if let Some(o) = out {
        if o.status.success() {
            let text = String::from_utf8_lossy(&o.stdout);
            if let Some(rect) = parse_finder_desktop_bounds(&text) {
                return vec![rect];
            }
        }
    }
    vec![MonitorRect {
        left: 0,
        top: 28,
        right: 1440,
        bottom: 900,
        is_primary: true,
    }]
}

fn ensure_macos_watcher_thread() {
    WATCHER_STARTED.get_or_init(|| {
        let _ = thread::Builder::new()
            .name("tracka-macos-focus-watcher".to_string())
            .spawn(|| {
                let mut last_sig: Option<(u32, String, String, bool)> = None;
                let mut last_monitors = query_monitor_work_rects();
                let mut tick: u32 = 0;

                loop {
                    thread::sleep(Duration::from_millis(1500));
                    tick = tick.wrapping_add(1);

                    if let Some(fg) = query_foreground_via_osascript() {
                        let sig = (
                            fg.process_id,
                            fg.app_name.clone(),
                            fg.window_title.clone(),
                            fg.is_fullscreen,
                        );
                        if last_sig.as_ref() != Some(&sig) {
                            last_sig = Some(sig);
                            let cbs = fg_listeners()
                                .lock()
                                .map(|g| g.clone())
                                .unwrap_or_default();
                            for cb in cbs {
                                cb(fg.clone());
                            }
                        }
                    }

                    // Check display bounds every ~6 seconds
                    if tick % 4 == 0 {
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

/// Tier-1 macOS exact workspace window focusing via `System Events` + `AXRaise`.
/// Passes `appHint` and `workspaceNeedle` via `argv` so special characters in folder names
/// can NEVER cause AppleScript syntax or injection errors.
fn try_focus_exact_window_applescript(app_hint: &str, workspace_needle: &str) -> bool {
    if workspace_needle.trim().is_empty() {
        return false;
    }
    let script = r#"
on run argv
    set appHint to item 1 of argv
    set needle to item 2 of argv
    tell application "System Events"
        repeat with proc in (every application process whose background only is false)
            set pName to name of proc
            if appHint is "" or (pName contains appHint) then
                try
                    repeat with w in (every window of proc)
                        set wName to name of w
                        if wName contains needle then
                            set frontmost of proc to true
                            try
                                perform action "AXRaise" of w
                            end try
                            return "matched"
                        end if
                    end repeat
                end try
            end if
        end repeat
    end tell
    return "none"
end run
"#;
    let out = Command::new("/usr/bin/osascript")
        .arg("-e")
        .arg(script)
        .arg(app_hint)
        .arg(workspace_needle)
        .output();
    match out {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).trim() == "matched",
        _ => false,
    }
}

impl PlatformBridge for MacosPlatformBridge {
    fn configure_non_activating_pill(
        &self,
        _raw_window_handle: usize,
    ) -> Result<(), PlatformError> {
        Ok(())
    }

    fn get_foreground_window_info(&self) -> Option<ForegroundInfo> {
        query_foreground_via_osascript()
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

    fn focus_session_window(&self, target: &HostWindowRef) -> Result<FocusOutcome, PlatformError> {
        let app_hint = target
            .host_app
            .as_deref()
            .map(normalize_macos_app_name)
            .unwrap_or("");

        // Tier 1: Exact window title match (`AXRaise`)
        if let Some(ref matcher) = target.workspace_matcher {
            if try_focus_exact_window_applescript(app_hint, matcher)
                || (!app_hint.is_empty() && try_focus_exact_window_applescript("", matcher))
            {
                return Ok(FocusOutcome::FocusedExactWindow);
            }
        }

        // Tier 2: IDE Deep Link URI (`vscode://file/...`, `cursor://file/...`, etc.) — strictly scheme-allowlisted
        if let Some(ref uri) = target.deep_link_uri {
            if crate::is_allowed_deep_link_uri(uri) {
                if let Ok(st) = Command::new("/usr/bin/open").arg(uri).status() {
                    if st.success() {
                        return Ok(FocusOutcome::OpenedViaDeepLink);
                    }
                }
            }
        }

        // Tier 3: Host application activation (`open -a <App>`)
        if !app_hint.is_empty() {
            if let Ok(st) = Command::new("/usr/bin/open").arg("-a").arg(app_hint).status() {
                if st.success() {
                    return Ok(FocusOutcome::FocusedFallbackProcessWindow);
                }
            }
        }

        Ok(FocusOutcome::NotFound)
    }

    fn focus_foreground_window(&self, target: &ForegroundInfo) -> Result<bool, PlatformError> {
        if target.process_id == std::process::id() {
            return Ok(false);
        }
        let app_hint = normalize_macos_app_name(&target.app_name);
        if !target.window_title.is_empty()
            && try_focus_exact_window_applescript(app_hint, &target.window_title)
        {
            return Ok(true);
        }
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

    fn monitor_work_rects(&self) -> Vec<MonitorRect> {
        query_monitor_work_rects()
    }
}
