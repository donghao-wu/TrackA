use crate::cleaner::{
    extract_agent_conclusion, is_safe_transcript_path, normalize_workspace_path,
    parse_log_timestamp_ms, scrub_secrets, truncate_chars,
};
use crate::installer::{
    gemini_settings_path, install_gemini_hooks_for_env, is_gemini_hooks_installed,
    uninstall_gemini_hooks,
};
use crate::wsl::resolve_home_for_env;
use crate::{AdapterError, AgentAdapter, DetectReport, NormalizedEvent, TranscriptDelta};
use serde_json::Value;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use tracka_protocol::{
    is_valid_identifier, tracka_data_dir, AgentKind, ApprovalConfidence, EnvContext,
    RawHookEnvelope, SessionStatus, TokenTurnUsage,
};

pub struct GeminiCliAdapter {
    home_override: Option<PathBuf>,
    backup_override: Option<PathBuf>,
}

impl Default for GeminiCliAdapter {
    fn default() -> Self {
        Self::new()
    }
}

impl GeminiCliAdapter {
    pub fn new() -> Self {
        Self {
            home_override: None,
            backup_override: None,
        }
    }

    pub fn with_paths(home_dir: PathBuf, backup_dir: PathBuf) -> Self {
        Self {
            home_override: Some(home_dir),
            backup_override: Some(backup_dir),
        }
    }

    fn resolve_home(&self, env: &EnvContext) -> Result<PathBuf, AdapterError> {
        if let Some(ref h) = self.home_override {
            return Ok(h.clone());
        }
        resolve_home_for_env(env).ok_or_else(|| {
            AdapterError::Io(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "HOME directory not resolved",
            ))
        })
    }

    fn resolve_backup_dir(&self) -> PathBuf {
        if let Some(ref b) = self.backup_override {
            return b.clone();
        }
        tracka_data_dir()
            .unwrap_or_else(|| PathBuf::from(".tracka"))
            .join("backups")
    }
}

fn gemini_binary_on_path() -> bool {
    let Some(path_var) = std::env::var_os("PATH") else {
        return false;
    };
    let names: &[&str] = if cfg!(windows) {
        &["gemini.cmd", "gemini.exe", "gemini.ps1", "gemini"]
    } else {
        &["gemini"]
    };
    for dir in std::env::split_paths(&path_var) {
        for name in names {
            if dir.join(name).is_file() {
                return true;
            }
        }
    }
    false
}

fn format_gemini_tool_summary(tool_name: &str, tool_input: &Value) -> String {
    let detail = tool_input
        .get("command")
        .or_else(|| tool_input.get("file_path"))
        .or_else(|| tool_input.get("path"))
        .or_else(|| tool_input.get("pattern"))
        .and_then(Value::as_str);
    let raw = match detail {
        Some(d) if !d.trim().is_empty() => format!("{}: {}", tool_name, d.trim()),
        _ => tool_name.to_string(),
    };
    scrub_secrets(&truncate_chars(&raw, 96))
}

fn extract_gemini_message_text(val: &Value) -> Option<String> {
    if let Some(s) = val.as_str() {
        return if s.trim().is_empty() {
            None
        } else {
            Some(s.to_string())
        };
    }
    if let Some(arr) = val.as_array() {
        let parts: Vec<&str> = arr
            .iter()
            .filter_map(|p| {
                p.get("text")
                    .and_then(Value::as_str)
                    .or_else(|| p.as_str())
            })
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        if !parts.is_empty() {
            return Some(parts.join("\n"));
        }
    }
    None
}

fn wsl_or_home_gemini_binary_exists(home: &Path, env: &EnvContext, check_system_dirs: bool) -> bool {
    let user_bins = [
        home.join(".local").join("bin").join("gemini"),
        home.join(".npm-global").join("bin").join("gemini"),
        home.join(".volta").join("bin").join("gemini"),
        home.join(".asdf").join("shims").join("gemini"),
        home.join(".local").join("share").join("mise").join("shims").join("gemini"),
        home.join("bin").join("gemini"),
    ];
    if user_bins.iter().any(|p| p.is_file()) {
        return true;
    }
    let nvm_nodes = home.join(".nvm").join("versions").join("node");
    if let Ok(entries) = fs::read_dir(&nvm_nodes) {
        for entry in entries.flatten() {
            if entry.path().join("bin").join("gemini").is_file() {
                return true;
            }
        }
    }
    if check_system_dirs && !matches!(env, EnvContext::Wsl { .. }) {
        #[cfg(target_os = "macos")]
        {
            let mac_bins = [
                Path::new("/opt/homebrew/bin/gemini"),
                Path::new("/usr/local/bin/gemini"),
                Path::new("/opt/local/bin/gemini"),
            ];
            if mac_bins.iter().any(|p| p.is_file()) {
                return true;
            }
        }
    }
    if let EnvContext::Wsl { distro } = env {
        if is_valid_identifier(distro) {
            let sys_bins = [
                PathBuf::from(format!(r"\\wsl.localhost\{}\usr\local\bin\gemini", distro)),
                PathBuf::from(format!(r"\\wsl.localhost\{}\usr\bin\gemini", distro)),
            ];
            if sys_bins.iter().any(|p| p.is_file()) {
                return true;
            }
        }
    }
    false
}

impl AgentAdapter for GeminiCliAdapter {
    fn kind(&self) -> AgentKind {
        AgentKind::GeminiCli
    }

    fn detect(&self, env: &EnvContext) -> Result<DetectReport, AdapterError> {
        let home = self.resolve_home(env)?;
        let cfg = gemini_settings_path(&home);
        let chats_tmp = home.join(".gemini").join("tmp");
        let check_system = self.home_override.is_none();
        // Strictly distinguish Gemini CLI from Antigravity (which also uses `~/.gemini/antigravity`
        // and `~/.gemini/config/hooks.json`): NEVER claim Gemini CLI is installed solely because `~/.gemini` exists!
        let installed = cfg.exists()
            || chats_tmp.exists()
            || wsl_or_home_gemini_binary_exists(&home, env, check_system)
            || (check_system
                && !matches!(env, EnvContext::Wsl { .. })
                && gemini_binary_on_path());
        Ok(DetectReport {
            agent: AgentKind::GeminiCli,
            environment: env.clone(),
            installed,
            hooks_configured: is_gemini_hooks_installed(&home),
            config_path: Some(cfg),
        })
    }

    fn install_hooks(
        &self,
        env: &EnvContext,
        hook_binary: &Path,
    ) -> Result<Option<PathBuf>, AdapterError> {
        let home = self.resolve_home(env)?;
        install_gemini_hooks_for_env(&home, &self.resolve_backup_dir(), hook_binary, env)
    }

    fn uninstall_hooks(&self, env: &EnvContext) -> Result<(), AdapterError> {
        let home = self.resolve_home(env)?;
        uninstall_gemini_hooks(&home)
    }

    fn normalize_hook(
        &self,
        envelope: &RawHookEnvelope,
    ) -> Result<Vec<NormalizedEvent>, AdapterError> {
        let j = &envelope.stdin_json;
        let raw_sid = j
            .get("session_id")
            .or_else(|| j.get("sessionId"))
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| {
                envelope
                    .cwd
                    .as_deref()
                    .map(normalize_workspace_path)
                    .unwrap_or_else(|| format!("pid-{}", envelope.client_pid))
            });

        let session_key = format!("gemini:{}", raw_sid);
        let workspace_path = j
            .get("cwd")
            .and_then(Value::as_str)
            .or(envelope.cwd.as_deref())
            .map(normalize_workspace_path);
        let transcript_path = j
            .get("transcript_path")
            .and_then(Value::as_str)
            .map(str::to_string);
        let model_name = j.get("model").and_then(Value::as_str).map(str::to_string);

        let mut ev = NormalizedEvent {
            session_key,
            parent_session_key: None,
            agent: AgentKind::GeminiCli,
            environment: envelope.environment.clone(),
            agent_pid: envelope.agent_pid,
            host_app: envelope.host_app.clone(),
            workspace_path,
            transcript_path,
            model_name,
            status_transition: None,
            approval_confidence: None,
            risk_level: None,
            status_reason: None,
            prompt_text: None,
            native_summary_title: None,
            current_focus: None,
            steps_update: None,
            modified_file: None,
            tool_summary: None,
            increment_tool_count: false,
            agent_conclusion: None,
            token_turn: None,
            subagent_delta: 0,
            is_subagent_only: false,
            is_session_end: false,
            is_new_turn: false,
            timestamp_ms: envelope.captured_at_ms,
        };

        // Verified against `google-gemini/gemini-cli` `docs/hooks/reference.md`:
        // `BeforeAgent`, `AfterAgent`, `AfterTool`, `Notification` (plus optional `SessionStart`/`SessionEnd`)
        match envelope.raw_event_name.as_str() {
            "SessionStart" => {
                ev.status_transition = Some(SessionStatus::Idle);
            }
            "BeforeAgent" => {
                ev.status_transition = Some(SessionStatus::Running);
                ev.is_new_turn = true;
                ev.prompt_text = j.get("prompt").and_then(Value::as_str).map(str::to_string);
            }
            "AfterTool" => {
                ev.status_transition = Some(SessionStatus::Running);
                ev.increment_tool_count = true;
                let tool_name = j.get("tool_name").and_then(Value::as_str).unwrap_or("");
                let tool_input = j.get("tool_input").unwrap_or(&Value::Null);
                if !tool_name.is_empty() {
                    ev.tool_summary = Some(format_gemini_tool_summary(tool_name, tool_input));
                }
                if matches!(
                    tool_name,
                    "write_file" | "replace" | "edit_file" | "edit" | "write"
                ) {
                    if let Some(fp) = tool_input
                        .get("file_path")
                        .or_else(|| tool_input.get("path"))
                        .and_then(Value::as_str)
                    {
                        ev.modified_file = Some(fp.replace('\\', "/"));
                    }
                }
                if let Some(err_str) = j
                    .pointer("/tool_response/error")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                {
                    ev.tool_summary = Some(scrub_secrets(&truncate_chars(
                        &format!("{} failed: {}", tool_name, err_str),
                        96,
                    )));
                }
            }
            "Notification" => {
                let notif_type = j
                    .get("notification_type")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let msg = j.get("message").and_then(Value::as_str).unwrap_or("");
                let lower = format!("{} {}", notif_type, msg).to_ascii_lowercase();
                if lower.contains("permission") || lower.contains("approve") {
                    ev.status_transition = Some(SessionStatus::WaitingApproval);
                    ev.approval_confidence = Some(ApprovalConfidence::Confirmed);
                    let tool_name = j.get("tool_name").and_then(Value::as_str);
                    let tool_input = j.get("tool_input").unwrap_or(j);
                    ev.risk_level = Some(crate::risk::classify_approval_risk(
                        tool_name,
                        tool_input,
                        if msg.is_empty() { None } else { Some(msg) },
                    ));
                    ev.status_reason = Some(if msg.is_empty() {
                        "Gemini CLI 正在等待工具审批".to_string()
                    } else {
                        scrub_secrets(&truncate_chars(msg, 96))
                    });
                } else {
                    ev.status_transition = Some(SessionStatus::WaitingInput);
                    ev.approval_confidence = Some(ApprovalConfidence::Confirmed);
                    ev.status_reason = Some(if msg.is_empty() {
                        "Gemini CLI 等待你的下一步输入".to_string()
                    } else {
                        scrub_secrets(&truncate_chars(msg, 96))
                    });
                }
            }
            "AfterAgent" => {
                ev.status_transition = Some(SessionStatus::Completed);
                ev.status_reason = Some("Gemini CLI 本轮任务已完成".to_string());
                if let Some(p) = j.get("prompt").and_then(Value::as_str) {
                    ev.prompt_text = Some(p.to_string());
                }
                if let Some(resp) = j
                    .get("prompt_response")
                    .or_else(|| j.get("response"))
                    .and_then(Value::as_str)
                {
                    ev.agent_conclusion = extract_agent_conclusion(resp);
                }
            }
            "SessionEnd" => {
                ev.is_session_end = true;
            }
            _ => {}
        }

        Ok(vec![ev])
    }

    fn parse_transcript_delta(
        &self,
        path: &Path,
        from_offset: u64,
    ) -> Result<TranscriptDelta, AdapterError> {
        if !is_safe_transcript_path(path) || !path.exists() {
            return Ok(TranscriptDelta {
                new_offset: from_offset,
                ..Default::default()
            });
        }

        let meta = fs::metadata(path)?;
        if !meta.is_file() {
            return Ok(TranscriptDelta {
                new_offset: from_offset,
                ..Default::default()
            });
        }
        let len = meta.len();
        let is_legacy_json = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("json"))
            .unwrap_or(false);

        if is_legacy_json {
            // Legacy Gemini CLI monolithic `.json` chat file (`{"sessionId": "...", "messages": [...]}`)
            if len == from_offset || len > crate::MAX_MONOLITHIC_JSON_BYTES {
                return Ok(TranscriptDelta {
                    new_offset: len,
                    ..Default::default()
                });
            }
            let raw = fs::read_to_string(path)?;
            let mut delta = TranscriptDelta {
                new_offset: len,
                ..Default::default()
            };
            if let Ok(root) = serde_json::from_str::<Value>(&raw) {
                if let Some(sid) = root
                    .get("sessionId")
                    .or_else(|| root.get("session_id"))
                    .and_then(Value::as_str)
                {
                    if !sid.trim().is_empty() {
                        delta.detected_session_id = Some(format!("gemini:{}", sid.trim()));
                    }
                }
                if let Some(msgs) = root.get("messages").and_then(Value::as_array) {
                    for (idx, msg) in msgs.iter().enumerate() {
                        let role = msg
                            .get("role")
                            .or_else(|| msg.get("type"))
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        if matches!(role, "gemini" | "model" | "assistant") {
                            let model_opt = msg
                                .get("model")
                                .and_then(Value::as_str)
                                .filter(|m| !m.trim().is_empty())
                                .map(str::to_string);
                            if let Some(ref m) = model_opt {
                                delta.latest_model = Some(m.clone());
                            }
                            if let Some(toks) = msg.get("tokens") {
                                let raw_in = toks.get("input").and_then(Value::as_u64).unwrap_or(0);
                                let cached = toks
                                    .get("cached")
                                    .and_then(Value::as_u64)
                                    .unwrap_or(0)
                                    .min(raw_in);
                                let out_base =
                                    toks.get("output").and_then(Value::as_u64).unwrap_or(0);
                                let thoughts =
                                    toks.get("thoughts").and_then(Value::as_u64).unwrap_or(0);
                                let uncached = raw_in.saturating_sub(cached);
                                let out = out_base.saturating_add(thoughts);
                                if uncached + cached + out > 0 {
                                    let turn_uid = msg
                                        .get("id")
                                        .and_then(Value::as_str)
                                        .filter(|s| !s.trim().is_empty())
                                        .map(|id| format!("gem:id:{}", id))
                                        .unwrap_or_else(|| format!("gem:idx:{}", idx));
                                    delta.token_turns.push(TokenTurnUsage {
                                        turn_uid,
                                        model_name: model_opt,
                                        uncached_input_tokens: uncached,
                                        cache_write_tokens: 0,
                                        cache_read_tokens: cached,
                                        output_tokens: out,
                                        context_window_tokens: raw_in,
                                        is_estimated: false,
                                        updates_main_context: true,
                                        is_cumulative_total: false,
                                        recorded_at_ms: parse_log_timestamp_ms(
                                            msg.get("timestamp"),
                                        ),
                                    });
                                }
                            }
                            if let Some(txt) = msg
                                .get("content")
                                .and_then(extract_gemini_message_text)
                            {
                                if let Some(c) = extract_agent_conclusion(&txt) {
                                    delta.last_agent_conclusion = Some(c);
                                }
                            }
                        }
                    }
                }
            }
            return Ok(delta);
        }

        // Modern Gemini CLI append-only `.jsonl` transcript stream
        let mut file = File::open(path)?;
        let start = if from_offset <= len { from_offset } else { 0 };
        file.seek(SeekFrom::Start(start))?;

        let mut reader = BufReader::new(file.take(crate::MAX_TRANSCRIPT_READ_BYTES_PER_TICK));
        let mut cur_offset = start;
        let mut line = String::new();
        let mut delta = TranscriptDelta::default();

        loop {
            line.clear();
            let line_offset = cur_offset;
            let n = reader.read_line(&mut line)?;
            if n == 0 {
                break;
            }
            let at_eof = cur_offset + (n as u64) >= len;
            if !line.ends_with('\n') && !at_eof {
                if (n as u64) >= crate::MAX_TRANSCRIPT_READ_BYTES_PER_TICK {
                    cur_offset += n as u64;
                }
                break;
            }
            cur_offset += n as u64;
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(v) = serde_json::from_str::<Value>(trimmed) else {
                continue;
            };
            if let Some(sid) = v
                .get("sessionId")
                .or_else(|| v.get("session_id"))
                .and_then(Value::as_str)
            {
                if !sid.trim().is_empty() && delta.detected_session_id.is_none() {
                    delta.detected_session_id = Some(format!("gemini:{}", sid.trim()));
                }
            }

            let kind = v
                .get("type")
                .or_else(|| v.get("role"))
                .and_then(Value::as_str)
                .unwrap_or("");
            if matches!(kind, "gemini" | "model" | "assistant") {
                let model_opt = v
                    .get("model")
                    .and_then(Value::as_str)
                    .filter(|m| !m.trim().is_empty())
                    .map(str::to_string);
                if let Some(ref m) = model_opt {
                    delta.latest_model = Some(m.clone());
                }
                if let Some(toks) = v.get("tokens") {
                    let raw_in = toks.get("input").and_then(Value::as_u64).unwrap_or(0);
                    let cached = toks
                        .get("cached")
                        .and_then(Value::as_u64)
                        .unwrap_or(0)
                        .min(raw_in);
                    let out_base = toks.get("output").and_then(Value::as_u64).unwrap_or(0);
                    let thoughts = toks.get("thoughts").and_then(Value::as_u64).unwrap_or(0);
                    let uncached = raw_in.saturating_sub(cached);
                    let out = out_base.saturating_add(thoughts);
                    if uncached + cached + out > 0 {
                        let turn_uid = v
                            .get("id")
                            .and_then(Value::as_str)
                            .filter(|s| !s.trim().is_empty())
                            .map(|id| format!("gem:id:{}", id))
                            .unwrap_or_else(|| format!("gem:off:{}", line_offset));
                        delta.token_turns.push(TokenTurnUsage {
                            turn_uid,
                            model_name: model_opt,
                            uncached_input_tokens: uncached,
                            cache_write_tokens: 0,
                            cache_read_tokens: cached,
                            output_tokens: out,
                            context_window_tokens: raw_in,
                            is_estimated: false,
                            updates_main_context: true,
                            is_cumulative_total: false,
                            recorded_at_ms: parse_log_timestamp_ms(v.get("timestamp")),
                        });
                    }
                }
                if let Some(txt) = v
                    .get("content")
                    .or_else(|| v.get("text"))
                    .and_then(extract_gemini_message_text)
                {
                    if let Some(c) = extract_agent_conclusion(&txt) {
                        delta.last_agent_conclusion = Some(c);
                    }
                }
            }
        }

        delta.new_offset = cur_offset;
        Ok(delta)
    }
}
