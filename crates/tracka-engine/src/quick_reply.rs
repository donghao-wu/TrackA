use crate::engine::AppSettings;
use crate::fsm::workspace_ancestors_from_path;
use crate::git_diff::normalize_wsl_linux_workspace;
use crate::watchdog::ProcessInspector;
use std::collections::HashMap;
use std::env;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use tracka_adapters::cleaner::{is_safe_local_file_path, scrub_secrets};
use tracka_platform::{FocusOutcome, PlatformBridge};
use tracka_protocol::{
    is_valid_identifier, AgentKind, CommandRiskLevel, EnvContext, HostWindowRef,
    QuickReplyCapability, QuickReplyOutcome, QuickReplyRoute, QuickReplyStatusEvent,
    SessionRecord, SessionStatus,
};

pub const MAX_CONCURRENT_HEADLESS_REPLIES: usize = 3;
pub const MAX_QUICK_REPLY_BYTES: usize = 8 * 1024;
const HEADLESS_REPLY_TIMEOUT_SECS: u64 = 600;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub type QuickReplyStatusCallback = Arc<dyn Fn(&QuickReplyStatusEvent) + Send + Sync + 'static>;

/// Strict validator for CLI `--resume <session_id>` arguments (zero flag/shell/path injection).
pub fn validate_cli_resume_session_id(raw_sid: &str) -> bool {
    let s = raw_sid.trim();
    if s.len() < 4 || s.len() > 128 {
        return false;
    }
    if s.starts_with('-') || s.starts_with("pid-") || s.contains("..") {
        return false;
    }
    s.bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

/// Extracts and validates the native CLI session ID for Claude Code / Codex CLI / Gemini CLI.
pub fn extract_raw_cli_session_id(agent: &AgentKind, session_id: &str) -> Option<String> {
    let raw = match agent {
        AgentKind::ClaudeCode => session_id.strip_prefix("claude:")?,
        AgentKind::CodexCli => session_id.strip_prefix("codex:")?,
        AgentKind::GeminiCli => session_id.strip_prefix("gemini:")?,
        _ => return None,
    };
    let trimmed = raw.trim();
    if validate_cli_resume_session_id(trimmed) {
        Some(trimmed.to_string())
    } else {
        None
    }
}

/// Enriches a session's `HostWindowRef` on the fly with its resolved native `session_title`,
/// multi-level `workspace_ancestors`, and workspace deep-link URI so even legacy SQLite rows
/// get session-accurate jumping without waiting for fresh hooks.
pub fn build_enriched_focus_target(session: &SessionRecord) -> HostWindowRef {
    let mut hw = session.host_window.clone();
    if session.agent == AgentKind::Cursor {
        // Cursor hooks often execute via a transient shell (`powershell.exe` / `cmd.exe`);
        // always normalize host_app to Cursor so we focus the running Cursor 3.0 Agents App window!
        let has_cursor_app = hw
            .host_app
            .as_deref()
            .is_some_and(|a| a.to_ascii_lowercase().contains("cursor"));
        if !has_cursor_app {
            hw.host_app = Some(if cfg!(windows) {
                "Cursor.exe".to_string()
            } else {
                "Cursor".to_string()
            });
        }
        // CRITICAL (Cursor 3.0 Glass): Never trigger `cursor://file/<workspace>` on session jump,
        // because that URI forces Cursor to open a Classic IDE Editor Window instead of Agents App!
        if hw
            .deep_link_uri
            .as_deref()
            .is_some_and(|u| u.to_ascii_lowercase().starts_with("cursor://file/"))
        {
            hw.deep_link_uri = None;
        }
    }
    if hw.workspace_matcher.is_none() && !session.project_name.trim().is_empty() {
        hw.workspace_matcher = Some(session.project_name.clone());
    }
    if let Some(ref st) = session.session_title {
        let trimmed = st.trim();
        if !trimmed.is_empty() {
            hw.session_title_hint = Some(trimmed.to_string());
        }
    }
    if hw.workspace_ancestors.is_empty() {
        hw.workspace_ancestors = workspace_ancestors_from_path(session.workspace_path.as_deref());
    }
    if hw.deep_link_uri.is_none() && session.agent != AgentKind::Cursor {
        if let Some(ref wp) = session.workspace_path {
            let norm = wp.replace('\\', "/");
            let clean = norm.trim_start_matches('/');
            if !clean.is_empty() && !matches!(session.environment, EnvContext::Wsl { .. }) {
                let candidate = hw.host_app.as_deref().and_then(|app| {
                    let lower = app.to_ascii_lowercase();
                    if lower == "code.exe" || lower == "code" || lower.contains("visual studio code") {
                        Some(format!("vscode://file/{clean}"))
                    } else {
                        None
                    }
                });
                if let Some(uri) = candidate {
                    if tracka_platform::is_allowed_deep_link_uri(&uri) {
                        hw.deep_link_uri = Some(uri);
                    }
                }
            }
        }
    }
    hw
}

fn strip_windows_verbatim(path: &Path) -> PathBuf {
    let s = path.to_string_lossy();
    if let Some(stripped) = s.strip_prefix(r"\\?\") {
        if !stripped.to_ascii_lowercase().starts_with("unc\\") {
            return PathBuf::from(stripped);
        }
    }
    path.to_path_buf()
}

fn resolve_native_cli_binary(tool: &str) -> Result<PathBuf, String> {
    let tool_norm = tool.trim().to_ascii_lowercase();
    if !matches!(tool_norm.as_str(), "claude" | "codex" | "gemini") {
        return Err(format!("不支持的 CLI 工具: {tool}"));
    }

    let names: Vec<String> = if cfg!(windows) {
        vec![
            format!("{tool_norm}.exe"),
            format!("{tool_norm}.cmd"),
            tool_norm.clone(),
        ]
    } else {
        vec![tool_norm.clone()]
    };

    let cwd_canon = env::current_dir()
        .ok()
        .and_then(|p| std::fs::canonicalize(p).ok());
    let mut candidates: Vec<PathBuf> = Vec::new();

    if let Some(path_var) = env::var_os("PATH") {
        for dir in env::split_paths(&path_var) {
            if dir.as_os_str().is_empty() || !dir.is_absolute() {
                continue;
            }
            if cfg!(windows) {
                if let (Some(ref cwd_c), Ok(dir_c)) = (&cwd_canon, std::fs::canonicalize(&dir)) {
                    if cwd_c == &dir_c {
                        continue;
                    }
                }
            }
            for name in &names {
                candidates.push(dir.join(name));
            }
        }
    }

    if let Some(home) = env::var_os("USERPROFILE").or_else(|| env::var_os("HOME")) {
        let h = PathBuf::from(home);
        for extra_dir in [
            h.join(".local").join("bin"),
            h.join("AppData").join("Roaming").join("npm"),
            h.join(".npm-global").join("bin"),
            h.join(".volta").join("bin"),
            h.join(".asdf").join("shims"),
            h.join(".local").join("share").join("mise").join("shims"),
            h.join("bin"),
            PathBuf::from("/opt/homebrew/bin"),
            PathBuf::from("/usr/local/bin"),
            PathBuf::from("/opt/local/bin"),
        ] {
            for name in &names {
                candidates.push(extra_dir.join(name));
            }
        }
        let nvm_nodes = h.join(".nvm").join("versions").join("node");
        if let Ok(entries) = std::fs::read_dir(&nvm_nodes) {
            let mut vers: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
            vers.sort();
            vers.reverse();
            for ver_dir in vers {
                for name in &names {
                    candidates.push(ver_dir.join("bin").join(name));
                }
            }
        }
    }

    let native_env = EnvContext::current_native();
    for cand in candidates {
        if !cand.is_file() || !is_safe_local_file_path(&cand, &native_env) {
            continue;
        }
        if let Ok(canon) = std::fs::canonicalize(&cand) {
            let clean = strip_windows_verbatim(&canon);
            if is_safe_local_file_path(&clean, &native_env) {
                return Ok(clean);
            }
        }
    }

    Err(format!("未在本机 PATH 中找到可用的 `{tool_norm}` CLI"))
}

fn kill_child_process_tree(pid: u32) {
    if pid == 0 {
        return;
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let pid_str = pid.to_string();
        let mut tk = Command::new("taskkill");
        tk.args(["/T", "/F", "/PID", &pid_str])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW);
        let _ = tk.status();
    }
    #[cfg(not(windows))]
    {
        // Send SIGTERM to the entire detached process group first (`-pgid`), then direct PID fallback
        let neg_pgid = format!("-{pid}");
        let pid_str = pid.to_string();
        let _ = Command::new("/bin/kill")
            .args(["-TERM", "--", &neg_pgid])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        let _ = Command::new("/bin/kill")
            .args(["-TERM", &pid_str])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

struct ActiveHeadlessEntry {
    pid: u32,
    cancel_flag: Arc<AtomicBool>,
}

/// Bounded background headless CLI reply manager (`MAX_CONCURRENT_HEADLESS_REPLIES = 3`,
/// per-session dedup, 10-minute safety cap, full process-tree cleanup on cancel or Drop).
#[derive(Default)]
pub struct QuickReplyManager {
    active: Arc<Mutex<HashMap<String, ActiveHeadlessEntry>>>,
}

impl Drop for QuickReplyManager {
    fn drop(&mut self) {
        self.cancel_all();
    }
}

impl QuickReplyManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_running(&self, session_id: &str) -> bool {
        self.active
            .lock()
            .map(|g| g.contains_key(session_id))
            .unwrap_or(false)
    }

    pub fn cancel(&self, session_id: &str) -> bool {
        let entry = self
            .active
            .lock()
            .ok()
            .and_then(|mut g| g.remove(session_id));
        if let Some(e) = entry {
            e.cancel_flag.store(true, Ordering::Release);
            kill_child_process_tree(e.pid);
            true
        } else {
            false
        }
    }

    pub fn cancel_all(&self) {
        let entries: Vec<ActiveHeadlessEntry> = self
            .active
            .lock()
            .ok()
            .map(|mut g| g.drain().map(|(_, v)| v).collect())
            .unwrap_or_default();
        for e in entries {
            e.cancel_flag.store(true, Ordering::Release);
            kill_child_process_tree(e.pid);
        }
    }

    /// Inspects the safest default delivery route for a given session.
    pub fn inspect_capabilities(
        &self,
        session: &SessionRecord,
        settings: &AppSettings,
        inspector: &dyn ProcessInspector,
    ) -> QuickReplyCapability {
        let is_headless_running = self.is_running(&session.session_id);

        if session.status == SessionStatus::WaitingApproval
            && session.risk_level == Some(CommandRiskLevel::High)
        {
            return QuickReplyCapability {
                session_id: session.session_id.clone(),
                default_route: QuickReplyRoute::HighRiskJumpOnly,
                supports_headless_resume: false,
                live_tui_attached: true,
                is_headless_running,
                reason_hint: "高危待审批命令强制跳回原终端人工确认".to_string(),
            };
        }

        let raw_sid = extract_raw_cli_session_id(&session.agent, &session.session_id);
        let has_valid_ws = session
            .workspace_path
            .as_deref()
            .map(str::trim)
            .is_some_and(|w| !w.is_empty());
        let supports_headless_resume = raw_sid.is_some() && has_valid_ws;

        let live_tui_attached = if matches!(session.environment, EnvContext::Wsl { .. }) {
            // WSL processes aren't directly visible in native Windows snapshot; assume TUI attached
            // only while actively running / waiting interactively
            matches!(
                session.status,
                SessionStatus::Running
                    | SessionStatus::WaitingApproval
                    | SessionStatus::WaitingInput
            )
        } else if let Some(pid) = session.host_window.agent_pid {
            let snap = inspector.capture_snapshot();
            snap.snapshot_valid && snap.is_alive(pid)
        } else {
            false
        };

        let status_idle_for_resume = matches!(
            session.status,
            SessionStatus::Completed
                | SessionStatus::Idle
                | SessionStatus::Error
                | SessionStatus::Stalled
                | SessionStatus::Archived
        );

        let (default_route, reason_hint) = if supports_headless_resume
            && settings.quick_reply_headless_cli
            && status_idle_for_resume
            && !live_tui_attached
        {
            (
                QuickReplyRoute::HeadlessResume,
                format!(
                    "{} 空闲会话，支持后台 --resume 无感直发",
                    session.agent.display_name()
                ),
            )
        } else if supports_headless_resume && live_tui_attached {
            (
                QuickReplyRoute::FocusAndStage,
                "检测到终端交互进程仍在运行，默认聚焦粘贴（可手动切后台续聊）".to_string(),
            )
        } else if matches!(
            session.agent,
            AgentKind::Antigravity | AgentKind::Cursor | AgentKind::Custom(_)
        ) {
            (
                QuickReplyRoute::FocusAndStage,
                if settings.quick_reply_auto_paste {
                    "写入剪贴板并聚焦目标会话后自动粘贴（不按回车）".to_string()
                } else {
                    "写入剪贴板并精准聚焦目标窗口".to_string()
                },
            )
        } else {
            (
                QuickReplyRoute::FocusAndStage,
                "写入剪贴板并聚焦目标终端窗口".to_string(),
            )
        };

        QuickReplyCapability {
            session_id: session.session_id.clone(),
            default_route,
            supports_headless_resume,
            live_tui_attached,
            is_headless_running,
            reason_hint,
        }
    }

    /// Executes Quick Reply via the selected delivery route (Headless Resume vs Focus & Stage).
    #[allow(clippy::too_many_arguments)]
    pub fn dispatch(
        &self,
        session: &SessionRecord,
        raw_text: &str,
        route_override: Option<&str>,
        settings: &AppSettings,
        platform: &dyn PlatformBridge,
        inspector: &dyn ProcessInspector,
        status_cb: Option<QuickReplyStatusCallback>,
    ) -> Result<QuickReplyOutcome, String> {
        let trimmed = raw_text.trim();
        if trimmed.is_empty() {
            return Err("回复内容不能为空".to_string());
        }
        if trimmed.len() > MAX_QUICK_REPLY_BYTES {
            return Err("单次快捷回复不得超过 8 KB".to_string());
        }

        let cap = self.inspect_capabilities(session, settings, inspector);
        let focus_target = build_enriched_focus_target(session);

        // Hard safety gate: High-risk approval ALWAYS jumps to terminal
        if cap.default_route == QuickReplyRoute::HighRiskJumpOnly {
            let outcome = platform
                .focus_session_window(&focus_target)
                .unwrap_or(FocusOutcome::NotFound);
            return Ok(QuickReplyOutcome {
                ok: outcome != FocusOutcome::NotFound,
                route_used: QuickReplyRoute::HighRiskJumpOnly,
                copied_to_clipboard: false,
                focused_window: outcome != FocusOutcome::NotFound,
                auto_pasted: false,
                headless_started: false,
                message: "高危待审批命令已跳回原终端确认".to_string(),
            });
        }

        let chosen_route = match route_override
            .map(|s| s.trim().to_ascii_lowercase())
            .as_deref()
        {
            Some("headless_resume") => {
                if !cap.supports_headless_resume {
                    return Err(format!(
                        "{} 当前会话缺少原生 CLI 会话 ID 或工作区，不支持后台 --resume",
                        session.agent.display_name()
                    ));
                }
                QuickReplyRoute::HeadlessResume
            }
            Some("focus_and_stage") => QuickReplyRoute::FocusAndStage,
            _ => cap.default_route,
        };

        match chosen_route {
            QuickReplyRoute::HeadlessResume => {
                self.spawn_headless_resume(session, trimmed, status_cb)?;
                Ok(QuickReplyOutcome {
                    ok: true,
                    route_used: QuickReplyRoute::HeadlessResume,
                    copied_to_clipboard: false,
                    focused_window: false,
                    auto_pasted: false,
                    headless_started: true,
                    message: format!("已在后台向 {} 发送续聊指令", session.agent.display_name()),
                })
            }
            QuickReplyRoute::FocusAndStage | QuickReplyRoute::HighRiskJumpOnly => {
                let copied = platform.copy_text_to_clipboard(trimmed).unwrap_or(false);
                let focus_out = platform
                    .focus_session_window(&focus_target)
                    .unwrap_or(FocusOutcome::NotFound);
                let focused = focus_out != FocusOutcome::NotFound;

                let auto_pasted = if focused && copied && settings.quick_reply_auto_paste {
                    platform
                        .send_paste_shortcut_if_foreground(
                            focus_target.host_app.as_deref(),
                            focus_target.last_window_hwnd,
                        )
                        .unwrap_or(false)
                } else {
                    false
                };

                let msg = if auto_pasted {
                    "已聚焦窗口并粘贴（请确认后按 Enter 发送）".to_string()
                } else if focused && copied {
                    match focus_out {
                        FocusOutcome::FocusedExactSession => {
                            "已切到对应会话并复制回复，按 Ctrl+V / Cmd+V 粘贴".to_string()
                        }
                        FocusOutcome::FocusedExactWindow | FocusOutcome::OpenedViaDeepLink => {
                            format!(
                                "已切到 {} 窗口并复制回复（会话：{}）",
                                session.project_name,
                                session
                                    .session_title
                                    .as_deref()
                                    .unwrap_or(&session.project_name)
                            )
                        }
                        _ => "已激活宿主应用并复制回复，请粘贴发送".to_string(),
                    }
                } else if copied {
                    "未找到运行中的窗口，回复已复制到剪贴板".to_string()
                } else {
                    "未能聚焦窗口或写入剪贴板".to_string()
                };

                Ok(QuickReplyOutcome {
                    ok: copied || focused,
                    route_used: QuickReplyRoute::FocusAndStage,
                    copied_to_clipboard: copied,
                    focused_window: focused,
                    auto_pasted,
                    headless_started: false,
                    message: msg,
                })
            }
        }
    }

    fn spawn_headless_resume(
        &self,
        session: &SessionRecord,
        reply_text: &str,
        status_cb: Option<QuickReplyStatusCallback>,
    ) -> Result<(), String> {
        let raw_sid = extract_raw_cli_session_id(&session.agent, &session.session_id)
            .ok_or_else(|| "无效的原生 CLI 会话 ID，已拦截后台续聊".to_string())?;
        let ws = session
            .workspace_path
            .as_deref()
            .map(str::trim)
            .filter(|w| !w.is_empty())
            .ok_or_else(|| "该会话未关联有效工作区路径".to_string())?;

        // Check bounded concurrency & per-session dedup before spawning
        {
            let guard = self.active.lock().map_err(|_| "快捷回复状态锁异常".to_string())?;
            if guard.contains_key(&session.session_id) {
                return Err("该会话已有一条后台续聊正在执行，请等待完成或先停止".to_string());
            }
            if guard.len() >= MAX_CONCURRENT_HEADLESS_REPLIES {
                return Err(format!(
                    "同时运行的后台续聊已达上限 ({MAX_CONCURRENT_HEADLESS_REPLIES})，请稍后再试"
                ));
            }
        }

        let tool_name = match session.agent {
            AgentKind::ClaudeCode => "claude",
            AgentKind::CodexCli => "codex",
            AgentKind::GeminiCli => "gemini",
            _ => return Err("当前 Agent 不支持后台 --resume".to_string()),
        };

        let mut cmd = match &session.environment {
            EnvContext::Wsl { distro } => {
                if !is_valid_identifier(distro) {
                    return Err("非法 WSL 发行版名称".to_string());
                }
                let linux_ws = normalize_wsl_linux_workspace(distro, ws)
                    .ok_or_else(|| "无法将工作区映射为合法的 WSL Linux 路径".to_string())?;
                let mut c = Command::new("wsl.exe");
                c.args(["-d", distro, "--cd", &linux_ws, "--", tool_name]);
                match session.agent {
                    AgentKind::ClaudeCode => {
                        c.args(["-p", "--resume", &raw_sid, "--output-format", "text"]);
                    }
                    AgentKind::CodexCli => {
                        c.args(["exec", "resume", &raw_sid, "-"]);
                    }
                    AgentKind::GeminiCli => {
                        c.args(["--resume", &raw_sid, "-p", ""]);
                    }
                    _ => unreachable!(),
                }
                c
            }
            _ => {
                let ws_path = Path::new(ws);
                if !ws_path.is_dir() || !is_safe_local_file_path(ws_path, &session.environment) {
                    return Err("工作区目录不存在或不安全，已拒绝后台续聊".to_string());
                }
                let exe = resolve_native_cli_binary(tool_name)?;
                let is_cmd_script = cfg!(windows)
                    && exe
                        .extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"));
                let mut c = if is_cmd_script {
                    let sys_root = env::var_os("SystemRoot")
                        .map(PathBuf::from)
                        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
                    let mut wrap = Command::new(sys_root.join("System32").join("cmd.exe"));
                    wrap.arg("/C").arg(&exe);
                    wrap
                } else {
                    Command::new(&exe)
                };
                match session.agent {
                    AgentKind::ClaudeCode => {
                        c.args(["-p", "--resume", &raw_sid, "--output-format", "text"]);
                    }
                    AgentKind::CodexCli => {
                        c.args(["exec", "resume", &raw_sid, "-"]);
                    }
                    AgentKind::GeminiCli => {
                        c.args(["--resume", &raw_sid, "-p", ""]);
                    }
                    _ => unreachable!(),
                }
                c.current_dir(ws_path);
                #[cfg(unix)]
                {
                    // macOS `.app` bundles launched via Finder/Login Items inherit a minimal PATH
                    // (`/usr/bin:/bin:/usr/sbin:/sbin`), causing `#!/usr/bin/env node` CLI shebangs
                    // (`claude`, `codex`, `gemini`) to fail unless the resolved binary directory is in PATH.
                    let mut path_dirs: Vec<PathBuf> = Vec::new();
                    if let Some(bin_dir) = exe.parent() {
                        path_dirs.push(bin_dir.to_path_buf());
                    }
                    for extra in ["/opt/homebrew/bin", "/usr/local/bin", "/opt/local/bin"] {
                        let p = PathBuf::from(extra);
                        if !path_dirs.contains(&p) {
                            path_dirs.push(p);
                        }
                    }
                    if let Some(home) = env::var_os("HOME") {
                        let local_bin = PathBuf::from(home).join(".local").join("bin");
                        if !path_dirs.contains(&local_bin) {
                            path_dirs.push(local_bin);
                        }
                    }
                    if let Some(existing) = env::var_os("PATH") {
                        for dir in env::split_paths(&existing) {
                            if !dir.as_os_str().is_empty() && !path_dirs.contains(&dir) {
                                path_dirs.push(dir);
                            }
                        }
                    }
                    if let Ok(joined) = env::join_paths(path_dirs) {
                        c.env("PATH", joined);
                    }
                }
                c
            }
        };

        // Intentionally DO NOT set `TRACKA_INTERNAL=1` so the resumed agent turn reports live
        // Hook telemetry back into TrackA and transitions the session card back to Running!
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("启动后台 `{tool_name}` 续聊进程失败: {e}"))?;
        let pid = child.id();

        if let Some(mut stdin) = child.stdin.take() {
            let bytes = reply_text.as_bytes().to_vec();
            thread::spawn(move || {
                let _ = stdin.write_all(&bytes);
                let _ = stdin.write_all(b"\n");
            });
        }

        let cancel_flag = Arc::new(AtomicBool::new(false));
        let sid = session.session_id.clone();
        if let Ok(mut guard) = self.active.lock() {
            guard.insert(
                sid.clone(),
                ActiveHeadlessEntry {
                    pid,
                    cancel_flag: Arc::clone(&cancel_flag),
                },
            );
        }

        if let Some(ref cb) = status_cb {
            cb(&QuickReplyStatusEvent {
                session_id: sid.clone(),
                state: "running".to_string(),
                route: QuickReplyRoute::HeadlessResume,
                message: format!("后台 `{tool_name}` 续聊执行中"),
            });
        }

        let active_ref = Arc::clone(&self.active);
        let tool_owned = tool_name.to_string();
        let _ = thread::Builder::new()
            .name("tracka-quick-reply".to_string())
            .spawn(move || {
                let deadline = Instant::now() + Duration::from_secs(HEADLESS_REPLY_TIMEOUT_SECS);
                let (state, msg) = loop {
                    if cancel_flag.load(Ordering::Acquire) {
                        kill_child_process_tree(pid);
                        let _ = child.wait();
                        break ("cancelled".to_string(), "已手动停止后台续聊".to_string());
                    }
                    match child.try_wait() {
                        Ok(Some(st)) => {
                            if st.success() {
                                break (
                                    "completed".to_string(),
                                    format!("后台 `{tool_owned}` 续聊已完成"),
                                );
                            } else {
                                break (
                                    "error".to_string(),
                                    format!(
                                        "后台 `{tool_owned}` 续聊退出异常 (code={})",
                                        st.code().unwrap_or(-1)
                                    ),
                                );
                            }
                        }
                        Ok(None) => {
                            if Instant::now() >= deadline {
                                kill_child_process_tree(pid);
                                let _ = child.wait();
                                break (
                                    "error".to_string(),
                                    "后台续聊超过 10 分钟安全上限已自动终止".to_string(),
                                );
                            }
                            thread::sleep(Duration::from_millis(120));
                        }
                        Err(e) => {
                            break (
                                "error".to_string(),
                                scrub_secrets(&format!("监控后台续聊进程失败: {e}")),
                            );
                        }
                    }
                };
                if let Ok(mut guard) = active_ref.lock() {
                    guard.remove(&sid);
                }
                if let Some(ref cb) = status_cb {
                    cb(&QuickReplyStatusEvent {
                        session_id: sid,
                        state,
                        route: QuickReplyRoute::HeadlessResume,
                        message: msg,
                    });
                }
            });

        Ok(())
    }
}
