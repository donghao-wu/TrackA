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
use tracka_engine::mobile::feishu::FeishuInboundEvent;
use tracka_engine::{
    default_adapters, evaluate_push_policy, AppSettings, EngineConfig, IngestConfig,
    MobileBridgeManager, ProcessInspector, ProcessSnapshot, SessionStore, TrackaEngine,
};
use tracka_platform::{MemoryVault, NoopPlatformBridge, PlatformBridge};
use tracka_protocol::{
    now_epoch_ms, read_runtime_from, AgentKind, ApprovalGateDecision, ApprovalGateResponse,
    CommandRiskLevel, EnvContext, RawHookEnvelope, TokenTurnUsage, APPROVAL_GATE_PATH,
};

static SEQ: AtomicU64 = AtomicU64::new(0);

fn temp_data_dir(tag: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let p = std::env::temp_dir().join(format!(
        "tracka_gate15_{tag}_{}_{}",
        std::process::id(),
        n
    ));
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(&p).unwrap();
    p
}

struct MockInspector;

impl ProcessInspector for MockInspector {
    fn capture_snapshot(&self) -> ProcessSnapshot {
        ProcessSnapshot {
            snapshot_valid: true,
            processes: HashMap::new(),
        }
    }
}

fn start_test_engine(tag: &str) -> (Arc<TrackaEngine>, PathBuf) {
    let data_dir = temp_data_dir(tag);
    let db_path = data_dir.join("tracka.db");
    let cfg = EngineConfig {
        ingest: IngestConfig {
            data_dir: data_dir.clone(),
            port_start: 0,
            port_end: 0,
            ring_capacity: 64,
        },
        db_path: Some(db_path),
        watchdog_interval_ms: 0,
    };
    let eng = TrackaEngine::start_with_vault(
        cfg,
        default_adapters(),
        Box::new(MockInspector),
        Arc::new(MemoryVault::new()),
    )
    .expect("start gate15 engine");
    (Arc::new(eng), data_dir)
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

#[test]
fn gate15_transcript_tail_scrubs_secrets_and_falls_back_gracefully() {
    let (engine, data_dir) = start_test_engine("tail");
    let tr_path = data_dir.join("claude_sample.jsonl");
    fs::write(
        &tr_path,
        concat!(
            "{\"type\":\"user\",\"message\":{\"role\":\"user\",\"content\":\"请排查认证失败，Bearer eyJhbGciOiJIUzI1NiJ9.SECRETTOKENPAYLOAD.SIG123456\"}}\n",
            "{\"type\":\"assistant\",\"message\":{\"role\":\"assistant\",\"content\":[{\"type\":\"text\",\"text\":\"已定位是回调签名缺少时间戳字段，准备执行回归测试。\"}]}}\n"
        ),
    )
    .unwrap();

    let env = RawHookEnvelope {
        agent: AgentKind::ClaudeCode,
        raw_event_name: "Notification".to_string(),
        environment: EnvContext::current_native(),
        cwd: Some(data_dir.to_string_lossy().to_string()),
        client_pid: std::process::id(),
        parent_pid: None,
        agent_pid: None,
        host_app: Some("WindowsTerminal".to_string()),
        captured_at_ms: now_epoch_ms(),
        stdin_truncated: false,
        stdin_json: json!({
            "session_id": "g15-tail-1",
            "cwd": data_dir.to_string_lossy().to_string(),
            "transcript_path": tr_path.to_string_lossy().to_string(),
            "message": "需要确认执行测试"
        }),
    };
    engine.ingest_envelope(&env);

    let sessions = engine.list_sessions(false);
    let sid = sessions[0].session_id.clone();
    let tail = engine
        .get_session_transcript_tail(&sid, 4)
        .expect("transcript tail");
    assert_eq!(tail.source, "transcript_jsonl");
    assert_eq!(tail.turns.len(), 2);
    assert!(!tail.turns[0].text.contains("SECRETTOKENPAYLOAD"));
    assert!(tail.turns[1].text.contains("回调签名"));

    // Fallback when transcript file is removed
    let _ = fs::remove_file(&tr_path);
    let fallback = engine
        .get_session_transcript_tail(&sid, 4)
        .expect("fallback tail");
    assert_eq!(fallback.source, "session_context");
}

#[test]
fn gate15_quota_radar_5h_block_burn_rate_and_custom_cap_override() {
    let (engine, data_dir) = start_test_engine("quota");
    let store = SessionStore::open(&data_dir.join("tracka.db")).expect("open sqlite");
    let now = now_epoch_ms();
    let hour = 3_600_000i64;

    // Historical closed block 10h ago (400k total tokens)
    store
        .record_token_turns(
            "s-hist",
            &AgentKind::ClaudeCode,
            &EnvContext::current_native(),
            "TrackA",
            None,
            Some("claude-sonnet-4"),
            &[TokenTurnUsage {
                turn_uid: "u-hist-1".into(),
                model_name: Some("claude-sonnet-4".into()),
                uncached_input_tokens: 100_000,
                cache_write_tokens: 50_000,
                cache_read_tokens: 200_000,
                output_tokens: 50_000,
                context_window_tokens: 350_000,
                is_estimated: false,
                updates_main_context: true,
                is_cumulative_total: false,
                recorded_at_ms: Some(now - 10 * hour),
            }],
            now - 10 * hour,
        )
        .expect("insert hist turn");

    // Active block: started 1h ago (200k) + 5m ago (100k) => 300k in active 5h block, 100k in trailing 15m
    store
        .record_token_turns(
            "s-active",
            &AgentKind::ClaudeCode,
            &EnvContext::current_native(),
            "TrackA",
            None,
            Some("claude-sonnet-4"),
            &[
                TokenTurnUsage {
                    turn_uid: "u-act-1".into(),
                    model_name: Some("claude-sonnet-4".into()),
                    uncached_input_tokens: 50_000,
                    cache_write_tokens: 0,
                    cache_read_tokens: 130_000,
                    output_tokens: 20_000,
                    context_window_tokens: 180_000,
                    is_estimated: false,
                    updates_main_context: true,
                    is_cumulative_total: false,
                    recorded_at_ms: Some(now - hour),
                },
                TokenTurnUsage {
                    turn_uid: "u-act-2".into(),
                    model_name: Some("claude-sonnet-4".into()),
                    uncached_input_tokens: 30_000,
                    cache_write_tokens: 0,
                    cache_read_tokens: 60_000,
                    output_tokens: 10_000,
                    context_window_tokens: 90_000,
                    is_estimated: false,
                    updates_main_context: true,
                    is_cumulative_total: false,
                    recorded_at_ms: Some(now - 5 * 60_000),
                },
            ],
            now - 5 * 60_000,
        )
        .expect("insert active turns");

    // Override custom cap for claude_code to 600,000 so utilization = 50%
    let mut settings = engine.get_settings();
    settings
        .quota_block_caps
        .insert("claude_code".to_string(), 600_000);
    engine.update_settings(&settings).expect("save caps");

    let radar = engine.get_quota_radar().expect("query quota radar");
    assert_eq!(radar.window_hours, 5);
    assert!(radar.overall.active);
    assert_eq!(radar.overall.block_tokens, 300_000);
    assert!(radar.overall.burn_rate_tokens_per_min > 6_000.0);

    let claude = radar
        .by_agent
        .iter()
        .find(|w| w.agent == AgentKind::ClaudeCode)
        .expect("claude quota window");
    assert_eq!(claude.cap_source, "custom");
    assert_eq!(claude.reference_cap_tokens, 600_000);
    assert!((claude.utilization_pct - 50.0).abs() < 1.0);
    assert!(claude.projected_hit_ms.is_some());
    assert_eq!(claude.weekly_tokens, 700_000);
}

#[test]
fn gate15_high_risk_remote_approval_respects_opt_in_and_resolves_via_mobile() {
    let (engine, data_dir) = start_test_engine("high_risk_mobile");
    let rt = read_runtime_from(&data_dir).expect("runtime.json");
    let platform: Arc<dyn PlatformBridge> = Arc::new(NoopPlatformBridge);
    let mgr = MobileBridgeManager::start(Arc::clone(&engine), platform);

    // 1. Default remote_approval_allow_high_risk = false -> High-risk command returns Fallback immediately!
    let mut settings = engine.get_settings();
    settings.remote_approval_enabled = true;
    settings.remote_approval_allow_high_risk = false;
    engine.update_settings(&settings).expect("enable remote approval");

    let high_risk_env = RawHookEnvelope {
        agent: AgentKind::ClaudeCode,
        raw_event_name: "PermissionRequest".to_string(),
        environment: EnvContext::current_native(),
        cwd: Some(data_dir.to_string_lossy().to_string()),
        client_pid: std::process::id(),
        parent_pid: None,
        agent_pid: None,
        host_app: None,
        captured_at_ms: now_epoch_ms(),
        stdin_truncated: false,
        stdin_json: json!({
            "session_id": "g15-hr-1",
            "cwd": data_dir.to_string_lossy().to_string(),
            "tool_name": "Bash",
            "tool_input": { "command": "rm -rf dist/" }
        }),
    };
    let resp_blocked = post_approval_gate(rt.port, &rt.token, &high_risk_env);
    assert_eq!(resp_blocked.decision, ApprovalGateDecision::Fallback);

    // 2. Opt-in remote_approval_allow_high_risk = true -> holds High-risk approval for mobile/desktop 2-step confirm!
    settings.remote_approval_allow_high_risk = true;
    engine.update_settings(&settings).expect("allow high risk");
    engine
        .bind_mobile_feishu_owner("ou_verified_owner", "oc_chat")
        .expect("bind owner");

    let port = rt.port;
    let token = rt.token.clone();
    let env_clone = high_risk_env.clone();
    let gate_thread = thread::spawn(move || post_approval_gate(port, &token, &env_clone));

    // Wait for pending approval to register
    let deadline = Instant::now() + Duration::from_secs(3);
    let approval = loop {
        let list = engine.list_pending_approvals();
        if let Some(first) = list.into_iter().next() {
            break first;
        }
        assert!(Instant::now() < deadline, "timed out waiting for high-risk pending approval");
        thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(approval.risk_level, CommandRiskLevel::High);

    // Stranger card click MUST NOT resolve the gate!
    let stranger_plan = mgr.process_inbound_event_for_test(FeishuInboundEvent::CardAction {
        open_message_id: "om_hr".into(),
        open_chat_id: None,
        operator_open_id: "ou_attacker".into(),
        action_value: json!({
            "tracka_action": "approve_allow",
            "session_id": approval.session_id,
            "approval_id": approval.approval_id,
        }),
    });
    assert!(stranger_plan.card_ack.unwrap()["toast"]["content"]
        .as_str()
        .unwrap()
        .contains("未授权"));
    assert_eq!(engine.list_pending_approvals().len(), 1);

    // Verified owner clicks the confirmed Feishu High-Risk card button -> resolves Allow!
    let owner_plan = mgr.process_inbound_event_for_test(FeishuInboundEvent::CardAction {
        open_message_id: "om_hr".into(),
        open_chat_id: None,
        operator_open_id: "ou_verified_owner".into(),
        action_value: json!({
            "tracka_action": "approve_allow",
            "session_id": approval.session_id,
            "approval_id": approval.approval_id,
        }),
    });
    assert!(owner_plan.patch_card.is_some());
    assert!(owner_plan.card_ack.unwrap()["toast"]["content"]
        .as_str()
        .unwrap()
        .contains("批准"));

    let gate_res = gate_thread.join().expect("gate thread join");
    assert_eq!(gate_res.decision, ApprovalGateDecision::Allow);
    mgr.shutdown();
}

#[test]
fn gate15_mobile_bridge_zero_outbound_default_and_vault_isolation() {
    let defaults = AppSettings::default();
    assert!(!defaults.mobile_bridge_enabled);
    assert_eq!(defaults.mobile_push_policy, "always");
    assert!(!defaults.mobile_feishu_enabled);
    assert_eq!(defaults.mobile_webhook_kind, "off");
    assert!(!defaults.remote_approval_allow_high_risk);

    // Validation catches plaintext custom webhook and unknown policy/kind
    let mut bad = AppSettings::default();
    bad.mobile_bridge_enabled = true;
    bad.mobile_webhook_kind = "custom_webhook".into();
    bad.mobile_custom_webhook_url = "http://example.com/hook".into();
    assert!(bad.validate_mobile_settings().is_err());

    bad.mobile_custom_webhook_url = "https://hooks.example.com/tracka".into();
    assert!(bad.validate_mobile_settings().is_ok());

    bad.mobile_push_policy = "invalid_mode".into();
    assert!(bad.validate_mobile_settings().is_err());

    // Manual AFK mode gating check
    assert!(evaluate_push_policy("always", 5, Some(0)));
    assert!(!evaluate_push_policy("afk_only", 5, Some(120)));
    assert!(evaluate_push_policy("afk_only", 5, Some(300)));
    assert!(!evaluate_push_policy("manual_only", 1, Some(9999)));

    // Vault isolation & slot allowlist
    let (engine, _data_dir) = start_test_engine("vault");
    assert!(engine.set_mobile_secret("evil_slot", "secret").is_err());
    let st = engine
        .set_mobile_secret("feishu", "fs_super_secret_123456")
        .expect("store feishu secret");
    assert!(st.feishu_configured);
    assert!(!st.webhook_configured);
    let st2 = engine
        .set_mobile_secret("webhook", "AT_wxpusher_secret_987654")
        .expect("store webhook secret");
    assert!(st2.feishu_configured);
    assert!(st2.webhook_configured);

    let settings_json = serde_json::to_string(&engine.get_settings()).unwrap();
    assert!(!settings_json.contains("fs_super_secret_123456"));
    assert!(!settings_json.contains("AT_wxpusher_secret_987654"));

    // Manager status reflects disabled state with zero outbound activity
    let platform: Arc<dyn PlatformBridge> = Arc::new(NoopPlatformBridge);
    let mgr = MobileBridgeManager::start(Arc::clone(&engine), platform);
    let status = mgr.status();
    assert!(!status.enabled);
    assert_eq!(status.feishu_state, "disabled");
    let _unused: HashSet<String> = HashSet::new();
    mgr.shutdown();
}
