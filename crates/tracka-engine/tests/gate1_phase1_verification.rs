use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tracka_adapters::{
    AgentAdapter, AntigravityAdapter, ClaudeCodeAdapter, CursorAdapter,
};
use tracka_engine::{
    EngineConfig, IngestConfig, ProcessInspector, ProcessSnapshot, TrackaEngine,
};
use tracka_protocol::{
    now_epoch_ms, AgentKind, ApprovalConfidence, EnvContext, GoalSource, RawHookEnvelope,
    SessionStatus, DATA_DIR_ENV,
};

#[derive(Clone, Default)]
struct MockProcessInspector {
    state: Arc<Mutex<ProcessSnapshot>>,
}

impl MockProcessInspector {
    fn set_process(&self, pid: u32, ppid: u32, exe: &str) {
        let mut guard = self.state.lock().unwrap();
        guard.snapshot_valid = true;
        guard
            .processes
            .insert(pid, (ppid, exe.to_ascii_lowercase()));
    }

    fn remove_process(&self, pid: u32) {
        let mut guard = self.state.lock().unwrap();
        guard.snapshot_valid = true;
        guard.processes.remove(&pid);
    }
}

impl ProcessInspector for MockProcessInspector {
    fn capture_snapshot(&self) -> ProcessSnapshot {
        self.state.lock().unwrap().clone()
    }
}

fn make_sandbox(tag: &str) -> (PathBuf, PathBuf) {
    let base = std::env::temp_dir().join(format!(
        "tracka-gate1-{}-{}-{}",
        tag,
        std::process::id(),
        now_epoch_ms()
    ));
    let home = base.join("home");
    let data = base.join("data");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&data).unwrap();
    (home, data)
}

fn sandbox_adapters(home: &PathBuf, data: &PathBuf) -> HashMap<AgentKind, Box<dyn AgentAdapter>> {
    let backups = data.join("backups");
    let mut map: HashMap<AgentKind, Box<dyn AgentAdapter>> = HashMap::new();
    map.insert(
        AgentKind::ClaudeCode,
        Box::new(ClaudeCodeAdapter::with_paths(home.clone(), backups.clone())),
    );
    map.insert(
        AgentKind::Antigravity,
        Box::new(AntigravityAdapter::with_paths(
            home.clone(),
            backups.clone(),
        )),
    );
    map.insert(
        AgentKind::Cursor,
        Box::new(CursorAdapter::with_paths(home.clone(), backups)),
    );
    map
}

#[test]
fn gate1_fsm_dirty_prompts_subagents_disambiguation_and_transient_filter() {
    let (home, data) = make_sandbox("fsm");
    let mock_proc = MockProcessInspector::default();
    mock_proc.set_process(1001, 500, "claude.exe");
    mock_proc.set_process(2002, 500, "language_server_windows_x64.exe");

    let mut engine = TrackaEngine::start_with_custom(
        EngineConfig {
            ingest: IngestConfig {
                data_dir: data.clone(),
                port_start: 0,
                port_end: 0,
                ring_capacity: 64,
            },
            db_path: Some(data.join("tracka.db")),
            watchdog_interval_ms: 0,
        },
        sandbox_adapters(&home, &data),
        Box::new(mock_proc.clone()),
    )
    .expect("engine starts");

    let t0 = 1_700_000_000_000i64;

    // 1) Claude session starts in repo TrackA with dirty stack-trace prompt + leaked secret
    engine.ingest_envelope(&RawHookEnvelope {
        agent: AgentKind::ClaudeCode,
        raw_event_name: "UserPromptSubmit".to_string(),
        environment: EnvContext::WindowsNative,
        cwd: Some(r"d:\Coding\my_project\TrackA".to_string()),
        client_pid: 9001,
        parent_pid: Some(1001),
        agent_pid: Some(1001),
        host_app: Some("WindowsTerminal.exe".to_string()),
        captured_at_ms: t0,
        stdin_truncated: false,
        stdin_json: json!({
            "session_id": "c-main",
            "cwd": r"d:\Coding\my_project\TrackA",
            "prompt": "Traceback (most recent call last):\n  File \"D:\\app\\x.py\", line 9\n修复 OAuth 登录并发锁问题 key=sk-proj-1234567890abcdefghijkl"
        }),
    });

    // Follow-up trivial prompt "继续" must NOT overwrite the cleaned goal!
    engine.ingest_envelope(&RawHookEnvelope {
        agent: AgentKind::ClaudeCode,
        raw_event_name: "UserPromptSubmit".to_string(),
        environment: EnvContext::WindowsNative,
        cwd: Some(r"d:\Coding\my_project\TrackA".to_string()),
        client_pid: 9002,
        parent_pid: Some(1001),
        agent_pid: Some(1001),
        host_app: Some("WindowsTerminal.exe".to_string()),
        captured_at_ms: t0 + 2_000,
        stdin_truncated: false,
        stdin_json: json!({
            "session_id": "c-main",
            "prompt": "继续"
        }),
    });

    // Subagent spawn & stop must fold into c-main without adding a second top-level session!
    engine.ingest_envelope(&RawHookEnvelope {
        agent: AgentKind::ClaudeCode,
        raw_event_name: "SubagentStart".to_string(),
        environment: EnvContext::WindowsNative,
        cwd: None,
        client_pid: 9003,
        parent_pid: Some(1001),
        agent_pid: Some(1001),
        host_app: None,
        captured_at_ms: t0 + 3_000,
        stdin_truncated: false,
        stdin_json: json!({ "session_id": "c-main" }),
    });

    let c_rec = engine.get_session("claude:c-main").expect("claude session exists");
    assert_eq!(c_rec.active_subagent_count, 1);
    assert_eq!(c_rec.context.goal_source, GoalSource::CleanedPrompt);
    let goal = c_rec.context.goal.unwrap();
    assert!(goal.contains("修复 OAuth 登录并发锁问题"));
    assert!(goal.contains("sk-***REDACTED***"));
    assert!(!goal.contains("Traceback"));
    assert_eq!(c_rec.disambiguation_index, 0);

    // 2) Concurrent Antigravity session in the SAME repo (WSL path form `/mnt/d/...`) -> triggers #1 / #2 disambiguation!
    engine.ingest_envelope(&RawHookEnvelope {
        agent: AgentKind::Antigravity,
        raw_event_name: "PostToolUse".to_string(),
        environment: EnvContext::WindowsNative,
        cwd: Some("/mnt/d/Coding/my_project/TrackA".to_string()),
        client_pid: 9010,
        parent_pid: Some(2002),
        agent_pid: Some(2002),
        host_app: Some("Antigravity.exe".to_string()),
        captured_at_ms: t0 + 4_000,
        stdin_truncated: false,
        stdin_json: json!({
            "conversationId": "agy-1",
            "workspacePaths": ["D:/Coding/my_project/TrackA"],
            "lastUserInput": "<USER_REQUEST>编写 Gate 1 自动化测试</USER_REQUEST><ADDITIONAL_METADATA>time</ADDITIONAL_METADATA>",
            "toolCall": {
                "name": "update_steps",
                "args": {
                    "steps": [
                        { "title": "Init SQLite WAL", "status": "done" },
                        { "title": "Test Watchdog", "status": "in_progress" }
                    ]
                }
            }
        }),
    });

    let active = engine.list_sessions(false);
    assert_eq!(active.len(), 2, "Only 2 top-level sessions (subagent folded)");
    let c_after = engine.get_session("claude:c-main").unwrap();
    let a_after = engine.get_session("antigravity:agy-1").unwrap();
    assert_eq!(c_after.disambiguation_index, 1);
    assert_eq!(a_after.disambiguation_index, 2);
    assert_eq!(a_after.context.steps.len(), 2);
    assert_eq!(a_after.context.goal.as_deref(), Some("编写 Gate 1 自动化测试"));

    // 3) Transient <5s headless `claude -p` script -> silently archived, zero top-level clutter!
    engine.ingest_envelope(&RawHookEnvelope {
        agent: AgentKind::ClaudeCode,
        raw_event_name: "SessionStart".to_string(),
        environment: EnvContext::WindowsNative,
        cwd: Some("D:/Temp".to_string()),
        client_pid: 9020,
        parent_pid: None,
        agent_pid: None,
        host_app: None,
        captured_at_ms: t0 + 5_000,
        stdin_truncated: false,
        stdin_json: json!({ "session_id": "c-headless" }),
    });
    engine.ingest_envelope(&RawHookEnvelope {
        agent: AgentKind::ClaudeCode,
        raw_event_name: "SessionEnd".to_string(),
        environment: EnvContext::WindowsNative,
        cwd: Some("D:/Temp".to_string()),
        client_pid: 9021,
        parent_pid: None,
        agent_pid: None,
        host_app: None,
        captured_at_ms: t0 + 6_500, // 1.5s < 5s threshold
        stdin_truncated: false,
        stdin_json: json!({ "session_id": "c-headless" }),
    });

    assert_eq!(
        engine.list_sessions(false).len(),
        2,
        "Transient <5s headless session must be auto-archived"
    );

    engine.shutdown();
    let _ = fs::remove_dir_all(home.parent().unwrap());
}

#[test]
fn gate1_watchdog_long_build_no_false_alarm_and_killed_process_convergence() {
    let (home, data) = make_sandbox("watchdog");
    let transcript_file = data.join("cursor_transcript.jsonl");
    let mock_proc = MockProcessInspector::default();

    // Cursor host PID = 3000, spawning a long 45-second `cargo.exe` child worker PID = 3001
    mock_proc.set_process(3000, 100, "cursor.exe");
    mock_proc.set_process(3001, 3000, "cargo.exe");

    let mut engine = TrackaEngine::start_with_custom(
        EngineConfig {
            ingest: IngestConfig {
                data_dir: data.clone(),
                port_start: 0,
                port_end: 0,
                ring_capacity: 64,
            },
            db_path: Some(data.join("tracka.db")),
            watchdog_interval_ms: 0,
        },
        sandbox_adapters(&home, &data),
        Box::new(mock_proc.clone()),
    )
    .expect("engine starts");

    let t0 = 1_700_000_100_000i64;
    engine.ingest_envelope(&RawHookEnvelope {
        agent: AgentKind::Cursor,
        raw_event_name: "beforeSubmitPrompt".to_string(),
        environment: EnvContext::WindowsNative,
        cwd: Some("D:/Coding/App".to_string()),
        client_pid: 9100,
        parent_pid: Some(3000),
        agent_pid: Some(3000),
        host_app: Some("Cursor.exe".to_string()),
        captured_at_ms: t0,
        stdin_truncated: false,
        stdin_json: json!({
            "conversation_id": "cur-1",
            "workspace_roots": ["D:/Coding/App"],
            "prompt": "编译整个 Rust 工程并修复报错",
            "transcript_path": transcript_file.to_string_lossy()
        }),
    });

    // 45 seconds later: `cargo.exe` child worker is STILL running -> MUST remain RUNNING (ZERO false approval alarm!)
    engine.tick_watchdog_now(t0 + 45_000).unwrap();
    let rec_building = engine.get_session("cursor:cur-1").unwrap();
    assert_eq!(
        rec_building.status,
        SessionStatus::Running,
        "Active child worker cargo.exe must prevent false-positive WaitingApproval!"
    );
    assert_eq!(engine.summary_counts().waiting_action, 0);

    // Child worker finishes and 20s pass with no child process -> gentle Suspected visual state (NOT Confirmed!)
    mock_proc.remove_process(3001);
    engine.tick_watchdog_now(t0 + 70_000).unwrap();
    let rec_suspected = engine.get_session("cursor:cur-1").unwrap();
    assert_eq!(rec_suspected.status, SessionStatus::WaitingApproval);
    assert_eq!(
        rec_suspected.approval_confidence,
        Some(ApprovalConfidence::Suspected)
    );
    assert_eq!(
        engine.summary_counts().waiting_action,
        0,
        "Suspected state must NOT inflate Confirmed waiting_action alarm counter"
    );

    // User kills Cursor process (`PID 3000` exits) -> Watchdog converges zombie state to Completed within 1 tick!
    mock_proc.remove_process(3000);
    engine.tick_watchdog_now(t0 + 75_000).unwrap();
    let rec_converged = engine.get_session("cursor:cur-1").unwrap();
    assert_eq!(rec_converged.status, SessionStatus::Completed);
    assert_eq!(rec_converged.status_reason.as_deref(), Some("宿主进程已退出"));

    engine.shutdown();
    let _ = fs::remove_dir_all(home.parent().unwrap());
}

#[test]
fn gate1_live_hook_binary_and_real_local_config_lossless_roundtrip() {
    let (home, data) = make_sandbox("live_roundtrip");

    // If the developer's machine has a real `~/.claude/settings.json`, copy it into our sandbox
    // to prove 100% lossless preservation on their actual production configuration!
    if let Some(real_home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
        let real_claude = PathBuf::from(real_home).join(".claude").join("settings.json");
        if real_claude.exists() {
            let dst = home.join(".claude").join("settings.json");
            fs::create_dir_all(dst.parent().unwrap()).unwrap();
            fs::copy(&real_claude, &dst).unwrap();
        }
    }

    let original_claude_val: Option<Value> = {
        let p = home.join(".claude").join("settings.json");
        if p.exists() {
            Some(serde_json::from_str(&fs::read_to_string(&p).unwrap()).unwrap())
        } else {
            None
        }
    };

    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let workspace_root = manifest_dir.parent().unwrap().parent().unwrap();
    let exe_name = if cfg!(windows) {
        "tracka-hook.exe"
    } else {
        "tracka-hook"
    };
    let hook_bin = workspace_root.join("target").join("release").join(exe_name);
    assert!(hook_bin.exists(), "release tracka-hook binary must exist");

    let mut engine = TrackaEngine::start_with_custom(
        EngineConfig {
            ingest: IngestConfig {
                data_dir: data.clone(),
                port_start: 0,
                port_end: 0,
                ring_capacity: 64,
            },
            db_path: Some(data.join("tracka.db")),
            watchdog_interval_ms: 0,
        },
        sandbox_adapters(&home, &data),
        Box::new(MockProcessInspector::default()),
    )
    .expect("engine starts");

    // Install & verify all 3 Phase-1 adapters in sandbox
    for kind in [
        AgentKind::ClaudeCode,
        AgentKind::Antigravity,
        AgentKind::Cursor,
    ] {
        let rep = engine.install_agent_hooks(&kind, &hook_bin).unwrap();
        assert!(rep.hooks_configured, "{} hooks must report configured", kind.as_str());
    }

    // Drive a real end-to-end event pipeline through `tracka-hook.exe` over 127.0.0.1 HTTP into SQLite!
    let emit_via_cli = |agent: &str, event: &str, payload: Value| {
        let mut child = Command::new(&hook_bin)
            .args(["emit", "--agent", agent, "--event", event])
            .env(DATA_DIR_ENV, &data)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(payload.to_string().as_bytes())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success());
        assert!(out.stderr.is_empty());
    };

    let mock_repo = home.parent().unwrap().join("TrackA");
    fs::create_dir_all(mock_repo.join(".git")).unwrap();
    fs::write(mock_repo.join(".git").join("HEAD"), "ref: refs/heads/main\n").unwrap();
    let mock_repo_str = mock_repo.to_string_lossy().replace('\\', "/");

    emit_via_cli(
        "claude_code",
        "UserPromptSubmit",
        json!({
            "session_id": "live-cc",
            "cwd": mock_repo_str,
            "prompt": "实现 SQLite WAL 会话存储模块"
        }),
    );
    emit_via_cli(
        "claude_code",
        "PermissionRequest",
        json!({
            "session_id": "live-cc",
            "tool_name": "Bash",
            "tool_input": { "command": "cargo test --workspace" }
        }),
    );
    emit_via_cli(
        "cursor",
        "afterFileEdit",
        json!({
            "conversation_id": "live-cur",
            "workspace_roots": ["D:/Coding/FrontendApp"],
            "file_path": "D:/Coding/FrontendApp/src/App.tsx"
        }),
    );

    std::thread::sleep(Duration::from_millis(40));

    let cc = engine.get_session("claude:live-cc").expect("live claude session persisted");
    assert_eq!(cc.status, SessionStatus::WaitingApproval);
    assert_eq!(cc.approval_confidence, Some(ApprovalConfidence::Confirmed));
    assert!(cc.host_window.agent_pid.is_some(), "Win32 ancestor agent_pid captured!");
    assert_eq!(cc.git_branch.as_deref(), Some("main"));

    let cur = engine.get_session("cursor:live-cur").expect("live cursor session persisted");
    assert_eq!(cur.context.modified_files, vec!["src/App.tsx".to_string()]);
    assert_eq!(
        cur.host_window.deep_link_uri.as_deref(),
        Some("cursor://file/D:/Coding/FrontendApp")
    );

    // Uninstall all 3 adapters and verify 100% lossless restoration of real `.claude/settings.json`!
    for kind in [
        AgentKind::ClaudeCode,
        AgentKind::Antigravity,
        AgentKind::Cursor,
    ] {
        let rep = engine.uninstall_agent_hooks(&kind).unwrap();
        assert!(!rep.hooks_configured, "{} hooks must uninstall cleanly", kind.as_str());
    }

    if let Some(orig) = original_claude_val {
        let after: Value = serde_json::from_str(
            &fs::read_to_string(home.join(".claude").join("settings.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(
            after, orig,
            "Developer's real ~/.claude/settings.json must be restored 100% byte-semantically identical!"
        );
    }

    engine.shutdown();
    let _ = fs::remove_dir_all(home.parent().unwrap());
}
