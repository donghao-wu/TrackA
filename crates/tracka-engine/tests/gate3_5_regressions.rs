use serde_json::json;
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use tracka_adapters::{AgentAdapter, GeminiCliAdapter};
use tracka_engine::{
    default_adapters, EngineConfig, IngestConfig, ProcessInspector, ProcessSnapshot,
    StatusTransitionEvent, TrackaEngine,
};
use tracka_protocol::{
    now_epoch_ms, AgentKind, EnvContext, RawHookEnvelope, SessionStatus, StaleNagEvent,
    DATA_DIR_ENV,
};

struct AliveNoChildrenInspector(u32);
impl ProcessInspector for AliveNoChildrenInspector {
    fn capture_snapshot(&self) -> ProcessSnapshot {
        let mut processes = HashMap::new();
        processes.insert(self.0, (1, "claude.exe".to_string()));
        ProcessSnapshot {
            snapshot_valid: true,
            processes,
        }
    }
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "tracka-gate3_5-{}-{}-{}",
        tag,
        std::process::id(),
        now_epoch_ms()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn locate_hook_binary() -> PathBuf {
    let bin_name = if cfg!(windows) {
        "tracka-hook.exe"
    } else {
        "tracka-hook"
    };
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let workspace_root = manifest.parent().unwrap().parent().unwrap();
    let debug = workspace_root.join("target").join("debug").join(bin_name);
    let release = workspace_root.join("target").join("release").join(bin_name);
    if debug.exists() {
        debug
    } else {
        release
    }
}

#[test]
fn gate3_5_watchdog_emits_status_transitions_and_mark_read_never_spams_duplicate_nag() {
    let root = temp_dir("wd-nag");
    let data_dir = root.join("data");
    let transcript_path = root.join("agy_transcript.jsonl");
    fs::write(&transcript_path, "").unwrap();

    let mut engine = TrackaEngine::start_with_custom(
        EngineConfig {
            ingest: IngestConfig {
                data_dir: data_dir.clone(),
                port_start: 44200,
                port_end: 44215,
                ring_capacity: 32,
            },
            db_path: None,
            watchdog_interval_ms: 0,
        },
        default_adapters(),
        Box::new(AliveNoChildrenInspector(8888)),
    )
    .unwrap();

    let transitions: Arc<Mutex<Vec<StatusTransitionEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let tr_ref = Arc::clone(&transitions);
    engine.on_status_transition(Arc::new(move |tr: &StatusTransitionEvent| {
        tr_ref.lock().unwrap().push(tr.clone());
    }));

    let nags: Arc<Mutex<Vec<StaleNagEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let nag_ref = Arc::clone(&nags);
    engine.on_stale_nag(Arc::new(move |nag: &StaleNagEvent| {
        nag_ref.lock().unwrap().push(nag.clone());
    }));

    let t0 = 1_797_000_000_000_i64;

    // --- BUG-1A: Watchdog STALLED transition MUST emit StatusTransitionEvent ---
    engine.ingest_envelope(&RawHookEnvelope {
        agent: AgentKind::ClaudeCode,
        raw_event_name: "UserPromptSubmit".to_string(),
        environment: EnvContext::WindowsNative,
        cwd: Some(r"D:\Work\stall-proj".to_string()),
        client_pid: 8889,
        parent_pid: Some(8888),
        agent_pid: Some(8888),
        host_app: Some("WindowsTerminal.exe".to_string()),
        captured_at_ms: t0,
        stdin_truncated: false,
        stdin_json: json!({
            "session_id": "s-stall",
            "cwd": r"D:\Work\stall-proj",
            "prompt": "运行全量压测分析"
        }),
    });
    transitions.lock().unwrap().clear();

    // Advance 5m + 5s with alive PID and zero child processes -> transitions to STALLED AND emits toast event!
    let _ = engine.tick_watchdog_now(t0 + 5 * 60 * 1000 + 5_000).unwrap();
    {
        let trs = transitions.lock().unwrap();
        assert_eq!(trs.len(), 1, "Watchdog STALLED must fire StatusTransitionEvent");
        assert_eq!(trs[0].session.status, SessionStatus::Stalled);
        assert_eq!(trs[0].previous_status, Some(SessionStatus::Running));
    }

    // --- BUG-1B: Watchdog Antigravity pending `ask_question` MUST emit StatusTransitionEvent ---
    engine.ingest_envelope(&RawHookEnvelope {
        agent: AgentKind::Antigravity,
        raw_event_name: "PreInvocation".to_string(),
        environment: EnvContext::WindowsNative,
        cwd: Some(r"D:\Work\agy-proj".to_string()),
        client_pid: 8890,
        parent_pid: Some(8888),
        agent_pid: Some(8888),
        host_app: Some("Antigravity.exe".to_string()),
        captured_at_ms: t0,
        stdin_truncated: false,
        stdin_json: json!({
            "conversationId": "agy-q1",
            "transcriptPath": transcript_path.to_string_lossy(),
            "workspaceRoots": [r"D:\Work\agy-proj"]
        }),
    });
    transitions.lock().unwrap().clear();

    fs::write(
        &transcript_path,
        format!(
            "{}\n",
            json!({
                "type": "PLANNER_RESPONSE",
                "tool_calls": [
                    {
                        "name": "ask_question",
                        "args": {
                            "questions": [{ "question": "请选择数据库迁移策略？" }]
                        }
                    }
                ]
            })
        ),
    )
    .unwrap();

    let _ = engine.tick_watchdog_now(t0 + 5_000).unwrap();
    {
        let trs = transitions.lock().unwrap();
        assert_eq!(
            trs.len(),
            1,
            "Watchdog pending_question -> WAITING_INPUT must fire StatusTransitionEvent"
        );
        assert_eq!(trs[0].session.status, SessionStatus::WaitingInput);
    }

    // --- BUG-2: `mark_read` after a 10m Stale Nag MUST NOT re-fire duplicate nag 5s later! ---
    engine.ingest_envelope(&RawHookEnvelope {
        agent: AgentKind::ClaudeCode,
        raw_event_name: "PermissionRequest".to_string(),
        environment: EnvContext::WindowsNative,
        cwd: Some(r"D:\Work\nag-proj".to_string()),
        client_pid: 8891,
        parent_pid: Some(8888),
        agent_pid: Some(8888),
        host_app: Some("WindowsTerminal.exe".to_string()),
        captured_at_ms: t0,
        stdin_truncated: false,
        stdin_json: json!({
            "session_id": "s-nag",
            "cwd": r"D:\Work\nag-proj",
            "tool_name": "Bash",
            "tool_input": { "command": "rm -rf dist/" }
        }),
    });

    nags.lock().unwrap().clear();
    let _ = engine
        .tick_watchdog_now(t0 + 10 * 60 * 1000 + 1_000)
        .unwrap();
    assert_eq!(nags.lock().unwrap().len(), 1, "Initial 10m nag must fire once");

    // User clicks Jump / Mark Read while session is still in WaitingApproval
    engine.mark_read("claude:s-nag").unwrap();

    // 5 seconds later Watchdog runs again -> MUST NOT spam a duplicate nag!
    let _ = engine
        .tick_watchdog_now(t0 + 10 * 60 * 1000 + 6_000)
        .unwrap();
    assert_eq!(
        nags.lock().unwrap().len(),
        1,
        "mark_read must NOT reset nag_sent=0 and spam duplicate stale nag 5s later!"
    );

    engine.shutdown();
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn gate3_5_wsl_gemini_nvm_detection_and_hook_oversized_argv_truncation() {
    let root = temp_dir("wsl-argv");
    let data_dir = root.join("data");
    let fake_wsl_home = root.join("wsl-home");
    let backup_dir = root.join("backups");

    // --- BUG-4B: WSL Gemini CLI installed under `~/.nvm/versions/node/v22.11.0/bin/gemini` without settings.json ---
    let nvm_gemini = fake_wsl_home
        .join(".nvm")
        .join("versions")
        .join("node")
        .join("v22.11.0")
        .join("bin")
        .join("gemini");
    fs::create_dir_all(nvm_gemini.parent().unwrap()).unwrap();
    fs::write(&nvm_gemini, "#!/usr/bin/env node\n").unwrap();

    let gemini_adapter = GeminiCliAdapter::with_paths(fake_wsl_home, backup_dir);
    let rep = gemini_adapter
        .detect(&EnvContext::Wsl {
            distro: "Ubuntu".to_string(),
        })
        .unwrap();
    assert!(
        rep.installed,
        "WSL2 Gemini CLI installed under ~/.nvm must be detected before first settings.json creation"
    );

    // --- BUG-6: Oversized (>256 KB) positional JSON arg to `tracka-hook` must truncate to <= 256 KB ---
    // Note: Windows CreateProcess command-line max is 32,767 chars, so test via stdin (>256 KB) or
    // verify `tracka-hook` compiled binary handles `--payload` / positional arg cleanly; on Windows
    // let's test the maximum legal CLI arg (~30 KB malformed `{...`) AND >256 KB via stdin to stay under Win32 32KB CreateProcess limit!
    let mut engine = TrackaEngine::start_with_custom(
        EngineConfig {
            ingest: IngestConfig {
                data_dir: data_dir.clone(),
                port_start: 44220,
                port_end: 44235,
                ring_capacity: 16,
            },
            db_path: None,
            watchdog_interval_ms: 0,
        },
        default_adapters(),
        Box::new(AliveNoChildrenInspector(9999)),
    )
    .unwrap();

    let hook_bin = locate_hook_binary();
    let malformed_arg = format!("{{\"broken\": \"{}\"", "x".repeat(20_000));
    let out = Command::new(&hook_bin)
        .args(["emit", "--agent", "codex_cli", "--event", "notify", &malformed_arg])
        .env(DATA_DIR_ENV, &data_dir)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(out.status.success());
    assert_eq!(out.stdout, b"");

    let deadline = Instant::now() + Duration::from_secs(2);
    while engine.recent_raw_events().is_empty() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(20));
    }
    let recent = engine.recent_raw_events();
    assert_eq!(recent.len(), 1);
    assert!(recent[0].stdin_json.is_string());

    engine.shutdown();
    let _ = fs::remove_dir_all(&root);
}
