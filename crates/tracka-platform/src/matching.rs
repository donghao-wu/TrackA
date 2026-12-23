use crate::ForegroundInfo;
use tracka_protocol::HostWindowRef;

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

/// Strict allowlist for official TrackA GitHub Release pages and installer download URLs,
/// preventing arbitrary URL execution through OS shell launchers.
pub fn is_allowed_release_url(uri: &str) -> bool {
    let trimmed = uri.trim();
    if trimmed.is_empty()
        || trimmed.len() > 512
        || trimmed.bytes().any(|b| {
            b <= 0x20
                || b == b'"'
                || b == b'\''
                || b == b'`'
                || b == b'\\'
                || b == b'?'
                || b == b'#'
                || b == b'@'
                || b == 0x7f
        })
    {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.contains("%5c") || lower.contains("%00") || lower.contains("..") || lower.contains("%2e")
    {
        return false;
    }
    lower == "https://github.com/donghao-wu/tracka/releases"
        || lower.starts_with("https://github.com/donghao-wu/tracka/releases/")
}

pub(crate) fn normalize_app_identity(raw: &str) -> String {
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

pub(crate) fn is_integrated_terminal_ide(app_norm: &str) -> bool {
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

/// Recognizes Cursor 3.0+ Glass / Molten Agents Window ("Agent App") titles (`"Cursor"`, `"Agents"`,
/// `"Cursor Agents"`, `"Agents - Cursor"`, `"Grok Build 3.x"`) as distinct from Classic IDE editor windows (`"<folder> - Cursor"`).
pub fn is_cursor_agents_window_title(title: &str) -> bool {
    let norm = title.trim().to_ascii_lowercase();
    matches!(
        norm.as_str(),
        "cursor" | "agents" | "cursor agents" | "agents - cursor" | "cursor - agents" | "grok build"
    ) || norm.starts_with("grok build ")
        || norm.starts_with("cursor agents ")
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
        // Cursor 3.0 Glass Agents Window ("Agent App") hosts multi-workspace conversations under
        // bare `"Cursor"` / `"Agents"` titles; prefer it over generic Classic IDE folder windows (580).
        if cand_norm == "cursor" && is_cursor_agents_window_title(cand.title) {
            score = score.max(640);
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
/// so ellipsis-truncated sidebar titles (both Latin and CJK) and short exact titles (`>= 2` chars, e.g. `"YWS"`, `"测试"`)
/// are returned for full Rust scoring.
pub fn build_uia_search_needle(session_title_hint: &str) -> Option<String> {
    let trimmed = session_title_hint.trim();
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() < 2 {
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
/// - `3`: exact full label or exact first line match (permitted for titles `>= 2` chars, e.g. `"YWS"`, `"测试"`)
/// - `2`: strong prefix match or ellipsis-truncated prefix match (`>= 4` chars only)
/// - `1`: safe substring match (`>= 4` chars only, e.g. `"Running · Dongbao · 2m"`)
/// - `0`: no match
pub fn classify_session_label_match(raw_label: &str, session_title_hint: &str) -> u8 {
    let hint = normalize_accessible_label(session_title_hint);
    let hint_chars = hint.chars().count();
    if hint_chars < 2 {
        return 0;
    }
    let label = normalize_accessible_label(raw_label);
    let label_chars = label.chars().count();
    if label_chars < 2 {
        return 0;
    }
    let first_line = first_nonempty_normalized_line(raw_label);

    if label == hint || first_line == hint {
        return 3;
    }

    // For short 2–3 character titles (e.g. "YWS", "API", "测试"), require strict exact full/first-line match
    // so we NEVER accidentally click an unrelated label like "API Settings" or "YWS Logs".
    if hint_chars < 4 {
        return 0;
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
    if session_title_hint.trim().chars().count() < 2 {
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
/// (`< 2` chars) or if `> 1` elements match ambiguously, preventing accidental mis-clicks.
pub fn select_unique_session_match(candidates: &[String], session_title_hint: &str) -> Option<usize> {
    let hint = normalize_accessible_label(session_title_hint);
    let hint_chars = hint.chars().count();
    if hint_chars < 2 {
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

/// Determines whether the active foreground window is very likely a fullscreen (exclusive D3D
/// or borderless fullscreen) game that should be shielded from topmost transparent WebView2
/// overlays, hover expansion, DWM surface rebuilds, and accidental hotkey interception.
///
/// Fullscreen browsers, media players, IDEs, terminals, and office/chat apps are excluded so
/// watching fullscreen videos or coding in F11 mode keeps normal TrackA HUD behavior.
pub fn is_likely_fullscreen_game(fg: &ForegroundInfo) -> bool {
    if fg.is_exclusive_fullscreen {
        return true;
    }
    if !fg.is_fullscreen {
        return false;
    }
    let norm = normalize_app_identity(&fg.app_name);
    if norm.is_empty() {
        return false;
    }
    // Exclude known non-game desktop apps that commonly enter fullscreen (videos, F11 browsers,
    // IDEs, terminals, slide decks, conferencing/chat apps, OS shell).
    let is_non_game_app = matches!(
        norm.as_str(),
        "chrome"
            | "google chrome"
            | "msedge"
            | "microsoft edge"
            | "firefox"
            | "brave"
            | "arc"
            | "opera"
            | "vivaldi"
            | "safari"
            | "zen"
            | "vlc"
            | "mpv"
            | "iina"
            | "quicktime player"
            | "mpc-hc"
            | "mpc-hc64"
            | "mpc-be"
            | "mpc-be64"
            | "potplayermini"
            | "potplayermini64"
            | "potplayer"
            | "potplayer64"
            | "bilibili"
            | "iqiyi"
            | "youku"
            | "video.ui"
            | "microsoft.media.player"
            | "code"
            | "code - insiders"
            | "visual studio code"
            | "cursor"
            | "antigravity"
            | "windsurf"
            | "zed"
            | "devenv"
            | "idea64"
            | "pycharm64"
            | "webstorm64"
            | "clion64"
            | "goland64"
            | "rider64"
            | "rustrover64"
            | "xcode"
            | "windowsterminal"
            | "wezterm-gui"
            | "wezterm"
            | "alacritty"
            | "kitty"
            | "ghostty"
            | "warp"
            | "iterm2"
            | "terminal"
            | "powershell"
            | "pwsh"
            | "cmd"
            | "powerpnt"
            | "keynote"
            | "wps"
            | "wpp"
            | "winword"
            | "excel"
            | "obsidian"
            | "notion"
            | "figma"
            | "feishu"
            | "lark"
            | "wechat"
            | "weixin"
            | "qq"
            | "dingtalk"
            | "discord"
            | "slack"
            | "zoom"
            | "teams"
            | "ms-teams"
            | "explorer"
            | "finder"
            | "mstsc"
            | "moonlight"
            | "parsec"
            | "obs64"
            | "obs"
    ) || norm.starts_with("potplayer")
        || norm.starts_with("mpc-");
    !is_non_game_app
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fine_grained_focus_suppression_distinguishes_same_terminal_different_tab() {
        let fg_tab_a = ForegroundInfo {
            hwnd: 1,
            process_id: 100,
            app_name: "WindowsTerminal.exe".to_string(),
            window_title: "ProjectA - Claude Code".to_string(),
            is_fullscreen: false,
            is_exclusive_fullscreen: false,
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
    fn fullscreen_game_guard_distinguishes_games_from_browsers_videos_and_ides() {
        let exclusive_d3d = ForegroundInfo {
            hwnd: 10,
            process_id: 1000,
            app_name: "chrome.exe".to_string(),
            window_title: "Direct3D".to_string(),
            is_fullscreen: true,
            is_exclusive_fullscreen: true,
        };
        assert!(is_likely_fullscreen_game(&exclusive_d3d));

        let borderless_game = ForegroundInfo {
            hwnd: 11,
            process_id: 1001,
            app_name: "VALORANT-Win64-Shipping.exe".to_string(),
            window_title: "VALORANT  ".to_string(),
            is_fullscreen: true,
            is_exclusive_fullscreen: false,
        };
        assert!(is_likely_fullscreen_game(&borderless_game));

        let windowed_game = ForegroundInfo {
            hwnd: 12,
            process_id: 1002,
            app_name: "cs2.exe".to_string(),
            window_title: "Counter-Strike 2".to_string(),
            is_fullscreen: false,
            is_exclusive_fullscreen: false,
        };
        assert!(!is_likely_fullscreen_game(&windowed_game));

        for non_game in ["chrome.exe", "msedge.exe", "vlc.exe", "PotPlayerMini64.exe", "Cursor.exe", "WindowsTerminal.exe"] {
            let fg = ForegroundInfo {
                hwnd: 13,
                process_id: 1003,
                app_name: non_game.to_string(),
                window_title: "Video / Editor".to_string(),
                is_fullscreen: true,
                is_exclusive_fullscreen: false,
            };
            assert!(
                !is_likely_fullscreen_game(&fg),
                "{non_game} fullscreen should NOT be treated as a game"
            );
        }
    }

    #[test]
    fn grok_build_molten_window_scores_as_cursor_agents_app_above_classic_ide() {
        assert!(is_cursor_agents_window_title("Grok Build 3.34.14"));
        assert!(is_cursor_agents_window_title("Cursor"));
        assert!(!is_cursor_agents_window_title("my_project - Cursor"));

        let target = HostWindowRef {
            agent_pid: None,
            host_app: Some("Cursor.exe".to_string()),
            workspace_matcher: Some("my_project".to_string()),
            deep_link_uri: None,
            session_title_hint: None,
            workspace_ancestors: vec!["my_project".to_string()],
            last_window_hwnd: None,
            terminal_pane_id: None,
        };
        let molten_win = WindowCandidate {
            hwnd: 1,
            pid: 100,
            exe_lower: "cursor.exe",
            title: "Grok Build 3.34.14",
        };
        let classic_ide_win = WindowCandidate {
            hwnd: 2,
            pid: 200,
            exe_lower: "cursor.exe",
            title: "my_project - Cursor",
        };
        let molten_score = score_window_candidate(&molten_win, &target, &[]);
        let classic_score = score_window_candidate(&classic_ide_win, &target, &[]);
        assert_eq!(molten_score, 640);
        assert_eq!(classic_score, 600);
        assert!(molten_score > classic_score);
    }
}
