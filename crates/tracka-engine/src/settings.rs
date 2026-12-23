use crate::avatar::sanitize_avatar_filename;
use crate::llm::{is_forbidden_cloud_ip, parse_http_url};
use crate::watchdog::DEFAULT_ACTIVE_SESSION_TTL_HOURS;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

pub const DEFAULT_HOTKEY_TOGGLE_DRAWER: &str = "Alt+Shift+A";
pub const DEFAULT_HOTKEY_INSTANT_JUMP: &str = "Alt+Shift+J";
pub const DEFAULT_HOTKEY_TOGGLE_PILL: &str = "Alt+Shift+P";
pub const DEFAULT_CONTEXT_WARN_TOKENS: u64 = 120_000;
pub const DEFAULT_CONTEXT_CRITICAL_TOKENS: u64 = 160_000;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
    #[serde(default)]
    pub dnd: bool,
    #[serde(default = "default_true")]
    pub notify_on_completed: bool,
    /// Optional opt-in: hide floating pill during fullscreen apps/videos (default false so
    /// the non-activating pill stays visible over fullscreen videos without popping taskbar!).
    #[serde(default)]
    pub hide_pill_in_fullscreen: bool,
    /// Strict Fullscreen Game Guard (default `true`): automatically hides the floating capsule,
    /// suppresses Dynamic Island & OS toast popups, pauses hover-bridge polling, and temporarily
    /// suspends global shortcuts while an exclusive or borderless fullscreen game is active so
    /// DirectX Independent Flip / MPO is never broken and game input never stutters or loses focus.
    #[serde(default = "default_true")]
    pub fullscreen_game_guard: bool,
    #[serde(default)]
    pub pill_x: Option<i32>,
    #[serde(default)]
    pub pill_y: Option<i32>,
    /// Optional user-resized floating drawer logical width in px (default `444`, clamped `380..=2400`).
    #[serde(default)]
    pub drawer_width: Option<u32>,
    /// Optional user-resized floating drawer logical height in px (default `584`, clamped `440..=1800`).
    #[serde(default)]
    pub drawer_height: Option<u32>,
    /// Visual theme preset ("mono" default, plus "obsidian", "graphite", "titanium", "nord", "light").
    #[serde(default = "default_theme")]
    pub theme: String,
    /// CJK + Latin typography preset ("editorial" default, plus "modern", "industrial", "terminal", "cyber", "native").
    #[serde(default = "default_font_preset")]
    pub font_preset: String,
    /// When true (default), `tracka-hook` automatically wakes TrackA Desktop on demand and replays the triggering event.
    #[serde(default = "default_true")]
    pub auto_wake_on_hook: bool,
    /// Global shortcut to toggle the main TrackA drawer (`""` disables).
    #[serde(default = "default_hotkey_toggle_drawer")]
    pub hotkey_toggle_drawer: String,
    /// Global shortcut for zero-mouse Instant Jump / Ping-Pong return (`""` disables).
    #[serde(default = "default_hotkey_instant_jump")]
    pub hotkey_instant_jump: String,
    /// Global shortcut to recall or hide the floating pill without visiting the system tray (`""` disables).
    #[serde(default = "default_hotkey_toggle_pill")]
    pub hotkey_toggle_pill: String,
    /// Per-session context window amber warning threshold (default `120_000` tokens).
    #[serde(default = "default_context_warn_tokens")]
    pub context_warn_tokens: u64,
    /// Per-session context window crimson bloat alert threshold (default `160_000` tokens).
    #[serde(default = "default_context_critical_tokens")]
    pub context_critical_tokens: u64,
    /// Optional 3-source LLM summary mode: `"off"` (default, 0 outbound traffic) | `"cloud_api"` | `"local_ollama"` | `"local_cli"`.
    #[serde(default = "default_llm_mode")]
    pub llm_mode: String,
    /// Provider wire format for `"cloud_api"`: `"openai"` | `"anthropic"` | `"gemini"`.
    #[serde(default = "default_llm_provider_format")]
    pub llm_provider_format: String,
    /// Optional custom endpoint URL (API key is NEVER stored here — strictly stored in OS Credential Vault!).
    #[serde(default)]
    pub llm_base_url: String,
    /// Model name override (e.g. `gpt-4.1-mini`, `claude-haiku-4-5`, `gemini-2.5-flash`, `qwen2.5:7b`).
    #[serde(default)]
    pub llm_model: String,
    /// Local CLI reuse binary when `llm_mode == "local_cli"`: `"claude"` | `"gemini"`.
    #[serde(default = "default_llm_cli_tool")]
    pub llm_cli_tool: String,
    /// Whether to automatically distill 3-line Memory Anchors in background on key transitions when LLM is enabled.
    #[serde(default = "default_true")]
    pub llm_auto_summarize: bool,
    /// Status notification delivery style: `"island"` (default) | `"both"` | `"native"`.
    #[serde(default = "default_notification_style")]
    pub notification_style: String,
    /// Dynamic Island auto-dismiss duration in seconds (`3..=30`, default `6`).
    #[serde(default = "default_island_auto_dismiss_secs")]
    pub island_auto_dismiss_secs: u32,
    /// Whether hovering the resting capsule opens the Quick-Peek mini session island.
    #[serde(default = "default_true")]
    pub island_hover_peek: bool,
    /// Capsule form factor: `"capsule"` (default) | `"orb"` | `"edge_dock"` | `"notch_island"`.
    #[serde(default = "default_pill_style")]
    pub pill_style: String,
    /// Capsule avatar persona: `"radar"` (default) | `"companion_eye"` | `"companion_cat"` | `"custom_image"`.
    #[serde(default = "default_pill_avatar")]
    pub pill_avatar: String,
    /// Fixed sanitized filename inside `~/.tracka/avatars/` (e.g. `"custom.png"`), NEVER a user-supplied path.
    #[serde(default)]
    pub pill_custom_avatar_file: Option<String>,
    /// Resting capsule opacity percentage (`35..=100`, default `55`).
    #[serde(default = "default_pill_idle_opacity")]
    pub pill_idle_opacity: u8,
    /// Capsule info density: `"standard"` (default) | `"compact"`.
    #[serde(default = "default_pill_density")]
    pub pill_density: String,
    /// Semantic edge glow sweep when running / waiting / error.
    #[serde(default = "default_true")]
    pub pill_border_glow: bool,
    /// Global UI typography scale: `"compact"` | `"comfortable"` (default) | `"large"`.
    #[serde(default = "default_ui_scale")]
    pub ui_scale: String,
    /// When true, Dynamic Island keeps `WAITING_APPROVAL` alert cards open until acted on or dismissed.
    #[serde(default)]
    pub island_persist_approval: bool,
    /// Global UI motion intensity: `"full"` (default) | `"subtle"` | `"off"`.
    #[serde(default = "default_motion_level")]
    pub motion_level: String,
    /// Optional lightweight Web Audio acoustic feedback on key transitions (default `false`).
    #[serde(default)]
    pub sound_cues: bool,
    /// Customizable quick-reply preset phrases (max 6 items, <= 60 chars each, zero emoji).
    #[serde(default = "default_quick_reply_presets")]
    pub quick_reply_presets: Vec<String>,
    /// When true (default), idle/completed CLI sessions prefer background `--resume` headless reply.
    #[serde(default = "default_true")]
    pub quick_reply_headless_cli: bool,
    /// When true (default `false`), Focus & Stage quick reply sends Ctrl+V / Cmd+V after verifying foreground target.
    #[serde(default)]
    pub quick_reply_auto_paste: bool,
    /// Opt-in Claude Code `PermissionRequest` remote Approve/Deny from Dynamic Island (default `false`).
    #[serde(default)]
    pub remote_approval_enabled: bool,
    /// Opt-in allow confirming High-risk commands remotely via explicit 2-step confirmation (default `false`).
    #[serde(default)]
    pub remote_approval_allow_high_risk: bool,
    /// Hours of inactivity before quiet/completed unpinned sessions auto-archive into History (`0` = disabled, default `12`).
    #[serde(default = "default_active_session_ttl_hours")]
    pub active_session_ttl_hours: u32,
    /// Local rolling quota block window in hours (default `5`, matching Anthropic/Codex rolling blocks).
    #[serde(default = "default_quota_window_hours")]
    pub quota_window_hours: u32,
    /// Optional per-agent reference block token cap override (key: agent string or `"overall"`).
    #[serde(default)]
    pub quota_block_caps: HashMap<String, u64>,
    /// Master switch for Mobile Bridge (default `false` -> zero outbound traffic).
    #[serde(default)]
    pub mobile_bridge_enabled: bool,
    /// Mobile push timing policy: `"always"` (default when enabled) | `"afk_only"` (manual opt-in) | `"manual_only"`.
    #[serde(default = "default_mobile_push_policy")]
    pub mobile_push_policy: String,
    /// Idle minutes threshold when `mobile_push_policy == "afk_only"` (`1..=60`, default `2`).
    #[serde(default = "default_mobile_afk_idle_mins")]
    pub mobile_afk_idle_mins: u32,
    /// Whether completed transitions are also pushed to mobile (default `true`).
    #[serde(default = "default_true")]
    pub mobile_notify_completed: bool,
    /// Enable Feishu/Lark official WebSocket long-connection bot (AppSecret stored strictly in OS Credential Vault).
    #[serde(default)]
    pub mobile_feishu_enabled: bool,
    /// Feishu region endpoint: `"feishu"` (`open.feishu.cn`) | `"lark"` (`open.larksuite.com`).
    #[serde(default = "default_mobile_feishu_domain")]
    pub mobile_feishu_domain: String,
    /// Feishu App ID (non-secret identifier; AppSecret lives in OS Credential Vault).
    #[serde(default)]
    pub mobile_feishu_app_id: String,
    /// Paired owner Feishu `open_id` bound via desktop 6-digit pairing code.
    #[serde(default)]
    pub mobile_feishu_bound_open_id: Option<String>,
    /// Paired Feishu direct `chat_id` for proactive alert cards.
    #[serde(default)]
    pub mobile_feishu_bound_chat_id: Option<String>,
    /// Optional lightweight personal WeChat / webhook push channel: `"off"` | `"wxpusher"` | `"serverchan"` | `"custom_webhook"`.
    #[serde(default = "default_mobile_webhook_kind")]
    pub mobile_webhook_kind: String,
    /// WxPusher recipient UID (e.g. `UID_...`; AppToken lives in OS Credential Vault).
    #[serde(default)]
    pub mobile_wxpusher_uid: String,
    /// Custom HTTPS webhook URL when `mobile_webhook_kind == "custom_webhook"` (SSRF-hardened).
    #[serde(default)]
    pub mobile_custom_webhook_url: String,
    /// Opt-in official real-time quota sync for Codex / Claude / Cursor / Gemini (v0.5.1, default false).
    #[serde(default)]
    pub official_quota_sync_enabled: bool,
    /// Enabled provider keys for official quota sync (`"codex_cli" | "claude_code" | "cursor" | "gemini_cli"`).
    #[serde(default = "default_official_quota_providers")]
    pub official_quota_providers: Vec<String>,
}

fn default_official_quota_providers() -> Vec<String> {
    vec![
        "codex_cli".to_string(),
        "claude_code".to_string(),
        "cursor".to_string(),
        "gemini_cli".to_string(),
    ]
}

fn default_quota_window_hours() -> u32 {
    5
}

fn default_mobile_push_policy() -> String {
    "always".to_string()
}

fn default_mobile_afk_idle_mins() -> u32 {
    2
}

fn default_mobile_feishu_domain() -> String {
    "feishu".to_string()
}

fn default_mobile_webhook_kind() -> String {
    "off".to_string()
}

fn default_active_session_ttl_hours() -> u32 {
    DEFAULT_ACTIVE_SESSION_TTL_HOURS
}

pub fn default_quick_reply_presets() -> Vec<String> {
    vec![
        "继续推进".to_string(),
        "跑测试并修复报错".to_string(),
        "先解释方案，暂不修改".to_string(),
        "总结改动并准备提交".to_string(),
    ]
}

fn default_ui_scale() -> String {
    "comfortable".to_string()
}

fn default_notification_style() -> String {
    "island".to_string()
}

fn default_island_auto_dismiss_secs() -> u32 {
    6
}

fn default_pill_style() -> String {
    "capsule".to_string()
}

pub(crate) fn default_pill_avatar() -> String {
    "radar".to_string()
}

fn default_pill_idle_opacity() -> u8 {
    55
}

fn default_pill_density() -> String {
    "standard".to_string()
}

fn default_motion_level() -> String {
    "full".to_string()
}

fn default_llm_mode() -> String {
    "off".to_string()
}

fn default_llm_provider_format() -> String {
    "openai".to_string()
}

fn default_llm_cli_tool() -> String {
    "claude".to_string()
}

fn default_true() -> bool {
    true
}

fn default_theme() -> String {
    "mono".to_string()
}

fn default_font_preset() -> String {
    "editorial".to_string()
}

fn default_hotkey_toggle_drawer() -> String {
    DEFAULT_HOTKEY_TOGGLE_DRAWER.to_string()
}

fn default_hotkey_instant_jump() -> String {
    DEFAULT_HOTKEY_INSTANT_JUMP.to_string()
}

fn default_hotkey_toggle_pill() -> String {
    DEFAULT_HOTKEY_TOGGLE_PILL.to_string()
}

fn default_context_warn_tokens() -> u64 {
    DEFAULT_CONTEXT_WARN_TOKENS
}

fn default_context_critical_tokens() -> u64 {
    DEFAULT_CONTEXT_CRITICAL_TOKENS
}

/// Validates and normalizes a global shortcut string into canonical `"Ctrl+Alt+Shift+Super+<Key>"` form.
/// An empty string `""` is permitted (explicitly disables that shortcut).
/// Bare single keys without modifiers (e.g. `"A"`, `"Enter"`) and reserved OS traps (`"Alt+F4"`, `"Alt+Tab"`) are rejected.
pub fn validate_and_normalize_hotkey(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }

    let mut has_ctrl = false;
    let mut has_alt = false;
    let mut has_shift = false;
    let mut has_super = false;
    let mut main_key: Option<String> = None;

    for part in trimmed.split('+') {
        let tok = part.trim();
        if tok.is_empty() {
            return Err(format!("无效的快捷键格式: {}", trimmed));
        }
        let lower = tok.to_ascii_lowercase();
        match lower.as_str() {
            "ctrl" | "control" => has_ctrl = true,
            "alt" | "option" => has_alt = true,
            "shift" => has_shift = true,
            "super" | "meta" | "cmd" | "command" | "win" => has_super = true,
            _ => {
                if main_key.is_some() {
                    return Err(format!("快捷键只能包含一个主触发键: {}", trimmed));
                }
                let canon_key = canonicalize_hotkey_code(&lower)
                    .ok_or_else(|| format!("不支持的按键名称: {}", tok))?;
                main_key = Some(canon_key);
            }
        }
    }

    if !(has_ctrl || has_alt || has_shift || has_super) {
        return Err("全局快捷键必须至少包含一个修饰键 (Alt/Option · Ctrl · Shift · Cmd/Win)".to_string());
    }
    let Some(key) = main_key else {
        return Err("全局快捷键缺少主触发键 (例如字母、数字或 F1-F12)".to_string());
    };

    // Guard against reserved OS window-management shortcuts (Windows + macOS)
    if !has_ctrl && has_alt && !has_shift && !has_super && (key == "F4" || key == "Tab") {
        return Err(format!("系统保留快捷键不可占用: Alt+{}", key));
    }
    if !has_ctrl
        && !has_alt
        && !has_shift
        && has_super
        && matches!(key.as_str(), "Q" | "Tab" | "Space" | "H" | "M")
    {
        return Err(format!("macOS 系统保留快捷键不可占用: Cmd+{}", key));
    }

    let mut pieces = Vec::with_capacity(5);
    if has_ctrl {
        pieces.push("Ctrl");
    }
    if has_alt {
        pieces.push("Alt");
    }
    if has_shift {
        pieces.push("Shift");
    }
    if has_super {
        pieces.push("Super");
    }
    let mut out = pieces.join("+");
    out.push('+');
    out.push_str(&key);
    Ok(out)
}

fn canonicalize_hotkey_code(lower: &str) -> Option<String> {
    if lower.len() == 1 {
        let ch = lower.as_bytes()[0] as char;
        if ch.is_ascii_alphabetic() {
            return Some(ch.to_ascii_uppercase().to_string());
        }
        if ch.is_ascii_digit() {
            return Some(ch.to_string());
        }
    }
    if let Some(letter) = lower.strip_prefix("key") {
        if letter.len() == 1 && letter.as_bytes()[0].is_ascii_alphabetic() {
            return Some(letter.to_ascii_uppercase());
        }
    }
    if let Some(digit) = lower.strip_prefix("digit") {
        if digit.len() == 1 && digit.as_bytes()[0].is_ascii_digit() {
            return Some(digit.to_string());
        }
    }
    if let Some(fnum) = lower.strip_prefix('f') {
        if let Ok(n) = fnum.parse::<u8>() {
            if (1..=12).contains(&n) {
                return Some(format!("F{}", n));
            }
        }
    }
    let mapped = match lower {
        "space" => "Space",
        "tab" => "Tab",
        "enter" | "return" => "Enter",
        "home" => "Home",
        "end" => "End",
        "pageup" => "PageUp",
        "pagedown" => "PageDown",
        "insert" => "Insert",
        "up" | "arrowup" => "ArrowUp",
        "down" | "arrowdown" => "ArrowDown",
        "left" | "arrowleft" => "ArrowLeft",
        "right" | "arrowright" => "ArrowRight",
        "`" | "backquote" => "Backquote",
        "-" | "minus" => "Minus",
        "=" | "equal" => "Equal",
        "[" | "bracketleft" => "BracketLeft",
        "]" | "bracketright" => "BracketRight",
        "\\" | "backslash" => "Backslash",
        ";" | "semicolon" => "Semicolon",
        "'" | "quote" => "Quote",
        "," | "comma" => "Comma",
        "." | "period" => "Period",
        "/" | "slash" => "Slash",
        _ => return None,
    };
    Some(mapped.to_string())
}

impl AppSettings {
    pub fn sanitize_appearance(&mut self) {
        self.theme = match self.theme.as_str() {
            "mono" | "obsidian" | "graphite" | "titanium" | "nord" | "light" => {
                self.theme.clone()
            }
            _ => default_theme(),
        };
        self.font_preset = match self.font_preset.as_str() {
            "editorial" | "modern" | "industrial" | "terminal" | "cyber" | "native" => {
                self.font_preset.clone()
            }
            _ => default_font_preset(),
        };
        if self.context_warn_tokens == 0 {
            self.context_warn_tokens = DEFAULT_CONTEXT_WARN_TOKENS;
        } else {
            self.context_warn_tokens = self.context_warn_tokens.clamp(20_000, 2_000_000);
        }
        if self.context_critical_tokens == 0 {
            self.context_critical_tokens = DEFAULT_CONTEXT_CRITICAL_TOKENS;
        } else {
            self.context_critical_tokens = self
                .context_critical_tokens
                .clamp(self.context_warn_tokens, 2_000_000);
        }
        self.llm_mode = match self.llm_mode.trim().to_ascii_lowercase().as_str() {
            "cloud_api" => "cloud_api".to_string(),
            "local_ollama" => "local_ollama".to_string(),
            "local_cli" => "local_cli".to_string(),
            _ => default_llm_mode(),
        };
        self.llm_provider_format = match self.llm_provider_format.trim().to_ascii_lowercase().as_str() {
            "anthropic" => "anthropic".to_string(),
            "gemini" => "gemini".to_string(),
            _ => default_llm_provider_format(),
        };
        self.llm_cli_tool = match self.llm_cli_tool.trim().to_ascii_lowercase().as_str() {
            "gemini" => "gemini".to_string(),
            _ => default_llm_cli_tool(),
        };
        self.llm_base_url = self.llm_base_url.trim().chars().take(512).collect();
        self.llm_model = self.llm_model.trim().chars().take(128).collect();
        self.drawer_width = self.drawer_width.map(|w| w.clamp(380, 2400));
        self.drawer_height = self.drawer_height.map(|h| h.clamp(440, 1800));
        self.notification_style = match self.notification_style.trim().to_ascii_lowercase().as_str() {
            "both" => "both".to_string(),
            "native" => "native".to_string(),
            _ => default_notification_style(),
        };
        if self.island_auto_dismiss_secs == 0 {
            self.island_auto_dismiss_secs = default_island_auto_dismiss_secs();
        } else {
            self.island_auto_dismiss_secs = self.island_auto_dismiss_secs.clamp(3, 30);
        }
        self.pill_style = match self.pill_style.trim().to_ascii_lowercase().as_str() {
            "orb" => "orb".to_string(),
            "edge_dock" => "edge_dock".to_string(),
            #[cfg(not(windows))]
            "notch_island" => "notch_island".to_string(),
            // Decision #3: Windows removes top notch_island form factor; coerce legacy config to capsule.
            #[cfg(windows)]
            "notch_island" => default_pill_style(),
            _ => default_pill_style(),
        };
        self.ui_scale = match self.ui_scale.trim().to_ascii_lowercase().as_str() {
            "compact" => "compact".to_string(),
            "large" => "large".to_string(),
            _ => default_ui_scale(),
        };
        self.pill_avatar = match self.pill_avatar.trim().to_ascii_lowercase().as_str() {
            "companion_eye" => "companion_eye".to_string(),
            "companion_cat" => "companion_cat".to_string(),
            "custom_image" => "custom_image".to_string(),
            _ => default_pill_avatar(),
        };
        self.pill_custom_avatar_file = self
            .pill_custom_avatar_file
            .as_deref()
            .and_then(sanitize_avatar_filename);
        if self.pill_idle_opacity == 0 {
            self.pill_idle_opacity = default_pill_idle_opacity();
        } else {
            self.pill_idle_opacity = self.pill_idle_opacity.clamp(35, 100);
        }
        self.pill_density = match self.pill_density.trim().to_ascii_lowercase().as_str() {
            "compact" => "compact".to_string(),
            _ => default_pill_density(),
        };
        self.motion_level = match self.motion_level.trim().to_ascii_lowercase().as_str() {
            "subtle" => "subtle".to_string(),
            "off" => "off".to_string(),
            _ => default_motion_level(),
        };
        if self.active_session_ttl_hours > 168 {
            self.active_session_ttl_hours = 168;
        }
        self.quota_window_hours = if self.quota_window_hours == 0 {
            default_quota_window_hours()
        } else {
            self.quota_window_hours.clamp(1, 24)
        };
        self.quota_block_caps.retain(|k, v| {
            let trimmed = k.trim();
            !trimmed.is_empty() && trimmed.len() <= 32 && *v > 0 && *v <= 10_000_000_000
        });
        self.mobile_push_policy = match self.mobile_push_policy.trim().to_ascii_lowercase().as_str() {
            "afk_only" => "afk_only".to_string(),
            "manual_only" => "manual_only".to_string(),
            _ => default_mobile_push_policy(),
        };
        self.mobile_afk_idle_mins = if self.mobile_afk_idle_mins == 0 {
            default_mobile_afk_idle_mins()
        } else {
            self.mobile_afk_idle_mins.clamp(1, 60)
        };
        self.mobile_feishu_domain = match self
            .mobile_feishu_domain
            .trim()
            .to_ascii_lowercase()
            .as_str()
        {
            "lark" => "lark".to_string(),
            _ => default_mobile_feishu_domain(),
        };
        self.mobile_feishu_app_id = self.mobile_feishu_app_id.trim().chars().take(128).collect();
        self.mobile_feishu_bound_open_id = self
            .mobile_feishu_bound_open_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.len() <= 128)
            .map(str::to_string);
        self.mobile_feishu_bound_chat_id = self
            .mobile_feishu_bound_chat_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.len() <= 128)
            .map(str::to_string);
        self.mobile_webhook_kind = match self
            .mobile_webhook_kind
            .trim()
            .to_ascii_lowercase()
            .as_str()
        {
            "wxpusher" => "wxpusher".to_string(),
            "serverchan" => "serverchan".to_string(),
            "custom_webhook" => "custom_webhook".to_string(),
            _ => default_mobile_webhook_kind(),
        };
        self.mobile_wxpusher_uid = self.mobile_wxpusher_uid.trim().chars().take(128).collect();
        self.mobile_custom_webhook_url = self
            .mobile_custom_webhook_url
            .trim()
            .chars()
            .take(1024)
            .collect();
        let allowed_quota_providers = ["codex_cli", "claude_code", "cursor", "gemini_cli"];
        let mut clean_qp: Vec<String> = Vec::with_capacity(4);
        for item in &self.official_quota_providers {
            let norm = item.trim().to_ascii_lowercase();
            if allowed_quota_providers.contains(&norm.as_str())
                && !clean_qp.iter().any(|p| p == &norm)
            {
                clean_qp.push(norm);
            }
        }
        self.official_quota_providers = clean_qp;
        let mut clean_presets: Vec<String> = Vec::with_capacity(6);
        for item in &self.quick_reply_presets {
            let trimmed: String = item
                .replace(['\r', '\n', '\t'], " ")
                .trim()
                .chars()
                .take(60)
                .collect();
            if !trimmed.is_empty() && !clean_presets.iter().any(|p| p == &trimmed) {
                clean_presets.push(trimmed);
                if clean_presets.len() >= 6 {
                    break;
                }
            }
        }
        self.quick_reply_presets = clean_presets;
    }

    /// Validates optional LLM URL configuration immediately when saving settings (BH2-07).
    pub fn validate_llm_settings(&self) -> Result<(), String> {
        let url_trimmed = self.llm_base_url.trim();
        if url_trimmed.is_empty() {
            return Ok(());
        }
        match self.llm_mode.as_str() {
            "cloud_api" => {
                let parsed = parse_http_url(url_trimmed)?;
                if parsed.scheme != "https" {
                    return Err("云端 API 模式强制要求 https:// 地址".to_string());
                }
                let host_lower = parsed.host.to_ascii_lowercase();
                if host_lower == "localhost"
                    || host_lower.ends_with(".localhost")
                    || host_lower.ends_with(".local")
                    || host_lower.ends_with(".internal")
                {
                    return Err("云端 API 模式禁止填写 localhost 或内网域名".to_string());
                }
                if let Ok(ip) = parsed.host.parse::<std::net::IpAddr>() {
                    if is_forbidden_cloud_ip(ip) {
                        return Err("云端 API 模式禁止填写私有、回环或元数据 IP 地址".to_string());
                    }
                }
                Ok(())
            }
            "local_ollama" => {
                let parsed = parse_http_url(url_trimmed)?;
                let host_lower = parsed.host.to_ascii_lowercase();
                if host_lower != "127.0.0.1" && host_lower != "localhost" && host_lower != "::1" {
                    return Err(
                        "本地 Ollama 模式仅允许填写 127.0.0.1 / localhost / [::1] 回环地址"
                            .to_string(),
                    );
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// Validates optional mobile bridge policy, webhook kind, and custom webhook URL against SSRF / plaintext leaks.
    pub fn validate_mobile_settings(&self) -> Result<(), String> {
        let policy = self.mobile_push_policy.trim().to_ascii_lowercase();
        if !matches!(policy.as_str(), "always" | "afk_only" | "manual_only") {
            return Err(format!("无效的移动端推送策略: {}", self.mobile_push_policy));
        }
        let kind = self.mobile_webhook_kind.trim().to_ascii_lowercase();
        if !matches!(
            kind.as_str(),
            "off" | "wxpusher" | "serverchan" | "custom_webhook"
        ) {
            return Err(format!("无效的移动端推送通道: {}", self.mobile_webhook_kind));
        }
        if kind != "custom_webhook" {
            return Ok(());
        }
        let raw = self.mobile_custom_webhook_url.trim();
        if raw.is_empty() {
            return Ok(());
        }
        let parsed = parse_http_url(raw)?;
        if parsed.scheme != "https" {
            return Err("自定义推送 Webhook 强制要求 https:// 地址".to_string());
        }
        let host_lower = parsed.host.to_ascii_lowercase();
        if host_lower == "localhost"
            || host_lower.ends_with(".localhost")
            || host_lower.ends_with(".local")
            || host_lower.ends_with(".internal")
        {
            return Err("自定义推送 Webhook 禁止填写本地或内网域名".to_string());
        }
        if let Ok(ip) = parsed.host.parse::<std::net::IpAddr>() {
            if is_forbidden_cloud_ip(ip) {
                return Err("自定义推送 Webhook 禁止填写私有、回环或云元数据 IP".to_string());
            }
        }
        Ok(())
    }

    /// Strict hotkey validation & canonicalization used on `update_settings` (returns human-readable error on invalid/duplicate bindings).
    pub fn validate_and_normalize_hotkeys(&mut self) -> Result<(), String> {
        let h_drawer = validate_and_normalize_hotkey(&self.hotkey_toggle_drawer)?;
        let h_jump = validate_and_normalize_hotkey(&self.hotkey_instant_jump)?;
        let h_pill = validate_and_normalize_hotkey(&self.hotkey_toggle_pill)?;

        let non_empty: Vec<&str> = [h_drawer.as_str(), h_jump.as_str(), h_pill.as_str()]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect();
        for i in 0..non_empty.len() {
            for j in (i + 1)..non_empty.len() {
                if non_empty[i].eq_ignore_ascii_case(non_empty[j]) {
                    return Err(format!(
                        "快捷键冲突：多个动作不能同时绑定 {}",
                        non_empty[i]
                    ));
                }
            }
        }

        self.hotkey_toggle_drawer = h_drawer;
        self.hotkey_instant_jump = h_jump;
        self.hotkey_toggle_pill = h_pill;
        Ok(())
    }

    /// Safe fallback sanitizer used when loading persisted JSON from SQLite on boot.
    pub fn sanitize_hotkeys_fallback(&mut self) {
        self.hotkey_toggle_drawer = validate_and_normalize_hotkey(&self.hotkey_toggle_drawer)
            .unwrap_or_else(|_| default_hotkey_toggle_drawer());
        self.hotkey_instant_jump = validate_and_normalize_hotkey(&self.hotkey_instant_jump)
            .unwrap_or_else(|_| default_hotkey_instant_jump());
        self.hotkey_toggle_pill = validate_and_normalize_hotkey(&self.hotkey_toggle_pill)
            .unwrap_or_else(|_| default_hotkey_toggle_pill());
        if self.validate_and_normalize_hotkeys().is_err() {
            self.hotkey_toggle_drawer = default_hotkey_toggle_drawer();
            self.hotkey_instant_jump = default_hotkey_instant_jump();
            self.hotkey_toggle_pill = default_hotkey_toggle_pill();
        }
    }
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            dnd: false,
            notify_on_completed: true,
            hide_pill_in_fullscreen: false,
            fullscreen_game_guard: true,
            pill_x: None,
            pill_y: None,
            drawer_width: None,
            drawer_height: None,
            theme: default_theme(),
            font_preset: default_font_preset(),
            auto_wake_on_hook: true,
            hotkey_toggle_drawer: default_hotkey_toggle_drawer(),
            hotkey_instant_jump: default_hotkey_instant_jump(),
            hotkey_toggle_pill: default_hotkey_toggle_pill(),
            context_warn_tokens: default_context_warn_tokens(),
            context_critical_tokens: default_context_critical_tokens(),
            llm_mode: default_llm_mode(),
            llm_provider_format: default_llm_provider_format(),
            llm_base_url: String::new(),
            llm_model: String::new(),
            llm_cli_tool: default_llm_cli_tool(),
            llm_auto_summarize: true,
            notification_style: default_notification_style(),
            island_auto_dismiss_secs: default_island_auto_dismiss_secs(),
            island_hover_peek: true,
            pill_style: default_pill_style(),
            pill_avatar: default_pill_avatar(),
            pill_custom_avatar_file: None,
            pill_idle_opacity: default_pill_idle_opacity(),
            pill_density: default_pill_density(),
            pill_border_glow: true,
            ui_scale: default_ui_scale(),
            island_persist_approval: false,
            motion_level: default_motion_level(),
            sound_cues: false,
            quick_reply_presets: default_quick_reply_presets(),
            quick_reply_headless_cli: true,
            quick_reply_auto_paste: false,
            remote_approval_enabled: false,
            remote_approval_allow_high_risk: false,
            active_session_ttl_hours: default_active_session_ttl_hours(),
            quota_window_hours: default_quota_window_hours(),
            quota_block_caps: HashMap::new(),
            mobile_bridge_enabled: false,
            mobile_push_policy: default_mobile_push_policy(),
            mobile_afk_idle_mins: default_mobile_afk_idle_mins(),
            mobile_notify_completed: true,
            mobile_feishu_enabled: false,
            mobile_feishu_domain: default_mobile_feishu_domain(),
            mobile_feishu_app_id: String::new(),
            mobile_feishu_bound_open_id: None,
            mobile_feishu_bound_chat_id: None,
            mobile_webhook_kind: default_mobile_webhook_kind(),
            mobile_wxpusher_uid: String::new(),
            mobile_custom_webhook_url: String::new(),
            official_quota_sync_enabled: false,
            official_quota_providers: default_official_quota_providers(),
        }
    }
}


#[cfg(test)]
mod appearance_settings_tests {
    use super::*;

    #[test]
    fn legacy_settings_json_defaults_to_mono_editorial() {
        let legacy = r#"{"dnd":false,"notify_on_completed":true,"hide_pill_in_fullscreen":false,"pill_x":120,"pill_y":64}"#;
        let mut parsed: AppSettings = serde_json::from_str(legacy).expect("parse legacy json");
        parsed.sanitize_appearance();
        assert_eq!(parsed.theme, "mono");
        assert_eq!(parsed.font_preset, "editorial");
        assert_eq!(parsed.pill_x, Some(120));
        assert!(
            parsed.fullscreen_game_guard,
            "Legacy configs without fullscreen_game_guard must default to protected (true)"
        );

        let opt_out = r#"{"fullscreen_game_guard":false}"#;
        let parsed_opt_out: AppSettings = serde_json::from_str(opt_out).expect("parse opt-out");
        assert!(!parsed_opt_out.fullscreen_game_guard);
    }

    #[test]
    fn invalid_theme_or_font_sanitizes_to_defaults() {
        let mut s = AppSettings {
            theme: "neon-purple".to_string(),
            font_preset: "comic-sans".to_string(),
            ..AppSettings::default()
        };
        s.sanitize_appearance();
        assert_eq!(s.theme, "mono");
        assert_eq!(s.font_preset, "editorial");

        s.theme = "light".to_string();
        s.font_preset = "industrial".to_string();
        s.sanitize_appearance();
        assert_eq!(s.theme, "light");
        assert_eq!(s.font_preset, "industrial");
    }
}

