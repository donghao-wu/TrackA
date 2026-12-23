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

fn is_cursor_config_dir_path(norm_path: &str) -> bool {
    let trimmed = norm_path.trim().trim_end_matches('/');
    trimmed
        .rsplit('/')
        .next()
        .is_some_and(|seg| seg.eq_ignore_ascii_case(".cursor"))
}

fn extract_uuid_from_cursor_transcript_path(tp: &str) -> Option<String> {
    let norm = tp.replace('\\', "/");
    let file_stem = norm
        .rsplit('/')
        .next()?
        .strip_suffix(".jsonl")
        .or_else(|| norm.rsplit('/').next()?.strip_suffix(".json"))?;
    let trimmed = file_stem.trim();
    if trimmed.len() >= 16
        && trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        Some(trimmed.to_string())
    } else {
        None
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

        let transcript_path = j
            .get("transcript_path")
            .or_else(|| j.get("transcriptPath"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        let ws_from_roots = j
            .get("workspace_roots")
            .or_else(|| j.get("workspaceRoots"))
            .and_then(Value::as_array)
            .and_then(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(normalize_workspace_path)
                    .find(|p| !p.is_empty() && !is_cursor_config_dir_path(p))
                    .or_else(|| {
                        arr.first()
                            .and_then(Value::as_str)
                            .map(normalize_workspace_path)
                            .filter(|p| !p.is_empty())
                    })
            });
        let ws_from_fields = j
            .get("workspace")
            .or_else(|| j.get("cwd"))
            .and_then(Value::as_str)
            .map(normalize_workspace_path)
            .filter(|p| !p.is_empty());
        let ws_from_env = envelope
            .cwd
            .as_deref()
            .map(normalize_workspace_path)
            .filter(|p| !p.is_empty());

        // Prefer a real project workspace over Cursor's own `~/.cursor` hooks directory
        let workspace_path = ws_from_roots
            .as_ref()
            .filter(|p| !is_cursor_config_dir_path(p))
            .cloned()
            .or_else(|| {
                ws_from_fields
                    .as_ref()
                    .filter(|p| !is_cursor_config_dir_path(p))
                    .cloned()
            })
            .or_else(|| {
                ws_from_env
                    .as_ref()
                    .filter(|p| !is_cursor_config_dir_path(p))
                    .cloned()
            })
            .or(ws_from_roots)
            .or(ws_from_fields)
            .or(ws_from_env);

        let raw_sid = j
            .get("conversation_id")
            .or_else(|| j.get("conversationId"))
            .or_else(|| j.get("composer_id"))
            .or_else(|| j.get("composerId"))
            .or_else(|| j.get("session_id"))
            .or_else(|| j.get("sessionId"))
            .or_else(|| j.get("chat_id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| {
                transcript_path
                    .as_deref()
                    .and_then(extract_uuid_from_cursor_transcript_path)
            })
            .unwrap_or_else(|| {
                workspace_path
                    .clone()
                    .unwrap_or_else(|| format!("pid-{}", envelope.client_pid))
            });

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
            token_turn: None,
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
                // Cursor 3.34+ `afterAgentResponse` includes exact token counters directly on stdin!
                let uncached = j
                    .get("input_tokens")
                    .or_else(|| j.get("inputTokens"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let out = j
                    .get("output_tokens")
                    .or_else(|| j.get("outputTokens"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let cache_read = j
                    .get("cache_read_tokens")
                    .or_else(|| j.get("cacheReadTokens"))
                    .or_else(|| j.get("cache_read_input_tokens"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let cache_write = j
                    .get("cache_write_tokens")
                    .or_else(|| j.get("cacheWriteTokens"))
                    .or_else(|| j.get("cache_creation_input_tokens"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                if uncached + cache_write + cache_read + out > 0 {
                    let gen_id = j
                        .get("generation_id")
                        .or_else(|| j.get("generationId"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("gen");
                    let ctx_tokens = uncached + cache_write + cache_read;
                    ev.token_turn = Some(TokenTurnUsage {
                        turn_uid: format!("cursor:hook:{}:{}", gen_id, envelope.captured_at_ms),
                        model_name: ev.model_name.clone(),
                        uncached_input_tokens: uncached,
                        cache_write_tokens: cache_write,
                        cache_read_tokens: cache_read,
                        output_tokens: out,
                        context_window_tokens: ctx_tokens,
                        is_estimated: false,
                        updates_main_context: ctx_tokens > 0,
                        is_cumulative_total: false,
                        recorded_at_ms: Some(envelope.captured_at_ms),
                    });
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn cursor_normalize_hook_handles_uri_drive_paths_camelcase_ids_and_transcript_uuid() {
        let adapter = CursorAdapter::new();

        // 1) Leading-slash Windows drive path + camelCase `conversationId` + `.cursor` cwd avoided
        let env1 = RawHookEnvelope {
            agent: AgentKind::Cursor,
            raw_event_name: "beforeSubmitPrompt".to_string(),
            environment: EnvContext::WindowsNative,
            cwd: Some(r"C:\Users\wudon\.cursor".to_string()),
            client_pid: 1234,
            parent_pid: Some(1000),
            agent_pid: Some(1000),
            host_app: Some("powershell.exe".to_string()),
            captured_at_ms: 1_797_087_013_000,
            stdin_truncated: false,
            stdin_json: json!({
                "conversationId": "7e77841c-500c-4fb1-acc4-98aec9cc2b11",
                "workspace_roots": ["/D:/Coding/my_project"],
                "prompt": "帮我重构一下标题解析"
            }),
        };
        let evs1 = adapter.normalize_hook(&env1).unwrap();
        assert_eq!(evs1.len(), 1);
        assert_eq!(evs1[0].session_key, "cursor:7e77841c-500c-4fb1-acc4-98aec9cc2b11");
        assert_eq!(evs1[0].workspace_path.as_deref(), Some("D:/Coding/my_project"));

        // 2) Missing conversation_id falls back to UUID extracted from transcript_path (never `.cursor`!)
        let env2 = RawHookEnvelope {
            agent: AgentKind::Cursor,
            raw_event_name: "postToolUse".to_string(),
            environment: EnvContext::WindowsNative,
            cwd: Some(r"C:\Users\wudon\.cursor".to_string()),
            client_pid: 1235,
            parent_pid: Some(1000),
            agent_pid: Some(1000),
            host_app: Some("Cursor.exe".to_string()),
            captured_at_ms: 1_797_087_020_000,
            stdin_truncated: false,
            stdin_json: json!({
                "workspace_roots": ["/c:/Users/wudon/.cursor"],
                "cwd": "D:\\Coding\\my_project",
                "transcript_path": "c:\\Users\\wudon\\.cursor\\projects\\d-Coding\\agent-transcripts\\eaef56a6-e9bf-4259-9ed4-f093d558c913\\eaef56a6-e9bf-4259-9ed4-f093d558c913.jsonl",
                "tool_name": "ReadFile"
            }),
        };
        let evs2 = adapter.normalize_hook(&env2).unwrap();
        assert_eq!(evs2[0].session_key, "cursor:eaef56a6-e9bf-4259-9ed4-f093d558c913");
        assert_eq!(evs2[0].workspace_path.as_deref(), Some("D:/Coding/my_project"));
        assert_eq!(evs2[0].tool_summary.as_deref(), Some("ReadFile"));

        // 3) Cursor 3.34+ `afterAgentResponse` extracts exact non-estimated token usage
        let env3 = RawHookEnvelope {
            agent: AgentKind::Cursor,
            raw_event_name: "afterAgentResponse".to_string(),
            environment: EnvContext::WindowsNative,
            cwd: Some(r"C:\Users\wudon\.cursor".to_string()),
            client_pid: 1236,
            parent_pid: Some(1000),
            agent_pid: Some(1000),
            host_app: Some("Cursor.exe".to_string()),
            captured_at_ms: 1_797_087_030_000,
            stdin_truncated: false,
            stdin_json: json!({
                "conversation_id": "7e77841c-500c-4fb1-acc4-98aec9cc2b11",
                "generation_id": "gen-abc",
                "model": "claude-opus-5-5",
                "text": "已完成重构并验证通过。",
                "input_tokens": 12400,
                "output_tokens": 850,
                "cache_read_tokens": 38000,
                "cache_write_tokens": 2100
            }),
        };
        let evs3 = adapter.normalize_hook(&env3).unwrap();
        let tok = evs3[0].token_turn.as_ref().expect("exact Cursor hook token_turn");
        assert!(!tok.is_estimated);
        assert_eq!(tok.uncached_input_tokens, 12400);
        assert_eq!(tok.output_tokens, 850);
        assert_eq!(tok.cache_read_tokens, 38000);
        assert_eq!(tok.cache_write_tokens, 2100);
        assert_eq!(tok.context_window_tokens, 52500);
    }
}
