use crate::cleaner::{
    extract_agent_conclusion, normalize_workspace_path, scrub_secrets, truncate_chars,
};
use crate::installer::{
    cursor_hooks_path, install_cursor_hooks, is_cursor_hooks_installed, uninstall_cursor_hooks,
};
use crate::{AdapterError, AgentAdapter, DetectReport, NormalizedEvent, TranscriptDelta};
use serde_json::Value;
use std::path::{Path, PathBuf};
use tracka_protocol::{
    tracka_data_dir, AgentKind, EnvContext, RawHookEnvelope, SessionStatus,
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
        Ok(DetectReport {
            agent: AgentKind::Cursor,
            environment: env.clone(),
            installed: cursor_dir.exists(),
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
            host_app: envelope
                .host_app
                .clone()
                .or_else(|| Some("Cursor.exe".to_string())),
            workspace_path,
            transcript_path,
            model_name,
            status_transition: None,
            approval_confidence: None,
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
                ev.status_transition = Some(SessionStatus::Running);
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
                ev.status_transition = Some(SessionStatus::Completed);
                ev.status_reason = Some("Cursor Agent 已完成当前轮次".to_string());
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
        _path: &Path,
        from_offset: u64,
    ) -> Result<TranscriptDelta, AdapterError> {
        Ok(TranscriptDelta {
            new_offset: from_offset,
            ..Default::default()
        })
    }
}
