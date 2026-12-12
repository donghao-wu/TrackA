use serde_json::json;
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use tracka_engine::official_quota::{
    claude::parse_claude_oauth_usage,
    codex::parse_codex_wham_usage,
    cursor::{extract_jwt_sub_user_id, parse_cursor_usage},
    gemini::parse_gemini_user_quota,
    http::{is_allowed_official_quota_host, normalize_http_proxy_url},
};
use tracka_engine::{
    default_adapters, AppSettings, EngineConfig, IngestConfig, ProcessInspector, ProcessSnapshot,
    TrackaEngine,
};
use tracka_platform::MemoryVault;
use tracka_protocol::{now_epoch_ms, AgentKind, EnvContext, RawHookEnvelope};

static SEQ: AtomicU64 = AtomicU64::new(0);

fn temp_data_dir(tag: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let p = std::env::temp_dir().join(format!(
        "tracka_gate16_{tag}_{}_{}",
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
        Box::new(MockInspector),
        Arc::new(MemoryVault::new()),
    )
    .expect("start gate16 engine")
}

#[test]
fn gate16_official_quota_default_zero_outbound_and_statusline_passive_capture() {
    let defaults = AppSettings::default();
    assert!(!defaults.official_quota_sync_enabled);
    assert_eq!(
        defaults.official_quota_providers,
        vec!["codex_cli", "claude_code", "cursor", "gemini_cli"]
    );

    let engine = start_test_engine("statusline");
    // Refresh while disabled must do zero outbound network calls and return empty official list
    let snap0 = engine.refresh_official_quota(true).expect("refresh off");
    assert!(!snap0.official_sync_enabled);
    assert!(snap0.official.is_empty());

    // Passive Claude Code v2.1.80+ StatusLine event populates real official quota with zero network!
    let now = now_epoch_ms();
    let sl_env = RawHookEnvelope {
        agent: AgentKind::ClaudeCode,
        raw_event_name: "StatusLine".to_string(),
        environment: EnvContext::current_native(),
        cwd: None,
        client_pid: std::process::id(),
        parent_pid: None,
        agent_pid: None,
        host_app: None,
        captured_at_ms: now,
        stdin_truncated: false,
        stdin_json: json!({
            "rate_limits": {
                "five_hour": {
                    "used_percentage": 37.5,
                    "resets_at": (now / 1000) + 7200
                },
                "seven_day": {
                    "used_percentage": 62.0,
                    "resets_at": (now / 1000) + 250000
                }
            }
        }),
    };
    engine.ingest_envelope(&sl_env);

    // StatusLine must NOT create any ghost session!
    assert!(engine.list_sessions(true).is_empty());

    // Yet get_quota_radar() immediately surfaces the real official statusLine rate limits!
    let snap1 = engine.get_quota_radar().expect("quota radar");
    assert_eq!(snap1.official.len(), 1);
    let claude = &snap1.official[0];
    assert_eq!(claude.agent, AgentKind::ClaudeCode);
    assert_eq!(claude.source, "official_statusline");
    assert!((claude.primary.as_ref().unwrap().used_pct - 37.5).abs() < 0.01);
    assert!((claude.secondary.as_ref().unwrap().used_pct - 62.0).abs() < 0.01);
}

#[test]
fn gate16_all_four_provider_parsers_and_security_allowlist() {
    let now = 1_790_000_000_000i64;

    // 1. Codex
    let codex = parse_codex_wham_usage(
        &json!({
            "plan_type": "plus",
            "rate_limit": {
                "primary_window": { "used_percent": 21.0, "limit_window_seconds": 18000, "reset_after_seconds": 9000 },
                "secondary_window": { "used_percent": 55.0, "limit_window_seconds": 604800, "reset_after_seconds": 300000 }
            }
        }),
        now,
    )
    .expect("codex");
    assert_eq!(codex.plan_label.as_deref(), Some("Plus"));
    assert!((codex.primary.unwrap().used_pct - 21.0).abs() < 0.01);

    // 2. Claude OAuth
    let claude = parse_claude_oauth_usage(
        &json!({
            "five_hour": { "utilization": 48.0, "resets_at": "2026-12-12T12:00:00Z" },
            "seven_day": { "utilization": 22.0, "resets_at": "2026-12-18T00:00:00Z" }
        }),
        Some("Pro".into()),
        now,
    )
    .expect("claude");
    assert_eq!(claude.plan_label.as_deref(), Some("Pro"));
    assert!((claude.primary.unwrap().used_pct - 48.0).abs() < 0.01);

    // 3. Cursor
    let cursor = parse_cursor_usage(
        &json!({
            "billingCycleEnd": "2026-12-31T00:00:00Z",
            "membershipType": "ultra",
            "planUsage": { "used": 4500, "limit": 20000, "totalPercentUsed": 22.5 }
        }),
        None,
        now,
    )
    .expect("cursor");
    assert_eq!(cursor.plan_label.as_deref(), Some("Ultra"));
    assert_eq!(cursor.primary.unwrap().detail.as_deref(), Some("$45.00 / $200.00"));
    assert_eq!(
        extract_jwt_sub_user_id("eyJ0eXAiOiJKV1QiLCJhbGciOiJIUzI1NiJ9.eyJzdWIiOiJhdXRoMHx1c2VyXzEyMzQ1In0.sig")
            .as_deref(),
        Some("user_12345")
    );

    // 4. Gemini CLI
    let gemini = parse_gemini_user_quota(
        &json!({
            "buckets": [
                { "modelId": "gemini-2.5-pro", "remainingFraction": 0.65, "resetTime": "2026-12-13T00:00:00Z" },
                { "modelId": "gemini-2.5-flash", "remainingFraction": 0.98, "resetTime": "2026-12-13T00:00:00Z" }
            ]
        }),
        Some("Code Assist".into()),
        now,
    )
    .expect("gemini");
    assert!((gemini.primary.unwrap().used_pct - 35.0).abs() < 0.01);
    assert!((gemini.secondary.unwrap().used_pct - 2.0).abs() < 0.01);

    // 5. Security host allowlist & proxy sanitizer
    assert!(is_allowed_official_quota_host("chatgpt.com"));
    assert!(is_allowed_official_quota_host("api.anthropic.com"));
    assert!(is_allowed_official_quota_host("api2.cursor.sh"));
    assert!(is_allowed_official_quota_host("cursor.com"));
    assert!(is_allowed_official_quota_host("cloudcode-pa.googleapis.com"));
    assert!(!is_allowed_official_quota_host("169.254.169.254"));
    assert!(!is_allowed_official_quota_host("localhost"));
    assert!(normalize_http_proxy_url("socks5://127.0.0.1:1080").is_none());
    assert_eq!(
        normalize_http_proxy_url("127.0.0.1:7897").as_deref(),
        Some("http://127.0.0.1:7897")
    );
}

/// Optional live probe against local host credentials (never runs in normal CI; prints zero secrets).
#[test]
#[ignore]
fn gate16_live_local_probe() {
    let now = now_epoch_ms();
    let vault = MemoryVault::new();
    let codex = tracka_engine::official_quota::codex::fetch_codex_official_quota(now);
    let cursor = tracka_engine::official_quota::cursor::fetch_cursor_official_quota(&vault, now);
    let claude = tracka_engine::official_quota::claude::fetch_claude_official_quota(now);
    let gemini = tracka_engine::official_quota::gemini::fetch_gemini_official_quota(now);
    println!("LIVE_CODEX: {:?}", codex);
    println!("LIVE_CURSOR: {:?}", cursor);
    println!("LIVE_CLAUDE: {:?}", claude);
    println!("LIVE_GEMINI: {:?}", gemini);
}
