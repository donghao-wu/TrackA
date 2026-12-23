use crate::cleaner::{
    extract_agent_conclusion, is_safe_transcript_path, normalize_workspace_path,
    parse_log_timestamp_ms, scrub_secrets, truncate_chars,
};
use crate::installer::{
    claude_settings_path, install_claude_hooks_for_env, is_claude_hooks_installed,
    uninstall_claude_hooks,
};
use crate::wsl::resolve_home_for_env;
use crate::{AdapterError, AgentAdapter, DetectReport, NormalizedEvent, TranscriptDelta};
use serde_json::Value;
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use tracka_protocol::{
    tracka_data_dir, AgentKind, ApprovalConfidence, EnvContext, RawHookEnvelope, SessionStatus,
    StepItem, TokenTurnUsage,
};

pub struct ClaudeCodeAdapter {
    home_override: Option<PathBuf>,
    backup_override: Option<PathBuf>,
}

impl Default for ClaudeCodeAdapter {
    fn default() -> Self {
        Self::new()
    }
}

impl ClaudeCodeAdapter {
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

fn parse_todo_write_steps(tool_input: &Value) -> Option<Vec<StepItem>> {
    let todos = tool_input.get("todos")?.as_array()?;
    let mut out = Vec::with_capacity(todos.len());
    for item in todos {
        let title = item
            .get("content")
            .or_else(|| item.get("title"))
            .and_then(Value::as_str)?
            .trim();
        if title.is_empty() {
            continue;
        }
        let raw_status = item
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("pending");
        let norm_status = match raw_status {
            "completed" | "done" => "done",
            "in_progress" => "in_progress",
            _ => "pending",
        };
        out.push(StepItem {
            title: scrub_secrets(&truncate_chars(title, 64)),
            status: norm_status.to_string(),
        });
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

fn format_claude_tool_summary(tool_name: &str, tool_input: &Value) -> String {
    let detail = match tool_name {
        "Bash" => tool_input
            .get("command")
            .or_else(|| tool_input.get("description"))
            .and_then(Value::as_str),
        "Edit" | "MultiEdit" | "Write" | "Read" => {
            tool_input.get("file_path").and_then(Value::as_str)
        }
        "AskUserQuestion" => tool_input.get("question").and_then(Value::as_str),
        _ => tool_input
            .get("description")
            .or_else(|| tool_input.get("path"))
            .and_then(Value::as_str),
    };

    let raw = match detail {
        Some(d) if !d.trim().is_empty() => format!("{}: {}", tool_name, d.trim()),
        _ => tool_name.to_string(),
    };
    scrub_secrets(&truncate_chars(&raw, 96))
}

impl AgentAdapter for ClaudeCodeAdapter {
    fn kind(&self) -> AgentKind {
        AgentKind::ClaudeCode
    }

    fn detect(&self, env: &EnvContext) -> Result<DetectReport, AdapterError> {
        let home = self.resolve_home(env)?;
        let claude_dir = home.join(".claude");
        let cfg = claude_settings_path(&home);
        #[allow(unused_mut)]
        let mut installed = claude_dir.exists();
        #[cfg(target_os = "macos")]
        if !installed && self.home_override.is_none() && !matches!(env, EnvContext::Wsl { .. }) {
            installed = home.join(".local").join("bin").join("claude").is_file()
                || Path::new("/opt/homebrew/bin/claude").is_file()
                || Path::new("/usr/local/bin/claude").is_file();
        }
        Ok(DetectReport {
            agent: AgentKind::ClaudeCode,
            environment: env.clone(),
            installed,
            hooks_configured: is_claude_hooks_installed(&home),
            config_path: Some(cfg),
        })
    }

    fn install_hooks(
        &self,
        env: &EnvContext,
        hook_binary: &Path,
    ) -> Result<Option<PathBuf>, AdapterError> {
        let home = self.resolve_home(env)?;
        install_claude_hooks_for_env(&home, &self.resolve_backup_dir(), hook_binary, env)
    }

    fn uninstall_hooks(&self, env: &EnvContext) -> Result<(), AdapterError> {
        let home = self.resolve_home(env)?;
        uninstall_claude_hooks(&home)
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

        let session_key = format!("claude:{}", raw_sid);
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
        let native_summary_title = j
            .get("session_title")
            .or_else(|| j.get("customTitle"))
            .or_else(|| j.get("title"))
            .and_then(Value::as_str)
            .map(|s| scrub_secrets(&truncate_chars(s.trim(), 72)))
            .filter(|s| !s.is_empty());

        let mut ev = NormalizedEvent {
            session_key,
            parent_session_key: None,
            agent: AgentKind::ClaudeCode,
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
            native_summary_title,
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

        let tool_name = j.get("tool_name").and_then(Value::as_str).unwrap_or("");
        let tool_input = j.get("tool_input").unwrap_or(&Value::Null);

        match envelope.raw_event_name.as_str() {
            "SessionStart" => {
                // Opening an interactive CLI at the empty prompt is Idle, NOT Running (prevents 5m STALLED false alarms!)
                ev.status_transition = Some(SessionStatus::Idle);
            }
            "UserPromptSubmit" => {
                ev.status_transition = Some(SessionStatus::Running);
                ev.is_new_turn = true;
                ev.prompt_text = j.get("prompt").and_then(Value::as_str).map(str::to_string);
            }
            "PreToolUse" => {
                // Note: Do NOT infer WaitingApproval from PreToolUse timeout for Claude Code!
                // Claude Code fires explicit PermissionRequest / Notification hooks.
                if tool_name == "AskUserQuestion" {
                    ev.status_transition = Some(SessionStatus::WaitingInput);
                    ev.approval_confidence = Some(ApprovalConfidence::Confirmed);
                    let q = tool_input
                        .get("question")
                        .and_then(Value::as_str)
                        .unwrap_or("等待你回答澄清问题");
                    ev.status_reason = Some(scrub_secrets(&truncate_chars(q, 96)));
                } else {
                    ev.status_transition = Some(SessionStatus::Running);
                    if !tool_name.is_empty() {
                        ev.tool_summary = Some(format_claude_tool_summary(tool_name, tool_input));
                    }
                    if tool_name == "TodoWrite" {
                        ev.steps_update = parse_todo_write_steps(tool_input);
                    }
                }
            }
            "PostToolUse" => {
                ev.status_transition = Some(SessionStatus::Running);
                ev.increment_tool_count = true;
                if !tool_name.is_empty() {
                    ev.tool_summary = Some(format_claude_tool_summary(tool_name, tool_input));
                }
                if tool_name == "TodoWrite" {
                    ev.steps_update = parse_todo_write_steps(tool_input);
                }
                if matches!(tool_name, "Write" | "Edit" | "MultiEdit") {
                    if let Some(fp) = tool_input.get("file_path").and_then(Value::as_str) {
                        ev.modified_file = Some(fp.replace('\\', "/"));
                    }
                }
            }
            "PostToolUseFailure" => {
                // Restore Running if coming out of WaitingApproval; record error context without false-positive red alarm.
                ev.status_transition = Some(SessionStatus::Running);
                ev.increment_tool_count = true;
                let err_msg = j
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("工具执行失败");
                ev.tool_summary = Some(scrub_secrets(&truncate_chars(
                    &format!("{} failed: {}", tool_name, err_msg),
                    96,
                )));
            }
            "PermissionRequest" => {
                ev.status_transition = Some(SessionStatus::WaitingApproval);
                ev.approval_confidence = Some(ApprovalConfidence::Confirmed);
                let msg_opt = j.get("message").and_then(Value::as_str);
                ev.risk_level = Some(crate::risk::classify_approval_risk(
                    if tool_name.is_empty() {
                        None
                    } else {
                        Some(tool_name)
                    },
                    tool_input,
                    msg_opt,
                ));
                let summary = if !tool_name.is_empty() {
                    format!("请求授权 {}", format_claude_tool_summary(tool_name, tool_input))
                } else {
                    msg_opt
                        .map(|m| scrub_secrets(&truncate_chars(m, 96)))
                        .unwrap_or_else(|| "请求执行工具权限确认".to_string())
                };
                ev.status_reason = Some(summary);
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
                    ev.risk_level = Some(crate::risk::classify_approval_risk(
                        if tool_name.is_empty() {
                            None
                        } else {
                            Some(tool_name)
                        },
                        tool_input,
                        if msg.is_empty() { None } else { Some(msg) },
                    ));
                    ev.status_reason = Some(if msg.is_empty() {
                        "等待权限确认".to_string()
                    } else {
                        scrub_secrets(&truncate_chars(msg, 96))
                    });
                } else {
                    ev.status_transition = Some(SessionStatus::WaitingInput);
                    ev.approval_confidence = Some(ApprovalConfidence::Confirmed);
                    ev.status_reason = Some(if msg.is_empty() {
                        "等待你的下一步输入".to_string()
                    } else {
                        scrub_secrets(&truncate_chars(msg, 96))
                    });
                }
            }
            "SubagentStart" => {
                ev.subagent_delta = 1;
                ev.is_subagent_only = true;
            }
            "SubagentStop" => {
                ev.subagent_delta = -1;
                ev.is_subagent_only = true;
            }
            "Stop" => {
                ev.status_transition = Some(SessionStatus::Completed);
                ev.status_reason = Some("本轮任务已完成".to_string());
                if let Some(resp) = j
                    .get("last_assistant_message")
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

        let mut file = File::open(path)?;
        let meta = file.metadata()?;
        if !meta.is_file() {
            return Ok(TranscriptDelta {
                new_offset: from_offset,
                ..Default::default()
            });
        }
        let len = meta.len();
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
                // Chunk budget ended mid-line; skip only if a single line exceeded the entire budget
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

            // Verified real `~/.claude/projects/*/*.jsonl` fields:
            // `type`: "user" | "assistant" | "summary" | "last-prompt" | "system"
            // `isSidechain`: true for subagent entries (must not overwrite main conclusion / main context watermark)
            // `gitBranch`: top-level string, `cwd`: top-level string
            if let Some(sid) = v.get("sessionId").and_then(Value::as_str) {
                if !sid.trim().is_empty() && delta.detected_session_id.is_none() {
                    delta.detected_session_id = Some(format!("claude:{}", sid.trim()));
                }
            }
            if let Some(cwd) = v.get("cwd").and_then(Value::as_str) {
                if !cwd.trim().is_empty() && delta.detected_workspace.is_none() {
                    delta.detected_workspace = Some(normalize_workspace_path(cwd));
                }
            }
            if let Some(gb) = v.get("gitBranch").and_then(Value::as_str) {
                if !gb.trim().is_empty() {
                    delta.git_branch = Some(gb.trim().to_string());
                }
            }
            let is_sidechain = v.get("isSidechain").and_then(Value::as_bool) == Some(true);

            // Extract exact Anthropic `message.usage` tokens (both main chain and sidechain count toward real daily billing;
            // only `!is_sidechain` updates the parent session's context window watermark).
            if v.get("type").and_then(Value::as_str) == Some("assistant") {
                let model_opt = v
                    .pointer("/message/model")
                    .and_then(Value::as_str)
                    .filter(|m| !m.trim().is_empty())
                    .map(str::to_string);
                if !is_sidechain {
                    if let Some(ref m) = model_opt {
                        delta.latest_model = Some(m.clone());
                    }
                }
                if let Some(usage) = v.pointer("/message/usage") {
                    let uncached = usage
                        .get("input_tokens")
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                    let cache_write = usage
                        .get("cache_creation_input_tokens")
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                    let cache_read = usage
                        .get("cache_read_input_tokens")
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                    let output = usage
                        .get("output_tokens")
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                    if uncached + cache_write + cache_read + output > 0 {
                        let turn_uid = v
                            .pointer("/message/id")
                            .and_then(Value::as_str)
                            .or_else(|| v.get("uuid").and_then(Value::as_str))
                            .filter(|s| !s.trim().is_empty())
                            .map(|s| format!("claude:{}", s.trim()))
                            .unwrap_or_else(|| format!("claude:off:{}", line_offset));
                        delta.token_turns.push(TokenTurnUsage {
                            turn_uid,
                            model_name: model_opt,
                            uncached_input_tokens: uncached,
                            cache_write_tokens: cache_write,
                            cache_read_tokens: cache_read,
                            output_tokens: output,
                            context_window_tokens: uncached
                                .saturating_add(cache_write)
                                .saturating_add(cache_read),
                            is_estimated: false,
                            updates_main_context: !is_sidechain,
                            is_cumulative_total: false,
                            recorded_at_ms: parse_log_timestamp_ms(v.get("timestamp")),
                        });
                    }
                }
            }

            if is_sidechain {
                continue;
            }

            match v.get("type").and_then(Value::as_str) {
                Some("custom-title") => {
                    if let Some(s) = v
                        .get("customTitle")
                        .or_else(|| v.get("title"))
                        .and_then(Value::as_str)
                    {
                        let clean = scrub_secrets(&truncate_chars(s.trim(), 72));
                        if !clean.is_empty() {
                            delta.summary_title = Some(clean);
                        }
                    }
                }
                Some("agent-name") => {
                    if let Some(s) = v.get("agentName").and_then(Value::as_str) {
                        let clean = scrub_secrets(&truncate_chars(s.trim(), 72));
                        if !clean.is_empty() && delta.summary_title.is_none() {
                            delta.summary_title = Some(clean);
                        }
                    }
                }
                Some("summary") => {
                    if let Some(s) = v.get("summary").and_then(Value::as_str) {
                        let clean = scrub_secrets(&truncate_chars(s.trim(), 72));
                        if !clean.is_empty() {
                            delta.summary_title = Some(clean);
                        }
                    }
                }
                Some("assistant") => {
                    if let Some(content) = v.pointer("/message/content").and_then(Value::as_array) {
                        for block in content {
                            match block.get("type").and_then(Value::as_str) {
                                Some("text") => {
                                    if let Some(txt) = block.get("text").and_then(Value::as_str) {
                                        if let Some(c) = extract_agent_conclusion(txt) {
                                            delta.last_agent_conclusion = Some(c);
                                        }
                                    }
                                }
                                Some("tool_use") => {
                                    if block.get("name").and_then(Value::as_str)
                                        == Some("TodoWrite")
                                    {
                                        if let Some(inp) = block.get("input") {
                                            if let Some(steps) = parse_todo_write_steps(inp) {
                                                delta.latest_steps = Some(steps);
                                            }
                                        }
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                }
                _ => {}
            }
        }

        delta.new_offset = cur_offset;
        Ok(delta)
    }
}
