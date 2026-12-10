use crate::cleaner::{
    extract_agent_conclusion, is_safe_transcript_path, normalize_workspace_path,
    parse_log_timestamp_ms, scrub_secrets, truncate_chars,
};
use crate::installer::{
    cursor_hooks_path, install_cursor_hooks, is_cursor_hooks_installed, uninstall_cursor_hooks,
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

pub struct CursorAdapter {
    home_override: Option<PathBuf>,
    backup_override: Option<PathBuf>,
}

impl Default for CursorAdapter {
    fn default() -> Self {
        Self::new()
    }
}

impl CursorAdapter {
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

impl AgentAdapter for CursorAdapter {
    fn kind(&self) -> AgentKind {
        AgentKind::Cursor
    }

    fn detect(&self, env: &EnvContext) -> Result<DetectReport, AdapterError> {
        let home = self.resolve_home()?;
        let cursor_dir = home.join(".cursor");
        let cfg = cursor_hooks_path(&home);
        #[allow(unused_mut)]
        let mut installed = cursor_dir.exists();
        #[cfg(target_os = "macos")]
        if !installed && self.home_override.is_none() {
            installed = Path::new("/Applications/Cursor.app").exists()
                || home.join("Applications").join("Cursor.app").exists();
        }
        Ok(DetectReport {
            agent: AgentKind::Cursor,
            environment: env.clone(),
            installed,
            hooks_configured: is_cursor_hooks_installed(&home),
            config_path: Some(cfg),
        })
    }

    fn install_hooks(
        &self,
        _env: &EnvContext,
        hook_binary: &Path,
    ) -> Result<Option<PathBuf>, AdapterError> {
        let home = self.resolve_home()?;
        install_cursor_hooks(&home, &self.resolve_backup_dir(), hook_binary)
    }

    fn uninstall_hooks(&self, _env: &EnvContext) -> Result<(), AdapterError> {
        let home = self.resolve_home()?;
        uninstall_cursor_hooks(&home)
    }

    fn normalize_hook(
        &self,
        envelope: &RawHookEnvelope,
    ) -> Result<Vec<NormalizedEvent>, AdapterError> {
        let j = &envelope.stdin_json;

        let workspace_path = j
            .get("workspace_roots")
            .and_then(Value::as_array)
            .and_then(|arr| arr.first())
            .and_then(Value::as_str)
            .or_else(|| j.get("workspace").and_then(Value::as_str))
            .or_else(|| j.get("cwd").and_then(Value::as_str))
            .or(envelope.cwd.as_deref())
            .map(normalize_workspace_path);

        let raw_sid = j
            .get("conversation_id")
            .or_else(|| j.get("composer_id"))
            .or_else(|| j.get("session_id"))
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| {
                workspace_path
                    .clone()
                    .unwrap_or_else(|| format!("pid-{}", envelope.client_pid))
            });

        let transcript_path = j
            .get("transcript_path")
            .and_then(Value::as_str)
            .map(str::to_string);

        let model_name = j.get("model").and_then(Value::as_str).map(str::to_string);

        let mut ev = NormalizedEvent {
            session_key: format!("cursor:{}", raw_sid),
            parent_session_key: None,
            agent: AgentKind::Cursor,
            environment: envelope.environment.clone(),
            agent_pid: envelope.agent_pid,
            host_app: envelope.host_app.clone().or_else(|| {
                Some(if cfg!(windows) {
                    "Cursor.exe".to_string()
                } else {
                    "Cursor".to_string()
                })
            }),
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
            subagent_delta: 0,
            is_subagent_only: false,
            is_session_end: false,
            is_new_turn: false,
            timestamp_ms: envelope.captured_at_ms,
        };

        match envelope.raw_event_name.as_str() {
            "sessionStart" => {
                // Idle until user submits first prompt
                ev.status_transition = Some(SessionStatus::Idle);
            }
            "beforeSubmitPrompt" => {
                ev.status_transition = Some(SessionStatus::Running);
                ev.is_new_turn = true;
                ev.prompt_text = j.get("prompt").and_then(Value::as_str).map(str::to_string);
            }
            "postToolUse" => {
                ev.status_transition = Some(SessionStatus::Running);
                ev.increment_tool_count = true;
                let tool = j
                    .get("tool_name")
                    .or_else(|| j.get("tool"))
                    .and_then(Value::as_str)
                    .unwrap_or("tool");
                ev.tool_summary = Some(scrub_secrets(&truncate_chars(tool, 80)));
            }
            "postToolUseFailure" => {
                ev.status_transition = Some(SessionStatus::Running);
                ev.increment_tool_count = true;
                let err = j
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("tool failure");
                ev.tool_summary = Some(scrub_secrets(&truncate_chars(err, 96)));
            }
            "afterFileEdit" => {
                ev.status_transition = Some(SessionStatus::Running);
                ev.increment_tool_count = true;
                if let Some(fp) = j
                    .get("file_path")
                    .or_else(|| j.get("path"))
                    .and_then(Value::as_str)
                {
                    let norm = fp.replace('\\', "/");
                    ev.tool_summary = Some(format!("Edited {}", norm));
                    ev.modified_file = Some(norm);
                }
            }
            "subagentStart" => {
                ev.subagent_delta = 1;
                ev.is_subagent_only = true;
            }
            "subagentStop" => {
                ev.subagent_delta = -1;
                ev.is_subagent_only = true;
            }
            "afterAgentResponse" => {
                if let Some(txt) = j
                    .get("text")
                    .or_else(|| j.get("response"))
                    .and_then(Value::as_str)
                {
                    ev.agent_conclusion = extract_agent_conclusion(txt);
                }
            }
            "stop" => {
                let stop_status = j
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or("completed");
                if stop_status.eq_ignore_ascii_case("error") {
                    ev.status_transition = Some(SessionStatus::Error);
                    ev.status_reason = Some("Cursor Agent 执行异常停止".to_string());
                } else {
                    ev.status_transition = Some(SessionStatus::Completed);
                    ev.status_reason = Some("Cursor Agent 已完成当前轮次".to_string());
                }
                if let Some(txt) = j
                    .get("text")
                    .or_else(|| j.get("response"))
                    .and_then(Value::as_str)
                {
                    ev.agent_conclusion = extract_agent_conclusion(txt);
                }
            }
            "sessionEnd" => {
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

        // Empirically verified `~/.cursor/projects/*/agent-transcripts/*.jsonl` schema:
        // `{"role": "assistant"|"user", "message": {"content": [{"type": "text", "text": "..."}, {"type": "tool_use", "name": "...", "input": {...}}]}}`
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

            if v.get("role").and_then(Value::as_str) == Some("assistant") {
                if let Some(usage) = v.pointer("/message/usage") {
                    let uncached = usage.get("input_tokens").and_then(Value::as_u64).unwrap_or(0);
                    let cache_write = usage
                        .get("cache_creation_input_tokens")
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                    let cache_read = usage
                        .get("cache_read_input_tokens")
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                    let out = usage.get("output_tokens").and_then(Value::as_u64).unwrap_or(0);
                    if uncached + cache_write + cache_read + out > 0 {
                        delta.token_turns.push(TokenTurnUsage {
                            turn_uid: format!("cursor:off:{}", line_offset),
                            model_name: v
                                .pointer("/message/model")
                                .and_then(Value::as_str)
                                .map(str::to_string),
                            uncached_input_tokens: uncached,
                            cache_write_tokens: cache_write,
                            cache_read_tokens: cache_read,
                            output_tokens: out,
                            context_window_tokens: uncached + cache_write + cache_read,
                            is_estimated: false,
                            updates_main_context: true,
                            is_cumulative_total: false,
                            recorded_at_ms: parse_log_timestamp_ms(v.get("timestamp")),
                        });
                    }
                } else {
                    // Heuristic byte-based fallback when Cursor transcript omits raw `usage` object
                    let approx_out = ((trimmed.len() as u64) / 4).max(16);
                    delta.token_turns.push(TokenTurnUsage {
                        turn_uid: format!("cursor:est:{}", line_offset),
                        model_name: None,
                        uncached_input_tokens: approx_out / 2,
                        cache_write_tokens: 0,
                        cache_read_tokens: 0,
                        output_tokens: approx_out,
                        context_window_tokens: 0,
                        is_estimated: true,
                        updates_main_context: false,
                        is_cumulative_total: false,
                        recorded_at_ms: parse_log_timestamp_ms(v.get("timestamp")),
                    });
                }
                if let Some(blocks) = v.pointer("/message/content").and_then(Value::as_array) {
                    for block in blocks {
                        match block.get("type").and_then(Value::as_str) {
                            Some("text") => {
                                if let Some(txt) = block.get("text").and_then(Value::as_str) {
                                    if let Some(c) = extract_agent_conclusion(txt) {
                                        delta.last_agent_conclusion = Some(c);
                                    }
                                }
                            }
                            Some("tool_use") => {
                                let name = block.get("name").and_then(Value::as_str).unwrap_or("");
                                if name.eq_ignore_ascii_case("TodoWrite")
                                    || name.eq_ignore_ascii_case("todo_write")
                                {
                                    if let Some(todos) =
                                        block.pointer("/input/todos").and_then(Value::as_array)
                                    {
                                        let steps: Vec<StepItem> = todos
                                            .iter()
                                            .filter_map(|t| {
                                                let title = t
                                                    .get("content")
                                                    .or_else(|| t.get("title"))
                                                    .and_then(Value::as_str)?
                                                    .trim();
                                                if title.is_empty() {
                                                    return None;
                                                }
                                                let st = t
                                                    .get("status")
                                                    .and_then(Value::as_str)
                                                    .unwrap_or("pending");
                                                let norm = match st {
                                                    "completed" | "done" => "done",
                                                    "in_progress" => "in_progress",
                                                    _ => "pending",
                                                };
                                                Some(StepItem {
                                                    title: scrub_secrets(&truncate_chars(title, 64)),
                                                    status: norm.to_string(),
                                                })
                                            })
                                            .collect();
                                        if !steps.is_empty() {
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
        }

        delta.new_offset = cur_offset;
        Ok(delta)
    }
}
