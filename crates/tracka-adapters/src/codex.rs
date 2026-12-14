use crate::cleaner::{
    extract_agent_conclusion, is_safe_transcript_path, normalize_workspace_path,
    parse_log_timestamp_ms, scrub_secrets, truncate_chars,
};
use crate::installer::{
    codex_config_path, install_codex_hooks_for_env, is_codex_hooks_installed, uninstall_codex_hooks,
};
use crate::wsl::resolve_home_for_env;
use crate::{AdapterError, AgentAdapter, DetectReport, NormalizedEvent, TranscriptDelta};
use serde_json::Value;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use tracka_protocol::{
    tracka_data_dir, AgentKind, ApprovalConfidence, EnvContext, RawHookEnvelope, SessionStatus,
    StepItem, TokenTurnUsage,
};

pub struct CodexAdapter {
    home_override: Option<PathBuf>,
    backup_override: Option<PathBuf>,
}

impl Default for CodexAdapter {
    fn default() -> Self {
        Self::new()
    }
}

impl CodexAdapter {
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

/// Best-effort lookup of `<home>/.codex/sessions/**/rollout-*-<thread_id>.jsonl` when a Codex
/// `notify` payload omits `transcript_path`. Walks at most recent date folders (`YYYY/MM/DD`).
fn find_codex_rollout_file(home_dir: &Path, thread_id: &str) -> Option<PathBuf> {
    if thread_id.len() < 8
        || thread_id.contains('/')
        || thread_id.contains('\\')
        || thread_id.contains("..")
    {
        return None;
    }
    let sessions_root = home_dir.join(".codex").join("sessions");
    if !sessions_root.is_dir() {
        return None;
    }
    let suffix = format!("-{}.jsonl", thread_id);
    let mut stack = vec![sessions_root];
    let mut visited_dirs = 0usize;
    while let Some(dir) = stack.pop() {
        visited_dirs += 1;
        if visited_dirs > 128 {
            break;
        }
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        let mut subdirs = Vec::new();
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                subdirs.push(p);
            } else if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                if name.ends_with(&suffix) {
                    return Some(p);
                }
            }
        }
        // Sort ascending so popping checks most recent year/month/day folders first
        subdirs.sort();
        stack.extend(subdirs);
    }
    None
}

fn extract_content_blocks_text(content: &Value) -> Option<String> {
    if let Some(s) = content.as_str() {
        let t = s.trim();
        return if t.is_empty() {
            None
        } else {
            Some(t.to_string())
        };
    }
    let arr = content.as_array()?;
    let mut parts = Vec::new();
    for item in arr {
        if let Some(txt) = item.get("text").and_then(Value::as_str) {
            let t = txt.trim();
            if !t.is_empty() {
                parts.push(t);
            }
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("\n"))
    }
}

fn parse_codex_todo_items(items: &Value) -> Option<Vec<StepItem>> {
    let arr = items.as_array()?;
    let mut out = Vec::with_capacity(arr.len());
    for it in arr {
        let title = it
            .get("text")
            .or_else(|| it.get("title"))
            .or_else(|| it.get("step"))
            .and_then(Value::as_str)?
            .trim();
        if title.is_empty() {
            continue;
        }
        let status = if it.get("completed").and_then(Value::as_bool) == Some(true) {
            "done"
        } else {
            match it.get("status").and_then(Value::as_str).unwrap_or("pending") {
                "completed" | "done" => "done",
                "in_progress" => "in_progress",
                _ => "pending",
            }
        };
        out.push(StepItem {
            title: scrub_secrets(&truncate_chars(title, 64)),
            status: status.to_string(),
        });
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

impl AgentAdapter for CodexAdapter {
    fn kind(&self) -> AgentKind {
        AgentKind::CodexCli
    }

    fn detect(&self, env: &EnvContext) -> Result<DetectReport, AdapterError> {
        let home = self.resolve_home(env)?;
        let codex_dir = home.join(".codex");
        let cfg = codex_config_path(&home);
        #[allow(unused_mut)]
        let mut installed = codex_dir.exists() || cfg.exists();
        #[cfg(target_os = "macos")]
        if !installed && self.home_override.is_none() && !matches!(env, EnvContext::Wsl { .. }) {
            installed = home.join(".local").join("bin").join("codex").is_file()
                || Path::new("/opt/homebrew/bin/codex").is_file()
                || Path::new("/usr/local/bin/codex").is_file()
                || Path::new("/Applications/Codex.app").exists();
        }
        Ok(DetectReport {
            agent: AgentKind::CodexCli,
            environment: env.clone(),
            installed,
            hooks_configured: is_codex_hooks_installed(&home),
            config_path: Some(cfg),
        })
    }

    fn install_hooks(
        &self,
        env: &EnvContext,
        hook_binary: &Path,
    ) -> Result<Option<PathBuf>, AdapterError> {
        let home = self.resolve_home(env)?;
        install_codex_hooks_for_env(&home, &self.resolve_backup_dir(), hook_binary, env)
    }

    fn uninstall_hooks(&self, env: &EnvContext) -> Result<(), AdapterError> {
        let home = self.resolve_home(env)?;
        uninstall_codex_hooks(&home)
    }

    fn normalize_hook(
        &self,
        envelope: &RawHookEnvelope,
    ) -> Result<Vec<NormalizedEvent>, AdapterError> {
        let j = &envelope.stdin_json;

        // Verified Codex `notify` JSON payload uses kebab-case (`thread-id`, `input-messages`,
        // `last-assistant-message`, `type: "agent-turn-complete"`), while Codex `hooks.json`
        // uses snake_case (`session_id`, `transcript_path`, `hook_event_name`, `model`).
        let raw_sid = j
            .get("thread-id")
            .or_else(|| j.get("thread_id"))
            .or_else(|| j.get("session_id"))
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

        let session_key = format!("codex:{}", raw_sid);
        let workspace_path = j
            .get("cwd")
            .and_then(Value::as_str)
            .or(envelope.cwd.as_deref())
            .map(normalize_workspace_path);

        let mut transcript_path = j
            .get("transcript_path")
            .or_else(|| j.get("transcript-path"))
            .and_then(Value::as_str)
            .map(str::to_string);

        if transcript_path.is_none() {
            if let Ok(home) = self.resolve_home(&envelope.environment) {
                if let Some(found) = find_codex_rollout_file(&home, &raw_sid) {
                    transcript_path = Some(found.to_string_lossy().into_owned());
                }
            }
        }

        let model_name = j.get("model").and_then(Value::as_str).map(str::to_string);

        let mut ev = NormalizedEvent {
            session_key,
            parent_session_key: None,
            agent: AgentKind::CodexCli,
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

        let payload_type = j
            .get("type")
            .or_else(|| j.get("hook_event_name"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let event_key = if envelope.raw_event_name.eq_ignore_ascii_case("notify")
            && !payload_type.is_empty()
        {
            payload_type
        } else {
            envelope.raw_event_name.as_str()
        };

        // Extract prompt from `input-messages` (Codex notify) or `prompt` (hooks.json)
        if let Some(inputs) = j.get("input-messages").and_then(Value::as_array) {
            for msg in inputs.iter().rev() {
                if let Some(s) = msg.as_str() {
                    if !s.trim().is_empty() {
                        ev.prompt_text = Some(s.to_string());
                        break;
                    }
                }
            }
        } else if let Some(p) = j.get("prompt").and_then(Value::as_str) {
            ev.prompt_text = Some(p.to_string());
        }

        match event_key {
            "agent-turn-complete" | "notify" | "Stop" => {
                ev.status_transition = Some(SessionStatus::Completed);
                ev.status_reason = Some("Codex 本轮任务已完成".to_string());
                if let Some(last_msg) = j
                    .get("last-assistant-message")
                    .or_else(|| j.get("last_assistant_message"))
                    .or_else(|| j.get("last_agent_message"))
                    .and_then(Value::as_str)
                {
                    ev.agent_conclusion = extract_agent_conclusion(last_msg);
                }
            }
            "SessionStart" => {
                ev.status_transition = Some(SessionStatus::Idle);
            }
            "UserPromptSubmit" => {
                ev.status_transition = Some(SessionStatus::Running);
                ev.is_new_turn = true;
            }
            "PostToolUse" => {
                ev.status_transition = Some(SessionStatus::Running);
                ev.increment_tool_count = true;
                if let Some(tn) = j.get("tool_name").and_then(Value::as_str) {
                    ev.tool_summary = Some(scrub_secrets(&truncate_chars(tn, 80)));
                }
            }
            "PermissionRequest" | "approval-requested" => {
                ev.status_transition = Some(SessionStatus::WaitingApproval);
                ev.approval_confidence = Some(ApprovalConfidence::Confirmed);
                let tool_name = j.get("tool_name").and_then(Value::as_str);
                let msg_raw = j
                    .get("message")
                    .or_else(|| j.get("command"))
                    .and_then(Value::as_str);
                ev.risk_level = Some(crate::risk::classify_approval_risk(
                    tool_name,
                    j.get("tool_input").unwrap_or(j),
                    msg_raw,
                ));
                let msg = msg_raw.unwrap_or("Codex 正在等待审批确认");
                ev.status_reason = Some(scrub_secrets(&truncate_chars(msg, 96)));
            }
            "Interrupt" => {
                ev.status_transition = Some(SessionStatus::WaitingInput);
                ev.approval_confidence = Some(ApprovalConfidence::Confirmed);
                ev.status_reason = Some("任务已中断，等待下一步指令".to_string());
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
        let mut stream_model: Option<String> = None;
        let mut prev_cum: Option<(u64, u64, u64)> = None;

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

            let payload = v.get("payload").unwrap_or(&Value::Null);
            match v.get("type").and_then(Value::as_str) {
                // Empirically verified on `~/.codex/sessions/2026/.../rollout-*.jsonl`:
                // `session_meta` / `turn_context` carry `payload.cwd`, `payload.model`, `payload.git.branch`
                Some("session_meta" | "turn_context") => {
                    if let Some(sid) = payload.get("id").and_then(Value::as_str) {
                        if !sid.trim().is_empty() && delta.detected_session_id.is_none() {
                            delta.detected_session_id = Some(format!("codex:{}", sid.trim()));
                        }
                    }
                    if let Some(cwd) = payload.get("cwd").and_then(Value::as_str) {
                        if !cwd.trim().is_empty() && delta.detected_workspace.is_none() {
                            delta.detected_workspace = Some(normalize_workspace_path(cwd));
                        }
                    }
                    if let Some(m) = payload.get("model").and_then(Value::as_str) {
                        if !m.trim().is_empty() {
                            stream_model = Some(m.trim().to_string());
                            delta.latest_model = stream_model.clone();
                        }
                    }
                    if let Some(br) = payload.pointer("/git/branch").and_then(Value::as_str) {
                        if !br.trim().is_empty() {
                            delta.git_branch = Some(br.trim().to_string());
                        }
                    }
                }
                // `event_msg`: `token_count`, `task_complete`, `item_completed` (`AgentMessage`, `todo_list`)
                Some("event_msg") => match payload.get("type").and_then(Value::as_str) {
                    Some("token_count") => {
                        if let Some(info) = payload.get("info") {
                            let total_obj = info.get("total_token_usage");
                            let last_obj = info.get("last_token_usage");
                            let cum_in = total_obj
                                .and_then(|t| t.get("input_tokens"))
                                .and_then(Value::as_u64)
                                .unwrap_or(0);
                            let cum_cached = total_obj
                                .and_then(|t| t.get("cached_input_tokens"))
                                .and_then(Value::as_u64)
                                .unwrap_or(0)
                                .min(cum_in);
                            let cum_out = total_obj
                                .and_then(|t| t.get("output_tokens"))
                                .and_then(Value::as_u64)
                                .unwrap_or(0);
                            let cum_tot = total_obj
                                .and_then(|t| t.get("total_tokens"))
                                .and_then(Value::as_u64)
                                .unwrap_or(cum_in + cum_out);

                            // Skip duplicate heartbeat snapshots with identical cumulative total
                            if let Some((pi, pc, po)) = prev_cum {
                                if (cum_in, cum_cached, cum_out) == (pi, pc, po) && cum_tot > 0 {
                                    continue;
                                }
                            }

                            let (turn_in, turn_cached, turn_out, is_cum_snapshot) =
                                if let Some(last) = last_obj {
                                    let li = last
                                        .get("input_tokens")
                                        .and_then(Value::as_u64)
                                        .unwrap_or(0);
                                    let lc = last
                                        .get("cached_input_tokens")
                                        .and_then(Value::as_u64)
                                        .unwrap_or(0)
                                        .min(li);
                                    let lo = last
                                        .get("output_tokens")
                                        .and_then(Value::as_u64)
                                        .unwrap_or(0);
                                    (li, lc, lo, false)
                                } else {
                                    // Legacy Codex build without `last_token_usage`: emit exact cumulative totals
                                    // with `is_cumulative_total: true` so SQLite computes restart/chunk-safe deltas
                                    // against prior ledger sum (AUD-03)!
                                    (cum_in, cum_cached, cum_out, true)
                                };

                            if cum_tot > 0 {
                                prev_cum = Some((cum_in, cum_cached, cum_out));
                            }

                            let uncached = turn_in.saturating_sub(turn_cached);
                            if uncached + turn_cached + turn_out > 0 {
                                let turn_uid = if cum_tot > 0 {
                                    format!("codex:tot:{}", cum_tot)
                                } else {
                                    format!("codex:off:{}", line_offset)
                                };
                                delta.token_turns.push(TokenTurnUsage {
                                    turn_uid,
                                    model_name: stream_model.clone(),
                                    uncached_input_tokens: uncached,
                                    cache_write_tokens: 0,
                                    cache_read_tokens: turn_cached,
                                    output_tokens: turn_out,
                                    context_window_tokens: if is_cum_snapshot { 0 } else { turn_in },
                                    is_estimated: false,
                                    updates_main_context: !is_cum_snapshot,
                                    is_cumulative_total: is_cum_snapshot,
                                    recorded_at_ms: parse_log_timestamp_ms(v.get("timestamp")),
                                });
                            }
                        }
                    }
                    Some("task_complete") => {
                        if let Some(msg) = payload
                            .get("last_agent_message")
                            .and_then(Value::as_str)
                        {
                            if let Some(c) = extract_agent_conclusion(msg) {
                                delta.last_agent_conclusion = Some(c);
                            }
                        }
                    }
                    Some("item_completed") => {
                        if let Some(item) = payload.get("item") {
                            match item.get("type").and_then(Value::as_str) {
                                Some("AgentMessage" | "agent_message") => {
                                    if let Some(content) = item.get("content") {
                                        if let Some(txt) = extract_content_blocks_text(content) {
                                            if let Some(c) = extract_agent_conclusion(&txt) {
                                                delta.last_agent_conclusion = Some(c);
                                            }
                                        }
                                    }
                                }
                                Some("todo_list" | "TodoList") => {
                                    if let Some(items) = item.get("items") {
                                        if let Some(steps) = parse_codex_todo_items(items) {
                                            delta.latest_steps = Some(steps);
                                        }
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                    _ => {}
                },
                // `response_item`: `payload.type == "message"` + `payload.role == "assistant"` + `content: [{"type":"output_text","text":...}]`
                Some("response_item") => {
                    if payload.get("type").and_then(Value::as_str) == Some("message")
                        && payload.get("role").and_then(Value::as_str) == Some("assistant")
                    {
                        if let Some(content) = payload.get("content") {
                            if let Some(txt) = extract_content_blocks_text(content) {
                                if let Some(c) = extract_agent_conclusion(&txt) {
                                    delta.last_agent_conclusion = Some(c);
                                }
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
