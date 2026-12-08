use crate::wsl::windows_to_wsl_path;
use crate::AdapterError;
use serde_json::{json, Map, Value};
use std::fs;
use std::path::{Path, PathBuf};
use toml_edit::{Array, DocumentMut, Item, Value as TomlValue};
use tracka_protocol::{
    atomic_replace_file, is_event_safe_to_mount, is_valid_identifier, now_epoch_ms, AgentKind,
    EnvContext,
};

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

/// Officially verified Gemini CLI observational lifecycle hooks (`BeforeTool` strictly forbidden!).
pub const GEMINI_SAFE_EVENTS: &[(&str, &str)] = &[
    ("BeforeAgent", "*"),
    ("AfterAgent", "*"),
    ("AfterTool", ".*"),
    ("Notification", "*"),
];

use std::sync::atomic::{AtomicU64, Ordering};

static BACKUP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Formats the hook shell command for native or WSL2 environments.
/// - Native Windows: `"C:/.../tracka-hook.exe"` (works in both `cmd /c` and Git Bash).
/// - WSL2: `"/mnt/c/.../tracka-hook.exe" emit --agent ... --event ... --env wsl:<distro>` (zero-firewall WSL Interop).
pub fn format_hook_command_for_env(
    hook_binary: &Path,
    agent: &AgentKind,
    event: &str,
    env: &EnvContext,
) -> String {
    match env {
        EnvContext::Wsl { distro } => {
            let safe_distro = if is_valid_identifier(distro) {
                distro.as_str()
            } else {
                "Ubuntu"
            };
            let bin_str = windows_to_wsl_path(hook_binary)
                .unwrap_or_else(|| hook_binary.to_string_lossy().replace('\\', "/"));
            format!(
                "\"{}\" emit --agent {} --event {} --env wsl:{}",
                bin_str,
                agent.as_str(),
                event,
                safe_distro
            )
        }
        _ => {
            let bin_str = hook_binary.to_string_lossy().replace('\\', "/");
            format!(
                "\"{}\" emit --agent {} --event {}",
                bin_str,
                agent.as_str(),
                event
            )
        }
    }
}

pub fn format_hook_command(hook_binary: &Path, agent: &AgentKind, event: &str) -> String {
    format_hook_command_for_env(hook_binary, agent, event, &EnvContext::current_native())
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
    atomic_replace_file(&tmp_path, path)?;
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
    install_claude_hooks_for_env(
        home_dir,
        backup_dir,
        hook_binary,
        &EnvContext::current_native(),
    )
}

pub fn install_claude_hooks_for_env(
    home_dir: &Path,
    backup_dir: &Path,
    hook_binary: &Path,
    env: &EnvContext,
) -> Result<Option<PathBuf>, AdapterError> {
    if let EnvContext::Wsl { distro } = env {
        if !is_valid_identifier(distro) {
            return Err(AdapterError::UnsafeHookEvent(format!("invalid_wsl_distro:{}", distro)));
        }
    }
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
                    "command": format_hook_command_for_env(hook_binary, &AgentKind::ClaudeCode, event, env)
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

// ---------------- Codex CLI (`~/.codex/config.toml`) ----------------

pub fn codex_config_path(home_dir: &Path) -> PathBuf {
    home_dir.join(".codex").join("config.toml")
}

fn read_toml_array_strings(item: &Item) -> Option<Vec<String>> {
    let arr = item.as_array()?;
    let mut out = Vec::with_capacity(arr.len());
    for v in arr.iter() {
        out.push(v.as_str()?.to_string());
    }
    Some(out)
}

fn extract_chain_path_from_notify(argv: &[String]) -> Option<PathBuf> {
    for pair in argv.windows(2) {
        if pair[0] == "--chain" && !pair[1].trim().is_empty() {
            return Some(PathBuf::from(&pair[1]));
        }
    }
    None
}

fn write_text_atomic(path: &Path, content: &str) -> Result<(), AdapterError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp_path = path.with_extension("tracka.tmp");
    fs::write(&tmp_path, content.as_bytes())?;
    atomic_replace_file(&tmp_path, path)?;
    Ok(())
}

fn stable_path_tag(path: &Path) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in path.to_string_lossy().as_bytes() {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

pub fn is_codex_hooks_installed(home_dir: &Path) -> bool {
    let path = codex_config_path(home_dir);
    let Ok(raw) = fs::read_to_string(&path) else {
        return false;
    };
    let Ok(doc) = raw.parse::<DocumentMut>() else {
        return false;
    };
    doc.get("notify")
        .and_then(read_toml_array_strings)
        .map(|argv| argv.iter().any(|s| s.contains(TRACKA_MARKER)))
        .unwrap_or(false)
}

/// Losslessly injects TrackA into top-level `notify = [...]` inside `~/.codex/config.toml`
/// using `toml_edit`, preserving 100% of user comments, formatting, and `[table]` sections.
/// If a non-TrackA `notify` command already exists (e.g., Codex Desktop `codex-computer-use.exe`),
/// saves it into a chain JSON file and forwards through `--chain` so zero existing functionality breaks!
pub fn install_codex_hooks_for_env(
    home_dir: &Path,
    backup_dir: &Path,
    hook_binary: &Path,
    env: &EnvContext,
) -> Result<Option<PathBuf>, AdapterError> {
    if let EnvContext::Wsl { distro } = env {
        if !is_valid_identifier(distro) {
            return Err(AdapterError::UnsafeHookEvent(format!("invalid_wsl_distro:{}", distro)));
        }
    }
    let path = codex_config_path(home_dir);
    let backup = backup_existing_file(backup_dir, &AgentKind::CodexCli, &path)?;

    let existing_raw = if path.exists() {
        fs::read_to_string(&path)?
    } else {
        String::new()
    };
    let mut doc = existing_raw
        .parse::<DocumentMut>()
        .map_err(|e| AdapterError::Parse(format!("Invalid Codex config.toml: {}", e)))?;

    let mut existing_chain_file: Option<PathBuf> = None;
    if let Some(existing_argv) = doc.get("notify").and_then(read_toml_array_strings) {
        let already_tracka = existing_argv.iter().any(|s| s.contains(TRACKA_MARKER));
        if already_tracka {
            existing_chain_file = extract_chain_path_from_notify(&existing_argv);
        } else if !existing_argv.is_empty() {
            fs::create_dir_all(backup_dir)?;
            let chain_path = backup_dir.join(format!(
                "codex_notify_chain_{:016x}.json",
                stable_path_tag(&path)
            ));
            let serialized = serde_json::to_string_pretty(&existing_argv)
                .map_err(|e| AdapterError::Parse(e.to_string()))?;
            fs::write(&chain_path, serialized)?;
            existing_chain_file = Some(chain_path);
        }
    }

    let bin_arg = match env {
        EnvContext::Wsl { .. } => windows_to_wsl_path(hook_binary)
            .unwrap_or_else(|| hook_binary.to_string_lossy().replace('\\', "/")),
        _ => hook_binary.to_string_lossy().replace('\\', "/"),
    };

    let mut notify_arr = Array::new();
    notify_arr.push(bin_arg);
    notify_arr.push("emit");
    notify_arr.push("--agent");
    notify_arr.push(AgentKind::CodexCli.as_str());
    notify_arr.push("--event");
    notify_arr.push("notify");
    if let EnvContext::Wsl { distro } = env {
        notify_arr.push("--env");
        notify_arr.push(format!("wsl:{}", distro));
    }
    if let Some(ref chain_path) = existing_chain_file {
        notify_arr.push("--chain");
        notify_arr.push(chain_path.to_string_lossy().replace('\\', "/"));
    }

    // Mutate `doc` in-place so `toml_edit` preserves 100% of Key prefix/suffix comments!
    // In `toml_edit`, root scalar/array items are always serialized BEFORE `[table]` headers.
    if let Some(existing_item) = doc.get_mut("notify") {
        let mut new_val = TomlValue::Array(notify_arr);
        if let Some(old_val) = existing_item.as_value() {
            *new_val.decor_mut() = old_val.decor().clone();
        }
        *existing_item = Item::Value(new_val);
    } else {
        doc.insert("notify", Item::Value(TomlValue::Array(notify_arr)));
    }
    write_text_atomic(&path, &doc.to_string())?;
    Ok(backup)
}

pub fn uninstall_codex_hooks(home_dir: &Path) -> Result<(), AdapterError> {
    let path = codex_config_path(home_dir);
    if !path.exists() {
        return Ok(());
    }
    let raw = fs::read_to_string(&path)?;
    let mut doc = raw
        .parse::<DocumentMut>()
        .map_err(|e| AdapterError::Parse(format!("Invalid Codex config.toml: {}", e)))?;

    let Some(argv) = doc.get("notify").and_then(read_toml_array_strings) else {
        return Ok(());
    };
    if !argv.iter().any(|s| s.contains(TRACKA_MARKER)) {
        return Ok(());
    }

    if let Some(chain_path) = extract_chain_path_from_notify(&argv) {
        if let Ok(chain_raw) = fs::read_to_string(&chain_path) {
            if let Ok(orig_argv) = serde_json::from_str::<Vec<String>>(&chain_raw) {
                let mut restored = Array::new();
                for s in orig_argv {
                    restored.push(s);
                }
                doc["notify"] = Item::Value(TomlValue::Array(restored));
                let _ = fs::remove_file(&chain_path);
                write_text_atomic(&path, &doc.to_string())?;
                return Ok(());
            }
        }
    }

    doc.remove("notify");
    write_text_atomic(&path, &doc.to_string())?;
    Ok(())
}

// ---------------- Gemini CLI (`~/.gemini/settings.json`) ----------------

pub fn gemini_settings_path(home_dir: &Path) -> PathBuf {
    home_dir.join(".gemini").join("settings.json")
}

pub fn is_gemini_hooks_installed(home_dir: &Path) -> bool {
    let path = gemini_settings_path(home_dir);
    let Ok(root) = read_json_object_or_empty(&path) else {
        return false;
    };
    root.get("hooks")
        .map(value_contains_tracka_marker)
        .unwrap_or(false)
}

pub fn install_gemini_hooks_for_env(
    home_dir: &Path,
    backup_dir: &Path,
    hook_binary: &Path,
    env: &EnvContext,
) -> Result<Option<PathBuf>, AdapterError> {
    if let EnvContext::Wsl { distro } = env {
        if !is_valid_identifier(distro) {
            return Err(AdapterError::UnsafeHookEvent(format!("invalid_wsl_distro:{}", distro)));
        }
    }
    let path = gemini_settings_path(home_dir);
    let backup = backup_existing_file(backup_dir, &AgentKind::GeminiCli, &path)?;
    let mut root = read_json_object_or_empty(&path)?;

    let hooks_entry = root
        .entry("hooks".to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    let hooks_obj = hooks_entry
        .as_object_mut()
        .ok_or_else(|| AdapterError::Parse("`hooks` in Gemini settings.json is not an object".into()))?;

    for &(event, matcher) in GEMINI_SAFE_EVENTS {
        if !is_event_safe_to_mount(&AgentKind::GeminiCli, event) {
            return Err(AdapterError::UnsafeHookEvent(format!("gemini_cli:{}", event)));
        }
        let arr_val = hooks_obj
            .entry(event.to_string())
            .or_insert_with(|| Value::Array(Vec::new()));
        let arr = arr_val
            .as_array_mut()
            .ok_or_else(|| AdapterError::Parse(format!("Gemini event {} is not an array", event)))?;

        arr.retain(|item| !value_contains_tracka_marker(item));
        arr.push(json!({
            "matcher": matcher,
            "hooks": [
                {
                    "name": format!("tracka-{}", event.to_ascii_lowercase()),
                    "type": "command",
                    "command": format_hook_command_for_env(hook_binary, &AgentKind::GeminiCli, event, env),
                    "timeout": 5000
                }
            ]
        }));
    }

    debug_assert!(!hooks_obj.contains_key("BeforeTool"));
    write_json_pretty_atomic(&path, &root)?;
    Ok(backup)
}

pub fn uninstall_gemini_hooks(home_dir: &Path) -> Result<(), AdapterError> {
    let path = gemini_settings_path(home_dir);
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

    #[test]
    fn codex_toml_preserves_comments_places_notify_before_tables_and_chains_existing_notify() {
        let home = temp_home("codex");
        let backup_dir = home.join("backups");
        let cfg_path = codex_config_path(&home);
        fs::create_dir_all(cfg_path.parent().unwrap()).unwrap();

        let original_toml = r#"# User top comment must survive!
model = "gpt-5.3-codex"
# Existing Codex Desktop notify hook must be chained and restored on uninstall
notify = [ "C:\\Program Files\\Codex\\codex-computer-use.exe", "turn-ended" ]

[plugins."github@openai-curated"]
# Plugin comment must survive!
enabled = true

[windows]
sandbox = "unelevated"
"#;
        fs::write(&cfg_path, original_toml).unwrap();

        let hook_exe = PathBuf::from(r"C:\Users\wudon\.tracka\bin\tracka-hook.exe");
        let bak = install_codex_hooks_for_env(
            &home,
            &backup_dir,
            &hook_exe,
            &EnvContext::WindowsNative,
        )
        .unwrap();
        assert!(bak.is_some());
        assert!(is_codex_hooks_installed(&home));

        let after_install = fs::read_to_string(&cfg_path).unwrap();
        assert!(after_install.contains("# User top comment must survive!"));
        assert!(after_install.contains("# Plugin comment must survive!"));
        assert!(after_install.contains("tracka-hook.exe"));
        assert!(after_install.contains("--chain"));
        let notify_pos = after_install.find("notify =").unwrap();
        let table_pos = after_install.find("[plugins.").unwrap();
        assert!(notify_pos < table_pos, "notify MUST appear before first [table]!");

        install_codex_hooks_for_env(&home, &backup_dir, &hook_exe, &EnvContext::WindowsNative)
            .unwrap();
        assert!(fs::read_to_string(&cfg_path).unwrap().contains("--chain"));

        uninstall_codex_hooks(&home).unwrap();
        assert!(!is_codex_hooks_installed(&home));
        let restored = fs::read_to_string(&cfg_path).unwrap();
        assert!(restored.contains("# User top comment must survive!"));
        assert!(restored.contains("# Plugin comment must survive!"));
        assert!(restored.contains("codex-computer-use.exe"));
        assert!(restored.contains("turn-ended"));
        assert!(!restored.contains("tracka-hook"));

        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn codex_toml_fresh_notify_inserts_before_first_table_and_removes_cleanly() {
        let home = temp_home("codex-fresh");
        let backup_dir = home.join("backups");
        let cfg_path = codex_config_path(&home);
        fs::create_dir_all(cfg_path.parent().unwrap()).unwrap();

        let original_toml = "# Top comment\nmodel = \"o3\"\n\n[tui]\nnotifications = true\n";
        fs::write(&cfg_path, original_toml).unwrap();

        let hook_exe = PathBuf::from(r"C:\Users\wudon\.tracka\bin\tracka-hook.exe");
        let wsl_env = EnvContext::Wsl {
            distro: "Ubuntu".to_string(),
        };
        install_codex_hooks_for_env(&home, &backup_dir, &hook_exe, &wsl_env).unwrap();

        let after_install = fs::read_to_string(&cfg_path).unwrap();
        assert!(after_install.contains("/mnt/c/Users/wudon/.tracka/bin/tracka-hook.exe"));
        assert!(after_install.contains("wsl:Ubuntu"));
        let notify_pos = after_install.find("notify =").unwrap();
        let tui_pos = after_install.find("[tui]").unwrap();
        assert!(notify_pos < tui_pos, "fresh notify MUST appear before [tui]!");

        uninstall_codex_hooks(&home).unwrap();
        let restored = fs::read_to_string(&cfg_path).unwrap();
        assert!(!restored.contains("notify ="));
        assert!(restored.contains("# Top comment"));
        assert!(restored.contains("notifications = true"));

        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn gemini_cli_install_never_mounts_before_tool_and_preserves_user_settings() {
        let home = temp_home("gemini");
        let backup_dir = home.join("backups");
        let cfg_path = gemini_settings_path(&home);
        fs::create_dir_all(cfg_path.parent().unwrap()).unwrap();

        let original = json!({
            "theme": "Default",
            "hooks": {
                "AfterAgent": [
                    {
                        "matcher": "*",
                        "hooks": [{ "name": "user-custom", "type": "command", "command": "./my-notify.sh" }]
                    }
                ]
            }
        });
        fs::write(&cfg_path, serde_json::to_string_pretty(&original).unwrap()).unwrap();

        let hook_exe = PathBuf::from(r"C:\Users\wudon\.tracka\bin\tracka-hook.exe");
        install_gemini_hooks_for_env(&home, &backup_dir, &hook_exe, &EnvContext::WindowsNative)
            .unwrap();
        assert!(is_gemini_hooks_installed(&home));

        let installed: Value =
            serde_json::from_str(&fs::read_to_string(&cfg_path).unwrap()).unwrap();
        assert_eq!(installed["theme"], "Default");
        assert!(installed["hooks"]["BeforeTool"].is_null());
        assert_eq!(installed["hooks"]["AfterAgent"].as_array().unwrap().len(), 2);
        assert!(installed["hooks"]["Notification"].is_array());

        uninstall_gemini_hooks(&home).unwrap();
        assert!(!is_gemini_hooks_installed(&home));
        let restored: Value =
            serde_json::from_str(&fs::read_to_string(&cfg_path).unwrap()).unwrap();
        assert_eq!(restored, original);

        let _ = fs::remove_dir_all(&home);
    }
}
