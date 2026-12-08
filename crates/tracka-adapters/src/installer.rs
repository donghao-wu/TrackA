use crate::AdapterError;
use serde_json::{json, Map, Value};
use std::fs;
use std::path::{Path, PathBuf};
use tracka_protocol::{is_event_safe_to_mount, now_epoch_ms, AgentKind};

pub const TRACKA_MARKER: &str = "tracka-hook";
pub const ANTIGRAVITY_HOOK_KEY: &str = "tracka-observer";

pub const CLAUDE_SAFE_EVENTS: &[&str] = &[
    "SessionStart",
    "UserPromptSubmit",
    "PreToolUse",
    "PostToolUse",
    "PostToolUseFailure",
    "PermissionRequest",
    "Notification",
    "SubagentStart",
    "SubagentStop",
    "Stop",
    "SessionEnd",
];

pub const ANTIGRAVITY_FLAT_EVENTS: &[&str] =
    &["SessionStart", "PreInvocation", "PostInvocation", "Stop"];
pub const ANTIGRAVITY_GROUPED_EVENTS: &[&str] = &["PostToolUse"];

pub const CURSOR_SAFE_EVENTS: &[&str] = &[
    "sessionStart",
    "beforeSubmitPrompt",
    "postToolUse",
    "postToolUseFailure",
    "afterFileEdit",
    "subagentStart",
    "subagentStop",
    "afterAgentResponse",
    "stop",
    "sessionEnd",
];

use std::sync::atomic::{AtomicU64, Ordering};

static BACKUP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Formats the hook shell command using forward slashes inside double quotes.
/// Empirically verified on Windows 11: `"C:/.../tracka-hook.exe"` runs with exit 0
/// in BOTH `cmd /c` AND Git Bash `bash -c` (whereas backslashes fail in Git Bash with exit 127).
pub fn format_hook_command(hook_binary: &Path, agent: &AgentKind, event: &str) -> String {
    let bin_str = hook_binary.to_string_lossy().replace('\\', "/");
    format!("\"{}\" emit --agent {} --event {}", bin_str, agent.as_str(), event)
}

pub fn backup_existing_file(
    backup_dir: &Path,
    agent: &AgentKind,
    target_path: &Path,
) -> Result<Option<PathBuf>, AdapterError> {
    if !target_path.exists() {
        return Ok(None);
    }
    fs::create_dir_all(backup_dir)?;
    let seq = BACKUP_SEQ.fetch_add(1, Ordering::Relaxed);
    let backup_path =
        backup_dir.join(format!("{}_{}_{}.bak", agent.as_str(), now_epoch_ms(), seq));
    fs::copy(target_path, &backup_path)?;
    Ok(Some(backup_path))
}

fn read_json_object_or_empty(path: &Path) -> Result<Map<String, Value>, AdapterError> {
    if !path.exists() {
        return Ok(Map::new());
    }
    let content = fs::read_to_string(path)?;
    if content.trim().is_empty() {
        return Ok(Map::new());
    }
    let val: Value =
        serde_json::from_str(&content).map_err(|e| AdapterError::Parse(e.to_string()))?;
    match val {
        Value::Object(map) => Ok(map),
        _ => Err(AdapterError::Parse(format!(
            "expected root JSON object in {}",
            path.display()
        ))),
    }
}

fn write_json_pretty_atomic(path: &Path, root: &Map<String, Value>) -> Result<(), AdapterError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut payload =
        serde_json::to_string_pretty(&Value::Object(root.clone())).map_err(|e| {
            AdapterError::Parse(e.to_string())
        })?;
    payload.push('\n');

    let tmp_path = path.with_extension("tracka.tmp");
    fs::write(&tmp_path, payload.as_bytes())?;
    if path.exists() && cfg!(windows) {
        let _ = fs::remove_file(path);
    }
    fs::rename(&tmp_path, path)?;
    Ok(())
}

fn value_contains_tracka_marker(v: &Value) -> bool {
    match v {
        Value::String(s) => s.contains(TRACKA_MARKER),
        Value::Array(arr) => arr.iter().any(value_contains_tracka_marker),
        Value::Object(map) => map.values().any(value_contains_tracka_marker),
        _ => false,
    }
}

// ---------------- Claude Code (`~/.claude/settings.json`) ----------------

pub fn claude_settings_path(home_dir: &Path) -> PathBuf {
    home_dir.join(".claude").join("settings.json")
}

pub fn is_claude_hooks_installed(home_dir: &Path) -> bool {
    let path = claude_settings_path(home_dir);
    let Ok(root) = read_json_object_or_empty(&path) else {
        return false;
    };
    root.get("hooks")
        .map(value_contains_tracka_marker)
        .unwrap_or(false)
}

pub fn install_claude_hooks(
    home_dir: &Path,
    backup_dir: &Path,
    hook_binary: &Path,
) -> Result<Option<PathBuf>, AdapterError> {
    let path = claude_settings_path(home_dir);
    let backup = backup_existing_file(backup_dir, &AgentKind::ClaudeCode, &path)?;
    let mut root = read_json_object_or_empty(&path)?;

    let hooks_entry = root
        .entry("hooks".to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    let hooks_obj = hooks_entry
        .as_object_mut()
        .ok_or_else(|| AdapterError::Parse("`hooks` in Claude settings.json is not an object".into()))?;

    for &event in CLAUDE_SAFE_EVENTS {
        if !is_event_safe_to_mount(&AgentKind::ClaudeCode, event) {
            return Err(AdapterError::UnsafeHookEvent(format!("claude_code:{}", event)));
        }
        let arr_val = hooks_obj
            .entry(event.to_string())
            .or_insert_with(|| Value::Array(Vec::new()));
        let arr = arr_val
            .as_array_mut()
            .ok_or_else(|| AdapterError::Parse(format!("Claude event {} is not an array", event)))?;

        // Idempotently remove older TrackA hook entries while preserving all user entries.
        arr.retain(|item| !value_contains_tracka_marker(item));
        arr.push(json!({
            "matcher": "",
            "hooks": [
                {
                    "type": "command",
                    "command": format_hook_command(hook_binary, &AgentKind::ClaudeCode, event)
                }
            ]
        }));
    }

    write_json_pretty_atomic(&path, &root)?;
    Ok(backup)
}

pub fn uninstall_claude_hooks(home_dir: &Path) -> Result<(), AdapterError> {
    let path = claude_settings_path(home_dir);
    if !path.exists() {
        return Ok(());
    }
    let mut root = read_json_object_or_empty(&path)?;
    if let Some(Value::Object(hooks_obj)) = root.get_mut("hooks") {
        let keys: Vec<String> = hooks_obj.keys().cloned().collect();
        for key in keys {
            if let Some(Value::Array(arr)) = hooks_obj.get_mut(&key) {
                arr.retain(|item| !value_contains_tracka_marker(item));
                if arr.is_empty() {
                    hooks_obj.remove(&key);
                }
            }
        }
        if hooks_obj.is_empty() {
            root.remove("hooks");
        }
    }
    write_json_pretty_atomic(&path, &root)?;
    Ok(())
}

// ---------------- Antigravity (`~/.gemini/config/hooks.json`) ----------------

pub fn antigravity_hooks_path(home_dir: &Path) -> PathBuf {
    home_dir.join(".gemini").join("config").join("hooks.json")
}

pub fn is_antigravity_hooks_installed(home_dir: &Path) -> bool {
    let path = antigravity_hooks_path(home_dir);
    let Ok(root) = read_json_object_or_empty(&path) else {
        return false;
    };
    root.contains_key(ANTIGRAVITY_HOOK_KEY)
}

pub fn install_antigravity_hooks(
    home_dir: &Path,
    backup_dir: &Path,
    hook_binary: &Path,
) -> Result<Option<PathBuf>, AdapterError> {
    let path = antigravity_hooks_path(home_dir);
    let backup = backup_existing_file(backup_dir, &AgentKind::Antigravity, &path)?;
    let mut root = read_json_object_or_empty(&path)?;

    let mut observer = Map::new();
    observer.insert("enabled".to_string(), Value::Bool(true));

    for &event in ANTIGRAVITY_FLAT_EVENTS {
        if !is_event_safe_to_mount(&AgentKind::Antigravity, event) {
            return Err(AdapterError::UnsafeHookEvent(format!("antigravity:{}", event)));
        }
        observer.insert(
            event.to_string(),
            json!([
                {
                    "type": "command",
                    "command": format_hook_command(hook_binary, &AgentKind::Antigravity, event),
                    "timeout": 5
                }
            ]),
        );
    }

    for &event in ANTIGRAVITY_GROUPED_EVENTS {
        if !is_event_safe_to_mount(&AgentKind::Antigravity, event) {
            return Err(AdapterError::UnsafeHookEvent(format!("antigravity:{}", event)));
        }
        observer.insert(
            event.to_string(),
            json!([
                {
                    "matcher": "*",
                    "hooks": [
                        {
                            "type": "command",
                            "command": format_hook_command(hook_binary, &AgentKind::Antigravity, event),
                            "timeout": 5
                        }
                    ]
                }
            ]),
        );
    }

    // Hard assertion: PreToolUse must NEVER exist in TrackA's Antigravity observer spec.
    debug_assert!(!observer.contains_key("PreToolUse"));
    root.insert(ANTIGRAVITY_HOOK_KEY.to_string(), Value::Object(observer));

    write_json_pretty_atomic(&path, &root)?;
    Ok(backup)
}

pub fn uninstall_antigravity_hooks(home_dir: &Path) -> Result<(), AdapterError> {
    let path = antigravity_hooks_path(home_dir);
    if !path.exists() {
        return Ok(());
    }
    let mut root = read_json_object_or_empty(&path)?;
    root.remove(ANTIGRAVITY_HOOK_KEY);
    write_json_pretty_atomic(&path, &root)?;
    Ok(())
}

// ---------------- Cursor (`~/.cursor/hooks.json`) ----------------

pub fn cursor_hooks_path(home_dir: &Path) -> PathBuf {
    home_dir.join(".cursor").join("hooks.json")
}

pub fn is_cursor_hooks_installed(home_dir: &Path) -> bool {
    let path = cursor_hooks_path(home_dir);
    let Ok(root) = read_json_object_or_empty(&path) else {
        return false;
    };
    root.get("hooks")
        .map(value_contains_tracka_marker)
        .unwrap_or(false)
}

pub fn install_cursor_hooks(
    home_dir: &Path,
    backup_dir: &Path,
    hook_binary: &Path,
) -> Result<Option<PathBuf>, AdapterError> {
    let path = cursor_hooks_path(home_dir);
    let backup = backup_existing_file(backup_dir, &AgentKind::Cursor, &path)?;
    let mut root = read_json_object_or_empty(&path)?;

    root.entry("version".to_string())
        .or_insert_with(|| json!(1));
    let hooks_entry = root
        .entry("hooks".to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    let hooks_obj = hooks_entry
        .as_object_mut()
        .ok_or_else(|| AdapterError::Parse("`hooks` in Cursor hooks.json is not an object".into()))?;

    for &event in CURSOR_SAFE_EVENTS {
        if !is_event_safe_to_mount(&AgentKind::Cursor, event) {
            return Err(AdapterError::UnsafeHookEvent(format!("cursor:{}", event)));
        }
        let arr_val = hooks_obj
            .entry(event.to_string())
            .or_insert_with(|| Value::Array(Vec::new()));
        let arr = arr_val
            .as_array_mut()
            .ok_or_else(|| AdapterError::Parse(format!("Cursor event {} is not an array", event)))?;

        arr.retain(|item| !value_contains_tracka_marker(item));
        arr.push(json!({
            "command": format_hook_command(hook_binary, &AgentKind::Cursor, event),
            "timeout": 5
        }));
    }

    write_json_pretty_atomic(&path, &root)?;
    Ok(backup)
}

pub fn uninstall_cursor_hooks(home_dir: &Path) -> Result<(), AdapterError> {
    let path = cursor_hooks_path(home_dir);
    if !path.exists() {
        return Ok(());
    }
    let mut root = read_json_object_or_empty(&path)?;
    if let Some(Value::Object(hooks_obj)) = root.get_mut("hooks") {
        let keys: Vec<String> = hooks_obj.keys().cloned().collect();
        for key in keys {
            if let Some(Value::Array(arr)) = hooks_obj.get_mut(&key) {
                arr.retain(|item| !value_contains_tracka_marker(item));
                if arr.is_empty() {
                    hooks_obj.remove(&key);
                }
            }
        }
    }
    write_json_pretty_atomic(&path, &root)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_home(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "tracka-installer-test-{}-{}-{}",
            tag,
            std::process::id(),
            now_epoch_ms()
        ));
        let _ = fs::create_dir_all(&dir);
        dir
    }

    #[test]
    fn claude_install_and_uninstall_preserves_existing_user_settings_and_hooks() {
        let home = temp_home("claude");
        let backup_dir = home.join("backups");
        let settings_path = claude_settings_path(&home);
        fs::create_dir_all(settings_path.parent().unwrap()).unwrap();

        let original = json!({
            "model": "claude-sonnet-4-6",
            "env": { "ANTHROPIC_CUSTOM": "keep-me" },
            "hooks": {
                "PreToolUse": [
                    {
                        "matcher": "Bash",
                        "hooks": [{ "type": "command", "command": "my-custom-guard.sh" }]
                    }
                ]
            }
        });
        fs::write(&settings_path, serde_json::to_string_pretty(&original).unwrap()).unwrap();

        let hook_exe = PathBuf::from(r"D:\TrackA\tracka-hook.exe");
        let bak = install_claude_hooks(&home, &backup_dir, &hook_exe).unwrap();
        assert!(bak.is_some());
        assert!(is_claude_hooks_installed(&home));

        // Idempotent second install does not duplicate TrackA entries
        install_claude_hooks(&home, &backup_dir, &hook_exe).unwrap();
        let after_install: Value =
            serde_json::from_str(&fs::read_to_string(&settings_path).unwrap()).unwrap();
        assert_eq!(after_install["model"], "claude-sonnet-4-6");
        assert_eq!(after_install["env"]["ANTHROPIC_CUSTOM"], "keep-me");
        assert_eq!(after_install["hooks"]["PreToolUse"].as_array().unwrap().len(), 2);

        // Uninstall restores user's custom hook and settings 100% intact
        uninstall_claude_hooks(&home).unwrap();
        assert!(!is_claude_hooks_installed(&home));
        let after_uninstall: Value =
            serde_json::from_str(&fs::read_to_string(&settings_path).unwrap()).unwrap();
        assert_eq!(after_uninstall, original);

        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn antigravity_install_never_mounts_pre_tool_use_and_preserves_other_hooks() {
        let home = temp_home("agy");
        let backup_dir = home.join("backups");
        let hooks_path = antigravity_hooks_path(&home);
        fs::create_dir_all(hooks_path.parent().unwrap()).unwrap();

        let original = json!({
            "user-linter": {
                "PostToolUse": [{ "matcher": "edit_file", "hooks": [{ "command": "./lint.sh" }] }]
            }
        });
        fs::write(&hooks_path, serde_json::to_string_pretty(&original).unwrap()).unwrap();

        let hook_exe = PathBuf::from(r"D:\TrackA\tracka-hook.exe");
        install_antigravity_hooks(&home, &backup_dir, &hook_exe).unwrap();
        assert!(is_antigravity_hooks_installed(&home));

        let installed: Value =
            serde_json::from_str(&fs::read_to_string(&hooks_path).unwrap()).unwrap();
        assert!(installed["user-linter"].is_object());
        assert!(installed[ANTIGRAVITY_HOOK_KEY]["PreToolUse"].is_null());
        assert!(installed[ANTIGRAVITY_HOOK_KEY]["Stop"].is_array());
        assert!(installed[ANTIGRAVITY_HOOK_KEY]["PostToolUse"].is_array());

        uninstall_antigravity_hooks(&home).unwrap();
        let restored: Value =
            serde_json::from_str(&fs::read_to_string(&hooks_path).unwrap()).unwrap();
        assert_eq!(restored, original);

        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn cursor_install_and_uninstall_preserves_custom_hooks() {
        let home = temp_home("cursor");
        let backup_dir = home.join("backups");
        let hooks_path = cursor_hooks_path(&home);
        fs::create_dir_all(hooks_path.parent().unwrap()).unwrap();

        let original = json!({
            "version": 1,
            "hooks": {
                "afterFileEdit": [{ "command": ".cursor/hooks/prettier.sh" }]
            }
        });
        fs::write(&hooks_path, serde_json::to_string_pretty(&original).unwrap()).unwrap();

        let hook_exe = PathBuf::from(r"D:\TrackA\tracka-hook.exe");
        install_cursor_hooks(&home, &backup_dir, &hook_exe).unwrap();
        assert!(is_cursor_hooks_installed(&home));

        let installed: Value =
            serde_json::from_str(&fs::read_to_string(&hooks_path).unwrap()).unwrap();
        assert!(installed["hooks"]["preToolUse"].is_null());
        assert_eq!(installed["hooks"]["afterFileEdit"].as_array().unwrap().len(), 2);

        uninstall_cursor_hooks(&home).unwrap();
        let restored: Value =
            serde_json::from_str(&fs::read_to_string(&hooks_path).unwrap()).unwrap();
        assert_eq!(restored, original);

        let _ = fs::remove_dir_all(&home);
    }
}
