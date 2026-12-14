use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use tracka_engine::{
    auto_archive_inactive_sessions, default_adapters, detect_file_collisions,
    extract_raw_cli_session_id, validate_cli_resume_session_id, AppSettings, EngineConfig,
    IngestConfig, ProcessInspector, ProcessSnapshot, QuickReplyManager, SessionStore, TrackaEngine,
    DEFAULT_ACTIVE_SESSION_TTL_HOURS,
};
use tracka_platform::{
    build_uia_search_needle, classify_ide_ui_zone, classify_session_label_match,
    is_in_left_sidebar_column, parse_valid_terminal_pane, score_terminal_tab_title,
    score_window_candidate, select_best_session_ui_candidate, select_unique_session_match,
    IdeUiZone, MemoryVault, SessionUiCandidate, WindowCandidate,
};
use tracka_protocol::{
    now_epoch_ms, read_runtime_from, AgentKind, ApprovalConfidence, ApprovalGateDecision,
    ApprovalGateResponse, CommandRiskLevel, ContextSnapshot, EnvContext, HostWindowRef,
    QuickReplyRoute, RawHookEnvelope, SessionFlags, SessionRecord, SessionStatus,
    APPROVAL_GATE_PATH,
};

static SEQ: AtomicU64 = AtomicU64::new(0);

fn temp_data_dir(tag: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let p = std::env::temp_dir().join(format!(
        "tracka_gate14_{tag}_{}_{}",
        std::process::id(),
        n
    ));
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(&p).unwrap();
    p
}

struct MockInspector {
    alive_pids: HashSet<u32>,
}

impl ProcessInspector for MockInspector {
    fn capture_snapshot(&self) -> ProcessSnapshot {
        let mut processes = HashMap::new();
        for &pid in &self.alive_pids {
            processes.insert(pid, (1, "claude.exe".to_string()));
        }
        ProcessSnapshot {
            snapshot_valid: true,
            processes,
        }
    }
}

fn start_test_engine(tag: &str) -> TrackaEngine {
    let data_dir = temp_data_dir(tag);
    let db_path = data_dir.join("tracka.db");
    let cfg = EngineConfig {
        ingest: IngestConfig {
            data_dir,
            port_start: 0,
            port_end: 0,
            ring_capacity: 64,
        },
        db_path: Some(db_path),
        watchdog_interval_ms: 0,
    };
    TrackaEngine::start_with_vault(
        cfg,
        default_adapters(),
        Box::new(MockInspector {
            alive_pids: HashSet::new(),
        }),
        Arc::new(MemoryVault::new()),
    )
    .expect("start gate14 engine")
}

fn post_approval_gate(port: u16, token: &str, env: &RawHookEnvelope) -> ApprovalGateResponse {
    let body = serde_json::to_vec(env).unwrap();
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect gate");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let req = format!(
        "POST {APPROVAL_GATE_PATH} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(req.as_bytes()).unwrap();
    stream.write_all(&body).unwrap();
    stream.flush().unwrap();

    let mut resp = Vec::new();
    let _ = stream.read_to_end(&mut resp);
    let body_pos = resp
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|i| i + 4)
        .expect("http header separator");
    serde_json::from_slice(&resp[body_pos..]).expect("valid ApprovalGateResponse JSON")
}

fn make_session(
    id: &str,
    parent: Option<&str>,
    agent: AgentKind,
    ws: &str,
    files: Vec<&str>,
    status: SessionStatus,
) -> SessionRecord {
    let now = now_epoch_ms();
    SessionRecord {
        session_id: id.to_string(),
        parent_session_id: parent.map(str::to_string),
        active_subagent_count: 0,
        agent,
        environment: EnvContext::WindowsNative,
        project_name: "TrackA".to_string(),
        session_title: Some(format!("Session {id}")),
        disambiguation_index: 0,
        workspace_path: Some(ws.to_string()),
        git_branch: Some("main".to_string()),
        model_name: None,
        status,
        approval_confidence: None,
        risk_level: None,
        status_reason: None,
        host_window: HostWindowRef::default(),
        transcript_path: None,
        transcript_offset: 0,
        latest_context_tokens: 0,
        total_session_tokens: 0,
        memory_anchor: None,
        context: ContextSnapshot {
            goal: Some(format!("Goal for {id}")),
            modified_files: files.into_iter().map(str::to_string).collect(),
            ..Default::default()
        },
        flags: SessionFlags::default(),
        nag_sent: false,
        created_at_ms: now - 5_000,
        turn_started_at_ms: Some(now - 4_000),
        status_changed_at_ms: now,
        last_heartbeat_at_ms: now,
    }
}

#[test]
fn gate14_file_collision_radar_cross_agent_normalization_and_subagent_dedup() {
    let ws = "D:/Coding/TrackA";
    let parent_claude = make_session(
        "claude:s1",
        None,
        AgentKind::ClaudeCode,
        ws,
        vec![r"src\types.ts", "crates/tracka-engine/src/lib.rs"],
        SessionStatus::Running,
    );
    // Child subagent under parent_claude touching the same file -> MUST NOT trigger a collision!
    let child_claude = make_session(
        "claude:s1-child",
        Some("claude:s1"),
        AgentKind::ClaudeCode,
        ws,
        vec!["./crates/tracka-engine/src/lib.rs"],
        SessionStatus::Running,
    );
    // Independent Antigravity session modifying `src/types.ts` with different case & prefix -> MUST collide!
    let root_agy = make_session(
        "antigravity:s2",
        None,
        AgentKind::Antigravity,
        ws,
        vec!["D:/Coding/TrackA/SRC/types.ts", "src/App.tsx"],
        SessionStatus::Completed,
    );

    let all = vec![parent_claude, child_claude, root_agy];
    let roots: HashSet<String> = ["claude:s1".to_string(), "antigravity:s2".to_string()]
        .into_iter()
        .collect();

    let (collisions, merged_count) = detect_file_collisions(&all, &roots);
    assert_eq!(merged_count, 3, "3 distinct deduplicated files across sessions");
    assert_eq!(
        collisions.len(),
        1,
        "Only src/types.ts should collide (child subagent must fold into parent)"
    );
    assert!(
        collisions[0].rel_path.eq_ignore_ascii_case("src/types.ts"),
        "Unexpected colliding path: {}",
        collisions[0].rel_path
    );
    assert_eq!(collisions[0].sessions.len(), 2);
}

#[test]
fn gate14_cross_session_synthesis_source_hash_cache_secret_scrub_and_handoff() {
    let engine = start_test_engine("synthesis_cache");
    let now = now_epoch_ms();
    let secret_key = "sk-live1234567890abcdef1234567890";

    engine.ingest_envelope(&RawHookEnvelope {
        agent: AgentKind::ClaudeCode,
        raw_event_name: "UserPromptSubmit".to_string(),
        environment: EnvContext::WindowsNative,
        cwd: Some("D:/Coding/TrackA".to_string()),
        client_pid: 4001,
        parent_pid: None,
        agent_pid: None,
        host_app: Some("WindowsTerminal.exe".to_string()),
        captured_at_ms: now - 3000,
        stdin_truncated: false,
        stdin_json: json!({
            "session_id": "syn-claude-1",
            "cwd": "D:/Coding/TrackA",
            "prompt": format!("修复鉴权漏洞并使用 {secret_key} 验证")
        }),
    });
    engine.ingest_envelope(&RawHookEnvelope {
        agent: AgentKind::ClaudeCode,
        raw_event_name: "PostToolUse".to_string(),
        environment: EnvContext::WindowsNative,
        cwd: Some("D:/Coding/TrackA".to_string()),
        client_pid: 4001,
        parent_pid: None,
        agent_pid: None,
        host_app: Some("WindowsTerminal.exe".to_string()),
        captured_at_ms: now - 2000,
        stdin_truncated: false,
        stdin_json: json!({
            "session_id": "syn-claude-1",
            "cwd": "D:/Coding/TrackA",
            "tool_name": "Edit",
            "tool_input": { "file_path": "D:/Coding/TrackA/src/types.ts" }
        }),
    });

    engine.ingest_envelope(&RawHookEnvelope {
        agent: AgentKind::Cursor,
        raw_event_name: "beforeSubmitPrompt".to_string(),
        environment: EnvContext::WindowsNative,
        cwd: Some("D:/Coding/TrackA".to_string()),
        client_pid: 4002,
        parent_pid: None,
        agent_pid: None,
        host_app: Some("Cursor.exe".to_string()),
        captured_at_ms: now - 2500,
        stdin_truncated: false,
        stdin_json: json!({
            "conversation_id": "syn-cursor-2",
            "workspace_roots": ["D:/Coding/TrackA"],
            "prompt": "重构前端类型与抽屉样式"
        }),
    });
    engine.ingest_envelope(&RawHookEnvelope {
        agent: AgentKind::Cursor,
        raw_event_name: "afterFileEdit".to_string(),
        environment: EnvContext::WindowsNative,
        cwd: Some("D:/Coding/TrackA".to_string()),
        client_pid: 4002,
        parent_pid: None,
        agent_pid: None,
        host_app: Some("Cursor.exe".to_string()),
        captured_at_ms: now - 1500,
        stdin_truncated: false,
        stdin_json: json!({
            "conversation_id": "syn-cursor-2",
            "workspace_roots": ["D:/Coding/TrackA"],
            "file_path": "D:/Coding/TrackA/src/types.ts"
        }),
    });

    // Zero-token workspace brief detects cross-agent collision
    let briefs = engine.get_workspace_briefs();
    assert_eq!(briefs.len(), 1);
    assert_eq!(briefs[0].file_collisions.len(), 1);
    assert_eq!(briefs[0].total_sessions, 2);

    let sids = vec![
        "claude:syn-claude-1".to_string(),
        "cursor:syn-cursor-2".to_string(),
    ];
    let first = engine
        .synthesize_sessions(&sids, "workspace", &briefs[0].workspace_key, false, false)
        .expect("local synthesis succeeds");
    assert_eq!(first.provider_label, "local");
    assert_eq!(first.file_collisions.len(), 1);
    assert!(!first.overview.contains(secret_key));
    assert!(first.open_risks.iter().all(|r| !r.contains(secret_key)));

    // Repeat call hits SQLite source_hash cache (identical timestamp & hash)
    let cached = engine
        .synthesize_sessions(&sids, "workspace", &briefs[0].workspace_key, false, false)
        .expect("cached synthesis");
    assert_eq!(cached.source_hash, first.source_hash);
    assert_eq!(cached.generated_at_ms, first.generated_at_ms);

    let handoff = engine
        .export_multi_session_handoff(&sids, false)
        .expect("merged handoff");
    assert!(handoff.contains("跨会话文件碰撞预警"));
    assert!(handoff.contains("src/types.ts"));
    assert!(!handoff.contains(secret_key), "Raw secret must NEVER leak into handoff");
    assert!(
        !handoff.chars().any(|c| ('\u{1F300}'..='\u{1FAFF}').contains(&c)),
        "Handoff must contain zero emojis"
    );
}

#[test]
fn gate14_approval_gate_blocks_default_off_and_high_risk_immediately() {
    let engine = start_test_engine("gate_high_risk");
    let disc = read_runtime_from(engine.data_dir()).expect("runtime.json");
    let now = now_epoch_ms();

    let low_env = RawHookEnvelope {
        agent: AgentKind::ClaudeCode,
        raw_event_name: "PermissionRequest".to_string(),
        environment: EnvContext::WindowsNative,
        cwd: Some("D:/Coding/TrackA".to_string()),
        client_pid: 5001,
        parent_pid: None,
        agent_pid: None,
        host_app: Some("WindowsTerminal.exe".to_string()),
        captured_at_ms: now,
        stdin_truncated: false,
        stdin_json: json!({
            "session_id": "gate-s1",
            "tool_name": "Bash",
            "tool_input": { "command": "npm test" }
        }),
    };

    // 1) Default setting has remote_approval_enabled = false -> instant Fallback
    let t0 = Instant::now();
    let resp_off = post_approval_gate(disc.port, &disc.token, &low_env);
    assert_eq!(resp_off.decision, ApprovalGateDecision::Fallback);
    assert!(t0.elapsed() < Duration::from_secs(2));
    assert!(engine.list_pending_approvals().is_empty());

    // 2) Turn ON remote_approval_enabled, send HIGH-risk `rm -rf` -> MUST STILL return instant Fallback!
    let mut s = engine.get_settings();
    s.remote_approval_enabled = true;
    engine.update_settings(&s).unwrap();

    let high_env = RawHookEnvelope {
        stdin_json: json!({
            "session_id": "gate-s1",
            "tool_name": "Bash",
            "tool_input": { "command": "rm -rf /tmp/prod_data" }
        }),
        ..low_env
    };
    let t1 = Instant::now();
    let resp_high = post_approval_gate(disc.port, &disc.token, &high_env);
    assert_eq!(
        resp_high.decision,
        ApprovalGateDecision::Fallback,
        "High-risk command MUST be hard-blocked from remote approval!"
    );
    assert!(t1.elapsed() < Duration::from_secs(2));
    assert!(engine.list_pending_approvals().is_empty());
}

#[test]
fn gate14_approval_gate_live_allow_and_deny_with_scrubbed_reason() {
    let engine = Arc::new(start_test_engine("gate_live"));
    let mut s = engine.get_settings();
    s.remote_approval_enabled = true;
    engine.update_settings(&s).unwrap();

    let disc = read_runtime_from(engine.data_dir()).expect("runtime.json");
    let now = now_epoch_ms();

    // 1) Live ALLOW on Low-risk `npm test`
    let env_allow = RawHookEnvelope {
        agent: AgentKind::ClaudeCode,
        raw_event_name: "PermissionRequest".to_string(),
        environment: EnvContext::WindowsNative,
        cwd: Some("D:/Coding/TrackA".to_string()),
        client_pid: 5101,
        parent_pid: None,
        agent_pid: None,
        host_app: Some("WindowsTerminal.exe".to_string()),
        captured_at_ms: now,
        stdin_truncated: false,
        stdin_json: json!({
            "session_id": "gate-live-1",
            "tool_name": "Bash",
            "tool_input": { "command": "npm test" }
        }),
    };
    let p = disc.port;
    let tok = disc.token.clone();
    let h1 = thread::spawn(move || post_approval_gate(p, &tok, &env_allow));

    let mut approval_id = None;
    for _ in 0..40 {
        let pending = engine.list_pending_approvals();
        if let Some(first) = pending.first() {
            assert_eq!(first.risk_level, CommandRiskLevel::Low);
            approval_id = Some(first.approval_id.clone());
            break;
        }
        thread::sleep(Duration::from_millis(25));
    }
    let aid1 = approval_id.expect("pending approval registered");
    assert!(engine.resolve_pending_approval(&aid1, ApprovalGateDecision::Allow, None));
    let r1 = h1.join().unwrap();
    assert_eq!(r1.decision, ApprovalGateDecision::Allow);

    // 2) Live DENY with secret-scrubbed feedback on Medium-risk `git commit`
    let env_deny = RawHookEnvelope {
        agent: AgentKind::ClaudeCode,
        raw_event_name: "PermissionRequest".to_string(),
        environment: EnvContext::WindowsNative,
        cwd: Some("D:/Coding/TrackA".to_string()),
        client_pid: 5102,
        parent_pid: None,
        agent_pid: None,
        host_app: Some("WindowsTerminal.exe".to_string()),
        captured_at_ms: now + 100,
        stdin_truncated: false,
        stdin_json: json!({
            "session_id": "gate-live-2",
            "tool_name": "Bash",
            "tool_input": { "command": "git commit -m wip" }
        }),
    };
    let tok2 = disc.token.clone();
    let h2 = thread::spawn(move || post_approval_gate(p, &tok2, &env_deny));

    let mut aid2 = None;
    for _ in 0..40 {
        let pending = engine.list_pending_approvals();
        if let Some(first) = pending.first() {
            assert_eq!(first.risk_level, CommandRiskLevel::Medium);
            aid2 = Some(first.approval_id.clone());
            break;
        }
        thread::sleep(Duration::from_millis(25));
    }
    let aid2 = aid2.expect("second pending approval registered");
    assert!(engine.resolve_pending_approval(
        &aid2,
        ApprovalGateDecision::Deny,
        Some("先跑 lint，不要附带 sk-test1234567890abcdef1234567890".to_string())
    ));
    let r2 = h2.join().unwrap();
    assert_eq!(r2.decision, ApprovalGateDecision::Deny);
    let msg = r2.message.unwrap_or_default();
    assert!(msg.contains("先跑 lint"));
    assert!(!msg.contains("sk-test1234567890abcdef"));
}

#[test]
fn gate14_quick_reply_validation_and_smart_routing_decisions() {
    // Reject injection / traversal / fallback pid IDs
    assert!(!validate_cli_resume_session_id("--dangerously-skip-permissions"));
    assert!(!validate_cli_resume_session_id("../etc/passwd"));
    assert!(!validate_cli_resume_session_id("abc;whoami"));
    assert!(!validate_cli_resume_session_id("pid-12345"));
    assert!(validate_cli_resume_session_id(
        "3d371557-982c-4d35-a66e-5038dfaf21d1"
    ));

    assert_eq!(
        extract_raw_cli_session_id(
            &AgentKind::ClaudeCode,
            "claude:3d371557-982c-4d35-a66e-5038dfaf21d1"
        )
        .as_deref(),
        Some("3d371557-982c-4d35-a66e-5038dfaf21d1")
    );
    assert!(extract_raw_cli_session_id(&AgentKind::Cursor, "cursor:12345678").is_none());

    let mgr = QuickReplyManager::new();
    let settings = AppSettings::default();
    let mut rec = make_session(
        "claude:3d371557-982c-4d35-a66e-5038dfaf21d1",
        None,
        AgentKind::ClaudeCode,
        "D:/Coding/TrackA",
        vec![],
        SessionStatus::Completed,
    );
    rec.host_window.agent_pid = Some(9999);

    // Dead PID + Completed -> HeadlessResume
    let dead_inspector = MockInspector {
        alive_pids: HashSet::new(),
    };
    let cap_idle = mgr.inspect_capabilities(&rec, &settings, &dead_inspector);
    assert_eq!(cap_idle.default_route, QuickReplyRoute::HeadlessResume);
    assert!(cap_idle.supports_headless_resume);
    assert!(!cap_idle.live_tui_attached);

    // Alive PID -> FocusAndStage (avoids stale TUI redraw drift!)
    let mut alive_set = HashSet::new();
    alive_set.insert(9999);
    let live_inspector = MockInspector {
        alive_pids: alive_set,
    };
    let cap_live = mgr.inspect_capabilities(&rec, &settings, &live_inspector);
    assert_eq!(cap_live.default_route, QuickReplyRoute::FocusAndStage);
    assert!(cap_live.live_tui_attached);
    assert!(cap_live.supports_headless_resume);

    // High-risk WaitingApproval -> HighRiskJumpOnly
    rec.status = SessionStatus::WaitingApproval;
    rec.approval_confidence = Some(ApprovalConfidence::Confirmed);
    rec.risk_level = Some(CommandRiskLevel::High);
    let cap_high = mgr.inspect_capabilities(&rec, &settings, &dead_inspector);
    assert_eq!(cap_high.default_route, QuickReplyRoute::HighRiskJumpOnly);
    assert!(!cap_high.supports_headless_resume);
}

#[test]
fn gate14_session_accurate_jump_window_scoring_tabs_and_unique_uia_match() {
    let target = HostWindowRef {
        agent_pid: Some(2200),
        host_app: Some("Antigravity.exe".to_string()),
        workspace_matcher: Some("TrackA".to_string()),
        deep_link_uri: None,
        session_title_hint: Some("v0.4 跨会话摘要设计".to_string()),
        workspace_ancestors: vec!["TrackA".to_string(), "my_project".to_string()],
        last_window_hwnd: Some(0xABCD),
        terminal_pane_id: Some("wezterm:42".to_string()),
    };

    // Valid vs injected terminal panes
    assert_eq!(parse_valid_terminal_pane("wezterm:42"), Some(("wezterm", "42")));
    assert_eq!(parse_valid_terminal_pane("tmux:%7"), Some(("tmux", "%7")));
    assert_eq!(parse_valid_terminal_pane("tmux:%7;rm -rf /"), None);
    assert_eq!(parse_valid_terminal_pane("wezterm:bad"), None);

    // Window scoring strictly favors captured HWND > session_title > workspace > parent folder > app fallback
    let w_fallback = WindowCandidate {
        hwnd: 0x1111,
        pid: 100,
        exe_lower: "antigravity.exe",
        title: "Antigravity",
    };
    let w_parent_ws = WindowCandidate {
        hwnd: 0x2222,
        pid: 101,
        exe_lower: "antigravity.exe",
        title: "my_project - Antigravity",
    };
    let w_exact_ws = WindowCandidate {
        hwnd: 0x3333,
        pid: 102,
        exe_lower: "antigravity.exe",
        title: "TrackA - Antigravity",
    };
    let w_exact_title = WindowCandidate {
        hwnd: 0x4444,
        pid: 103,
        exe_lower: "antigravity.exe",
        title: "v0.4 跨会话摘要设计 - Antigravity",
    };
    let w_exact_hwnd = WindowCandidate {
        hwnd: 0xABCD,
        pid: 104,
        exe_lower: "antigravity.exe",
        title: "my_project - Antigravity",
    };

    let s_fb = score_window_candidate(&w_fallback, &target, &[]);
    let s_par = score_window_candidate(&w_parent_ws, &target, &[]);
    let s_ws = score_window_candidate(&w_exact_ws, &target, &[]);
    let s_st = score_window_candidate(&w_exact_title, &target, &[]);
    let s_hw = score_window_candidate(&w_exact_hwnd, &target, &[]);
    assert!(s_fb > 0);
    assert!(s_par > s_fb);
    assert!(s_ws > s_par);
    assert!(s_st > s_ws);
    assert!(s_hw > s_st);

    // Terminal tab scoring prefers exact session title tab over unrelated tab
    assert!(
        score_terminal_tab_title("v0.4 跨会话摘要设计 · claude", &target)
            > score_terminal_tab_title("TrackA - pwsh", &target)
    );
    assert_eq!(score_terminal_tab_title("unrelated-repo", &target), 0);

    // Unique sidebar UIA matching: unique hit succeeds, ambiguous >=2 hits abort safely!
    let unique_list = vec![
        "Refactor login flow".to_string(),
        "v0.4 跨会话摘要设计".to_string(),
        "Fix Windows DPI bug".to_string(),
    ];
    assert_eq!(
        select_unique_session_match(&unique_list, "v0.4 跨会话摘要设计"),
        Some(1)
    );
    let ambiguous_list = vec![
        "v0.4 跨会话摘要设计 (1)".to_string(),
        "v0.4 跨会话摘要设计 (2)".to_string(),
    ];
    assert_eq!(
        select_unique_session_match(&ambiguous_list, "v0.4 跨会话摘要设计"),
        None,
        "Ambiguous matches MUST abort click!"
    );
    assert_eq!(select_unique_session_match(&unique_list, "a"), None);
    // Short 2-3 char session titles (e.g. "YWS", "测试") succeed strictly on exact unique match,
    // while NEVER matching fuzzy substrings like "YWS Settings"!
    let short_list = vec![
        "YWS".to_string(),
        "YWS Settings".to_string(),
        "Refactor login flow".to_string(),
    ];
    assert_eq!(select_unique_session_match(&short_list, "YWS"), Some(0));
    let short_fuzzy_only = vec!["YWS Settings".to_string(), "OpenAPI Docs".to_string()];
    assert_eq!(select_unique_session_match(&short_fuzzy_only, "YWS"), None);
    assert_eq!(select_unique_session_match(&short_fuzzy_only, "API"), None);

    // v0.4.1 Electron/IDE UIA sidebar zone classification, parent/child deduplication,
    // ellipsis truncation (Latin + CJK), and chat-body collision immunity!
    assert_eq!(build_uia_search_needle("Dongbao").as_deref(), Some("Dongbao"));
    assert_eq!(build_uia_search_needle("YWS").as_deref(), Some("YWS"));
    assert_eq!(
        build_uia_search_needle("Bank Finance Questions Answers").as_deref(),
        Some("Bank Finance")
    );
    assert_eq!(
        build_uia_search_needle("即梦短剧工作室功能解析").as_deref(),
        Some("即梦短剧工作")
    );
    assert_eq!(build_uia_search_needle("a"), None);

    let win_rect = (0, 0, 1920, 1040);
    // Left sidebar item in Antigravity -> SidebarOrTab
    assert_eq!(
        classify_ide_ui_zone("antigravity.exe", win_rect, (16, 220, 280, 256)),
        Some(IdeUiZone::SidebarOrTab)
    );
    // Chat transcript mention in center -> Content
    assert_eq!(
        classify_ide_ui_zone("antigravity.exe", win_rect, (520, 410, 1180, 440)),
        Some(IdeUiZone::Content)
    );
    // Oversized container pane -> rejected (None)
    assert_eq!(
        classify_ide_ui_zone("antigravity.exe", win_rect, (0, 40, 320, 960)),
        None
    );

    // Ellipsis-truncated sidebar labels match full session titles cleanly
    assert_eq!(
        classify_session_label_match("Bank Finance Questions…", "Bank Finance Questions Answers"),
        2
    );
    assert_eq!(
        classify_session_label_match("即梦短剧工作室...", "即梦短剧工作室功能解析"),
        2
    );
    assert_eq!(
        classify_session_label_match("Dongbao\nfde · 3m ago", "Dongbao"),
        3
    );

    // Real-world Antigravity DOM captured live (`win_rect=(-8,-8,1928,1040)`):
    // - Left sidebar row `(8, 471, 240, 505)` + inner `<span>` `(17, 477, 210, 497)`
    // - Offscreen scrolled virtualized ghost at `(307, -274, 520, -240)` -> excluded from left sidebar!
    // - Center overview card at `(552, 397, 780, 425)` -> classified as Content, NOT SidebarOrTab!
    let live_win = (-8, -8, 1928, 1040);
    assert_eq!(
        classify_ide_ui_zone("antigravity.exe", live_win, (8, 471, 240, 505)),
        Some(IdeUiZone::SidebarOrTab)
    );
    assert_eq!(
        classify_ide_ui_zone("antigravity.exe", live_win, (552, 397, 780, 425)),
        Some(IdeUiZone::Content),
        "Center overview card at x=552 MUST NOT collide with left sidebar!"
    );
    assert!(
        !is_in_left_sidebar_column(live_win, (307, -274, 520, -240)),
        "Offscreen virtualized card at x=307, y=-274 MUST NOT enter left sidebar column!"
    );
    assert!(
        is_in_left_sidebar_column(live_win, (8, 1280, 240, 1314)),
        "Truly scrolled left-sidebar row at x=8, y=1280 stays eligible for ScrollIntoView!"
    );

    let antigravity_dom = vec![
        SessionUiCandidate {
            label: "Bank Finance Questions…".to_string(),
            zone: IdeUiZone::Content,
            rect: (552, 397, 780, 425),
            is_interactive: true,
            is_editor: false,
            is_offscreen: false,
        },
        SessionUiCandidate {
            label: "Bank Finance Questions Answers".to_string(),
            zone: IdeUiZone::SidebarOrTab,
            rect: (17, 477, 210, 497),
            is_interactive: false, // inner <span> Text node
            is_editor: false,
            is_offscreen: false,
        },
        SessionUiCandidate {
            label: "Bank Finance Questions Answers".to_string(),
            zone: IdeUiZone::SidebarOrTab,
            rect: (8, 471, 240, 505),
            is_interactive: true, // outer <button> / row
            is_editor: false,
            is_offscreen: false,
        },
        SessionUiCandidate {
            label: "Bank Finance Questions Answers".to_string(),
            zone: IdeUiZone::SidebarOrTab,
            rect: (8, 1280, 240, 1314),
            is_interactive: true,
            is_editor: false,
            is_offscreen: true, // offscreen duplicate MUST NOT cause ambiguity with onscreen match!
        },
        SessionUiCandidate {
            label: "Bank Finance Questions Answers".to_string(),
            zone: IdeUiZone::SidebarOrTab,
            rect: (12, 920, 240, 956),
            is_interactive: true,
            is_editor: true, // search input box — MUST be ignored!
            is_offscreen: false,
        },
    ];
    assert_eq!(
        select_best_session_ui_candidate(
            &antigravity_dom,
            "Bank Finance Questions Answers",
            Some("my_project")
        ),
        Some(2),
        "Must pick onscreen left-sidebar interactive button (idx 2), ignoring content, offscreen & editor!"
    );

    // Two distinct sidebar rows with the same title prefix break tie via workspace_matcher,
    // and still abort safely (`None`) when genuinely ambiguous!
    let two_rows = vec![
        SessionUiCandidate {
            label: "Refactor auth · fde".to_string(),
            zone: IdeUiZone::SidebarOrTab,
            rect: (12, 200, 260, 236),
            is_interactive: true,
            is_editor: false,
            is_offscreen: false,
        },
        SessionUiCandidate {
            label: "Refactor auth · my_project".to_string(),
            zone: IdeUiZone::SidebarOrTab,
            rect: (12, 260, 260, 296),
            is_interactive: true,
            is_editor: false,
            is_offscreen: false,
        },
    ];
    assert_eq!(
        select_best_session_ui_candidate(&two_rows, "Refactor auth", Some("fde")),
        Some(0)
    );
    assert_eq!(
        select_best_session_ui_candidate(&two_rows, "Refactor auth", None),
        None,
        "Genuinely ambiguous distinct sidebar rows must abort safely!"
    );
}

#[test]
fn gate14_settings_v04_backwards_compat_and_preset_sanitization() {
    let legacy = r#"{"theme":"mono","ui_scale":"large"}"#;
    let mut parsed: AppSettings = serde_json::from_str(legacy).unwrap();
    parsed.sanitize_appearance();
    assert_eq!(parsed.quick_reply_presets.len(), 4);
    assert!(parsed.quick_reply_headless_cli);
    assert!(!parsed.quick_reply_auto_paste);
    assert!(!parsed.remote_approval_enabled);

    parsed.quick_reply_presets = vec![
        "  继续  ".to_string(),
        "继续".to_string(),
        "".to_string(),
        "A".to_string(),
        "B".to_string(),
        "C".to_string(),
        "D".to_string(),
        "E".to_string(),
        "F".to_string(),
    ];
    parsed.sanitize_appearance();
    assert_eq!(parsed.quick_reply_presets.len(), 6);
    assert_eq!(parsed.quick_reply_presets[0], "继续");
    assert_eq!(parsed.active_session_ttl_hours, DEFAULT_ACTIVE_SESSION_TTL_HOURS);
}

#[test]
fn gate14_auto_archive_inactive_sessions_respects_ttl_pinned_and_running() {
    let dir = temp_data_dir("ttl_archive");
    let store = SessionStore::open(&dir.join("tracka.db")).unwrap();
    let now_ms: i64 = 1_800_000_000_000;
    let hour: i64 = 3_600_000;

    let make = |id: &str, status: SessionStatus, age_hours: i64, pinned: bool| -> SessionRecord {
        SessionRecord {
            session_id: id.to_string(),
            parent_session_id: None,
            agent: AgentKind::Cursor,
            environment: EnvContext::current_native(),
            project_name: "Coding".to_string(),
            session_title: Some(id.to_string()),
            disambiguation_index: 0,
            workspace_path: Some("D:\\Coding".to_string()),
            git_branch: None,
            model_name: None,
            status,
            approval_confidence: if status == SessionStatus::WaitingApproval {
                Some(ApprovalConfidence::Confirmed)
            } else {
                None
            },
            risk_level: None,
            status_reason: None,
            host_window: HostWindowRef::default(),
            transcript_path: None,
            transcript_offset: 0,
            latest_context_tokens: 0,
            total_session_tokens: 0,
            memory_anchor: None,
            context: ContextSnapshot::default(),
            active_subagent_count: 0,
            flags: SessionFlags {
                pinned,
                unread: false,
                muted: false,
                archived: false,
            },
            nag_sent: false,
            created_at_ms: now_ms - age_hours * hour,
            turn_started_at_ms: None,
            status_changed_at_ms: now_ms - age_hours * hour,
            last_heartbeat_at_ms: now_ms - age_hours * hour,
        }
    };

    store.upsert_session(&make("stale_46h_done", SessionStatus::Completed, 46, false)).unwrap();
    store.upsert_session(&make("recent_2h_done", SessionStatus::Completed, 2, false)).unwrap();
    store.upsert_session(&make("pinned_50h_done", SessionStatus::Completed, 50, true)).unwrap();
    store.upsert_session(&make("running_20h", SessionStatus::Running, 20, false)).unwrap();
    store.upsert_session(&make("wait_14h_confirmed", SessionStatus::WaitingApproval, 14, false)).unwrap();
    store.upsert_session(&make("wait_30h_confirmed", SessionStatus::WaitingApproval, 30, false)).unwrap();

    // TTL = 0 disables auto-archive completely
    assert_eq!(auto_archive_inactive_sessions(&store, 0, now_ms).unwrap(), 0);
    assert_eq!(store.list_sessions(false).unwrap().len(), 6);

    // TTL = 12h archives `stale_46h_done` (>=12h) and `wait_30h_confirmed` (>=24h),
    // while keeping `recent_2h_done`, `pinned_50h_done`, `running_20h`, and `wait_14h_confirmed` active!
    let archived = auto_archive_inactive_sessions(&store, 12, now_ms).unwrap();
    assert_eq!(archived, 2);

    let active_ids: Vec<String> = store
        .list_sessions(false)
        .unwrap()
        .into_iter()
        .map(|s| s.session_id)
        .collect();
    assert!(active_ids.contains(&"recent_2h_done".to_string()));
    assert!(active_ids.contains(&"pinned_50h_done".to_string()));
    assert!(active_ids.contains(&"running_20h".to_string()));
    assert!(active_ids.contains(&"wait_14h_confirmed".to_string()));
    assert!(!active_ids.contains(&"stale_46h_done".to_string()));
    assert!(!active_ids.contains(&"wait_30h_confirmed".to_string()));

    // Archived sessions remain preserved in history (`include_archived = true`)
    assert_eq!(store.list_sessions(true).unwrap().len(), 6);
}
