use crate::digest::build_daily_digest;
use crate::fsm::{apply_normalized_event, FsmApplyOutcome};
use crate::git_diff::{
    build_ide_file_deep_link, collect_file_diff_preview, collect_workspace_git_diff,
    validate_git_rel_path, GitDiffCache,
};
use crate::handoff::export_session_handoff_markdown;
use crate::ingest::{IngestConfig, IngestServer, IngestStatsSnapshot};
use crate::llm::{
    build_session_sampling_context, generate_memory_anchor, generate_smart_handoff_prompt,
    is_forbidden_cloud_ip, parse_http_url, should_auto_summarize_status, test_llm_connection,
};
use crate::quick_reply::{QuickReplyManager, QuickReplyStatusCallback};
use crate::storage::{HookBackupRecord, SessionStore, StorageError};
use crate::synthesis::{
    build_multi_session_handoff, build_workspace_briefs, synthesize_sessions,
};
use crate::telemetry::{
    current_local_tz_offset_ms, default_telemetry_roots, scan_recent_local_transcripts,
    PricingCatalog,
};
use crate::watchdog::{
    auto_archive_inactive_sessions, reconcile_active_sessions_with_ttl, OsProcessInspector,
    ProcessInspector, ReconcileOutcome, DEFAULT_ACTIVE_SESSION_TTL_HOURS,
};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::fs;
use std::io;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use tracka_adapters::{
    builtin_community_presets, classify_approval_risk, discover_wsl_distros,
    load_custom_adapters_from_dir, sniff_antigravity_parent_and_role, validate_custom_adapter_spec,
    AgentAdapter, AntigravityAdapter, ClaudeCodeAdapter, CodexAdapter, CursorAdapter,
    CustomAdapterSpec, DeclarativeCustomAdapter, DetectReport, GeminiCliAdapter,
};
use tracka_adapters::cleaner::{scrub_secrets, truncate_chars};
use tracka_platform::{
    create_credential_vault, foreground_matches_session, mask_api_key, parse_valid_terminal_pane,
    CredentialVault, ForegroundInfo, PlatformBridge, LLM_API_KEY_SLOT,
};
use tracka_protocol::{
    drain_spool_envelopes_in, is_valid_identifier, now_epoch_ms, AgentKind, ApprovalConfidence,
    ApprovalGateDecision, ApprovalGateResponse, CommandRiskLevel, CrossSessionSynthesis,
    EnvContext, GitDiffSnapshot, LlmKeyStatus, LlmTestResult, MemoryAnchor, PendingApprovalView,
    QuickReplyCapability, QuickReplyOutcome, RawHookEnvelope, SessionRecord, SessionStatus,
    SessionSummaryCounts, StaleNagEvent, UsageReportPayload, WorkspaceBriefSnapshot,
};

pub const DEFAULT_HOTKEY_TOGGLE_DRAWER: &str = "Alt+Shift+A";
pub const DEFAULT_HOTKEY_INSTANT_JUMP: &str = "Alt+Shift+J";
pub const DEFAULT_HOTKEY_TOGGLE_PILL: &str = "Alt+Shift+P";
pub const DEFAULT_CONTEXT_WARN_TOKENS: u64 = 120_000;
pub const DEFAULT_CONTEXT_CRITICAL_TOKENS: u64 = 160_000;
const PING_PONG_EXPIRY_MS: i64 = 10 * 60 * 1000;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
    #[serde(default)]
    pub dnd: bool,
    #[serde(default = "default_true")]
    pub notify_on_completed: bool,
    /// Optional opt-in: hide floating pill during fullscreen apps/games (default false so
    /// the non-activating pill stays visible over fullscreen videos without popping taskbar!).
    #[serde(default)]
    pub hide_pill_in_fullscreen: bool,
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
    /// Opt-in Claude Code `PermissionRequest` remote Approve/Deny from Dynamic Island (default `false`; High risk always forced to terminal).
    #[serde(default)]
    pub remote_approval_enabled: bool,
    /// Hours of inactivity before quiet/completed unpinned sessions auto-archive into History (`0` = disabled, default `12`).
    #[serde(default = "default_active_session_ttl_hours")]
    pub active_session_ttl_hours: u32,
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

fn default_pill_avatar() -> String {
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
            active_session_ttl_hours: default_active_session_ttl_hours(),
        }
    }
}

/// Decision returned by `PingPongJumpTracker` on `Alt+Shift+J` (PRD v0.2 M3.1).
#[derive(Debug, Clone)]
pub enum InstantJumpDecision {
    JumpToSession(SessionRecord),
    ReturnToOrigin(ForegroundInfo),
    NothingToJump,
}

/// Stateful batch-approval + return-to-origin window coordinator for `Alt+Shift+J`:
/// - Saves the developer's starting non-TrackA foreground window (`origin_fg`);
/// - Steps through all urgent sessions (`WaitingApproval` with High risk first, `WaitingInput`, `Error`, or unread `Completed`);
/// - Once all urgent sessions are handled (or cycled through), one more press snaps right back to `origin_fg`.
#[derive(Debug, Default)]
pub struct PingPongJumpTracker {
    origin_fg: Option<ForegroundInfo>,
    visited_session_ids: Vec<String>,
    last_jump_at_ms: i64,
}

impl PingPongJumpTracker {
    pub fn reset(&mut self) {
        self.origin_fg = None;
        self.visited_session_ids.clear();
        self.last_jump_at_ms = 0;
    }

    pub fn decide_next(
        &mut self,
        ordered_sessions: &[SessionRecord],
        current_fg: Option<&ForegroundInfo>,
        fallback_external_fg: Option<&ForegroundInfo>,
        own_pid: u32,
        now_ms: i64,
    ) -> InstantJumpDecision {
        if self.origin_fg.is_some()
            && self.last_jump_at_ms > 0
            && now_ms.saturating_sub(self.last_jump_at_ms) > PING_PONG_EXPIRY_MS
        {
            self.reset();
        }

        // Resolve effective non-TrackA foreground window (falls back to last external window if TrackA drawer had focus)
        let effective_fg = match current_fg {
            Some(fg) if fg.process_id != own_pid && fg.hwnd != 0 => Some(fg),
            _ => fallback_external_fg.filter(|fg| fg.process_id != own_pid && fg.hwnd != 0),
        };

        // If user manually Alt+Tabbed back to `origin_fg`, reset the old cycle cleanly
        if let (Some(orig), Some(cur)) = (self.origin_fg.as_ref(), effective_fg) {
            if orig.hwnd == cur.hwnd {
                self.reset();
            }
        }

        // Priority Group A: actionable blockers (Confirmed approval, WaitingInput, Error — including
        // blocked child subagents so instant jump never ignores a hung subagent approval!)
        let mut candidates: Vec<&SessionRecord> = ordered_sessions
            .iter()
            .filter(|s| {
                !s.flags.archived
                    && ((s.status == SessionStatus::WaitingApproval
                        && s.approval_confidence == Some(ApprovalConfidence::Confirmed))
                        || s.status == SessionStatus::WaitingInput
                        || s.status == SessionStatus::Error)
            })
            .collect();

        // Priority Group B: unread Completed sessions (only when no blockers exist)
        if candidates.is_empty() {
            candidates = ordered_sessions
                .iter()
                .filter(|s| {
                    !s.flags.archived
                        && s.parent_session_id.is_none()
                        && s.status == SessionStatus::Completed
                        && s.flags.unread
                })
                .collect();
        }

        if self.origin_fg.is_none() {
            let Some(target) = candidates
                .iter()
                .copied()
                .find(|s| {
                    !effective_fg
                        .map(|fg| {
                            foreground_matches_session(
                                fg,
                                s.host_window.host_app.as_deref(),
                                &s.project_name,
                            )
                        })
                        .unwrap_or(false)
                })
                .or_else(|| candidates.first().copied())
            else {
                return InstantJumpDecision::NothingToJump;
            };

            if let Some(fg) = effective_fg {
                if !foreground_matches_session(
                    fg,
                    target.host_window.host_app.as_deref(),
                    &target.project_name,
                ) {
                    self.origin_fg = Some(fg.clone());
                }
            }
            self.visited_session_ids.clear();
            self.visited_session_ids.push(target.session_id.clone());
            self.last_jump_at_ms = now_ms;
            return InstantJumpDecision::JumpToSession(target.clone());
        }

        // Active Ping-Pong cycle: jump to next unvisited urgent session, or return to `origin_fg`!
        let next_unvisited = candidates.into_iter().find(|s| {
            !self.visited_session_ids.contains(&s.session_id)
                && !effective_fg
                    .map(|fg| {
                        foreground_matches_session(
                            fg,
                            s.host_window.host_app.as_deref(),
                            &s.project_name,
                        )
                    })
                    .unwrap_or(false)
        });

        if let Some(next_s) = next_unvisited {
            self.visited_session_ids.push(next_s.session_id.clone());
            self.last_jump_at_ms = now_ms;
            InstantJumpDecision::JumpToSession(next_s.clone())
        } else if let Some(origin) = self.origin_fg.take() {
            self.visited_session_ids.clear();
            self.last_jump_at_ms = 0;
            InstantJumpDecision::ReturnToOrigin(origin)
        } else {
            self.reset();
            InstantJumpDecision::NothingToJump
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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommunityPresetStatus {
    pub id: String,
    pub display_name: String,
    pub config_path: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatusTransitionEvent {
    pub session: SessionRecord,
    pub previous_status: Option<SessionStatus>,
}

pub type SessionsChangedCallback = Arc<dyn Fn() + Send + Sync + 'static>;
pub type StaleNagCallback = Arc<dyn Fn(&StaleNagEvent) + Send + Sync + 'static>;
pub type StatusTransitionCallback = Arc<dyn Fn(&StatusTransitionEvent) + Send + Sync + 'static>;
pub type ApprovalsChangedCallback = Arc<dyn Fn(&[PendingApprovalView]) + Send + Sync + 'static>;

const APPROVAL_GATE_TIMEOUT_SECS: u64 = 55;
static APPROVAL_ID_SEQ: AtomicU64 = AtomicU64::new(1);

struct PendingApprovalEntry {
    view: PendingApprovalView,
    responder: mpsc::Sender<ApprovalGateResponse>,
}

pub struct EngineConfig {
    pub ingest: IngestConfig,
    pub db_path: Option<PathBuf>,
    pub watchdog_interval_ms: u64,
}

impl Default for EngineConfig {
    fn default() -> Self {
        let ingest = IngestConfig::default();
        let db_path = Some(ingest.data_dir.join("tracka.db"));
        Self {
            ingest,
            db_path,
            watchdog_interval_ms: 5_000,
        }
    }
}

const LLM_QUEUE_CAPACITY: usize = 16;

struct CoreShared {
    data_dir: PathBuf,
    custom_home_override: RwLock<Option<PathBuf>>,
    store: SessionStore,
    adapters: RwLock<HashMap<AgentKind, Box<dyn AgentAdapter>>>,
    inspector: Box<dyn ProcessInspector>,
    vault: Arc<dyn CredentialVault>,
    change_listeners: Mutex<Vec<SessionsChangedCallback>>,
    nag_listeners: Mutex<Vec<StaleNagCallback>>,
    transition_listeners: Mutex<Vec<StatusTransitionCallback>>,
    approvals_listeners: Mutex<Vec<ApprovalsChangedCallback>>,
    pending_approvals: Mutex<HashMap<String, PendingApprovalEntry>>,
    quick_reply: QuickReplyManager,
    telemetry_scan_running: AtomicBool,
    git_diff_cache: Mutex<GitDiffCache>,
    llm_queue: (Mutex<VecDeque<(String, Instant)>>, Condvar),
    llm_stop: AtomicBool,
}

struct AtomicFlagGuard<'a>(&'a AtomicBool);
impl Drop for AtomicFlagGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

impl CoreShared {
    fn load_settings_sanitized(&self) -> AppSettings {
        let mut settings = self
            .store
            .get_setting("app_settings")
            .ok()
            .flatten()
            .and_then(|raw| serde_json::from_str::<AppSettings>(&raw).ok())
            .unwrap_or_default();
        settings.sanitize_appearance();
        settings.sanitize_hotkeys_fallback();
        settings
    }

    fn enqueue_auto_summarize(&self, session: &SessionRecord) {
        if session.flags.archived
            || session.parent_session_id.is_some()
            || !should_auto_summarize_status(session.status)
        {
            return;
        }
        let settings = self.load_settings_sanitized();
        if !settings.llm_auto_summarize || settings.llm_mode == "off" {
            return;
        }
        let (_ctx, new_hash) = build_session_sampling_context(session);
        if let Ok(Some(existing)) = self.store.get_ai_summary(&session.session_id) {
            if existing.source_hash == new_hash {
                return;
            }
        }
        // PRD v0.2 M1: debounce WAITING_APPROVAL / WAITING_INPUT by 2 seconds so instant approvals
        // (<2s) never waste outbound cloud API tokens.
        let ready_at = if matches!(
            session.status,
            SessionStatus::WaitingApproval | SessionStatus::WaitingInput
        ) {
            Instant::now() + Duration::from_secs(2)
        } else {
            Instant::now()
        };
        let (lock, cvar) = &self.llm_queue;
        if let Ok(mut q) = lock.lock() {
            if let Some(existing_entry) = q.iter_mut().find(|(id, _)| id == &session.session_id) {
                existing_entry.1 = existing_entry.1.min(ready_at);
                cvar.notify_one();
            } else {
                if q.len() >= LLM_QUEUE_CAPACITY {
                    let _ = q.pop_front();
                }
                q.push_back((session.session_id.clone(), ready_at));
                cvar.notify_one();
            }
        }
    }

    fn run_llm_summary_job(
        &self,
        session_id: &str,
        force: bool,
        auto_triggered: bool,
    ) -> Result<Option<MemoryAnchor>, String> {
        let settings = self.load_settings_sanitized();
        if settings.llm_mode == "off" {
            return Err("智能摘要引擎当前已关闭，请先在「接入与设置」中开启".to_string());
        }
        let Some(session) = self.store.get_session(session_id).map_err(|e| e.to_string())? else {
            return Err("未找到该会话".to_string());
        };
        if auto_triggered {
            // Re-verify session is still in an auto-summarizable state after any debounce delay
            if session.flags.archived
                || session.parent_session_id.is_some()
                || !should_auto_summarize_status(session.status)
            {
                return Ok(None);
            }
        }
        if !force {
            let (_ctx, new_hash) = build_session_sampling_context(&session);
            if let Ok(Some(existing)) = self.store.get_ai_summary(session_id) {
                if existing.source_hash == new_hash {
                    return Ok(None);
                }
            }
        }
        let anchor = generate_memory_anchor(&settings, self.vault.as_ref(), &session)?;
        self.store
            .upsert_ai_summary(session_id, &anchor)
            .map_err(|e| e.to_string())?;
        self.notify_listeners();
        Ok(Some(anchor))
    }

    fn run_telemetry_scan_exclusive(
        &self,
        roots: &[(EnvContext, PathBuf)],
        now_ms: i64,
    ) -> usize {
        if self
            .telemetry_scan_running
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return 0;
        }
        let _guard = AtomicFlagGuard(&self.telemetry_scan_running);
        let count = if let Ok(adapters_guard) = self.adapters.read() {
            scan_recent_local_transcripts(&self.store, &adapters_guard, roots, now_ms)
        } else {
            0
        };
        if count > 0 {
            self.notify_listeners();
        }
        count
    }
    fn custom_adapters_dir(&self) -> PathBuf {
        self.data_dir.join("adapters")
    }

    fn backups_dir(&self) -> PathBuf {
        self.data_dir.join("backups")
    }

    fn build_custom_adapter(&self, spec: CustomAdapterSpec) -> DeclarativeCustomAdapter {
        let backup_dir = self.backups_dir();
        if let Ok(guard) = self.custom_home_override.read() {
            if let Some(ref home_dir) = *guard {
                return DeclarativeCustomAdapter::with_paths(spec, home_dir.clone(), backup_dir);
            }
        }
        DeclarativeCustomAdapter::with_backup_dir(spec, backup_dir)
    }

    fn reload_custom_adapters_into_map(&self) -> usize {
        let specs = load_custom_adapters_from_dir(&self.custom_adapters_dir());
        let count = specs.len();
        if let Ok(mut map) = self.adapters.write() {
            map.retain(|k, _| !matches!(k, AgentKind::Custom(_)));
            for spec in specs {
                let kind = AgentKind::Custom(spec.id.clone());
                map.insert(kind, Box::new(self.build_custom_adapter(spec)));
            }
        }
        count
    }

    fn notify_listeners(&self) {
        let cbs: Vec<SessionsChangedCallback> = self
            .change_listeners
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        for cb in cbs {
            cb();
        }
    }

    fn snapshot_pending_approvals(&self) -> Vec<PendingApprovalView> {
        let now = now_epoch_ms();
        let mut list: Vec<PendingApprovalView> = self
            .pending_approvals
            .lock()
            .map(|g| {
                g.values()
                    .filter(|e| e.view.expires_at_ms > now)
                    .map(|e| e.view.clone())
                    .collect()
            })
            .unwrap_or_default();
        list.sort_by(|a, b| a.created_at_ms.cmp(&b.created_at_ms));
        list
    }

    fn notify_approvals_listeners(&self) {
        let snapshot = self.snapshot_pending_approvals();
        let cbs: Vec<ApprovalsChangedCallback> = self
            .approvals_listeners
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        for cb in cbs {
            cb(&snapshot);
        }
    }

    fn cancel_all_pending_approvals(&self) {
        let drained: Vec<PendingApprovalEntry> = self
            .pending_approvals
            .lock()
            .map(|mut g| g.drain().map(|(_, v)| v).collect())
            .unwrap_or_default();
        for entry in drained {
            let _ = entry.responder.send(ApprovalGateResponse {
                decision: ApprovalGateDecision::Fallback,
                message: None,
            });
        }
        self.notify_approvals_listeners();
    }

    /// Evaluates an incoming Claude Code `PermissionRequest` approval gate (v0.4 M2):
    /// - If `remote_approval_enabled` is false OR risk level is `High` -> instant `Fallback` (<1ms).
    /// - Otherwise holds the gate up to 55s awaiting HUD `[Allow]` / `[Deny]` / `[Fallback]`.
    fn handle_approval_gate_request(&self, envelope: &RawHookEnvelope) -> ApprovalGateResponse {
        let fallback = || ApprovalGateResponse {
            decision: ApprovalGateDecision::Fallback,
            message: None,
        };
        if envelope.agent != AgentKind::ClaudeCode
            || !envelope
                .raw_event_name
                .eq_ignore_ascii_case("PermissionRequest")
        {
            return fallback();
        }
        let settings = self.load_settings_sanitized();
        if !settings.remote_approval_enabled {
            return fallback();
        }

        let j = &envelope.stdin_json;
        let tool_name = j
            .get("tool_name")
            .or_else(|| j.get("toolName"))
            .and_then(|v| v.as_str())
            .unwrap_or("Tool")
            .trim()
            .to_string();
        let tool_input = j
            .get("tool_input")
            .or_else(|| j.get("toolInput"))
            .unwrap_or(&serde_json::Value::Null);

        let fallback_msg = j.get("message").and_then(|v| v.as_str());
        let risk = classify_approval_risk(Some(&tool_name), tool_input, fallback_msg);
        // Hard security invariant: NEVER allow remote 1-click approval of High-risk commands!
        if risk == CommandRiskLevel::High {
            return fallback();
        }

        let raw_sid = j
            .get("session_id")
            .or_else(|| j.get("sessionId"))
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("pid-{}", envelope.client_pid));
        let session_id = format!("claude:{raw_sid}");

        let existing = self.store.get_session(&session_id).ok().flatten();
        let project_name = existing
            .as_ref()
            .map(|s| s.project_name.clone())
            .unwrap_or_else(|| {
                j.get("cwd")
                    .and_then(|v| v.as_str())
                    .or(envelope.cwd.as_deref())
                    .and_then(|p| p.replace('\\', "/").trim_end_matches('/').rsplit('/').next().map(str::to_string))
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "Claude Code".to_string())
            });
        let session_title = existing.as_ref().and_then(|s| s.session_title.clone());

        let detail = match tool_name.as_str() {
            "Bash" => tool_input
                .get("command")
                .or_else(|| tool_input.get("description"))
                .and_then(|v| v.as_str()),
            "Edit" | "MultiEdit" | "Write" | "Read" => {
                tool_input.get("file_path").and_then(|v| v.as_str())
            }
            _ => tool_input
                .get("command")
                .or_else(|| tool_input.get("file_path"))
                .or_else(|| tool_input.get("path"))
                .or_else(|| tool_input.get("description"))
                .and_then(|v| v.as_str()),
        };
        let raw_summary = match detail {
            Some(d) if !d.trim().is_empty() => format!("{tool_name}: {}", d.trim()),
            _ => tool_name.clone(),
        };
        let command_summary = scrub_secrets(&truncate_chars(&raw_summary, 140));

        let now = now_epoch_ms();
        let seq = APPROVAL_ID_SEQ.fetch_add(1, Ordering::Relaxed);
        let approval_id = format!("appr-{now}-{seq}");
        let view = PendingApprovalView {
            approval_id: approval_id.clone(),
            session_id: session_id.clone(),
            project_name,
            session_title,
            agent: AgentKind::ClaudeCode,
            tool_name,
            command_summary,
            risk_level: risk,
            created_at_ms: now,
            expires_at_ms: now + (APPROVAL_GATE_TIMEOUT_SECS as i64) * 1_000,
        };

        let (tx, rx) = mpsc::channel::<ApprovalGateResponse>();
        if let Ok(mut map) = self.pending_approvals.lock() {
            // Release any stale previous pending approval for the same session cleanly
            let stale_keys: Vec<String> = map
                .iter()
                .filter(|(_, e)| e.view.session_id == session_id)
                .map(|(k, _)| k.clone())
                .collect();
            for k in stale_keys {
                if let Some(old) = map.remove(&k) {
                    let _ = old.responder.send(fallback());
                }
            }
            map.insert(
                approval_id.clone(),
                PendingApprovalEntry {
                    view,
                    responder: tx,
                },
            );
        }
        self.notify_approvals_listeners();

        let resp = rx
            .recv_timeout(Duration::from_secs(APPROVAL_GATE_TIMEOUT_SECS))
            .unwrap_or_else(|_| fallback());

        if let Ok(mut map) = self.pending_approvals.lock() {
            map.remove(&approval_id);
        }
        self.notify_approvals_listeners();
        resp
    }

    fn resolve_pending_approval_inner(
        &self,
        approval_id: &str,
        decision: ApprovalGateDecision,
        reason: Option<String>,
    ) -> bool {
        let entry = self
            .pending_approvals
            .lock()
            .ok()
            .and_then(|mut map| map.remove(approval_id));
        let Some(entry) = entry else {
            return false;
        };
        let clean_msg = reason
            .map(|r| scrub_secrets(&truncate_chars(r.trim(), 200)))
            .filter(|s| !s.is_empty());
        let _ = entry.responder.send(ApprovalGateResponse {
            decision,
            message: clean_msg,
        });
        // Optimistically transition session back to Running when Allow is dispatched
        if decision == ApprovalGateDecision::Allow {
            if let Ok(Some(mut rec)) = self.store.get_session(&entry.view.session_id) {
                if rec.status == SessionStatus::WaitingApproval {
                    rec.status = SessionStatus::Running;
                    rec.status_reason = None;
                    rec.risk_level = None;
                    rec.flags.unread = false;
                    rec.status_changed_at_ms = now_epoch_ms();
                    let _ = self.store.upsert_session(&rec);
                    self.notify_listeners();
                }
            }
        }
        self.notify_approvals_listeners();
        true
    }

    fn handle_raw_envelope(&self, envelope: &RawHookEnvelope) {
        let Ok(adapters_guard) = self.adapters.read() else {
            return;
        };
        let Some(adapter) = adapters_guard.get(&envelope.agent) else {
            return;
        };
        let Ok(mut events) = adapter.normalize_hook(envelope) else {
            return;
        };

        // Resolve persistent ancestor `agent_pid` and GUI `host_app` asynchronously on daemon side
        // (zero latency impact on `tracka-hook` which already received 202 Accepted!)
        for ev in &mut events {
            let is_wsl = matches!(ev.environment, EnvContext::Wsl { .. });
            if is_wsl {
                // WSL sessions run inside Linux; default host app to Windows Terminal when unknown
                // so clicking Jump can cleanly bring up the WSL terminal window.
                if ev.host_app.is_none() {
                    ev.host_app = Some("WindowsTerminal.exe".to_string());
                }
                continue;
            }
            if ev.agent_pid.is_none() {
                let already_has_pid = self
                    .store
                    .get_session(&ev.session_key)
                    .ok()
                    .flatten()
                    .and_then(|s| s.host_window.agent_pid)
                    .is_some();
                if !already_has_pid {
                    if let Some(ppid) = envelope.parent_pid {
                        let snap = self.inspector.capture_snapshot();
                        let (resolved_pid, resolved_app) = snap.resolve_ancestors_from_ppid(ppid);
                        ev.agent_pid = resolved_pid;
                        if ev.host_app.is_none() {
                            ev.host_app = resolved_app;
                        }
                    }
                }
            }
        }

        let captured_pane = envelope
            .stdin_json
            .get("__tracka_terminal_pane")
            .and_then(|v| v.as_str())
            .filter(|p| parse_valid_terminal_pane(p).is_some())
            .map(str::to_string);

        let mut any_changed = false;
        let mut transitions: Vec<StatusTransitionEvent> = Vec::new();
        for ev in events {
            let sid_for_pane = ev.session_key.clone();
            if let Ok(outcome) = apply_normalized_event(&self.store, adapter.as_ref(), ev) {
                if let Some(ref pane) = captured_pane {
                    let _ = self.store.update_session_terminal_pane(&sid_for_pane, pane);
                }
                match outcome {
                    FsmApplyOutcome::Updated {
                        session,
                        status_changed,
                        previous_status,
                    } => {
                        any_changed = true;
                        // Enqueue on every update to a summarizable session (deduplicated O(1) via `source_hash`!)
                        // so muted sessions and delayed post-transition conclusions are never missed (BH2-07).
                        self.enqueue_auto_summarize(&session);
                        if status_changed && is_notifiable_session(&session) {
                            transitions.push(StatusTransitionEvent {
                                session,
                                previous_status,
                            });
                        }
                    }
                    FsmApplyOutcome::FoldedSubagent {
                        parent_session_id: Some(_),
                    }
                    | FsmApplyOutcome::FilteredTransient { .. } => {
                        any_changed = true;
                    }
                    _ => {}
                }
            }
        }

        drop(adapters_guard);
        if any_changed {
            self.notify_listeners();
        }
        if !transitions.is_empty() {
            let cbs: Vec<StatusTransitionCallback> = self
                .transition_listeners
                .lock()
                .map(|g| g.clone())
                .unwrap_or_default();
            for tr in &transitions {
                for cb in &cbs {
                    cb(tr);
                }
            }
        }
    }

    fn run_watchdog_tick(&self, now_ms: i64) -> Result<ReconcileOutcome, StorageError> {
        let active_ttl_hours = self
            .store
            .get_setting("app_settings")
            .ok()
            .flatten()
            .and_then(|raw| serde_json::from_str::<AppSettings>(&raw).ok())
            .map(|mut s| {
                s.sanitize_appearance();
                s.active_session_ttl_hours
            })
            .unwrap_or(DEFAULT_ACTIVE_SESSION_TTL_HOURS);
        let outcome = {
            let Ok(adapters_guard) = self.adapters.read() else {
                return Ok(ReconcileOutcome::default());
            };
            reconcile_active_sessions_with_ttl(
                &self.store,
                &adapters_guard,
                self.inspector.as_ref(),
                now_ms,
                active_ttl_hours,
            )?
        };
        if outcome.changed_count > 0 {
            for s in &outcome.updated_sessions {
                self.enqueue_auto_summarize(s);
            }
            self.notify_listeners();
        }
        if !outcome.status_transitions.is_empty() {
            let notifiable: Vec<StatusTransitionEvent> = outcome
                .status_transitions
                .iter()
                .filter(|(s, _)| is_notifiable_session(s))
                .map(|(s, prev)| StatusTransitionEvent {
                    session: s.clone(),
                    previous_status: *prev,
                })
                .collect();
            if !notifiable.is_empty() {
                let cbs: Vec<StatusTransitionCallback> = self
                    .transition_listeners
                    .lock()
                    .map(|g| g.clone())
                    .unwrap_or_default();
                for tr in &notifiable {
                    for cb in &cbs {
                        cb(tr);
                    }
                }
            }
        }
        if !outcome.nag_events.is_empty() {
            let cbs: Vec<StaleNagCallback> = self
                .nag_listeners
                .lock()
                .map(|g| g.clone())
                .unwrap_or_default();
            for nag in &outcome.nag_events {
                for cb in &cbs {
                    cb(nag);
                }
            }
        }
        Ok(outcome)
    }
}

pub struct TrackaEngine {
    core: Arc<CoreShared>,
    ingest: IngestServer,
    watchdog_stop: Arc<AtomicBool>,
    watchdog_thread: Option<JoinHandle<()>>,
    llm_worker_thread: Option<JoinHandle<()>>,
}

impl TrackaEngine {
    pub fn start(config: EngineConfig) -> io::Result<Self> {
        Self::start_with_vault(
            config,
            default_adapters(),
            Box::new(OsProcessInspector),
            create_credential_vault(),
        )
    }

    pub fn start_with_custom(
        config: EngineConfig,
        adapters: HashMap<AgentKind, Box<dyn AgentAdapter>>,
        inspector: Box<dyn ProcessInspector>,
    ) -> io::Result<Self> {
        Self::start_with_vault(config, adapters, inspector, create_credential_vault())
    }

    pub fn start_with_vault(
        config: EngineConfig,
        adapters: HashMap<AgentKind, Box<dyn AgentAdapter>>,
        inspector: Box<dyn ProcessInspector>,
        vault: Arc<dyn CredentialVault>,
    ) -> io::Result<Self> {
        let store = match config.db_path {
            Some(ref p) => SessionStore::open(p)
                .map_err(|e| io::Error::new(io::ErrorKind::Other, e.to_string()))?,
            None => SessionStore::open_in_memory()
                .map_err(|e| io::Error::new(io::ErrorKind::Other, e.to_string()))?,
        };

        let _ = store.prune_expired_history(30, now_epoch_ms());
        reconcile_subagent_links_and_ghosts(&store);
        let boot_ttl_hours = store
            .get_setting("app_settings")
            .ok()
            .flatten()
            .and_then(|raw| serde_json::from_str::<AppSettings>(&raw).ok())
            .map(|mut s| {
                s.sanitize_appearance();
                s.active_session_ttl_hours
            })
            .unwrap_or(DEFAULT_ACTIVE_SESSION_TTL_HOURS);
        let _ = auto_archive_inactive_sessions(&store, boot_ttl_hours, now_epoch_ms());
        let data_dir = config.ingest.data_dir.clone();
        let ingest = IngestServer::start(config.ingest)?;
        let core = Arc::new(CoreShared {
            data_dir,
            custom_home_override: RwLock::new(None),
            store,
            adapters: RwLock::new(adapters),
            inspector,
            vault,
            change_listeners: Mutex::new(Vec::new()),
            nag_listeners: Mutex::new(Vec::new()),
            transition_listeners: Mutex::new(Vec::new()),
            approvals_listeners: Mutex::new(Vec::new()),
            pending_approvals: Mutex::new(HashMap::new()),
            quick_reply: QuickReplyManager::new(),
            telemetry_scan_running: AtomicBool::new(false),
            git_diff_cache: Mutex::new(GitDiffCache::default()),
            llm_queue: (Mutex::new(VecDeque::with_capacity(LLM_QUEUE_CAPACITY)), Condvar::new()),
            llm_stop: AtomicBool::new(false),
        });
        // Load any declarative community adapters already present in `<data_dir>/adapters/*.json`
        let existing_custom_dir = core.custom_adapters_dir();
        if existing_custom_dir.is_dir() {
            for spec in load_custom_adapters_from_dir(&existing_custom_dir) {
                if let Ok(mut map) = core.adapters.write() {
                    map.entry(AgentKind::Custom(spec.id.clone()))
                        .or_insert_with(|| Box::new(core.build_custom_adapter(spec)));
                }
            }
        }

        let sub_core = Arc::clone(&core);
        ingest.subscribe(Arc::new(move |envelope: &RawHookEnvelope| {
            sub_core.handle_raw_envelope(envelope);
        }));

        let gate_core = Arc::clone(&core);
        ingest.set_approval_gate_handler(Arc::new(move |envelope: &RawHookEnvelope| {
            gate_core.handle_approval_gate_request(envelope)
        }));

        // Immediately replay any hook events spooled while TrackA Desktop was waking up
        for spooled in drain_spool_envelopes_in(&core.data_dir) {
            core.handle_raw_envelope(&spooled);
        }

        let watchdog_stop = Arc::new(AtomicBool::new(false));
        if config.watchdog_interval_ms > 0 {
            let backfill_core = Arc::clone(&core);
            let _ = thread::Builder::new()
                .name("tracka-telemetry-backfill".to_string())
                .spawn(move || {
                    let _ = catch_unwind(AssertUnwindSafe(|| {
                        let roots = default_telemetry_roots();
                        let _ = backfill_core.run_telemetry_scan_exclusive(&roots, now_epoch_ms());
                    }));
                });
        }
        let wd_thread = if config.watchdog_interval_ms > 0 {
            let wd_core = Arc::clone(&core);
            let wd_flag = Arc::clone(&watchdog_stop);
            let interval = Duration::from_millis(config.watchdog_interval_ms);
            Some(
                thread::Builder::new()
                    .name("tracka-watchdog".to_string())
                    .spawn(move || {
                        let mut last_prune_ms = now_epoch_ms();
                        const PRUNE_PERIOD_MS: i64 = 6 * 3_600 * 1_000;
                        while !wd_flag.load(Ordering::Relaxed) {
                            thread::sleep(interval);
                            if wd_flag.load(Ordering::Relaxed) {
                                break;
                            }
                            let now = now_epoch_ms();
                            let _ = catch_unwind(AssertUnwindSafe(|| {
                                let _ = wd_core.run_watchdog_tick(now);
                                if now.saturating_sub(last_prune_ms) >= PRUNE_PERIOD_MS {
                                    let _ = wd_core.store.prune_expired_history(30, now);
                                    last_prune_ms = now;
                                }
                            }));
                        }
                    })?,
            )
        } else {
            None
        };

        // Single bounded background worker for optional LLM Memory Anchors (capacity 16, deduplicated)
        let llm_core = Arc::clone(&core);
        let llm_worker_thread = Some(
            thread::Builder::new()
                .name("tracka-llm-worker".to_string())
                .spawn(move || {
                    let (lock, cvar) = &llm_core.llm_queue;
                    loop {
                        let next_sid = {
                            let Ok(mut q) = lock.lock() else {
                                break;
                            };
                            loop {
                                if llm_core.llm_stop.load(Ordering::Acquire) {
                                    break None;
                                }
                                let now = Instant::now();
                                if let Some(ready_idx) = q.iter().position(|(_, at)| *at <= now) {
                                    break q.remove(ready_idx).map(|(sid, _)| sid);
                                }
                                if let Some(earliest) = q.iter().map(|(_, at)| *at).min() {
                                    let wait_dur = earliest.saturating_duration_since(now);
                                    q = match cvar.wait_timeout(q, wait_dur) {
                                        Ok((g, _)) => g,
                                        Err(_) => return,
                                    };
                                } else {
                                    q = match cvar.wait(q) {
                                        Ok(g) => g,
                                        Err(_) => return,
                                    };
                                }
                            }
                        };
                        if let Some(sid) = next_sid {
                            let _ = catch_unwind(AssertUnwindSafe(|| {
                                let _ = llm_core.run_llm_summary_job(&sid, false, true);
                            }));
                        } else if llm_core.llm_stop.load(Ordering::Acquire) {
                            break;
                        }
                    }
                })?,
        );

        Ok(Self {
            core,
            ingest,
            watchdog_stop,
            watchdog_thread: wd_thread,
            llm_worker_thread,
        })
    }

    pub fn on_sessions_changed(&self, callback: SessionsChangedCallback) {
        if let Ok(mut list) = self.core.change_listeners.lock() {
            list.push(callback);
        }
    }

    pub fn on_stale_nag(&self, callback: StaleNagCallback) {
        if let Ok(mut list) = self.core.nag_listeners.lock() {
            list.push(callback);
        }
    }

    pub fn on_status_transition(&self, callback: StatusTransitionCallback) {
        if let Ok(mut list) = self.core.transition_listeners.lock() {
            list.push(callback);
        }
    }

    pub fn ingest_envelope(&self, envelope: &RawHookEnvelope) {
        self.core.handle_raw_envelope(envelope);
    }

    pub fn tick_watchdog_now(&self, now_ms: i64) -> Result<ReconcileOutcome, StorageError> {
        self.core.run_watchdog_tick(now_ms)
    }

    pub fn ingest_stats(&self) -> IngestStatsSnapshot {
        self.ingest.stats()
    }

    pub fn recent_raw_events(&self) -> Vec<RawHookEnvelope> {
        self.ingest.recent_events()
    }

    pub fn list_sessions(&self, include_archived: bool) -> Vec<SessionRecord> {
        self.core
            .store
            .list_sessions(include_archived)
            .unwrap_or_default()
    }

    pub fn get_session(&self, session_id: &str) -> Option<SessionRecord> {
        self.core.store.get_session(session_id).ok().flatten()
    }

    pub fn summary_counts(&self) -> SessionSummaryCounts {
        self.core.store.summary_counts().unwrap_or_default()
    }

    pub fn update_user_note(&self, session_id: &str, note: Option<String>) -> Result<(), String> {
        self.core
            .store
            .update_user_note(session_id, note)
            .map_err(|e| e.to_string())?;
        if let Ok(Some(fresh)) = self.core.store.get_session(session_id) {
            self.core.enqueue_auto_summarize(&fresh);
        }
        self.core.notify_listeners();
        Ok(())
    }

    pub fn set_pinned(&self, session_id: &str, pinned: bool) -> Result<(), String> {
        self.core
            .store
            .set_pinned(session_id, pinned)
            .map_err(|e| e.to_string())?;
        self.core.notify_listeners();
        Ok(())
    }

    pub fn set_muted(&self, session_id: &str, muted: bool) -> Result<(), String> {
        self.core
            .store
            .set_muted(session_id, muted)
            .map_err(|e| e.to_string())?;
        self.core.notify_listeners();
        Ok(())
    }

    pub fn get_settings(&self) -> AppSettings {
        let mut settings = self
            .core
            .store
            .get_setting("app_settings")
            .ok()
            .flatten()
            .and_then(|raw| serde_json::from_str::<AppSettings>(&raw).ok())
            .unwrap_or_default();
        settings.sanitize_appearance();
        settings.sanitize_hotkeys_fallback();
        settings
    }

    pub fn update_settings(&self, settings: &AppSettings) -> Result<(), String> {
        let mut clean = settings.clone();
        clean.sanitize_appearance();
        clean.validate_and_normalize_hotkeys()?;
        clean.validate_llm_settings()?;
        let raw = serde_json::to_string(&clean).map_err(|e| e.to_string())?;
        self.core
            .store
            .set_setting("app_settings", &raw)
            .map_err(|e| e.to_string())?;
        if clean.active_session_ttl_hours > 0 {
            if let Ok(n) = auto_archive_inactive_sessions(
                &self.core.store,
                clean.active_session_ttl_hours,
                now_epoch_ms(),
            ) {
                if n > 0 {
                    self.core.notify_listeners();
                }
            }
        }
        Ok(())
    }

    pub fn mark_read(&self, session_id: &str) -> Result<(), String> {
        self.core
            .store
            .mark_read(session_id)
            .map_err(|e| e.to_string())?;
        self.core.notify_listeners();
        Ok(())
    }

    pub fn archive_session(&self, session_id: &str) -> Result<(), String> {
        self.core
            .store
            .archive_session(session_id)
            .map_err(|e| e.to_string())?;
        self.core.notify_listeners();
        Ok(())
    }

    pub fn delete_session(&self, session_id: &str) -> Result<(), String> {
        self.core
            .store
            .delete_session(session_id)
            .map_err(|e| e.to_string())?;
        self.core.notify_listeners();
        Ok(())
    }

    pub fn search_history(
        &self,
        days: u32,
        query: Option<&str>,
        project_filter: Option<&str>,
    ) -> Vec<SessionRecord> {
        self.core
            .store
            .search_history_sessions(days, query, project_filter, now_epoch_ms())
            .unwrap_or_default()
    }

    pub fn export_handoff_markdown(&self, session_id: &str) -> Result<String, String> {
        let session = self
            .get_session(session_id)
            .ok_or_else(|| "未找到该会话".to_string())?;
        Ok(export_session_handoff_markdown(&session))
    }

    pub fn get_usage_report(&self, days: u32) -> UsageReportPayload {
        self.get_usage_report_for_day(days, None)
    }

    pub fn get_usage_report_for_day(
        &self,
        days: u32,
        selected_day_start_ms: Option<i64>,
    ) -> UsageReportPayload {
        let pricing = PricingCatalog::load_from_data_dir(&self.core.data_dir);
        let tz_offset = current_local_tz_offset_ms();
        self.core
            .store
            .query_usage_report_with_day(
                days,
                selected_day_start_ms,
                now_epoch_ms(),
                tz_offset,
                &pricing,
            )
            .unwrap_or_default()
    }

    pub fn get_usage_report_at(
        &self,
        days: u32,
        now_ms: i64,
        tz_offset_ms: i64,
    ) -> UsageReportPayload {
        self.get_usage_report_for_day_at(days, None, now_ms, tz_offset_ms)
    }

    pub fn get_usage_report_for_day_at(
        &self,
        days: u32,
        selected_day_start_ms: Option<i64>,
        now_ms: i64,
        tz_offset_ms: i64,
    ) -> UsageReportPayload {
        let pricing = PricingCatalog::load_from_data_dir(&self.core.data_dir);
        self.core
            .store
            .query_usage_report_with_day(days, selected_day_start_ms, now_ms, tz_offset_ms, &pricing)
            .unwrap_or_default()
    }

    pub fn save_custom_pill_avatar(&self, data_base64: &str) -> Result<String, String> {
        let filename = save_custom_pill_avatar_in(&self.core.data_dir, data_base64)?;
        let mut settings = self.get_settings();
        settings.pill_custom_avatar_file = Some(filename.clone());
        settings.pill_avatar = "custom_image".to_string();
        self.update_settings(&settings)?;
        load_custom_pill_avatar_data_url_in(&self.core.data_dir, Some(&filename))
            .ok_or_else(|| "已保存头像但无法回读".to_string())
    }

    pub fn load_custom_pill_avatar(&self) -> Option<String> {
        let settings = self.get_settings();
        load_custom_pill_avatar_data_url_in(
            &self.core.data_dir,
            settings.pill_custom_avatar_file.as_deref(),
        )
    }

    pub fn clear_custom_pill_avatar(&self) -> Result<AppSettings, String> {
        clear_custom_pill_avatar_in(&self.core.data_dir);
        let mut settings = self.get_settings();
        settings.pill_custom_avatar_file = None;
        if settings.pill_avatar == "custom_image" {
            settings.pill_avatar = default_pill_avatar();
        }
        self.update_settings(&settings)?;
        Ok(self.get_settings())
    }

    pub fn rescan_local_usage_logs(&self) -> usize {
        let roots = default_telemetry_roots();
        self.rescan_usage_logs_in_roots(&roots, now_epoch_ms())
    }

    pub fn rescan_usage_logs_in_roots(
        &self,
        roots: &[(EnvContext, PathBuf)],
        now_ms: i64,
    ) -> usize {
        self.core.run_telemetry_scan_exclusive(roots, now_ms)
    }

    pub fn get_workspace_git_diff(
        &self,
        session_id: &str,
        force_refresh: bool,
    ) -> Result<GitDiffSnapshot, String> {
        let session = self
            .get_session(session_id)
            .ok_or_else(|| "未找到该会话".to_string())?;
        let Some(ws) = session
            .workspace_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return Ok(GitDiffSnapshot {
                is_git_repo: false,
                captured_at_ms: now_epoch_ms(),
                ..GitDiffSnapshot::default()
            });
        };

        if !force_refresh {
            if let Ok(mut cache) = self.core.git_diff_cache.lock() {
                if let Some(hit) = cache.get_fresh(&session.environment, ws) {
                    return Ok(hit);
                }
            }
        }

        let snap = collect_workspace_git_diff(&session.environment, ws)?;
        if let Ok(mut cache) = self.core.git_diff_cache.lock() {
            cache.put(&session.environment, ws, snap.clone());
        }
        Ok(snap)
    }

    pub fn get_file_diff_preview(
        &self,
        session_id: &str,
        rel_path: &str,
    ) -> Result<String, String> {
        let session = self
            .get_session(session_id)
            .ok_or_else(|| "未找到该会话".to_string())?;
        let ws = session
            .workspace_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "该会话未关联本地工作区".to_string())?;
        collect_file_diff_preview(&session.environment, ws, rel_path)
    }

    pub fn resolve_workspace_file_deep_link(
        &self,
        session_id: &str,
        rel_path: &str,
    ) -> Result<String, String> {
        let session = self
            .get_session(session_id)
            .ok_or_else(|| "未找到该会话".to_string())?;
        let ws = session
            .workspace_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "该会话未关联本地工作区".to_string())?;
        let clean_rel = validate_git_rel_path(rel_path, Some(ws))
            .ok_or_else(|| "非法或越界的文件相对路径".to_string())?;

        // Symlink containment guard on native workspaces before opening IDE URI
        if !matches!(session.environment, EnvContext::Wsl { .. }) {
            let ws_path = Path::new(ws);
            if let Ok(canon_ws) = fs::canonicalize(ws_path) {
                let candidate = canon_ws.join(&clean_rel);
                if candidate.exists() {
                    if let Ok(canon_target) = fs::canonicalize(&candidate) {
                        if !canon_target.starts_with(&canon_ws) {
                            return Err("检测到指向工作区外的符号链接，已拒绝打开".to_string());
                        }
                    }
                }
            }
        }

        build_ide_file_deep_link(
            &session.agent,
            session.host_window.host_app.as_deref(),
            &session.environment,
            ws,
            &clean_rel,
        )
        .ok_or_else(|| "无法为该路径构造安全的 IDE 深链".to_string())
    }

    pub fn get_llm_key_status(&self) -> LlmKeyStatus {
        let backend = self.core.vault.backend_name().to_string();
        match self.core.vault.get_api_key(LLM_API_KEY_SLOT) {
            Ok(Some(secret)) if !secret.trim().is_empty() => LlmKeyStatus {
                configured: true,
                masked_hint: Some(mask_api_key(&secret)),
                backend,
            },
            _ => LlmKeyStatus {
                configured: false,
                masked_hint: None,
                backend,
            },
        }
    }

    pub fn set_llm_api_key(&self, api_key: &str) -> Result<LlmKeyStatus, String> {
        self.core
            .vault
            .set_api_key(LLM_API_KEY_SLOT, api_key)
            .map_err(|e| e.to_string())?;
        Ok(self.get_llm_key_status())
    }

    pub fn clear_llm_api_key(&self) -> Result<LlmKeyStatus, String> {
        self.core
            .vault
            .delete_api_key(LLM_API_KEY_SLOT)
            .map_err(|e| e.to_string())?;
        Ok(self.get_llm_key_status())
    }

    pub fn test_llm_connection(&self) -> LlmTestResult {
        let settings = self.get_settings();
        test_llm_connection(&settings, self.core.vault.as_ref())
    }

    /// Forces regeneration of a session's 3-line Memory Anchor and persists it to SQLite.
    pub fn refresh_memory_anchor(&self, session_id: &str) -> Result<MemoryAnchor, String> {
        self.core
            .run_llm_summary_job(session_id, true, false)?
            .ok_or_else(|| "未能生成记忆锚点".to_string())
    }

    /// Generates a session's 3-line Memory Anchor ONLY if `source_hash` changed since last summary.
    pub fn summarize_session_if_stale(&self, session_id: &str) -> Result<Option<MemoryAnchor>, String> {
        self.core.run_llm_summary_job(session_id, false, false)
    }

    pub fn generate_smart_handoff(&self, session_id: &str) -> Result<String, String> {
        let session = self
            .get_session(session_id)
            .ok_or_else(|| "未找到该会话".to_string())?;
        let settings = self.get_settings();
        let git_diff = self.get_workspace_git_diff(session_id, false).ok();
        Ok(generate_smart_handoff_prompt(
            &settings,
            self.core.vault.as_ref(),
            &session,
            git_diff.as_ref(),
        ))
    }

    pub fn export_daily_digest(&self, range: &str, use_llm: bool) -> Result<String, String> {
        self.export_daily_digest_at(range, use_llm, now_epoch_ms(), current_local_tz_offset_ms())
    }

    pub fn export_daily_digest_at(
        &self,
        range: &str,
        use_llm: bool,
        now_ms: i64,
        tz_offset_ms: i64,
    ) -> Result<String, String> {
        let pricing = PricingCatalog::load_from_data_dir(&self.core.data_dir);
        let settings = self.get_settings();
        build_daily_digest(
            &self.core.store,
            &pricing,
            &settings,
            self.core.vault.as_ref(),
            range,
            use_llm,
            now_ms,
            tz_offset_ms,
        )
    }

    /// Computes live zero-token Workspace Situation Snapshots with cross-agent file collision detection.
    pub fn get_workspace_briefs(&self) -> Vec<WorkspaceBriefSnapshot> {
        build_workspace_briefs(
            &self.core.store,
            Some(&self.core.git_diff_cache),
            now_epoch_ms(),
        )
    }

    /// Synthesizes selected sessions (or an entire workspace) into a structured 4-part brief cached in SQLite.
    pub fn synthesize_sessions(
        &self,
        session_ids: &[String],
        scope_kind: &str,
        scope_key: &str,
        use_llm: bool,
        force_refresh: bool,
    ) -> Result<CrossSessionSynthesis, String> {
        let settings = self.get_settings();
        synthesize_sessions(
            &self.core.store,
            Some(&self.core.git_diff_cache),
            &settings,
            self.core.vault.as_ref(),
            session_ids,
            scope_kind,
            scope_key,
            use_llm,
            force_refresh,
        )
    }

    /// Exports a merged, secret-scrubbed multi-session handoff prompt (optionally LLM-compressed).
    pub fn export_multi_session_handoff(
        &self,
        session_ids: &[String],
        use_llm: bool,
    ) -> Result<String, String> {
        let settings = self.get_settings();
        build_multi_session_handoff(
            &self.core.store,
            Some(&self.core.git_diff_cache),
            &settings,
            self.core.vault.as_ref(),
            session_ids,
            use_llm,
        )
    }

    pub fn list_recent_syntheses(&self, limit: usize) -> Vec<CrossSessionSynthesis> {
        self.core
            .store
            .list_recent_syntheses(limit)
            .unwrap_or_default()
    }

    pub fn update_session_window_hwnd(&self, session_id: &str, hwnd: usize) -> bool {
        self.core
            .store
            .update_session_window_hwnd(session_id, hwnd)
            .unwrap_or(false)
    }

    pub fn on_approvals_changed(&self, callback: ApprovalsChangedCallback) {
        if let Ok(mut list) = self.core.approvals_listeners.lock() {
            list.push(callback);
        }
    }

    pub fn list_pending_approvals(&self) -> Vec<PendingApprovalView> {
        self.core.snapshot_pending_approvals()
    }

    pub fn resolve_pending_approval(
        &self,
        approval_id: &str,
        decision: ApprovalGateDecision,
        reason: Option<String>,
    ) -> bool {
        self.core
            .resolve_pending_approval_inner(approval_id, decision, reason)
    }

    pub fn get_quick_reply_capabilities(
        &self,
        session_id: &str,
    ) -> Result<QuickReplyCapability, String> {
        let session = self
            .get_session(session_id)
            .ok_or_else(|| "未找到该会话".to_string())?;
        let settings = self.get_settings();
        Ok(self.core.quick_reply.inspect_capabilities(
            &session,
            &settings,
            self.core.inspector.as_ref(),
        ))
    }

    pub fn dispatch_quick_reply(
        &self,
        session_id: &str,
        text: &str,
        route_override: Option<&str>,
        platform: &dyn PlatformBridge,
        status_cb: Option<QuickReplyStatusCallback>,
    ) -> Result<QuickReplyOutcome, String> {
        let session = self
            .get_session(session_id)
            .ok_or_else(|| "未找到该会话".to_string())?;
        let settings = self.get_settings();
        let outcome = self.core.quick_reply.dispatch(
            &session,
            text,
            route_override,
            &settings,
            platform,
            self.core.inspector.as_ref(),
            status_cb,
        )?;
        let _ = self.mark_read(session_id);
        Ok(outcome)
    }

    pub fn cancel_quick_reply(&self, session_id: &str) -> bool {
        self.core.quick_reply.cancel(session_id)
    }

    pub fn adapters_dir(&self) -> PathBuf {
        self.core.custom_adapters_dir()
    }

    pub fn data_dir(&self) -> &Path {
        &self.core.data_dir
    }

    pub fn drain_spooled_events(&self) -> usize {
        let spooled = drain_spool_envelopes_in(&self.core.data_dir);
        let count = spooled.len();
        for env in &spooled {
            self.core.handle_raw_envelope(env);
        }
        count
    }

    /// Overrides the base HOME directory used by declarative custom adapters (intended for isolated integration tests).
    pub fn set_custom_home_override(&self, home_dir: PathBuf) {
        if let Ok(mut guard) = self.core.custom_home_override.write() {
            *guard = Some(home_dir);
        }
        self.reload_custom_adapters();
    }

    pub fn reload_custom_adapters(&self) -> usize {
        self.core.reload_custom_adapters_into_map()
    }

    pub fn list_community_presets(&self) -> Vec<CommunityPresetStatus> {
        let adapters_guard = self.core.adapters.read().ok();
        builtin_community_presets()
            .into_iter()
            .map(|p| {
                let enabled = adapters_guard
                    .as_ref()
                    .map(|m| m.contains_key(&AgentKind::Custom(p.id.clone())))
                    .unwrap_or(false);
                CommunityPresetStatus {
                    id: p.id,
                    display_name: p.display_name,
                    config_path: p.config_path,
                    enabled,
                }
            })
            .collect()
    }

    pub fn save_custom_adapter_spec(&self, spec: &CustomAdapterSpec) -> Result<DetectReport, String> {
        validate_custom_adapter_spec(spec).map_err(|e| e.to_string())?;
        let dir = self.core.custom_adapters_dir();
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let file_path = dir.join(format!("{}.json", spec.id));
        let mut raw = serde_json::to_string_pretty(spec).map_err(|e| e.to_string())?;
        raw.push('\n');
        fs::write(&file_path, raw.as_bytes()).map_err(|e| e.to_string())?;

        let adapter = self.core.build_custom_adapter(spec.clone());
        let report = adapter
            .detect(&EnvContext::current_native())
            .map_err(|e| e.to_string())?;
        if let Ok(mut map) = self.core.adapters.write() {
            map.insert(AgentKind::Custom(spec.id.clone()), Box::new(adapter));
        }
        Ok(report)
    }

    pub fn enable_community_preset(&self, preset_id: &str) -> Result<DetectReport, String> {
        let spec = builtin_community_presets()
            .into_iter()
            .find(|p| p.id.eq_ignore_ascii_case(preset_id))
            .ok_or_else(|| format!("Unknown community preset: {}", preset_id))?;
        self.save_custom_adapter_spec(&spec)
    }

    pub fn remove_custom_adapter(&self, adapter_id: &str) -> Result<(), String> {
        if !is_valid_identifier(adapter_id) {
            return Err(format!("Invalid adapter id rejected: {}", adapter_id));
        }
        let kind = AgentKind::Custom(adapter_id.to_string());
        if let Ok(map) = self.core.adapters.read() {
            if let Some(adapter) = map.get(&kind) {
                let _ = adapter.uninstall_hooks(&EnvContext::current_native());
            }
        }
        let file_path = self
            .core
            .custom_adapters_dir()
            .join(format!("{}.json", adapter_id));
        let _ = fs::remove_file(file_path);
        if let Ok(mut map) = self.core.adapters.write() {
            map.remove(&kind);
        }
        Ok(())
    }

    pub fn detect_agents(&self) -> Vec<DetectReport> {
        let native_env = EnvContext::current_native();
        let native_order = [
            AgentKind::ClaudeCode,
            AgentKind::Antigravity,
            AgentKind::Cursor,
            AgentKind::CodexCli,
            AgentKind::GeminiCli,
        ];
        let Ok(adapters_guard) = self.core.adapters.read() else {
            return Vec::new();
        };
        let mut reports = Vec::with_capacity(adapters_guard.len() + 3);
        for kind in &native_order {
            if let Some(adapter) = adapters_guard.get(kind) {
                if let Ok(rep) = adapter.detect(&native_env) {
                    reports.push(rep);
                }
            }
        }

        // Also include all loaded declarative Custom adapters (sorted alphabetically)
        let mut custom_kinds: Vec<AgentKind> = adapters_guard
            .keys()
            .filter(|k| matches!(k, AgentKind::Custom(_)))
            .cloned()
            .collect();
        custom_kinds.sort_by(|a, b| a.as_str().cmp(b.as_str()));
        for kind in &custom_kinds {
            if let Some(adapter) = adapters_guard.get(kind) {
                if let Ok(rep) = adapter.detect(&native_env) {
                    reports.push(rep);
                }
            }
        }

        // Cross-subsystem WSL2 scan (CLI agents inside each discovered Linux distro)
        let wsl_cli_agents = [
            AgentKind::ClaudeCode,
            AgentKind::CodexCli,
            AgentKind::GeminiCli,
        ];
        for wsl_info in discover_wsl_distros() {
            let wsl_env = EnvContext::Wsl {
                distro: wsl_info.distro,
            };
            for kind in &wsl_cli_agents {
                if let Some(adapter) = adapters_guard.get(kind) {
                    if let Ok(rep) = adapter.detect(&wsl_env) {
                        reports.push(rep);
                    }
                }
            }
        }

        reports
    }

    pub fn install_agent_hooks(
        &self,
        agent: &AgentKind,
        hook_binary: &Path,
    ) -> Result<DetectReport, String> {
        self.install_agent_hooks_in_env(agent, &EnvContext::current_native(), hook_binary)
    }

    pub fn install_agent_hooks_in_env(
        &self,
        agent: &AgentKind,
        env: &EnvContext,
        hook_binary: &Path,
    ) -> Result<DetectReport, String> {
        let (backup_opt, report) = {
            let adapters_guard = self
                .core
                .adapters
                .read()
                .map_err(|_| "Adapters lock poisoned".to_string())?;
            let adapter = adapters_guard
                .get(agent)
                .ok_or_else(|| format!("Adapter not registered for {}", agent.as_str()))?;
            let bak = adapter
                .install_hooks(env, hook_binary)
                .map_err(|e| e.to_string())?;
            let rep = adapter.detect(env).map_err(|e| e.to_string())?;
            (bak, rep)
        };
        if let (Some(backup_path), Some(target_path)) = (backup_opt, report.config_path.as_ref()) {
            let _ = self
                .core
                .store
                .record_hook_backup(agent, env, target_path, &backup_path);
        }
        Ok(report)
    }

    pub fn list_hook_backups(&self) -> Vec<HookBackupRecord> {
        self.core.store.list_hook_backups().unwrap_or_default()
    }

    pub fn uninstall_agent_hooks(&self, agent: &AgentKind) -> Result<DetectReport, String> {
        self.uninstall_agent_hooks_in_env(agent, &EnvContext::current_native())
    }

    pub fn uninstall_agent_hooks_in_env(
        &self,
        agent: &AgentKind,
        env: &EnvContext,
    ) -> Result<DetectReport, String> {
        let adapters_guard = self
            .core
            .adapters
            .read()
            .map_err(|_| "Adapters lock poisoned".to_string())?;
        let adapter = adapters_guard
            .get(agent)
            .ok_or_else(|| format!("Adapter not registered for {}", agent.as_str()))?;
        adapter.uninstall_hooks(env).map_err(|e| e.to_string())?;
        adapter.detect(env).map_err(|e| e.to_string())
    }

    pub fn shutdown(&mut self) {
        self.core.cancel_all_pending_approvals();
        self.core.quick_reply.cancel_all();
        self.watchdog_stop.store(true, Ordering::SeqCst);
        {
            // Hold `llm_queue` mutex while toggling `llm_stop` + calling `notify_all()`
            // to guarantee zero lost-wakeup deadlocks on ARM64 / Apple Silicon!
            let (lock, cvar) = &self.core.llm_queue;
            let _guard = lock.lock();
            self.core.llm_stop.store(true, Ordering::SeqCst);
            cvar.notify_all();
        }
        self.ingest.shutdown();
        if let Some(h) = self.watchdog_thread.take() {
            let _ = h.join();
        }
        if let Some(h) = self.llm_worker_thread.take() {
            let _ = h.join();
        }
    }
}

impl Drop for TrackaEngine {
    fn drop(&mut self) {
        self.shutdown();
    }
}

pub(crate) fn is_genuine_empty_pid_ghost(rec: &SessionRecord) -> bool {
    rec.session_id.contains(":pid-")
        && rec.transcript_path.is_none()
        && rec.context.tool_call_count <= 1
        && rec.context.modified_files.is_empty()
        && rec.context.goal_source == tracka_protocol::GoalSource::FallbackWorkspace
        && rec.context.last_agent_conclusion.is_none()
        && rec.context.user_note.is_none()
        && rec.context.steps.is_empty()
        && !rec.flags.pinned
        && rec.total_session_tokens == 0
        && !matches!(
            rec.status,
            SessionStatus::WaitingApproval | SessionStatus::WaitingInput | SessionStatus::Error
        )
}

/// Backfills missing `parent_session_id` links for pre-existing Antigravity subagent rows
/// by inspecting line 0 of their transcripts, and silently archives empty `pid-*` ghost shells
/// left behind by transient hook wrappers without a conversation ID.
fn reconcile_subagent_links_and_ghosts(store: &SessionStore) {
    let Ok(all_sessions) = store.list_sessions(true) else {
        return;
    };
    for mut rec in all_sessions {
        let mut changed = false;

        if rec.agent == AgentKind::Antigravity && rec.parent_session_id.is_none() {
            if let Some(ref tp) = rec.transcript_path {
                if let Some((parent_id, role_opt)) = sniff_antigravity_parent_and_role(Path::new(tp))
                {
                    if !store
                        .would_create_parent_cycle(&rec.session_id, &parent_id)
                        .unwrap_or(true)
                    {
                        rec.parent_session_id = Some(parent_id);
                        rec.disambiguation_index = 0;
                        rec.flags.unread = false;
                        if rec.context.goal_source == tracka_protocol::GoalSource::FallbackWorkspace
                            || rec.context.goal.is_none()
                        {
                            if let Some(role) = role_opt {
                                rec.context.goal = Some(role);
                                rec.context.goal_source = tracka_protocol::GoalSource::CleanedPrompt;
                            }
                        }
                        changed = true;
                    }
                }
            }
        }

        if rec.parent_session_id.is_none() {
            if let Some(native_title) = crate::session_title::resolve_native_session_title(&rec) {
                if rec.session_title.as_deref() != Some(native_title.as_str()) {
                    rec.session_title = Some(native_title);
                    changed = true;
                }
            }
        }

        if !rec.flags.archived
            && rec.status == SessionStatus::Completed
            && is_genuine_empty_pid_ghost(&rec)
        {
            rec.status = SessionStatus::Archived;
            rec.flags.archived = true;
            rec.flags.unread = false;
            changed = true;
        }

        if changed {
            let _ = store.upsert_session(&rec);
        }
    }
}

fn is_notifiable_session(s: &SessionRecord) -> bool {
    if s.flags.muted || s.flags.archived {
        return false;
    }
    // Folded child subagents never trigger routine Completed/Stalled alerts,
    // EXCEPT when a child is actively blocked on human approval/input or hits an error.
    if s.parent_session_id.is_some() {
        return match s.status {
            SessionStatus::WaitingApproval => {
                s.approval_confidence == Some(ApprovalConfidence::Confirmed)
            }
            SessionStatus::WaitingInput | SessionStatus::Error => true,
            _ => false,
        };
    }
    match s.status {
        SessionStatus::WaitingApproval => {
            s.approval_confidence == Some(ApprovalConfidence::Confirmed)
        }
        SessionStatus::WaitingInput | SessionStatus::Error | SessionStatus::Stalled => true,
        SessionStatus::Completed => s.flags.unread,
        _ => false,
    }
}

pub fn default_adapters() -> HashMap<AgentKind, Box<dyn AgentAdapter>> {
    let mut map: HashMap<AgentKind, Box<dyn AgentAdapter>> = HashMap::new();
    map.insert(AgentKind::ClaudeCode, Box::new(ClaudeCodeAdapter::new()));
    map.insert(AgentKind::Antigravity, Box::new(AntigravityAdapter::new()));
    map.insert(AgentKind::Cursor, Box::new(CursorAdapter::new()));
    map.insert(AgentKind::CodexCli, Box::new(CodexAdapter::new()));
    map.insert(AgentKind::GeminiCli, Box::new(GeminiCliAdapter::new()));
    map
}

pub fn default_phase1_adapters() -> HashMap<AgentKind, Box<dyn AgentAdapter>> {
    default_adapters()
}

// ---------------------------------------------------------------------------
// Secure Custom Pill Avatar Storage (Zero-Dep Base64 + Magic Byte Allowlist)
// ---------------------------------------------------------------------------

pub const MAX_CUSTOM_AVATAR_BYTES: usize = 2 * 1024 * 1024;

pub fn sanitize_avatar_filename(raw: &str) -> Option<String> {
    match raw.trim() {
        "custom.png" => Some("custom.png".to_string()),
        "custom.jpg" => Some("custom.jpg".to_string()),
        "custom.gif" => Some("custom.gif".to_string()),
        "custom.webp" => Some("custom.webp".to_string()),
        _ => None,
    }
}

/// Sniffs magic bytes for safe raster image formats only (PNG, JPEG, GIF, WebP).
/// Explicitly rejects SVG/HTML/arbitrary payloads to prevent XSS inside WKWebView/WebView2.
pub fn sniff_safe_raster_image(bytes: &[u8]) -> Option<(&'static str, &'static str)> {
    if bytes.len() < 12 || bytes.len() > MAX_CUSTOM_AVATAR_BYTES {
        return None;
    }
    if bytes.starts_with(&[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]) {
        return Some(("custom.png", "image/png"));
    }
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Some(("custom.jpg", "image/jpeg"));
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Some(("custom.gif", "image/gif"));
    }
    if &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some(("custom.webp", "image/webp"));
    }
    None
}

fn decode_base64_clean(raw: &str) -> Result<Vec<u8>, String> {
    // Strip optional `data:image/...;base64,` prefix if supplied by FileReader.readAsDataURL
    let payload = match raw.trim().split_once(";base64,") {
        Some((_, b64)) => b64,
        None => raw.trim(),
    };
    let mut clean: Vec<u8> = payload
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    if clean.is_empty() || clean.len() % 4 == 1 {
        return Err("无效的 Base64 图片数据".to_string());
    }
    while clean.len() % 4 != 0 {
        clean.push(b'=');
    }
    // Pre-check max decoded length before allocating
    let approx_len = (clean.len() / 4) * 3;
    if approx_len > MAX_CUSTOM_AVATAR_BYTES + 4 {
        return Err("自定义头像大小不能超过 2 MB".to_string());
    }
    let val = |c: u8| -> Result<u8, String> {
        match c {
            b'A'..=b'Z' => Ok(c - b'A'),
            b'a'..=b'z' => Ok(c - b'a' + 26),
            b'0'..=b'9' => Ok(c - b'0' + 52),
            b'+' | b'-' => Ok(62),
            b'/' | b'_' => Ok(63),
            _ => Err("图片 Base64 包含非法字符".to_string()),
        }
    };
    let mut out = Vec::with_capacity(approx_len);
    let chunk_count = clean.len() / 4;
    for (idx, chunk) in clean.chunks_exact(4).enumerate() {
        let is_last = idx + 1 == chunk_count;
        if !is_last && (chunk[2] == b'=' || chunk[3] == b'=') {
            return Err("无效的 Base64 中途填充".to_string());
        }
        let a = val(chunk[0])?;
        let b = val(chunk[1])?;
        out.push((a << 2) | (b >> 4));
        if chunk[2] != b'=' {
            let c = val(chunk[2])?;
            out.push((b << 4) | (c >> 2));
            if chunk[3] != b'=' {
                let d = val(chunk[3])?;
                out.push((c << 6) | d);
            }
        } else if chunk[3] != b'=' {
            return Err("无效的 Base64 填充".to_string());
        }
    }
    Ok(out)
}

fn encode_base64_standard(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0];
        let b1 = *chunk.get(1).unwrap_or(&0);
        let b2 = *chunk.get(2).unwrap_or(&0);
        out.push(TABLE[(b0 >> 2) as usize] as char);
        out.push(TABLE[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[(((b1 & 0x0f) << 2) | (b2 >> 6)) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(b2 & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

pub fn save_custom_pill_avatar_in(data_dir: &Path, data_base64: &str) -> Result<String, String> {
    static AVATAR_TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let bytes = decode_base64_clean(data_base64)?;
    if bytes.len() > MAX_CUSTOM_AVATAR_BYTES {
        return Err("自定义头像大小不能超过 2 MB".to_string());
    }
    let Some((filename, _mime)) = sniff_safe_raster_image(&bytes) else {
        return Err("仅支持 PNG / JPG / GIF / WebP 格式图片（出于安全限制不支持 SVG）".to_string());
    };
    let avatars_dir = data_dir.join("avatars");
    fs::create_dir_all(&avatars_dir).map_err(|e| format!("创建头像目录失败: {e}"))?;
    let final_path = avatars_dir.join(filename);
    let nonce = AVATAR_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = avatars_dir.join(format!(".{}.{}.{}.tmp", filename, std::process::id(), nonce));
    fs::write(&tmp_path, &bytes).map_err(|e| format!("写入头像临时文件失败: {e}"))?;
    if let Err(e) = tracka_protocol::atomic_replace_file(&tmp_path, &final_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!("落盘自定义头像失败: {e}"));
    }
    // Remove only stale sibling avatar files with a different extension AFTER atomic replacement succeeds
    for candidate in ["custom.png", "custom.jpg", "custom.gif", "custom.webp"] {
        if candidate != filename {
            let _ = fs::remove_file(avatars_dir.join(candidate));
        }
    }
    Ok(filename.to_string())
}

pub fn load_custom_pill_avatar_data_url_in(
    data_dir: &Path,
    filename: Option<&str>,
) -> Option<String> {
    let safe_name = sanitize_avatar_filename(filename?)?;
    let path = data_dir.join("avatars").join(&safe_name);
    let bytes = fs::read(&path).ok()?;
    let (_, mime) = sniff_safe_raster_image(&bytes)?;
    Some(format!(
        "data:{mime};base64,{}",
        encode_base64_standard(&bytes)
    ))
}

pub fn clear_custom_pill_avatar_in(data_dir: &Path) {
    let avatars_dir = data_dir.join("avatars");
    for candidate in ["custom.png", "custom.jpg", "custom.gif", "custom.webp"] {
        let _ = fs::remove_file(avatars_dir.join(candidate));
    }
}
