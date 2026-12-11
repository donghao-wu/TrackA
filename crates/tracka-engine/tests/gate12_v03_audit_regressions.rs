use serde_json::json;
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use tracka_adapters::sniff_antigravity_parent_and_role;
use tracka_engine::{
    default_adapters, load_custom_pill_avatar_data_url_in, save_custom_pill_avatar_in,
    EngineConfig, IngestConfig, ProcessInspector, ProcessSnapshot, SessionStore, TrackaEngine,
};
use tracka_protocol::{
    AgentKind, ContextSnapshot, EnvContext, GoalSource, HostWindowRef, MemoryAnchor,
    RawHookEnvelope, SessionFlags, SessionRecord, SessionStatus,
};

static SEQ: AtomicU64 = AtomicU64::new(0);

fn temp_dir(label: &str) -> PathBuf {
    let id = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "tracka_gate12_{}_{}_{}",
        label,
        std::process::id(),
        id
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

struct EmptyInspector;
impl ProcessInspector for EmptyInspector {
    fn capture_snapshot(&self) -> ProcessSnapshot {
        ProcessSnapshot {
            snapshot_valid: true,
            processes: HashMap::new(),
        }
    }
}

fn b64_encode_url_unpadded(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0];
        let b1 = *chunk.get(1).unwrap_or(&0);
        let b2 = *chunk.get(2).unwrap_or(&0);
        out.push(TABLE[(b0 >> 2) as usize] as char);
        out.push(TABLE[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[(((b1 & 0x0f) << 2) | (b2 >> 6)) as usize] as char);
        }
        if chunk.len() > 2 {
            out.push(TABLE[(b2 & 0x3f) as usize] as char);
        }
    }
    out
}

fn make_base_session(
    session_id: &str,
    parent_session_id: Option<&str>,
    workspace: Option<&str>,
    status: SessionStatus,
    now_ms: i64,
) -> SessionRecord {
    SessionRecord {
        session_id: session_id.to_string(),
        parent_session_id: parent_session_id.map(str::to_string),
        active_subagent_count: 0,
        agent: AgentKind::Antigravity,
        environment: EnvContext::current_native(),
        project_name: "tracka".to_string(),
        session_title: None,
        disambiguation_index: 0,
        workspace_path: workspace.map(str::to_string),
        git_branch: None,
        model_name: None,
        status,
        approval_confidence: None,
        risk_level: None,
        status_reason: None,
        context: ContextSnapshot {
            goal: Some("Audit regressions".to_string()),
            goal_source: GoalSource::CleanedPrompt,
            tool_call_count: 1,
            ..ContextSnapshot::default()
        },
        host_window: HostWindowRef::default(),
        transcript_path: None,
        transcript_offset: 0,
        latest_context_tokens: 0,
        total_session_tokens: 100,
        memory_anchor: None,
        flags: SessionFlags::default(),
        nag_sent: false,
        created_at_ms: now_ms,
        turn_started_at_ms: None,
        status_changed_at_ms: now_ms,
        last_heartbeat_at_ms: now_ms,
    }
}

#[test]
fn gate12_nested_and_cyclic_subagents_cascade_and_never_unarchive_under_archived_parent() {
    let root = temp_dir("nested_cascade");
    let data_dir = root.join("data");
    fs::create_dir_all(&data_dir).unwrap();
    let db_path = data_dir.join("tracka.db");
    let now_ms = 1_796_826_600_000_i64;
    let wp = root.join("workspace").to_string_lossy().to_string();

    let uid_a = "11111111-1111-1111-1111-111111111111";
    let uid_b = "22222222-2222-2222-2222-222222222222";
    let uid_c = "33333333-3333-3333-3333-333333333333";
    let sid_a = format!("antigravity:{uid_a}");
    let sid_b = format!("antigravity:{uid_b}");
    let sid_c = format!("antigravity:{uid_c}");

    {
        let store = SessionStore::open(&db_path).expect("open store");
        store
            .upsert_session(&make_base_session(
                &sid_a,
                None,
                Some(&wp),
                SessionStatus::Running,
                now_ms,
            ))
            .unwrap();
        store
            .upsert_session(&make_base_session(
                &sid_b,
                Some(&sid_a),
                Some(&wp),
                SessionStatus::Running,
                now_ms,
            ))
            .unwrap();
        store
            .upsert_session(&make_base_session(
                &sid_c,
                Some(&sid_b),
                Some(&wp),
                SessionStatus::Running,
                now_ms,
            ))
            .unwrap();

        for sid in [&sid_a, &sid_b, &sid_c] {
            store
                .upsert_ai_summary(
                    sid,
                    &MemoryAnchor {
                        intent: "Nested work".to_string(),
                        progress: "In progress".to_string(),
                        next_action: "Verify".to_string(),
                        source_hash: "hash1".to_string(),
                        provider_label: "local".to_string(),
                        updated_at_ms: now_ms,
                    },
                )
                .unwrap();
        }

        // Cycle check: A -> B -> C means linking A under C (or A under A) must be rejected
        assert!(store.would_create_parent_cycle(&sid_a, &sid_c).unwrap());
        assert!(store.would_create_parent_cycle(&sid_a, &sid_a).unwrap());
        assert!(!store
            .would_create_parent_cycle("antigravity:44444444-4444-4444-4444-444444444444", &sid_c)
            .unwrap());
    }

    let engine = TrackaEngine::start_with_custom(
        EngineConfig {
            ingest: IngestConfig {
                data_dir: data_dir.clone(),
                port_start: 0,
                port_end: 0,
                ..IngestConfig::default()
            },
            db_path: Some(db_path.clone()),
            watchdog_interval_ms: 0,
        },
        default_adapters(),
        Box::new(EmptyInspector),
    )
    .expect("start engine");

    // 1. Recursive archive cascades across all 3 levels (A -> B -> C)
    engine.archive_session(&sid_a).expect("archive root A");
    assert!(
        engine.list_sessions(false).is_empty(),
        "archiving root A must archive child B and grandchild C"
    );
    assert!(engine.get_session(&sid_c).unwrap().flags.archived);

    // 2. Late Stop/Completed hook on B must NOT unarchive B while ancestor A is archived
    let late_stop = RawHookEnvelope {
        agent: AgentKind::Antigravity,
        raw_event_name: "Stop".to_string(),
        environment: EnvContext::current_native(),
        cwd: Some(wp),
        client_pid: 5150,
        parent_pid: None,
        agent_pid: None,
        host_app: None,
        captured_at_ms: now_ms + 5_000,
        stdin_truncated: false,
        stdin_json: json!({
            "conversationId": uid_b,
            "parentConversationId": uid_a,
            "terminationReason": "NO_TOOL_CALL",
            "response": "Late completion after user archived root."
        }),
    };
    engine.ingest_envelope(&late_stop);
    let b_after = engine.get_session(&sid_b).unwrap();
    assert!(
        b_after.flags.archived,
        "late completion hook must not resurrect archived child under archived root"
    );
    assert_eq!(b_after.status, SessionStatus::Archived);

    // 3. Recursive delete removes A, B, C and all 3 AI summaries
    engine.delete_session(&sid_a).expect("delete root A");
    assert!(engine.get_session(&sid_a).is_none());
    assert!(engine.get_session(&sid_b).is_none());
    assert!(engine.get_session(&sid_c).is_none());

    let store = SessionStore::open(&db_path).expect("reopen store");
    assert!(store.get_ai_summary(&sid_a).unwrap().is_none());
    assert!(store.get_ai_summary(&sid_b).unwrap().is_none());
    assert!(store.get_ai_summary(&sid_c).unwrap().is_none());
}

#[test]
fn gate12_subagent_rollup_counts_parent_heartbeat_and_blocker_alert() {
    let root = temp_dir("rollup_heartbeat");
    let data_dir = root.join("data");
    fs::create_dir_all(&data_dir).unwrap();
    let db_path = data_dir.join("tracka.db");
    let t0 = tracka_protocol::now_epoch_ms() - 60_000;
    let wp = root.join("proj").to_string_lossy().to_string();

    let parent_uid = "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa";
    let child_uid = "bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb";
    let parent_sid = format!("antigravity:{parent_uid}");
    let child_sid = format!("antigravity:{child_uid}");

    {
        let store = SessionStore::open(&db_path).expect("open store");
        let mut parent = make_base_session(
            &parent_sid,
            None,
            Some(&wp),
            SessionStatus::Completed,
            t0,
        );
        parent.flags.unread = false;
        store.upsert_session(&parent).unwrap();
    }

    let engine = TrackaEngine::start_with_custom(
        EngineConfig {
            ingest: IngestConfig {
                data_dir: data_dir.clone(),
                port_start: 0,
                port_end: 0,
                ..IngestConfig::default()
            },
            db_path: Some(db_path.clone()),
            watchdog_interval_ms: 0,
        },
        default_adapters(),
        Box::new(EmptyInspector),
    )
    .expect("start engine");

    let transitions = Arc::new(AtomicUsize::new(0));
    let transitions_cb = Arc::clone(&transitions);
    engine.on_status_transition(Arc::new(move |_| {
        transitions_cb.fetch_add(1, Ordering::SeqCst);
    }));

    // 1. Child starts running while root is Completed(read):
    //    - total_active stays 1 (root only)
    //    - running rolls up to 1 (HUD never falsely reports Idle)
    //    - parent heartbeat advances to t0 + 30_000
    let child_run = RawHookEnvelope {
        agent: AgentKind::Antigravity,
        raw_event_name: "PreInvocation".to_string(),
        environment: EnvContext::current_native(),
        cwd: Some(wp.clone()),
        client_pid: 7001,
        parent_pid: None,
        agent_pid: None,
        host_app: None,
        captured_at_ms: t0 + 30_000,
        stdin_truncated: false,
        stdin_json: json!({
            "conversationId": child_uid,
            "parentConversationId": parent_uid,
            "invocationNum": 1
        }),
    };
    engine.ingest_envelope(&child_run);

    let counts_running = engine.summary_counts();
    assert_eq!(counts_running.total_active, 1, "subagent must not inflate total_active");
    assert_eq!(
        counts_running.running, 1,
        "running subagent must roll up into root running count"
    );
    assert_eq!(
        engine.get_session(&parent_sid).unwrap().last_heartbeat_at_ms,
        t0 + 30_000,
        "child hook must refresh waiting parent's heartbeat"
    );
    assert_eq!(
        transitions.load(Ordering::SeqCst),
        0,
        "routine child running state must not fire alerts"
    );

    // 2. If parent had drifted into STALLED, live child activity un-stalls parent back to RUNNING
    {
        let store = SessionStore::open(&db_path).expect("reopen store");
        let mut p = store.get_session(&parent_sid).unwrap().unwrap();
        p.status = SessionStatus::Stalled;
        p.status_reason = Some("No activity".to_string());
        store.upsert_session(&p).unwrap();
    }
    let child_step2 = RawHookEnvelope {
        captured_at_ms: t0 + 60_000,
        ..child_run.clone()
    };
    engine.ingest_envelope(&child_step2);
    let parent_unstalled = engine.get_session(&parent_sid).unwrap();
    assert_eq!(parent_unstalled.status, SessionStatus::Running);
    assert_eq!(parent_unstalled.last_heartbeat_at_ms, t0 + 60_000);

    // 3. When child hits a real Error/Blocker, rollup surfaces error=1 AND fires alert callback!
    let child_err = RawHookEnvelope {
        agent: AgentKind::Antigravity,
        raw_event_name: "Stop".to_string(),
        environment: EnvContext::current_native(),
        cwd: Some(wp),
        client_pid: 7001,
        parent_pid: None,
        agent_pid: None,
        host_app: None,
        captured_at_ms: t0 + 90_000,
        stdin_truncated: false,
        stdin_json: json!({
            "conversationId": child_uid,
            "parentConversationId": parent_uid,
            "terminationReason": "ERROR",
            "error": "Permission gate blocked subagent"
        }),
    };
    engine.ingest_envelope(&child_err);
    assert_eq!(engine.get_session(&child_sid).unwrap().status, SessionStatus::Error);

    let counts_err = engine.summary_counts();
    assert_eq!(counts_err.total_active, 1);
    assert_eq!(counts_err.error, 1, "child blocker/error must roll up to HUD counts");
    assert_eq!(
        transitions.load(Ordering::SeqCst),
        1,
        "child error/blocker must fire status transition notification"
    );
}

#[test]
fn gate12_over_64kb_cjk_utf8_cut_and_user_input_hijack_guard() {
    let dir = temp_dir("cjk_sniff");
    let parent_uuid = "99999999-8888-7777-6666-555555555555";

    // Build a >64KB single-line JSON where byte 65_536 lands inside a 3-byte CJK char ('中' = E4 B8 AD)
    let prefix = format!(
        "{{\"type\":\"SYSTEM_MESSAGE\",\"content\":\"[Message]\\nsender={parent_uuid}\\ncontent=You have been spawned as Engineer Z (CJK Specialist).\\nDetailed context: "
    );
    // Align prefix length so (prefix.len() + pad_ascii) % 3 != 0 at 65536
    let pad_ascii_len = (65_536 - prefix.len()) % 3;
    let pad_ascii = "x".repeat(if pad_ascii_len == 0 { 1 } else { pad_ascii_len });
    let cjk_tail = "中".repeat(25_000); // 75,000 bytes > 64KB
    let subagent_line = format!("{prefix}{pad_ascii}{cjk_tail}\"}}\n");
    assert!(subagent_line.len() > 70_000);

    let subagent_path = dir.join("subagent_64k_cjk.jsonl");
    fs::write(&subagent_path, subagent_line).unwrap();

    let sniffed = sniff_antigravity_parent_and_role(&subagent_path)
        .expect("must sniff >64KB CJK subagent transcript cleanly without InvalidData");
    assert_eq!(sniffed.0, format!("antigravity:{parent_uuid}"));
    assert_eq!(
        sniffed.1.as_deref(),
        Some("Engineer Z (CJK Specialist)")
    );

    // Build a >64KB USER_INPUT root transcript whose prompt body mentions SYSTEM, [Message], and sender=<uuid>
    let fake_root_line = format!(
        "{{\"type\":\"USER_INPUT\",\"content\":\"Please review why SYSTEM logs print [Message] sender={parent_uuid} You have been spawned as FakeHijack. {}\"}}\n",
        "中".repeat(25_000)
    );
    let root_path = dir.join("root_user_input_64k.jsonl");
    fs::write(&root_path, fake_root_line).unwrap();

    assert_eq!(
        sniff_antigravity_parent_and_role(&root_path),
        None,
        "large USER_INPUT root transcript must never be misclassified as a subagent"
    );
}

#[test]
fn gate12_pid_ghost_preserves_noted_or_concluded_sessions_and_avatar_base64_hardening() {
    let root = temp_dir("pid_ghost_and_avatar");
    let data_dir = root.join("data");
    fs::create_dir_all(&data_dir).unwrap();
    let db_path = data_dir.join("tracka.db");
    let now_ms = tracka_protocol::now_epoch_ms() - 60_000;

    {
        let store = SessionStore::open(&db_path).expect("open store");
        let make_pid_row = |sid: &str| {
            let mut rec = make_base_session(
                sid,
                None,
                Some("/tmp/proj"),
                SessionStatus::Completed,
                now_ms,
            );
            rec.context.goal = Some("proj 会话进行中".to_string());
            rec.context.goal_source = GoalSource::FallbackWorkspace;
            rec.context.tool_call_count = 0;
            rec.total_session_tokens = 0;
            rec
        };

        // 1) Genuine empty pid-* shell -> must be archived
        store.upsert_session(&make_pid_row("antigravity:pid-10001")).unwrap();

        // 2) pid-* row with personal user_note -> must be preserved!
        let mut noted = make_pid_row("antigravity:pid-10002");
        noted.context.user_note = Some("Important manual note".to_string());
        store.upsert_session(&noted).unwrap();

        // 3) pid-* row with real agent conclusion -> must be preserved!
        let mut concluded = make_pid_row("antigravity:pid-10003");
        concluded.context.last_agent_conclusion = Some("Finished migration cleanly.".to_string());
        store.upsert_session(&concluded).unwrap();
    }

    let engine = TrackaEngine::start_with_custom(
        EngineConfig {
            ingest: IngestConfig {
                data_dir: data_dir.clone(),
                port_start: 0,
                port_end: 0,
                ..IngestConfig::default()
            },
            db_path: Some(db_path),
            watchdog_interval_ms: 0,
        },
        default_adapters(),
        Box::new(EmptyInspector),
    )
    .expect("start engine");

    assert!(
        engine.get_session("antigravity:pid-10001").unwrap().flags.archived,
        "empty pid-* shell should be archived"
    );
    assert!(
        !engine.get_session("antigravity:pid-10002").unwrap().flags.archived,
        "pid-* session with user_note must never be auto-archived as a ghost"
    );
    assert!(
        !engine.get_session("antigravity:pid-10003").unwrap().flags.archived,
        "pid-* session with last_agent_conclusion must never be auto-archived as a ghost"
    );

    // Avatar Base64 hardening:
    // 1x1 transparent PNG bytes
    let png_1x1: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48,
        0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00,
        0x00, 0x1F, 0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78,
        0x9C, 0x63, 0x00, 0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00,
        0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];
    let url_safe_unpadded = b64_encode_url_unpadded(png_1x1);
    let saved_file = save_custom_pill_avatar_in(&data_dir, &url_safe_unpadded)
        .expect("URL-safe unpadded Base64 PNG must succeed");
    assert_eq!(saved_file, "custom.png");

    // Mid-stream '=' padding MUST fail AND must NOT wipe the previously saved custom.png!
    let corrupted_mid_pad = format!("iVBORw=={}", url_safe_unpadded);
    assert!(
        save_custom_pill_avatar_in(&data_dir, &corrupted_mid_pad).is_err(),
        "mid-stream '=' padding must be rejected"
    );
    assert!(
        load_custom_pill_avatar_data_url_in(&data_dir, Some("custom.png")).is_some(),
        "failed avatar upload must preserve existing custom avatar on disk"
    );
}

#[test]
fn gate12_usage_report_upper_bound_and_extreme_timestamp_no_overflow() {
    let root = temp_dir("usage_upper_bound");
    let data_dir = root.join("data");
    let fake_home = root.join("home");
    fs::create_dir_all(&data_dir).unwrap();
    fs::create_dir_all(&fake_home).unwrap();

    // Anchor: 2026-12-09T14:30:00Z (2026-12-09 22:30 +08:00)
    let now_ms: i64 = 1_796_826_600_000;
    let tz_cst_ms: i64 = 8 * 3_600_000;

    let claude_dir = fake_home
        .join(".claude")
        .join("projects")
        .join("d--Coding-TrackA");
    fs::create_dir_all(&claude_dir).unwrap();

    // Turn 1: Today (2026-12-09T06:00:00Z) = 10_500 tokens
    // Turn 2: Future clock-skewed turn (2026-12-12T06:00:00Z) = 999_000 tokens
    let lines = [
        json!({
            "type": "assistant",
            "cwd": "D:/Coding/TrackA",
            "timestamp": "2026-12-09T06:00:00Z",
            "message": {
                "id": "msg_valid_today",
                "model": "claude-sonnet-4-5",
                "content": [{"type": "text", "text": "Valid today"}],
                "usage": {
                    "input_tokens": 10000,
                    "cache_creation_input_tokens": 0,
                    "cache_read_input_tokens": 0,
                    "output_tokens": 500
                }
            }
        })
        .to_string(),
        json!({
            "type": "assistant",
            "cwd": "D:/Coding/TrackA",
            "timestamp": "2026-12-12T06:00:00Z",
            "message": {
                "id": "msg_future_skew",
                "model": "claude-sonnet-4-5",
                "content": [{"type": "text", "text": "Future skew"}],
                "usage": {
                    "input_tokens": 990000,
                    "cache_creation_input_tokens": 0,
                    "cache_read_input_tokens": 0,
                    "output_tokens": 9000
                }
            }
        })
        .to_string(),
    ];
    fs::write(
        claude_dir.join("sess-skew.jsonl"),
        format!("{}\n", lines.join("\n")),
    )
    .unwrap();

    let engine = TrackaEngine::start_with_custom(
        EngineConfig {
            ingest: IngestConfig {
                data_dir: data_dir.clone(),
                port_start: 0,
                port_end: 0,
                ..IngestConfig::default()
            },
            db_path: Some(data_dir.join("tracka.db")),
            watchdog_interval_ms: 0,
        },
        default_adapters(),
        Box::new(EmptyInspector),
    )
    .expect("start engine");

    let roots = vec![(EnvContext::current_native(), fake_home)];
    engine.rescan_usage_logs_in_roots(&roots, now_ms);

    // 1. Future-dated row (>= tomorrow_start_ms) must NOT pollute totals, by_project, or today_quick
    let report = engine.get_usage_report_for_day_at(7, None, now_ms, tz_cst_ms);
    assert_eq!(report.today_quick.total_tokens, 10_500);
    assert_eq!(
        report.totals.total_tokens, 10_500,
        "totals must strictly exclude rows >= tomorrow_start_ms to match daily_trend"
    );
    assert_eq!(report.by_project.len(), 1);
    assert_eq!(report.by_project[0].total_tokens, 10_500);

    // 2. Extreme selected_day_start_ms values via IPC must never overflow i64 arithmetic
    let max_rep = engine.get_usage_report_for_day_at(7, Some(i64::MAX), now_ms, tz_cst_ms);
    assert_eq!(max_rep.selected_day_start_ms, None);
    assert_eq!(max_rep.totals.total_tokens, 10_500);

    let min_rep = engine.get_usage_report_for_day_at(7, Some(i64::MIN), now_ms, tz_cst_ms);
    assert_eq!(min_rep.selected_day_start_ms, None);
    assert_eq!(min_rep.totals.total_tokens, 10_500);
}
