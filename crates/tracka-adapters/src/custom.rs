use crate::cleaner::{
    extract_agent_conclusion, normalize_workspace_path, scrub_secrets, truncate_chars,
};
use crate::installer::{backup_existing_file, TRACKA_MARKER};
use crate::wsl::{resolve_home_for_env, windows_to_wsl_path};
use crate::{AdapterError, AgentAdapter, DetectReport, NormalizedEvent, TranscriptDelta};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::fs;
use std::path::{Component, Path, PathBuf};
use tracka_protocol::{
    atomic_replace_file, is_valid_identifier, tracka_data_dir, AgentKind, ApprovalConfidence,
    EnvContext, RawHookEnvelope, SessionStatus,
};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CustomFieldMappings {
    #[serde(default)]
    pub session_id_pointers: Vec<String>,
    #[serde(default)]
    pub cwd_pointers: Vec<String>,
    #[serde(default)]
    pub transcript_pointers: Vec<String>,
    #[serde(default)]
    pub model_pointers: Vec<String>,
    #[serde(default)]
    pub prompt_pointers: Vec<String>,
    #[serde(default)]
    pub tool_name_pointers: Vec<String>,
    #[serde(default)]
    pub modified_file_pointers: Vec<String>,
    #[serde(default)]
    pub conclusion_pointers: Vec<String>,
    #[serde(default)]
    pub reason_pointers: Vec<String>,
}

/// Declarative JSON adapter definition loaded from `~/.tracka/adapters/*.json`.
/// Enables plugging in OpenCode, Windsurf, Cline / Roo Code, Aider, or internal agents
/// without recompiling TrackA.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustomAdapterSpec {
    pub id: String,
    pub display_name: String,
    #[serde(default)]
    pub detect_paths: Vec<String>,
    pub config_path: String,
    /// `"empty"` (0 bytes) or `"empty_json"` (`{}`)
    #[serde(default = "default_stdout_mode")]
    pub stdout_mode: String,
    #[serde(default)]
    pub field_mappings: CustomFieldMappings,
    /// Maps raw event name (case-insensitive) -> target action:
    /// `"IDLE"`, `"RUNNING"`, `"WAITING_APPROVAL"`, `"WAITING_INPUT"`, `"COMPLETED"`, `"ERROR"`, `"SESSION_END"`
    #[serde(default)]
    pub event_rules: HashMap<String, String>,
}

fn default_stdout_mode() -> String {
    "empty".to_string()
}

fn normalize_safe_relative_home_subpath(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return None;
    }
    let norm = trimmed.replace('\\', "/");
    if norm.starts_with('/') {
        return None;
    }
    // Reject Windows drive-letter absolute paths (`C:/...`) or UNC prefixes
    if norm.len() >= 2 && norm.as_bytes()[1] == b':' {
        return None;
    }
    let p = Path::new(&norm);
    if p.is_absolute() {
        return None;
    }
    let mut parts: Vec<String> = Vec::new();
    for comp in p.components() {
        match comp {
            Component::Normal(seg) => {
                let s = seg.to_str()?;
                if s.is_empty() {
                    return None;
                }
                parts.push(s.to_string());
            }
            // Reject `.` segments (`./.claude/settings.json`), `..`, roots, and prefixes
            Component::CurDir
            | Component::ParentDir
            | Component::RootDir
            | Component::Prefix(_) => return None,
        }
    }
    if parts.is_empty() {
        return None;
    }
    Some(parts.join("/"))
}

fn is_safe_relative_home_subpath(raw: &str) -> bool {
    normalize_safe_relative_home_subpath(raw).is_some()
}

/// Validates a declarative `CustomAdapterSpec` against command injection, path traversal,
/// and core host config clobbering (BH-01 security gate).
pub fn validate_custom_adapter_spec(spec: &CustomAdapterSpec) -> Result<(), AdapterError> {
    if !is_valid_identifier(&spec.id) {
        return Err(AdapterError::UnsafeHookEvent(format!(
            "Invalid custom adapter id (must match [A-Za-z0-9][A-Za-z0-9._-]*): {}",
            spec.id
        )));
    }
    if matches!(
        spec.id.to_ascii_lowercase().as_str(),
        "claude_code" | "claude-code" | "claude" | "antigravity" | "agy" | "cursor" | "codex_cli" | "codex-cli" | "codex" | "gemini_cli" | "gemini-cli" | "gemini"
    ) {
        return Err(AdapterError::UnsafeHookEvent(format!(
            "Custom adapter id collides with built-in adapter: {}",
            spec.id
        )));
    }
    let Some(canonical_rel) = normalize_safe_relative_home_subpath(&spec.config_path) else {
        return Err(AdapterError::UnsafeHookEvent(format!(
            "Custom adapter config_path must be a safe normalized relative path inside HOME without `.` or `..`: {}",
            spec.config_path
        )));
    };
    let norm_cfg = canonical_rel.to_ascii_lowercase();
    if !norm_cfg.ends_with(".json") {
        return Err(AdapterError::UnsafeHookEvent(format!(
            "Custom adapter config_path must target a .json file: {}",
            spec.config_path
        )));
    }
    if norm_cfg.starts_with(".tracka/")
        || matches!(
            norm_cfg.as_str(),
            ".claude/settings.json"
                | ".gemini/settings.json"
                | ".gemini/config/hooks.json"
                | ".cursor/hooks.json"
                | ".codex/hooks.json"
                | ".codex/config.toml"
        )
    {
        return Err(AdapterError::UnsafeHookEvent(format!(
            "Custom adapter config_path cannot overwrite protected config: {}",
            spec.config_path
        )));
    }
    for dp in &spec.detect_paths {
        if !is_safe_relative_home_subpath(dp) {
            return Err(AdapterError::UnsafeHookEvent(format!(
                "Custom adapter detect_path must be a safe relative path inside HOME: {}",
                dp
            )));
        }
    }
    for ev_name in spec.event_rules.keys() {
        if !is_valid_identifier(ev_name) {
            return Err(AdapterError::UnsafeHookEvent(format!(
                "Invalid custom hook event name (shell metacharacters blocked): {}",
                ev_name
            )));
        }
    }
    Ok(())
}

pub struct DeclarativeCustomAdapter {
    spec: CustomAdapterSpec,
    home_override: Option<PathBuf>,
    backup_override: Option<PathBuf>,
}

impl DeclarativeCustomAdapter {
    pub fn new(spec: CustomAdapterSpec) -> Self {
        Self {
            spec,
            home_override: None,
            backup_override: None,
        }
    }

    pub fn with_backup_dir(spec: CustomAdapterSpec, backup_dir: PathBuf) -> Self {
        Self {
            spec,
            home_override: None,
            backup_override: Some(backup_dir),
        }
    }

    pub fn with_paths(spec: CustomAdapterSpec, home_dir: PathBuf, backup_dir: PathBuf) -> Self {
        Self {
            spec,
            home_override: Some(home_dir),
            backup_override: Some(backup_dir),
        }
    }

    pub fn spec(&self) -> &CustomAdapterSpec {
        &self.spec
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

    fn format_command(
        &self,
        hook_binary: &Path,
        event: &str,
        env: &EnvContext,
    ) -> Result<String, AdapterError> {
        if !is_valid_identifier(&self.spec.id) || !is_valid_identifier(event) {
            return Err(AdapterError::UnsafeHookEvent(format!(
                "unsafe custom adapter command parameters: {}:{}",
                self.spec.id, event
            )));
        }
        let json_flag = if self.spec.stdout_mode.eq_ignore_ascii_case("empty_json") {
            " --stdout-empty-json"
        } else {
            ""
        };
        match env {
            EnvContext::Wsl { distro } => {
                if !is_valid_identifier(distro) {
                    return Err(AdapterError::UnsafeHookEvent(format!(
                        "invalid_wsl_distro:{}",
                        distro
                    )));
                }
                let bin = windows_to_wsl_path(hook_binary)
                    .unwrap_or_else(|| hook_binary.to_string_lossy().replace('\\', "/"));
                Ok(format!(
                    "\"{}\" emit --agent {} --event {} --env wsl:{}{}",
                    bin, self.spec.id, event, distro, json_flag
                ))
            }
            _ => {
                let bin = hook_binary.to_string_lossy().replace('\\', "/");
                Ok(format!(
                    "\"{}\" emit --agent {} --event {}{}",
                    bin, self.spec.id, event, json_flag
                ))
            }
        }
    }
}

fn pick_first_str<'a>(json: &'a Value, pointers: &[String]) -> Option<&'a str> {
    for ptr in pointers {
        let val = if ptr.starts_with('/') {
            json.pointer(ptr)
        } else {
            json.get(ptr)
        };
        if let Some(s) = val.and_then(Value::as_str) {
            if !s.trim().is_empty() {
                return Some(s.trim());
            }
        }
    }
    None
}

fn value_has_tracka(v: &Value) -> bool {
    match v {
        Value::String(s) => s.contains(TRACKA_MARKER),
        Value::Array(a) => a.iter().any(value_has_tracka),
        Value::Object(m) => m.values().any(value_has_tracka),
        _ => false,
    }
}

impl AgentAdapter for DeclarativeCustomAdapter {
    fn kind(&self) -> AgentKind {
        AgentKind::Custom(self.spec.id.clone())
    }

    fn detect(&self, env: &EnvContext) -> Result<DetectReport, AdapterError> {
        validate_custom_adapter_spec(&self.spec)?;
        let home = self.resolve_home(env)?;
        let cfg = home.join(&self.spec.config_path);
        let installed = cfg.exists()
            || self
                .spec
                .detect_paths
                .iter()
                .any(|rel| home.join(rel).exists());

        let hooks_configured = if cfg.is_file() {
            fs::read_to_string(&cfg)
                .ok()
                .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                .and_then(|v| v.get("hooks").cloned())
                .map(|h| value_has_tracka(&h))
                .unwrap_or(false)
        } else {
            false
        };

        Ok(DetectReport {
            agent: self.kind(),
            environment: env.clone(),
            installed,
            hooks_configured,
            config_path: Some(cfg),
        })
    }

    fn install_hooks(
        &self,
        env: &EnvContext,
        hook_binary: &Path,
    ) -> Result<Option<PathBuf>, AdapterError> {
        validate_custom_adapter_spec(&self.spec)?;
        let home = self.resolve_home(env)?;
        let cfg = home.join(&self.spec.config_path);
        let kind = self.kind();
        let backup = backup_existing_file(&self.resolve_backup_dir(), &kind, &cfg)?;

        let mut root: Map<String, Value> = if cfg.is_file() {
            let raw = fs::read_to_string(&cfg)?;
            if raw.trim().is_empty() {
                Map::new()
            } else {
                serde_json::from_str(&raw).map_err(|e| AdapterError::Parse(e.to_string()))?
            }
        } else {
            Map::new()
        };

        let hooks_val = root
            .entry("hooks".to_string())
            .or_insert_with(|| Value::Object(Map::new()));
        let hooks_obj = hooks_val
            .as_object_mut()
            .ok_or_else(|| AdapterError::Parse("`hooks` must be an object".into()))?;

        let mut events: Vec<&String> = self.spec.event_rules.keys().collect();
        events.sort();
        for ev_name in events {
            let arr_val = hooks_obj
                .entry(ev_name.clone())
                .or_insert_with(|| Value::Array(Vec::new()));
            let arr = arr_val
                .as_array_mut()
                .ok_or_else(|| AdapterError::Parse(format!("hook {} must be array", ev_name)))?;
            arr.retain(|it| !value_has_tracka(it));
            arr.push(json!({
                "type": "command",
                "command": self.format_command(hook_binary, ev_name, env)?
            }));
        }

        if let Some(parent) = cfg.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut out =
            serde_json::to_string_pretty(&Value::Object(root)).map_err(|e| AdapterError::Parse(e.to_string()))?;
        out.push('\n');
        let tmp = cfg.with_extension("tracka.tmp");
        fs::write(&tmp, out.as_bytes())?;
        atomic_replace_file(&tmp, &cfg)?;
        Ok(backup)
    }

    fn uninstall_hooks(&self, env: &EnvContext) -> Result<(), AdapterError> {
        validate_custom_adapter_spec(&self.spec)?;
        let home = self.resolve_home(env)?;
        let cfg = home.join(&self.spec.config_path);
        if !cfg.is_file() {
            return Ok(());
        }
        let raw = fs::read_to_string(&cfg)?;
        if raw.trim().is_empty() {
            return Ok(());
        }
        let mut root: Map<String, Value> =
            serde_json::from_str(&raw).map_err(|e| AdapterError::Parse(e.to_string()))?;
        if let Some(Value::Object(hooks_obj)) = root.get_mut("hooks") {
            let keys: Vec<String> = hooks_obj.keys().cloned().collect();
            for k in keys {
                if let Some(Value::Array(arr)) = hooks_obj.get_mut(&k) {
                    arr.retain(|it| !value_has_tracka(it));
                    if arr.is_empty() {
                        hooks_obj.remove(&k);
                    }
                }
            }
            if hooks_obj.is_empty() {
                root.remove("hooks");
            }
        }
        let mut out =
            serde_json::to_string_pretty(&Value::Object(root)).map_err(|e| AdapterError::Parse(e.to_string()))?;
        out.push('\n');
        let tmp = cfg.with_extension("tracka.tmp");
        fs::write(&tmp, out.as_bytes())?;
        atomic_replace_file(&tmp, &cfg)?;
        Ok(())
    }

    fn normalize_hook(
        &self,
        envelope: &RawHookEnvelope,
    ) -> Result<Vec<NormalizedEvent>, AdapterError> {
        let j = &envelope.stdin_json;
        let fm = &self.spec.field_mappings;

        let raw_sid = pick_first_str(j, &fm.session_id_pointers)
            .or_else(|| j.get("session_id").and_then(Value::as_str))
            .map(str::to_string)
            .unwrap_or_else(|| {
                envelope
                    .cwd
                    .as_deref()
                    .map(normalize_workspace_path)
                    .unwrap_or_else(|| format!("pid-{}", envelope.client_pid))
            });

        let session_key = format!("{}:{}", self.spec.id, raw_sid);
        let workspace_path = pick_first_str(j, &fm.cwd_pointers)
            .or_else(|| j.get("cwd").and_then(Value::as_str))
            .or(envelope.cwd.as_deref())
            .map(normalize_workspace_path);
        let transcript_path = pick_first_str(j, &fm.transcript_pointers).map(str::to_string);
        let model_name = pick_first_str(j, &fm.model_pointers).map(str::to_string);
        let prompt_text = pick_first_str(j, &fm.prompt_pointers).map(str::to_string);
        let tool_name = pick_first_str(j, &fm.tool_name_pointers);
        let modified_file = pick_first_str(j, &fm.modified_file_pointers)
            .map(|f| f.replace('\\', "/"));
        let conclusion = pick_first_str(j, &fm.conclusion_pointers)
            .and_then(extract_agent_conclusion);
        let reason = pick_first_str(j, &fm.reason_pointers)
            .map(|r| scrub_secrets(&truncate_chars(r, 96)));

        let action = self
            .spec
            .event_rules
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(&envelope.raw_event_name))
            .map(|(_, v)| v.to_ascii_uppercase())
            .unwrap_or_else(|| envelope.raw_event_name.to_ascii_uppercase());

        let mut ev = NormalizedEvent {
            session_key,
            parent_session_key: None,
            agent: self.kind(),
            environment: envelope.environment.clone(),
            agent_pid: envelope.agent_pid,
            host_app: envelope.host_app.clone(),
            workspace_path,
            transcript_path,
            model_name,
            status_transition: None,
            approval_confidence: None,
            risk_level: None,
            status_reason: reason.clone(),
            prompt_text,
            native_summary_title: None,
            current_focus: None,
            steps_update: None,
            modified_file,
            tool_summary: tool_name.map(|t| scrub_secrets(&truncate_chars(t, 80))),
            increment_tool_count: tool_name.is_some(),
            agent_conclusion: conclusion,
            token_turn: None,
            subagent_delta: 0,
            is_subagent_only: false,
            is_session_end: false,
            is_new_turn: false,
            timestamp_ms: envelope.captured_at_ms,
        };

        match action.as_str() {
            "IDLE" | "SESSIONSTART" => {
                ev.status_transition = Some(SessionStatus::Idle);
            }
            "RUNNING" => {
                ev.status_transition = Some(SessionStatus::Running);
                if ev.prompt_text.is_some() && !ev.increment_tool_count {
                    ev.is_new_turn = true;
                }
            }
            "WAITING_APPROVAL" => {
                ev.status_transition = Some(SessionStatus::WaitingApproval);
                ev.approval_confidence = Some(ApprovalConfidence::Confirmed);
                ev.risk_level = Some(crate::risk::classify_approval_risk(
                    tool_name,
                    j.get("tool_input").unwrap_or(j),
                    reason.as_deref(),
                ));
                if ev.status_reason.is_none() {
                    ev.status_reason = Some(format!("{} 请求权限审批", self.spec.display_name));
                }
            }
            "WAITING_INPUT" => {
                ev.status_transition = Some(SessionStatus::WaitingInput);
                ev.approval_confidence = Some(ApprovalConfidence::Confirmed);
                if ev.status_reason.is_none() {
                    ev.status_reason = Some(format!("{} 等待你的输入", self.spec.display_name));
                }
            }
            "COMPLETED" | "STOP" => {
                ev.status_transition = Some(SessionStatus::Completed);
                if ev.status_reason.is_none() {
                    ev.status_reason = Some(format!("{} 本轮已完成", self.spec.display_name));
                }
            }
            "ERROR" => {
                ev.status_transition = Some(SessionStatus::Error);
                if ev.status_reason.is_none() {
                    ev.status_reason = Some(format!("{} 执行出错", self.spec.display_name));
                }
            }
            "SESSION_END" | "SESSIONEND" => {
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

/// Loads all declarative custom adapter specs from `<data_dir>/adapters/*.json`.
pub fn load_custom_adapters_from_dir(adapters_dir: &Path) -> Vec<CustomAdapterSpec> {
    let Ok(entries) = fs::read_dir(adapters_dir) else {
        return Vec::new();
    };
    let mut specs = Vec::new();
    for entry in entries.flatten() {
        let p = entry.path();
        let is_json = p
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("json"))
            .unwrap_or(false);
        if !is_json {
            continue;
        }
        if let Ok(raw) = fs::read_to_string(&p) {
            if let Ok(spec) = serde_json::from_str::<CustomAdapterSpec>(&raw) {
                if validate_custom_adapter_spec(&spec).is_ok() {
                    specs.push(spec);
                }
            }
        }
    }
    specs.sort_by(|a, b| a.id.cmp(&b.id));
    specs
}

/// Built-in declarative community presets for OpenCode, Windsurf, Cline / Roo Code, and Aider.
pub fn builtin_community_presets() -> Vec<CustomAdapterSpec> {
    let default_mappings = || CustomFieldMappings {
        session_id_pointers: vec![
            "/session_id".into(),
            "/sessionId".into(),
            "/conversation_id".into(),
        ],
        cwd_pointers: vec!["/cwd".into(), "/workspace".into(), "/project_dir".into()],
        transcript_pointers: vec!["/transcript_path".into()],
        model_pointers: vec!["/model".into()],
        prompt_pointers: vec!["/prompt".into(), "/user_message".into(), "/task".into()],
        tool_name_pointers: vec!["/tool_name".into(), "/tool".into()],
        modified_file_pointers: vec![
            "/tool_input/file_path".into(),
            "/file_path".into(),
            "/path".into(),
        ],
        conclusion_pointers: vec![
            "/last_assistant_message".into(),
            "/response".into(),
            "/summary".into(),
        ],
        reason_pointers: vec!["/message".into(), "/error".into(), "/reason".into()],
    };

    let standard_rules = || {
        HashMap::from([
            ("session_start".into(), "IDLE".into()),
            ("prompt_submit".into(), "RUNNING".into()),
            ("tool_after".into(), "RUNNING".into()),
            ("approval_request".into(), "WAITING_APPROVAL".into()),
            ("question_ask".into(), "WAITING_INPUT".into()),
            ("turn_complete".into(), "COMPLETED".into()),
            ("turn_error".into(), "ERROR".into()),
            ("session_end".into(), "SESSION_END".into()),
        ])
    };

    vec![
        CustomAdapterSpec {
            id: "opencode".into(),
            display_name: "OpenCode".into(),
            detect_paths: vec![".config/opencode".into(), ".opencode".into()],
            config_path: ".config/opencode/tracka-hooks.json".into(),
            stdout_mode: "empty".into(),
            field_mappings: default_mappings(),
            event_rules: standard_rules(),
        },
        CustomAdapterSpec {
            id: "windsurf".into(),
            display_name: "Windsurf Cascade".into(),
            detect_paths: vec![".codeium/windsurf".into(), ".windsurf".into()],
            config_path: ".codeium/windsurf/hooks.json".into(),
            stdout_mode: "empty_json".into(),
            field_mappings: default_mappings(),
            event_rules: HashMap::from([
                ("post_user_prompt".into(), "RUNNING".into()),
                ("post_write_code".into(), "RUNNING".into()),
                ("post_run_command".into(), "RUNNING".into()),
                ("post_cascade_response".into(), "COMPLETED".into()),
            ]),
        },
        CustomAdapterSpec {
            id: "cline".into(),
            display_name: "Cline / Roo Code".into(),
            detect_paths: vec![".cline".into(), ".roo".into()],
            config_path: ".cline/tracka-hooks.json".into(),
            stdout_mode: "empty_json".into(),
            field_mappings: default_mappings(),
            event_rules: standard_rules(),
        },
        CustomAdapterSpec {
            id: "aider".into(),
            display_name: "Aider CLI".into(),
            detect_paths: vec![".aider.conf.yml".into(), ".aider".into()],
            config_path: ".aider/tracka-hooks.json".into(),
            stdout_mode: "empty".into(),
            field_mappings: default_mappings(),
            event_rules: standard_rules(),
        },
    ]
}
