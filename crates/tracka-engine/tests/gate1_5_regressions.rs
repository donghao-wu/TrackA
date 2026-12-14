use serde_json::json;
use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tracka_adapters::{AgentAdapter, AntigravityAdapter, ClaudeCodeAdapter, CursorAdapter};
use tracka_engine::{EngineConfig, IngestConfig, OsProcessInspector, TrackaEngine};
use tracka_protocol::{
    now_epoch_ms, AgentKind, EnvContext, RawHookEnvelope, SessionStatus, DATA_DIR_ENV,
};

fn make_sandbox(tag: &str) -> (PathBuf, PathBuf) {
    let base = std::env::temp_dir().join(format!(
        "tracka-gate1_5-{}-{}-{}",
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

fn release_hook_bin() -> PathBuf {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let workspace_root = manifest_dir.parent().unwrap().parent().unwrap();
    let exe_name = if cfg!(windows) {
        "tracka-hook.exe"
    } else {
        "tracka-hook"
    };
    workspace_root.join("target").join("release").join(exe_name)
}

#[test]
fn gate1_5_all_audited_bugs_and_prd_rules_verified() {
    let (home, data) = make_sandbox("all");
    let hook_bin = release_hook_bin();
    assert!(hook_bin.exists(), "release tracka-hook binary must exist");

    // Use real OsProcessInspector to prove BUG-2 (`cmd /c` transient wrapper) does NOT kill live sessions!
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
        Box::new(OsProcessInspector),
    )
    .expect("engine starts");

    // 1) BUG-1 regression: re-entrant listener during `update_user_note` + secret scrubbing
    let listener_hits = Arc::new(AtomicUsize::new(0));
    let hits_clone = Arc::clone(&listener_hits);
    engine.on_sessions_changed(Arc::new(move || {
        hits_clone.fetch_add(1, Ordering::SeqCst);
    }));

    // 2) BUG-3 regression: UTF-8 Chinese workspace prefix slicing must NEVER panic!
    let t0 = 1_700_000_500_000i64;
    engine.ingest_envelope(&RawHookEnvelope {
        agent: AgentKind::Cursor,
        raw_event_name: "afterFileEdit".to_string(),
        environment: EnvContext::WindowsNative,
        cwd: Some("D:/项目/测试".to_string()),
        client_pid: 1,
        parent_pid: None,
        agent_pid: None,
        host_app: None,
        captured_at_ms: t0,
        stdin_truncated: false,
        stdin_json: json!({
            "conversation_id": "cn-path-test",
            "workspace_roots": ["D:/项目/测试"],
            "file_path": "D:/项目/测算.ts"
        }),
    });
    let cn_rec = engine.get_session("cursor:cn-path-test").unwrap();
    assert_eq!(cn_rec.context.modified_files, vec!["D:/项目/测算.ts"]);

    // Verify `update_user_note` scrubs secrets and fires listener cleanly
    engine
        .update_user_note(
            "cursor:cn-path-test",
            Some("check token sk-proj-9999888877776666aaaa".to_string()),
        )
        .unwrap();
    let cn_noted = engine.get_session("cursor:cn-path-test").unwrap();
    assert!(cn_noted
        .context
        .user_note
        .unwrap()
        .contains("sk-***REDACTED***"));
    assert!(listener_hits.load(Ordering::SeqCst) >= 2);

    // 3) BUG-5 regression: Real empirically-verified Antigravity `transcript.jsonl` schema (`PLANNER_RESPONSE`)
    let agy_transcript = data.join("agy_real.jsonl");
    let agy_lines = [
        json!({"step_index": 0, "type": "USER_INPUT", "status": "DONE", "content": "重构认证"}),
        json!({
            "step_index": 1,
            "type": "PLANNER_RESPONSE",
            "status": "RUNNING",
            "tool_calls": [
                {"name": "update_steps", "args": {"steps": [{"title": "Step A", "status": "done"}, {"title": "Step B", "status": "in_progress"}]}},
                {"name": "update_focus", "args": {"focus": "Waiting on schema choice"}},
                {"name": "ask_question", "args": {"questions": [{"question": "选择方案 A 还是方案 B？"}]}}
            ]
        }),
    ];
    fs::write(
        &agy_transcript,
        agy_lines
            .iter()
            .map(|v| v.to_string())
            .collect::<Vec<_>>()
            .join("\n")
            + "\n",
    )
    .unwrap();

    engine.ingest_envelope(&RawHookEnvelope {
        agent: AgentKind::Antigravity,
        raw_event_name: "PreInvocation".to_string(),
        environment: EnvContext::WindowsNative,
        cwd: Some("D:/Coding/App".to_string()),
        client_pid: 2,
        parent_pid: None,
        agent_pid: None,
        host_app: None,
        captured_at_ms: t0,
        stdin_truncated: false,
        stdin_json: json!({
            "conversationId": "agy-real-schema",
            "workspacePaths": ["D:/Coding/App"],
            "transcriptPath": agy_transcript.to_string_lossy(),
            "lastUserInput": "重构认证流程"
        }),
    });
    engine.tick_watchdog_now(t0 + 5_000).unwrap();
    let agy_waiting = engine.get_session("antigravity:agy-real-schema").unwrap();
    assert_eq!(agy_waiting.status, SessionStatus::WaitingInput);
    assert_eq!(
        agy_waiting.status_reason.as_deref(),
        Some("选择方案 A 还是方案 B？")
    );
    assert_eq!(agy_waiting.context.steps.len(), 2);
    assert_eq!(
        agy_waiting.context.current_focus.as_deref(),
        Some("Waiting on schema choice")
    );

    // After user answers, `PostToolUse("ask_question")` resumes `Running` (NOT backwards WaitingInput!)
    engine.ingest_envelope(&RawHookEnvelope {
        agent: AgentKind::Antigravity,
        raw_event_name: "PostToolUse".to_string(),
        environment: EnvContext::WindowsNative,
        cwd: Some("D:/Coding/App".to_string()),
        client_pid: 3,
        parent_pid: None,
        agent_pid: None,
        host_app: None,
        captured_at_ms: t0 + 10_000,
        stdin_truncated: false,
        stdin_json: json!({
            "conversationId": "agy-real-schema",
            "toolCall": { "name": "ask_question", "args": {} }
        }),
    });
    assert_eq!(
        engine
            .get_session("antigravity:agy-real-schema")
            .unwrap()
            .status,
        SessionStatus::Running
    );

    {
        let mut f = fs::OpenOptions::new()
            .append(true)
            .open(&agy_transcript)
            .unwrap();
        writeln!(
            f,
            "{}",
            json!({"step_index": 2, "type": "PLANNER_RESPONSE", "status": "DONE", "content": "已完成认证模块重构并通过全部单元测试。"})
        )
        .unwrap();
    }
    engine.ingest_envelope(&RawHookEnvelope {
        agent: AgentKind::Antigravity,
        raw_event_name: "Stop".to_string(),
        environment: EnvContext::WindowsNative,
        cwd: Some("D:/Coding/App".to_string()),
        client_pid: 4,
        parent_pid: None,
        agent_pid: None,
        host_app: None,
        captured_at_ms: t0 + 25_000,
        stdin_truncated: false,
        stdin_json: json!({
            "conversationId": "agy-real-schema",
            "terminationReason": "NO_TOOL_CALL"
        }),
    });
    let agy_done = engine.get_session("antigravity:agy-real-schema").unwrap();
    assert_eq!(agy_done.status, SessionStatus::Completed);
    assert!(agy_done.flags.unread);
    assert!(agy_done
        .context
        .last_agent_conclusion
        .unwrap()
        .contains("已完成认证模块重构"));

    // 4) PRD §5 Stale Nag Scheduler: 20m unread completed -> fires once then sets nag_sent
    let nag_out = engine
        .tick_watchdog_now(t0 + 25_000 + 21 * 60 * 1000)
        .unwrap();
    assert!(nag_out
        .nag_events
        .iter()
        .any(|n| n.session_id == "antigravity:agy-real-schema"));
    let nag_out_2 = engine
        .tick_watchdog_now(t0 + 25_000 + 25 * 60 * 1000)
        .unwrap();
    assert!(!nag_out_2
        .nag_events
        .iter()
        .any(|n| n.session_id == "antigravity:agy-real-schema"));

    // 5) BUG-6 & PRD §5 `<8s` short-turn anti-noise + SessionStart Idle never Stalled
    engine.ingest_envelope(&RawHookEnvelope {
        agent: AgentKind::ClaudeCode,
        raw_event_name: "SessionStart".to_string(),
        environment: EnvContext::WindowsNative,
        cwd: Some("D:/Coding/IdleRepo".to_string()),
        client_pid: 5,
        parent_pid: None,
        agent_pid: None,
        host_app: None,
        captured_at_ms: t0,
        stdin_truncated: false,
        stdin_json: json!({"session_id": "cc-idle-short"}),
    });
    engine.tick_watchdog_now(t0 + 10 * 60 * 1000).unwrap();
    assert_eq!(
        engine.get_session("claude:cc-idle-short").unwrap().status,
        SessionStatus::Idle
    );

    engine.ingest_envelope(&RawHookEnvelope {
        agent: AgentKind::ClaudeCode,
        raw_event_name: "UserPromptSubmit".to_string(),
        environment: EnvContext::WindowsNative,
        cwd: Some("D:/Coding/IdleRepo".to_string()),
        client_pid: 6,
        parent_pid: None,
        agent_pid: None,
        host_app: None,
        captured_at_ms: t0 + 10 * 60 * 1000 + 1_000,
        stdin_truncated: false,
        stdin_json: json!({"session_id": "cc-idle-short", "prompt": "解释一下什么是 WAL 模式"}),
    });
    engine.ingest_envelope(&RawHookEnvelope {
        agent: AgentKind::ClaudeCode,
        raw_event_name: "Stop".to_string(),
        environment: EnvContext::WindowsNative,
        cwd: Some("D:/Coding/IdleRepo".to_string()),
        client_pid: 7,
        parent_pid: None,
        agent_pid: None,
        host_app: None,
        captured_at_ms: t0 + 10 * 60 * 1000 + 3_000, // 2s < 8s
        stdin_truncated: false,
        stdin_json: json!({"session_id": "cc-idle-short"}),
    });
    let short_rec = engine.get_session("claude:cc-idle-short").unwrap();
    assert_eq!(short_rec.status, SessionStatus::Completed);
    assert!(!short_rec.flags.unread);

    // 6) BUG-5 Cursor real verified JSONL schema parser
    let cur_jsonl = data.join("cursor_real.jsonl");
    fs::write(
        &cur_jsonl,
        format!(
            "{}\n{}\n",
            json!({"role": "user", "message": {"content": [{"type": "text", "text": "Fix header layout"}]}}),
            json!({"role": "assistant", "message": {"content": [
                {"type": "tool_use", "name": "TodoWrite", "input": {"todos": [{"content": "Adjust flex gap", "status": "completed"}]}},
                {"type": "text", "text": "Updated the header flex layout and verified responsive breakpoints."}
            ]}})
        ),
    )
    .unwrap();
    engine.ingest_envelope(&RawHookEnvelope {
        agent: AgentKind::Cursor,
        raw_event_name: "stop".to_string(),
        environment: EnvContext::WindowsNative,
        cwd: Some("D:/Coding/Web".to_string()),
        client_pid: 8,
        parent_pid: None,
        agent_pid: None,
        host_app: None,
        captured_at_ms: t0 + 50_000,
        stdin_truncated: false,
        stdin_json: json!({
            "conversation_id": "cur-real-jsonl",
            "workspace_roots": ["D:/Coding/Web"],
            "transcript_path": cur_jsonl.to_string_lossy(),
            "status": "completed"
        }),
    });
    let cur_done = engine.get_session("cursor:cur-real-jsonl").unwrap();
    assert_eq!(cur_done.context.steps.len(), 1);
    assert!(cur_done
        .context
        .last_agent_conclusion
        .unwrap()
        .contains("Updated the header flex layout"));

    // 7) BUG-2 regression: Real `cmd /c` wrapper invocation resolves persistent ancestor PID -> Watchdog keeps RUNNING!
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let exe_fwd = hook_bin.to_string_lossy().replace('\\', "/");
        let cmdline = format!(
            "\"{}\" emit --agent claude_code --event UserPromptSubmit",
            exe_fwd
        );
        let mut child = Command::new("cmd")
            .arg("/c")
            .raw_arg(&cmdline)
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
            .write_all(
                json!({
                    "session_id": "cmd-wrapper-live",
                    "cwd": "D:/Coding/my_project/TrackA",
                    "prompt": "验证 cmd /c 包装进程退出后 Watchdog 不会误杀会话"
                })
                .to_string()
                .as_bytes(),
            )
            .unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success());
        assert!(out.stderr.is_empty());

        std::thread::sleep(Duration::from_millis(80));
        let live_rec = engine
            .get_session("claude:cmd-wrapper-live")
            .expect("cmd /c session ingested");
        assert_eq!(live_rec.status, SessionStatus::Running);
        assert_eq!(
            live_rec.host_window.agent_pid,
            Some(std::process::id()),
            "tracka-hook must walk past transient cmd.exe and capture persistent ancestor PID!"
        );

        engine.tick_watchdog_now(now_epoch_ms()).unwrap();
        let after_wd = engine.get_session("claude:cmd-wrapper-live").unwrap();
        assert_eq!(
            after_wd.status,
            SessionStatus::Running,
            "Watchdog must NOT falsely mark session dead after transient cmd.exe exits!"
        );
    }

    // 8) BUG-9 regression: Unclosed stdin pipe must NEVER hang tracka-hook.exe!
    {
        let t_start = Instant::now();
        let mut child = Command::new(&hook_bin)
            .args(["emit", "--agent", "cursor", "--event", "beforeSubmitPrompt"])
            .env(DATA_DIR_ENV, &data)
            .stdin(Stdio::piped()) // intentionally keep stdin open without writing/closing!
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let _keep_stdin_open = child.stdin.take();
        let status = child.wait().unwrap();
        let elapsed = t_start.elapsed();
        assert!(status.success());
        // v0.5.3 raised `STDIN_READ_TIMEOUT_MS` from 15ms to 400ms for PowerShell hook piping,
        // while still guaranteeing bounded exit well under 1s on unclosed pipes.
        assert!(
            elapsed < Duration::from_millis(800),
            "Unclosed stdin pipe took too long: {:?}",
            elapsed
        );
    }

    // 9) BUG-4 regression: 10 concurrent parallel hook bursts ingested with zero loss
    {
        let mut handles = Vec::new();
        for i in 0..10 {
            let hb = hook_bin.clone();
            let dd = data.clone();
            handles.push(std::thread::spawn(move || {
                let mut child = Command::new(&hb)
                    .args(["emit", "--agent", "claude_code", "--event", "PostToolUse"])
                    .env(DATA_DIR_ENV, &dd)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                    .unwrap();
                child
                    .stdin
                    .as_mut()
                    .unwrap()
                    .write_all(
                        json!({
                            "session_id": "burst-session",
                            "cwd": "D:/Coding/Burst",
                            "tool_name": "Read",
                            "tool_input": { "file_path": format!("src/file_{}.rs", i) }
                        })
                        .to_string()
                        .as_bytes(),
                    )
                    .unwrap();
                let out = child.wait_with_output().unwrap();
                assert!(out.status.success());
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        std::thread::sleep(Duration::from_millis(100));
        let burst_rec = engine.get_session("claude:burst-session").unwrap();
        assert_eq!(burst_rec.context.tool_call_count, 10);
    }

    // 10) Verify `hook_backups` SQLite persistence
    let claude_cfg = home.join(".claude").join("settings.json");
    fs::create_dir_all(claude_cfg.parent().unwrap()).unwrap();
    fs::write(&claude_cfg, r#"{"model":"sonnet"}"#).unwrap();
    engine
        .install_agent_hooks(&AgentKind::ClaudeCode, &hook_bin)
        .unwrap();
    let backups = engine.list_hook_backups();
    assert_eq!(backups.len(), 1);
    assert_eq!(backups[0].agent, AgentKind::ClaudeCode);

    engine.shutdown();
    let _ = fs::remove_dir_all(home.parent().unwrap());
}
