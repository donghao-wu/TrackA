use serde::{Deserialize, Serialize};
use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const DEFAULT_PORT_START: u16 = 43115;
pub const DEFAULT_PORT_END: u16 = 43125;
pub const INGEST_EVENTS_PATH: &str = "/v1/events";
pub const HEALTH_PATH: &str = "/v1/health";
pub const DATA_DIR_ENV: &str = "TRACKA_DATA_DIR";

/// Strict safe-identifier check (`^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$`, no `..`)
/// used to prevent shell command injection and path traversal in adapter IDs, event names, and WSL distros.
pub fn is_valid_identifier(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    if bytes.is_empty() || bytes.len() > 64 {
        return false;
    }
    if !bytes[0].is_ascii_alphanumeric() {
        return false;
    }
    if raw.contains("..") {
        return false;
    }
    bytes
        .iter()
        .all(|&b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

/// Supported AI coding agent types.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentKind {
    ClaudeCode,
    Antigravity,
    Cursor,
    CodexCli,
    GeminiCli,
    Custom(String),
}

impl AgentKind {
    pub fn from_cli_str(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "claude_code" | "claude-code" | "claude" => Self::ClaudeCode,
            "antigravity" | "agy" => Self::Antigravity,
            "cursor" => Self::Cursor,
            "codex_cli" | "codex-cli" | "codex" => Self::CodexCli,
            "gemini_cli" | "gemini-cli" | "gemini" => Self::GeminiCli,
            other => Self::Custom(other.to_string()),
        }
    }

    pub fn as_str(&self) -> &str {
        match self {
            Self::ClaudeCode => "claude_code",
            Self::Antigravity => "antigravity",
            Self::Cursor => "cursor",
            Self::CodexCli => "codex_cli",
            Self::GeminiCli => "gemini_cli",
            Self::Custom(name) => name.as_str(),
        }
    }

    pub fn display_name(&self) -> &str {
        match self {
            Self::ClaudeCode => "Claude Code",
            Self::Antigravity => "Antigravity",
            Self::Cursor => "Cursor",
            Self::CodexCli => "Codex CLI",
            Self::GeminiCli => "Gemini CLI",
            Self::Custom(name) => match name.as_str() {
                "opencode" => "OpenCode",
                "windsurf" => "Windsurf Cascade",
                "cline" => "Cline / Roo Code",
                "aider" => "Aider CLI",
                _ => name.as_str(),
            },
        }
    }
}

/// Execution environment where the hook event originated.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum EnvContext {
    WindowsNative,
    MacosNative,
    LinuxNative,
    Wsl { distro: String },
}

impl EnvContext {
    pub fn current_native() -> Self {
        if cfg!(target_os = "windows") {
            Self::WindowsNative
        } else if cfg!(target_os = "macos") {
            Self::MacosNative
        } else {
            Self::LinuxNative
        }
    }

    pub fn from_cli_opt(opt: Option<&str>) -> Self {
        if let Some(raw) = opt {
            let trimmed = raw.trim();
            if let Some(distro) = trimmed
                .strip_prefix("wsl:")
                .or_else(|| trimmed.strip_prefix("WSL:"))
            {
                let d = distro.trim();
                if is_valid_identifier(d) {
                    return Self::Wsl {
                        distro: d.to_string(),
                    };
                }
            }
            match trimmed.to_ascii_lowercase().as_str() {
                "windows" | "windows_native" => return Self::WindowsNative,
                "macos" | "macos_native" => return Self::MacosNative,
                "linux" | "linux_native" => return Self::LinuxNative,
                _ => {}
            }
        }
        Self::current_native()
    }

    pub fn to_db_key(&self) -> String {
        match self {
            Self::WindowsNative => "windows_native".to_string(),
            Self::MacosNative => "macos_native".to_string(),
            Self::LinuxNative => "linux_native".to_string(),
            Self::Wsl { distro } => format!("wsl:{}", distro),
        }
    }

    pub fn from_db_key(key: &str) -> Self {
        Self::from_cli_opt(Some(key))
    }
}

/// Unified session lifecycle states across all agents.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SessionStatus {
    Idle,
    Running,
    WaitingApproval,
    WaitingInput,
    Completed,
    Error,
    Stalled,
    Archived,
}

impl SessionStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Idle => "IDLE",
            Self::Running => "RUNNING",
            Self::WaitingApproval => "WAITING_APPROVAL",
            Self::WaitingInput => "WAITING_INPUT",
            Self::Completed => "COMPLETED",
            Self::Error => "ERROR",
            Self::Stalled => "STALLED",
            Self::Archived => "ARCHIVED",
        }
    }

    pub fn from_db_str(s: &str) -> Self {
        match s {
            "IDLE" => Self::Idle,
            "WAITING_APPROVAL" => Self::WaitingApproval,
            "WAITING_INPUT" => Self::WaitingInput,
            "COMPLETED" => Self::Completed,
            "ERROR" => Self::Error,
            "STALLED" => Self::Stalled,
            "ARCHIVED" => Self::Archived,
            _ => Self::Running,
        }
    }
}

/// Confidence level for approval waits (prevents false-positive alert storms).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalConfidence {
    Confirmed,
    Suspected,
}

impl ApprovalConfidence {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Confirmed => "confirmed",
            Self::Suspected => "suspected",
        }
    }

    pub fn from_db_str(s: &str) -> Option<Self> {
        match s {
            "confirmed" => Some(Self::Confirmed),
            "suspected" => Some(Self::Suspected),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepItem {
    pub title: String,
    pub status: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GoalSource {
    UserNote,
    AgentSummary,
    CleanedPrompt,
    FallbackWorkspace,
}

impl Default for GoalSource {
    fn default() -> Self {
        Self::FallbackWorkspace
    }
}

impl GoalSource {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::UserNote => "user_note",
            Self::AgentSummary => "agent_summary",
            Self::CleanedPrompt => "cleaned_prompt",
            Self::FallbackWorkspace => "fallback_workspace",
        }
    }

    pub fn from_db_str(s: &str) -> Self {
        match s {
            "user_note" => Self::UserNote,
            "agent_summary" => Self::AgentSummary,
            "cleaned_prompt" => Self::CleanedPrompt,
            _ => Self::FallbackWorkspace,
        }
    }
}

/// Lightweight envelope emitted by `tracka-hook` over 127.0.0.1 HTTP.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RawHookEnvelope {
    pub agent: AgentKind,
    pub raw_event_name: String,
    pub environment: EnvContext,
    pub cwd: Option<String>,
    pub client_pid: u32,
    pub parent_pid: Option<u32>,
    #[serde(default)]
    pub agent_pid: Option<u32>,
    #[serde(default)]
    pub host_app: Option<String>,
    pub captured_at_ms: i64,
    pub stdin_truncated: bool,
    pub stdin_json: serde_json::Value,
}

/// Host window reference used by `tracka-platform` composite window locator.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HostWindowRef {
    pub agent_pid: Option<u32>,
    pub host_app: Option<String>,
    pub workspace_matcher: Option<String>,
    pub deep_link_uri: Option<String>,
}

/// 3-second context recovery snapshot persisted per session.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ContextSnapshot {
    pub goal: Option<String>,
    pub goal_source: GoalSource,
    pub current_focus: Option<String>,
    pub steps: Vec<StepItem>,
    pub tool_call_count: u32,
    pub modified_files: Vec<String>,
    pub last_tool_call: Option<String>,
    pub last_agent_conclusion: Option<String>,
    pub user_note: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SessionFlags {
    pub pinned: bool,
    pub unread: bool,
    pub muted: bool,
    pub archived: bool,
}

/// Canonical session record stored in SQLite and pushed to the TrackA HUD.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionRecord {
    pub session_id: String,
    pub parent_session_id: Option<String>,
    pub active_subagent_count: u32,
    pub agent: AgentKind,
    pub environment: EnvContext,
    pub project_name: String,
    pub disambiguation_index: u32,
    pub workspace_path: Option<String>,
    pub git_branch: Option<String>,
    pub model_name: Option<String>,
    pub status: SessionStatus,
    pub approval_confidence: Option<ApprovalConfidence>,
    pub status_reason: Option<String>,
    pub host_window: HostWindowRef,
    pub transcript_path: Option<String>,
    pub transcript_offset: u64,
    pub context: ContextSnapshot,
    pub flags: SessionFlags,
    pub nag_sent: bool,
    pub created_at_ms: i64,
    pub turn_started_at_ms: Option<i64>,
    pub status_changed_at_ms: i64,
    pub last_heartbeat_at_ms: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SessionSummaryCounts {
    pub waiting_action: u32,
    pub running: u32,
    pub completed_unread: u32,
    pub error: u32,
    pub total_active: u32,
}

/// Emitted by Watchdog when an actionable or unread session exceeds its stale reminder threshold.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StaleNagEvent {
    pub session_id: String,
    pub project_name: String,
    pub agent: AgentKind,
    pub status: SessionStatus,
    pub status_reason: Option<String>,
    pub waited_ms: i64,
}

/// Local daemon discovery metadata persisted at `~/.tracka/runtime.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeDiscovery {
    pub host: String,
    pub port: u16,
    pub token: String,
    pub daemon_pid: u32,
    pub started_at_ms: i64,
}

/// Returns whether a given `(agent, event)` pair is safe to mount in read-only observer mode.
pub fn is_event_safe_to_mount(agent: &AgentKind, raw_event: &str) -> bool {
    let ev = raw_event.trim();
    match agent {
        AgentKind::Antigravity => !ev.eq_ignore_ascii_case("PreToolUse"),
        AgentKind::Cursor => {
            !ev.eq_ignore_ascii_case("preToolUse")
                && !ev.eq_ignore_ascii_case("beforeShellExecution")
                && !ev.eq_ignore_ascii_case("beforeMCPExecution")
                && !ev.eq_ignore_ascii_case("beforeReadFile")
        }
        AgentKind::GeminiCli => !ev.eq_ignore_ascii_case("BeforeTool"),
        AgentKind::ClaudeCode | AgentKind::CodexCli | AgentKind::Custom(_) => true,
    }
}

/// Exact, zero-side-effect `stdout` byte contract for each `(agent, event)` pair.
pub fn hook_stdout_contract(agent: &AgentKind, raw_event: &str) -> &'static [u8] {
    let ev = raw_event.trim();
    match agent {
        AgentKind::ClaudeCode => b"",
        AgentKind::Antigravity => {
            if ev.eq_ignore_ascii_case("Stop") {
                b"{\"decision\":\"stop\"}"
            } else {
                b"{}"
            }
        }
        AgentKind::Cursor => {
            if ev.eq_ignore_ascii_case("beforeSubmitPrompt") {
                b"{\"continue\":true}"
            } else {
                b"{}"
            }
        }
        AgentKind::CodexCli => b"",
        AgentKind::GeminiCli => b"{}",
        AgentKind::Custom(_) => b"",
    }
}

/// Current epoch timestamp in milliseconds using pure `std`.
pub fn now_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Resolves TrackA's local runtime directory (`TRACKA_DATA_DIR` override or `~/.tracka`).
pub fn tracka_data_dir() -> Option<PathBuf> {
    if let Ok(custom) = env::var(DATA_DIR_ENV) {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed));
        }
    }
    let home = env::var_os("USERPROFILE").or_else(|| env::var_os("HOME"))?;
    Some(PathBuf::from(home).join(".tracka"))
}

pub fn runtime_file_path_in(base_dir: &Path) -> PathBuf {
    base_dir.join("runtime.json")
}

pub fn runtime_file_path() -> Option<PathBuf> {
    tracka_data_dir().map(|d| runtime_file_path_in(&d))
}

/// Atomically replaces `final_path` with `tmp_path` without ever deleting `final_path` first.
/// Uses Win32 `MoveFileExW(MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH)` on Windows.
pub fn atomic_replace_file(tmp_path: &Path, final_path: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        const MOVEFILE_REPLACE_EXISTING: u32 = 0x1;
        const MOVEFILE_WRITE_THROUGH: u32 = 0x8;

        #[link(name = "kernel32")]
        extern "system" {
            fn MoveFileExW(
                lp_existing_file_name: *const u16,
                lp_new_file_name: *const u16,
                dw_flags: u32,
            ) -> i32;
        }

        let src: Vec<u16> = tmp_path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let dst: Vec<u16> = final_path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();

        let ok = unsafe {
            MoveFileExW(
                src.as_ptr(),
                dst.as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        };
        if ok != 0 {
            return Ok(());
        }
        // Fallback for virtual filesystems (e.g. WSL2 9P `\\wsl.localhost\...`) that may reject WRITE_THROUGH:
        let ok_basic = unsafe { MoveFileExW(src.as_ptr(), dst.as_ptr(), MOVEFILE_REPLACE_EXISTING) };
        if ok_basic != 0 {
            return Ok(());
        }
        Err(io::Error::last_os_error())
    }
    #[cfg(not(windows))]
    {
        fs::rename(tmp_path, final_path)
    }
}

/// Atomically writes `runtime.json` via temporary sibling file + atomic replace.
/// Enforces owner-only permissions (`0o700` dir / `0o600` file) on Unix/macOS.
pub fn write_runtime_atomic_in(
    base_dir: &Path,
    discovery: &RuntimeDiscovery,
) -> io::Result<PathBuf> {
    fs::create_dir_all(base_dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(base_dir, fs::Permissions::from_mode(0o700));
    }

    let final_path = runtime_file_path_in(base_dir);
    let tmp_path = base_dir.join(format!("runtime.{}.tmp", discovery.daemon_pid));
    let payload = serde_json::to_vec_pretty(discovery)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;

    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp_path)?;
        f.write_all(&payload)?;
        f.sync_all()?;
    }
    #[cfg(not(unix))]
    {
        fs::write(&tmp_path, payload)?;
    }

    atomic_replace_file(&tmp_path, &final_path)?;
    Ok(final_path)
}

pub fn read_runtime_from(base_dir: &Path) -> io::Result<RuntimeDiscovery> {
    let bytes = fs::read(runtime_file_path_in(base_dir))?;
    serde_json::from_slice(&bytes).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

pub fn read_runtime() -> io::Result<RuntimeDiscovery> {
    let dir = tracka_data_dir()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "home directory not resolved"))?;
    read_runtime_from(&dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verify_agent_stdout_contracts() {
        assert_eq!(
            hook_stdout_contract(&AgentKind::ClaudeCode, "UserPromptSubmit"),
            b""
        );
        assert_eq!(
            hook_stdout_contract(&AgentKind::ClaudeCode, "PermissionRequest"),
            b""
        );
        assert_eq!(
            hook_stdout_contract(&AgentKind::Antigravity, "Stop"),
            b"{\"decision\":\"stop\"}"
        );
        assert_eq!(
            hook_stdout_contract(&AgentKind::Antigravity, "PostToolUse"),
            b"{}"
        );
        assert_eq!(hook_stdout_contract(&AgentKind::Cursor, "stop"), b"{}");
        assert_eq!(
            hook_stdout_contract(&AgentKind::Cursor, "beforeSubmitPrompt"),
            b"{\"continue\":true}"
        );
        assert_eq!(hook_stdout_contract(&AgentKind::CodexCli, "Stop"), b"");
        assert_eq!(
            hook_stdout_contract(&AgentKind::GeminiCli, "AfterAgent"),
            b"{}"
        );
    }

    #[test]
    fn verify_unsafe_gating_hooks_are_blocked() {
        assert!(!is_event_safe_to_mount(
            &AgentKind::Antigravity,
            "PreToolUse"
        ));
        assert!(is_event_safe_to_mount(
            &AgentKind::Antigravity,
            "PostToolUse"
        ));
        assert!(!is_event_safe_to_mount(&AgentKind::Cursor, "preToolUse"));
        assert!(is_event_safe_to_mount(&AgentKind::Cursor, "afterFileEdit"));
        assert!(!is_event_safe_to_mount(&AgentKind::GeminiCli, "BeforeTool"));
        assert!(is_event_safe_to_mount(
            &AgentKind::ClaudeCode,
            "PermissionRequest"
        ));
    }

    #[test]
    fn parse_env_context_cli_strings() {
        assert_eq!(
            EnvContext::from_cli_opt(Some("wsl:Ubuntu")),
            EnvContext::Wsl {
                distro: "Ubuntu".to_string()
            }
        );
    }
}
