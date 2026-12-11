use crate::windows_impl::{activate_hwnd, query_window_title, EnumWindowEntry};
use crate::{
    build_uia_search_needle, classify_ide_ui_zone, is_in_left_sidebar_column,
    parse_valid_terminal_pane, score_terminal_tab_title, select_best_session_ui_candidate,
    IdeUiZone, SessionUiCandidate,
};
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tracka_protocol::HostWindowRef;
use windows::core::BSTR;
use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationCondition, IUIAutomationElement,
    IUIAutomationInvokePattern, IUIAutomationLegacyIAccessiblePattern,
    IUIAutomationScrollItemPattern, IUIAutomationSelectionItemPattern, IUIAutomationTreeWalker,
    PropertyConditionFlags, PropertyConditionFlags_IgnoreCase,
    PropertyConditionFlags_MatchSubstring, TreeScope_Descendants, UIA_ButtonControlTypeId,
    UIA_ControlTypePropertyId, UIA_DocumentControlTypeId, UIA_EditControlTypeId,
    UIA_HyperlinkControlTypeId, UIA_InvokePatternId, UIA_LegacyIAccessiblePatternId,
    UIA_ListItemControlTypeId, UIA_MenuItemControlTypeId, UIA_NamePropertyId,
    UIA_ScrollItemPatternId, UIA_SelectionItemPatternId, UIA_TabItemControlTypeId,
    UIA_TreeItemControlTypeId, UIA_WindowControlTypeId,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEINPUT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetAncestor, GetCursorPos, GetForegroundWindow, GetWindowRect, IsIconic, SetCursorPos,
    WindowFromPoint, GA_ROOT,
};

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

pub(crate) fn try_activate_terminal_pane(pane_tag: &str) -> bool {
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

pub(crate) fn truncate_diag_label(raw: &str, max_chars: usize) -> String {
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

pub(crate) fn write_last_jump_diag(lines: &[String]) {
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
pub(crate) fn try_switch_windows_terminal_tab(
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
pub(crate) fn try_switch_ide_conversation_via_uia(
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
