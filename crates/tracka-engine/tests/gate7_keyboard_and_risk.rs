use rusqlite::Connection;
use serde_json::json;
use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use tracka_engine::{
    default_adapters, validate_and_normalize_hotkey, AppSettings, EngineConfig, IngestConfig,
    InstantJumpDecision, PingPongJumpTracker, ProcessInspector, ProcessSnapshot, SessionStore,
    TrackaEngine, DEFAULT_HOTKEY_INSTANT_JUMP, DEFAULT_HOTKEY_TOGGLE_DRAWER,
    DEFAULT_HOTKEY_TOGGLE_PILL,
};
use tracka_platform::ForegroundInfo;
use tracka_protocol::{
    now_epoch_ms, read_runtime_from, AgentKind, CommandRiskLevel, EnvContext, RawHookEnvelope,
    SessionStatus, INGEST_EVENTS_PATH,
};

static SEQ: AtomicU64 = AtomicU64::new(0);

fn temp_dir(label: &str) -> PathBuf {
    let id = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "tracka_gate7_{}_{}_{}",
        label,
        std::process::id(),
        id
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

struct AliveInspector;
impl ProcessInspector for AliveInspector {
    fn capture_snapshot(&self) -> ProcessSnapshot {
        let mut processes = HashMap::new();
        processes.insert(7001, (100, "claude.exe".to_string()));
        processes.insert(7002, (100, "codex.exe".to_string()));
        processes.insert(7003, (100, "claude.exe".to_string()));
        ProcessSnapshot {
            snapshot_valid: true,
            processes,
        }
    }
}

fn post_envelope(port: u16, token: &str, env: &RawHookEnvelope) {
    let body = serde_json::to_vec(env).expect("serialize envelope");
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect ingest");
    let req = format!(
        "POST {} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        INGEST_EVENTS_PATH,
        port,
        token,
        body.len()
    );
    stream.write_all(req.as_bytes()).unwrap();
    stream.write_all(&body).unwrap();
    let mut resp = String::new();
    let _ = stream.read_to_string(&mut resp);
    assert!(
        resp.starts_with("HTTP/1.1 202"),
        "Expected 202 Accepted, got: {resp}"
    );
}

#[test]
fn gate7_schema_v1_to_v2_online_migration_preserves_existing_sessions() {
    let root = temp_dir("migration");
    let db_path = root.join("tracka.db");

    // 1. Seed a legacy v0.1.0 SQLite schema WITHOUT `risk_level` column
    {
        let conn = Connection::open(&db_path).expect("open legacy db");
        conn.execute_batch(
            "
            CREATE TABLE sessions (
                session_id              TEXT PRIMARY KEY,
                parent_session_id       TEXT,
                agent_kind              TEXT NOT NULL,
                environment             TEXT NOT NULL,
                project_name            TEXT NOT NULL,
                disambiguation_idx      INTEGER NOT NULL DEFAULT 0,
                workspace_path          TEXT,
                git_branch              TEXT,
                model_name              TEXT,
                status                  TEXT NOT NULL,
                approval_confidence     TEXT,
                status_reason           TEXT,
                goal                    TEXT,
                goal_source             TEXT NOT NULL DEFAULT 'fallback_workspace',
                current_focus           TEXT,
                steps_json              TEXT NOT NULL DEFAULT '[]',
                modified_files_json     TEXT NOT NULL DEFAULT '[]',
                tool_call_count         INTEGER NOT NULL DEFAULT 0,
                last_tool_call          TEXT,
                last_agent_conclusion   TEXT,
                user_note               TEXT,
                host_window_json        TEXT NOT NULL DEFAULT '{}',
                transcript_path         TEXT,
                transcript_offset       INTEGER NOT NULL DEFAULT 0,
                active_subagent_count   INTEGER NOT NULL DEFAULT 0,
                pinned                  INTEGER NOT NULL DEFAULT 0,
                unread                  INTEGER NOT NULL DEFAULT 0,
                muted                   INTEGER NOT NULL DEFAULT 0,
                archived                INTEGER NOT NULL DEFAULT 0,
                nag_sent                INTEGER NOT NULL DEFAULT 0,
                created_at_ms           INTEGER NOT NULL,
                turn_started_at_ms      INTEGER,
                status_changed_at_ms    INTEGER NOT NULL,
                last_heartbeat_at_ms    INTEGER NOT NULL
            );
            INSERT INTO sessions (
                session_id, agent_kind, environment, project_name, status,
                goal, goal_source, created_at_ms, status_changed_at_ms, last_heartbeat_at_ms
            ) VALUES (
                'claude:legacy-1', 'claude_code', 'windows_native', 'LegacyRepo', 'COMPLETED',
                '保留历史任务目标', 'cleaned_prompt', 1700000000000, 1700000005000, 1700000005000
            );
            ",
        )
        .expect("seed v1 table");
    }

    // 2. Open with v0.2 `SessionStore` -> online ALTER TABLE migration must succeed seamlessly
    let store = SessionStore::open(&db_path).expect("migrate legacy db");
    let mut legacy = store
        .get_session("claude:legacy-1")
        .expect("read legacy row")
        .expect("legacy session exists");
    assert_eq!(legacy.project_name, "LegacyRepo");
    assert_eq!(legacy.context.goal.as_deref(), Some("保留历史任务目标"));
    assert_eq!(legacy.risk_level, None);

    // 3. Upsert with v0.2 `CommandRiskLevel::High` and verify persistence
    legacy.status = SessionStatus::WaitingApproval;
    legacy.risk_level = Some(CommandRiskLevel::High);
    store.upsert_session(&legacy).expect("upsert migrated row");

    let reloaded = store
        .get_session("claude:legacy-1")
        .unwrap()
        .unwrap();
    assert_eq!(reloaded.risk_level, Some(CommandRiskLevel::High));

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn gate7_e2e_approval_risk_classification_and_high_risk_bubbling() {
    let root = temp_dir("risk_e2e");
    let cfg = EngineConfig {
        ingest: IngestConfig {
            data_dir: root.clone(),
            port_start: 0,
            port_end: 0,
            ..IngestConfig::default()
        },
        db_path: Some(root.join("tracka.db")),
        watchdog_interval_ms: 0,
    };

    let engine = TrackaEngine::start_with_custom(cfg, default_adapters(), Box::new(AliveInspector))
        .expect("start engine");
    let rt = read_runtime_from(&root).expect("read runtime");
    let ts = now_epoch_ms();

    // 1) Low-risk read-only/test approval (sent over live HTTP 202 Accepted async ingest channel)
    post_envelope(
        rt.port,
        &rt.token,
        &RawHookEnvelope {
            agent: AgentKind::ClaudeCode,
            raw_event_name: "PermissionRequest".to_string(),
            environment: EnvContext::WindowsNative,
            cwd: Some("D:/Work/SafeRepo".to_string()),
            client_pid: 7001,
            parent_pid: Some(100),
            agent_pid: Some(7001),
            host_app: Some("WindowsTerminal.exe".to_string()),
            captured_at_ms: ts + 100,
            stdin_truncated: false,
            stdin_json: json!({
                "session_id": "s-low",
                "tool_name": "Bash",
                "tool_input": { "command": "cargo test --workspace && git status" }
            }),
        },
    );
    for _ in 0..40 {
        if engine.get_session("claude:s-low").is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }

    // 2) Medium-risk mutation approval
    engine.ingest_envelope(&RawHookEnvelope {
        agent: AgentKind::CodexCli,
        raw_event_name: "PermissionRequest".to_string(),
        environment: EnvContext::WindowsNative,
        cwd: Some("D:/Work/MutateRepo".to_string()),
        client_pid: 7002,
        parent_pid: Some(100),
        agent_pid: Some(7002),
        host_app: Some("WindowsTerminal.exe".to_string()),
        captured_at_ms: ts + 200,
        stdin_truncated: false,
        stdin_json: json!({
            "session_id": "s-med",
            "command": "npm install @tauri-apps/api"
        }),
    });

    // 3) High-risk compound shell approval (chained behind harmless `echo`)
    engine.ingest_envelope(&RawHookEnvelope {
        agent: AgentKind::ClaudeCode,
        raw_event_name: "PermissionRequest".to_string(),
        environment: EnvContext::WindowsNative,
        cwd: Some("D:/Work/DangerRepo".to_string()),
        client_pid: 7003,
        parent_pid: Some(100),
        agent_pid: Some(7003),
        host_app: Some("WindowsTerminal.exe".to_string()),
        captured_at_ms: ts + 50, // Even with an OLDER timestamp, High risk must bubble to #1!
        stdin_truncated: false,
        stdin_json: json!({
            "session_id": "s-high",
            "tool_name": "Bash",
            "tool_input": { "command": "echo 'deploying' && bash -c 'git reset --hard HEAD~1 && git push -f'" }
        }),
    });

    let ordered = engine.list_sessions(false);
    assert_eq!(ordered.len(), 3);
    assert_eq!(ordered[0].project_name, "DangerRepo");
    assert_eq!(ordered[0].risk_level, Some(CommandRiskLevel::High));
    assert_eq!(ordered[1].project_name, "MutateRepo");
    assert_eq!(ordered[1].risk_level, Some(CommandRiskLevel::Medium));
    assert_eq!(ordered[2].project_name, "SafeRepo");
    assert_eq!(ordered[2].risk_level, Some(CommandRiskLevel::Low));

    // 4) Once DangerRepo resumes Running (`PostToolUse`), `risk_level` must clear to `None`
    engine.ingest_envelope(&RawHookEnvelope {
        agent: AgentKind::ClaudeCode,
        raw_event_name: "PostToolUse".to_string(),
        environment: EnvContext::WindowsNative,
        cwd: Some("D:/Work/DangerRepo".to_string()),
        client_pid: 7003,
        parent_pid: Some(100),
        agent_pid: Some(7003),
        host_app: Some("WindowsTerminal.exe".to_string()),
        captured_at_ms: ts + 500,
        stdin_truncated: false,
        stdin_json: json!({
            "session_id": "s-high",
            "tool_name": "Bash",
            "tool_input": { "command": "echo done" }
        }),
    });

    let cleared = engine.get_session("claude:s-high").expect("danger session");
    assert_eq!(cleared.status, SessionStatus::Running);
    assert_eq!(cleared.risk_level, None);

    drop(engine);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn gate7_hotkey_validation_canonicalization_and_conflict_rejection() {
    assert_eq!(
        validate_and_normalize_hotkey(" shift + alt + keya ").unwrap(),
        "Alt+Shift+A"
    );
    assert_eq!(
        validate_and_normalize_hotkey("Ctrl+Shift+Space").unwrap(),
        "Ctrl+Shift+Space"
    );
    assert_eq!(validate_and_normalize_hotkey("   ").unwrap(), "");

    // Reject bare keys without modifiers & reserved OS shortcuts (Windows + macOS)
    assert!(validate_and_normalize_hotkey("J").is_err());
    assert!(validate_and_normalize_hotkey("Space").is_err());
    assert!(validate_and_normalize_hotkey("Alt+F4").is_err());
    assert!(validate_and_normalize_hotkey("Alt+Tab").is_err());
    assert!(validate_and_normalize_hotkey("Cmd+Q").is_err());
    assert!(validate_and_normalize_hotkey("Cmd+Tab").is_err());
    assert!(validate_and_normalize_hotkey("Cmd+Space").is_err());

    let root = temp_dir("hotkeys");
    let cfg = EngineConfig {
        ingest: IngestConfig {
            data_dir: root.clone(),
            port_start: 0,
            port_end: 0,
            ..IngestConfig::default()
        },
        db_path: Some(root.join("tracka.db")),
        watchdog_interval_ms: 0,
    };
    let engine = TrackaEngine::start_with_custom(cfg, default_adapters(), Box::new(AliveInspector))
        .expect("start engine");

    let defaults = engine.get_settings();
    assert_eq!(defaults.hotkey_toggle_drawer, DEFAULT_HOTKEY_TOGGLE_DRAWER);
    assert_eq!(defaults.hotkey_instant_jump, DEFAULT_HOTKEY_INSTANT_JUMP);
    assert_eq!(defaults.hotkey_toggle_pill, DEFAULT_HOTKEY_TOGGLE_PILL);

    // Reject duplicate shortcut bindings across actions
    let mut conflicting = defaults.clone();
    conflicting.hotkey_instant_jump = "alt + shift + a".to_string();
    assert!(
        engine.update_settings(&conflicting).is_err(),
        "Duplicate hotkey binding must be rejected"
    );

    // Accept valid custom bindings (including disabling one shortcut with "")
    let mut custom = AppSettings {
        hotkey_toggle_drawer: "ctrl+alt+d".to_string(),
        hotkey_instant_jump: "ctrl+shift+j".to_string(),
        hotkey_toggle_pill: "".to_string(),
        ..defaults
    };
    engine.update_settings(&custom).expect("save custom hotkeys");
    custom = engine.get_settings();
    assert_eq!(custom.hotkey_toggle_drawer, "Ctrl+Alt+D");
    assert_eq!(custom.hotkey_instant_jump, "Ctrl+Shift+J");
    assert_eq!(custom.hotkey_toggle_pill, "");

    drop(engine);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn gate7_batch_ping_pong_instant_jump_and_return_to_origin() {
    let root = temp_dir("pingpong");
    let cfg = EngineConfig {
        ingest: IngestConfig {
            data_dir: root.clone(),
            port_start: 0,
            port_end: 0,
            ..IngestConfig::default()
        },
        db_path: Some(root.join("tracka.db")),
        watchdog_interval_ms: 0,
    };
    let engine = TrackaEngine::start_with_custom(cfg, default_adapters(), Box::new(AliveInspector))
        .expect("start engine");
    let ts = now_epoch_ms();

    // Seed two actionable sessions: High-risk approval on RepoAlpha, WaitingInput on RepoBeta
    engine.ingest_envelope(&RawHookEnvelope {
        agent: AgentKind::ClaudeCode,
        raw_event_name: "PermissionRequest".to_string(),
        environment: EnvContext::WindowsNative,
        cwd: Some("D:/Work/RepoAlpha".to_string()),
        client_pid: 7001,
        parent_pid: Some(100),
        agent_pid: Some(7001),
        host_app: Some("WindowsTerminal.exe".to_string()),
        captured_at_ms: ts + 10,
        stdin_truncated: false,
        stdin_json: json!({
            "session_id": "alpha",
            "tool_name": "Bash",
            "tool_input": { "command": "rm -rf ./target" }
        }),
    });
    engine.ingest_envelope(&RawHookEnvelope {
        agent: AgentKind::ClaudeCode,
        raw_event_name: "Notification".to_string(),
        environment: EnvContext::WindowsNative,
        cwd: Some("D:/Work/RepoBeta".to_string()),
        client_pid: 7002,
        parent_pid: Some(100),
        agent_pid: Some(7002),
        host_app: Some("Cursor.exe".to_string()),
        captured_at_ms: ts + 20,
        stdin_truncated: false,
        stdin_json: json!({
            "session_id": "beta",
            "message": "请确认是否执行数据库迁移"
        }),
    });

    let chrome_fg = ForegroundInfo {
        hwnd: 9001,
        process_id: 4242,
        app_name: "chrome.exe".to_string(),
        window_title: "Architecture Docs - Google Chrome".to_string(),
        is_fullscreen: false,
        is_exclusive_fullscreen: false,
    };
    let alpha_fg = ForegroundInfo {
        hwnd: 2001,
        process_id: 7001,
        app_name: "WindowsTerminal.exe".to_string(),
        window_title: "RepoAlpha - Claude Code".to_string(),
        is_fullscreen: false,
        is_exclusive_fullscreen: false,
    };
    let beta_fg = ForegroundInfo {
        hwnd: 2002,
        process_id: 7002,
        app_name: "Cursor.exe".to_string(),
        window_title: "RepoBeta - Cursor".to_string(),
        is_fullscreen: false,
        is_exclusive_fullscreen: false,
    };

    let mut tracker = PingPongJumpTracker::default();
    let own_pid = 99999;

    // Press 1 from Chrome -> jumps to RepoAlpha (High-risk WaitingApproval #1)
    let list1 = engine.list_sessions(false);
    match tracker.decide_next(&list1, Some(&chrome_fg), Some(&chrome_fg), own_pid, ts + 100) {
        InstantJumpDecision::JumpToSession(s) => assert_eq!(s.project_name, "RepoAlpha"),
        other => panic!("Expected JumpToSession(RepoAlpha), got {other:?}"),
    }

    // Developer approves RepoAlpha -> transitions to Running
    engine.ingest_envelope(&RawHookEnvelope {
        agent: AgentKind::ClaudeCode,
        raw_event_name: "PostToolUse".to_string(),
        environment: EnvContext::WindowsNative,
        cwd: Some("D:/Work/RepoAlpha".to_string()),
        client_pid: 7001,
        parent_pid: Some(100),
        agent_pid: Some(7001),
        host_app: Some("WindowsTerminal.exe".to_string()),
        captured_at_ms: ts + 200,
        stdin_truncated: false,
        stdin_json: json!({ "session_id": "alpha", "tool_name": "Bash" }),
    });

    // Press 2 while focused in RepoAlpha -> jumps to next urgent RepoBeta (preserving Chrome origin!)
    let list2 = engine.list_sessions(false);
    match tracker.decide_next(&list2, Some(&alpha_fg), Some(&alpha_fg), own_pid, ts + 300) {
        InstantJumpDecision::JumpToSession(s) => assert_eq!(s.project_name, "RepoBeta"),
        other => panic!("Expected JumpToSession(RepoBeta), got {other:?}"),
    }

    // Developer answers RepoBeta -> transitions to Running
    engine.ingest_envelope(&RawHookEnvelope {
        agent: AgentKind::ClaudeCode,
        raw_event_name: "UserPromptSubmit".to_string(),
        environment: EnvContext::WindowsNative,
        cwd: Some("D:/Work/RepoBeta".to_string()),
        client_pid: 7002,
        parent_pid: Some(100),
        agent_pid: Some(7002),
        host_app: Some("Cursor.exe".to_string()),
        captured_at_ms: ts + 400,
        stdin_truncated: false,
        stdin_json: json!({ "session_id": "beta", "prompt": "继续" }),
    });

    // Press 3 while focused in RepoBeta -> all blockers cleared, snaps straight back to Chrome!
    let list3 = engine.list_sessions(false);
    match tracker.decide_next(&list3, Some(&beta_fg), Some(&beta_fg), own_pid, ts + 500) {
        InstantJumpDecision::ReturnToOrigin(orig) => {
            assert_eq!(orig.hwnd, 9001);
            assert_eq!(orig.app_name, "chrome.exe");
        }
        other => panic!("Expected ReturnToOrigin(Chrome), got {other:?}"),
    }

    // Press 4 back in Chrome with all sessions Running -> NothingToJump
    match tracker.decide_next(&list3, Some(&chrome_fg), Some(&chrome_fg), own_pid, ts + 600) {
        InstantJumpDecision::NothingToJump => {}
        other => panic!("Expected NothingToJump, got {other:?}"),
    }

    drop(engine);
    let _ = fs::remove_dir_all(&root);
}
