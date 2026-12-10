use crate::cleaner::{
    extract_agent_conclusion, is_safe_transcript_path, normalize_workspace_path,
    parse_log_timestamp_ms, scrub_secrets, truncate_chars,
};
use crate::installer::{
    antigravity_hooks_path, install_antigravity_hooks, is_antigravity_hooks_installed,
    uninstall_antigravity_hooks,
};
use crate::{AdapterError, AgentAdapter, DetectReport, NormalizedEvent, TranscriptDelta};
use serde_json::Value;
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use tracka_protocol::{
    tracka_data_dir, AgentKind, EnvContext, RawHookEnvelope, SessionStatus, StepItem,
    TokenTurnUsage,
};

pub struct AntigravityAdapter {
    home_override: Option<PathBuf>,
    backup_override: Option<PathBuf>,
}

impl Default for AntigravityAdapter {
    fn default() -> Self {
        Self::new()
    }
}

impl AntigravityAdapter {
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

    fn resolve_home(&self) -> Result<PathBuf, AdapterError> {
        if let Some(ref h) = self.home_override {
            return Ok(h.clone());
        }
        std::env::var_os("USERPROFILE")
            .or_else(|| std::env::var_os("HOME"))
            .map(PathBuf::from)
            .ok_or_else(|| {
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

fn parse_agy_steps(args: &Value) -> Option<Vec<StepItem>> {
    let steps = args.get("steps")?.as_array()?;
    let mut out = Vec::with_capacity(steps.len());
    for item in steps {
        let title = item.get("title").and_then(Value::as_str)?.trim();
        if title.is_empty() {
            continue;
        }
        let status = item
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("pending")
            .to_string();
        out.push(StepItem {
            title: scrub_secrets(&truncate_chars(title, 64)),
            status,
        });
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

fn extract_agy_question(args: &Value) -> Option<String> {
    let first_q = args
        .get("questions")?
        .as_array()?
        .first()?
        .get("question")?
        .as_str()?;
    Some(scrub_secrets(&truncate_chars(first_q, 96)))
}

impl AgentAdapter for AntigravityAdapter {
    fn kind(&self) -> AgentKind {
        AgentKind::Antigravity
    }

    fn detect(&self, env: &EnvContext) -> Result<DetectReport, AdapterError> {
        let home = self.resolve_home()?;
        // Distinguish Antigravity (`~/.gemini/antigravity`) from Gemini CLI (`~/.gemini/tmp`)
        let agy_dir = home.join(".gemini").join("antigravity");
        let hooks_path = antigravity_hooks_path(&home);
        let mut installed = agy_dir.exists() || hooks_path.exists();
        #[cfg(target_os = "macos")]
        if !installed && self.home_override.is_none() {
            installed = Path::new("/Applications/Antigravity.app").exists()
                || home.join("Applications").join("Antigravity.app").exists();
        }
        Ok(DetectReport {
            agent: AgentKind::Antigravity,
            environment: env.clone(),
            installed,
            hooks_configured: is_antigravity_hooks_installed(&home),
            config_path: Some(hooks_path),
        })
    }

    fn install_hooks(
        &self,
        _env: &EnvContext,
        hook_binary: &Path,
    ) -> Result<Option<PathBuf>, AdapterError> {
        let home = self.resolve_home()?;
        install_antigravity_hooks(&home, &self.resolve_backup_dir(), hook_binary)
    }

    fn uninstall_hooks(&self, _env: &EnvContext) -> Result<(), AdapterError> {
        let home = self.resolve_home()?;
        uninstall_antigravity_hooks(&home)
    }

    fn normalize_hook(
        &self,
        envelope: &RawHookEnvelope,
    ) -> Result<Vec<NormalizedEvent>, AdapterError> {
        let j = &envelope.stdin_json;
        let conv_id = j
            .get("conversationId")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("pid-{}", envelope.client_pid));

        let parent_key = j
            .get("parentConversationId")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(|p| format!("antigravity:{}", p));

        let workspace_path = j
            .get("workspacePaths")
            .and_then(Value::as_array)
            .and_then(|arr| arr.first())
            .and_then(Value::as_str)
            .or_else(|| j.get("cwd").and_then(Value::as_str))
            .or(envelope.cwd.as_deref())
            .map(normalize_workspace_path);

        let transcript_path = j
            .get("transcriptPath")
            .and_then(Value::as_str)
            .map(str::to_string);

        let model_name = j
            .get("modelName")
            .and_then(Value::as_str)
            .map(str::to_string);

        let is_child = parent_key.is_some();

        let mut ev = NormalizedEvent {
            session_key: format!("antigravity:{}", conv_id),
            parent_session_key: parent_key,
            agent: AgentKind::Antigravity,
            environment: envelope.environment.clone(),
            agent_pid: envelope.agent_pid,
            host_app: envelope.host_app.clone().or_else(|| {
                Some(if cfg!(windows) {
                    "Antigravity.exe".to_string()
                } else {
                    "Antigravity".to_string()
                })
            }),
            workspace_path,
            transcript_path,
            model_name,
            status_transition: None,
            approval_confidence: None,
            risk_level: None,
            status_reason: None,
            prompt_text: j
                .get("lastUserInput")
                .and_then(Value::as_str)
                .map(str::to_string),
            native_summary_title: None,
            current_focus: None,
            steps_update: None,
            modified_file: None,
            tool_summary: None,
            increment_tool_count: false,
            agent_conclusion: None,
            subagent_delta: 0,
            is_subagent_only: is_child,
            is_session_end: false,
            is_new_turn: false,
            timestamp_ms: envelope.captured_at_ms,
        };

        match envelope.raw_event_name.as_str() {
            "SessionStart" => {
                // Idle until PreInvocation actually starts an agent turn
                ev.status_transition = Some(SessionStatus::Idle);
                if is_child {
                    ev.subagent_delta = 1;
                }
            }
            "PreInvocation" => {
                ev.status_transition = Some(SessionStatus::Running);
                let inv_num = j.get("invocationNum").and_then(Value::as_i64).unwrap_or(1);
                if inv_num <= 1 {
                    ev.is_new_turn = true;
                }
            }
            "PostToolUse" => {
                ev.increment_tool_count = true;
                ev.status_transition = Some(SessionStatus::Running);
                if let Some(tc) = j.get("toolCall") {
                    let name = tc.get("name").and_then(Value::as_str).unwrap_or("");
                    let args = tc.get("args").unwrap_or(&Value::Null);

                    match name {
                        "update_steps" => {
                            ev.steps_update = parse_agy_steps(args);
                        }
                        "update_focus" => {
                            if let Some(f) = args.get("focus").and_then(Value::as_str) {
                                ev.current_focus = Some(scrub_secrets(&truncate_chars(f, 80)));
                            }
                        }
                        "ask_question" => {
                            // PostToolUse fires AFTER the user already answered `ask_question`!
                            // So the agent is resuming `Running` (WaitingInput is detected via pending transcript entry).
                            ev.status_transition = Some(SessionStatus::Running);
                            ev.tool_summary = Some("用户已回复澄清问题".to_string());
                        }
                        "write_file" | "edit_file" => {
                            if let Some(p) = args.get("Path").and_then(Value::as_str) {
                                let norm = p.replace('\\', "/");
                                // Ignore internal scratch/artifact paths outside project workspace
                                if !norm.contains("/.gemini/antigravity/brain/") {
                                    ev.modified_file = Some(norm);
                                }
                            }
                            ev.tool_summary = Some(format!(
                                "{}: {}",
                                name,
                                args.get("Path").and_then(Value::as_str).unwrap_or("")
                            ));
                        }
                        "run_command" => {
                            let summary = args
                                .get("toolSummary")
                                .or_else(|| args.get("CommandLine"))
                                .and_then(Value::as_str)
                                .unwrap_or("run_command");
                            ev.tool_summary =
                                Some(scrub_secrets(&truncate_chars(summary, 96)));
                        }
                        _ if !name.is_empty() => {
                            ev.tool_summary = Some(name.to_string());
                        }
                        _ => {}
                    }
                }
            }
            "PostInvocation" => {
                ev.status_transition = Some(SessionStatus::Running);
            }
            "Stop" => {
                if is_child {
                    ev.subagent_delta = -1;
                }
                let reason = j
                    .get("terminationReason")
                    .and_then(Value::as_str)
                    .unwrap_or("NO_TOOL_CALL");
                match reason {
                    "ERROR" | "MAX_TOKEN_BUDGET_EXCEEDED" => {
                        ev.status_transition = Some(SessionStatus::Error);
                        let err = j
                            .get("error")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .unwrap_or(reason);
                        ev.status_reason = Some(scrub_secrets(&truncate_chars(err, 96)));
                    }
                    "USER_CANCELED" => {
                        ev.status_transition = Some(SessionStatus::Completed);
                        ev.status_reason = Some("已手动停止".to_string());
                    }
                    _ => {
                        ev.status_transition = Some(SessionStatus::Completed);
                        ev.status_reason = Some("本轮执行已完成".to_string());
                    }
                }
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

            // Empirically verified Antigravity `transcript.jsonl` schema:
            // - `type == "PLANNER_RESPONSE"`:
            //     - `step_index`, `created_at`, `model`, `input_tokens` (uncached!), `cache_read_tokens`, `output_tokens`
            //     - `content` (string): assistant final/intermediate text reply
            //     - `tool_calls`: array of `{ "name": "...", "args": { ... } }`
            // - `type == "GENERIC"` / `"USER_INPUT"`: tool completion or user reply clears pending question
            match v.get("type").and_then(Value::as_str) {
                Some("PLANNER_RESPONSE") => {
                    let model_opt = v
                        .get("model")
                        .and_then(Value::as_str)
                        .filter(|m| !m.trim().is_empty())
                        .map(str::to_string);
                    if let Some(ref m) = model_opt {
                        delta.latest_model = Some(m.clone());
                    }
                    let uncached = v.get("input_tokens").and_then(Value::as_u64).unwrap_or(0);
                    let cache_read = v
                        .get("cache_read_tokens")
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                    let output = v.get("output_tokens").and_then(Value::as_u64).unwrap_or(0);
                    if uncached + cache_read + output > 0 {
                        let turn_uid = v
                            .get("step_index")
                            .and_then(Value::as_u64)
                            .map(|idx| format!("agy:step:{}", idx))
                            .unwrap_or_else(|| format!("agy:off:{}", line_offset));
                        delta.token_turns.push(TokenTurnUsage {
                            turn_uid,
                            model_name: model_opt,
                            uncached_input_tokens: uncached,
                            cache_write_tokens: 0,
                            cache_read_tokens: cache_read,
                            output_tokens: output,
                            context_window_tokens: uncached.saturating_add(cache_read),
                            is_estimated: false,
                            updates_main_context: true,
                            is_cumulative_total: false,
                            recorded_at_ms: parse_log_timestamp_ms(v.get("created_at")),
                        });
                    }
                    if let Some(content) = v.get("content").and_then(Value::as_str) {
                        if let Some(c) = extract_agent_conclusion(content) {
                            delta.last_agent_conclusion = Some(c);
                        }
                    }
                    if let Some(tcs) = v.get("tool_calls").and_then(Value::as_array) {
                        for tc in tcs {
                            let name = tc.get("name").and_then(Value::as_str).unwrap_or("");
                            let args = tc.get("args").unwrap_or(&Value::Null);
                            match name {
                                "update_steps" => {
                                    if let Some(steps) = parse_agy_steps(args) {
                                        delta.latest_steps = Some(steps);
                                    }
                                }
                                "update_focus" => {
                                    if let Some(f) = args.get("focus").and_then(Value::as_str) {
                                        delta.current_focus =
                                            Some(scrub_secrets(&truncate_chars(f, 80)));
                                    }
                                }
                                "ask_question" => {
                                    delta.pending_question = extract_agy_question(args)
                                        .or_else(|| Some("等待你选择问题答案".to_string()));
                                }
                                _ => {}
                            }
                        }
                    }
                }
                Some("GENERIC") | Some("USER_INPUT") => {
                    // Subsequent tool response or user turn clears any earlier pending question in this batch
                    delta.pending_question = None;
                }
                _ => {}
            }
        }

        delta.new_offset = cur_offset;
        Ok(delta)
    }
}
