use serde_json::json;
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use tracka_engine::{
    default_adapters, EngineConfig, IngestConfig, ProcessInspector, ProcessSnapshot, TrackaEngine,
    DEFAULT_CONTEXT_CRITICAL_TOKENS,
};
use tracka_protocol::{
    AgentKind, EnvContext, RawHookEnvelope,
};

static SEQ: AtomicU64 = AtomicU64::new(0);

fn temp_dir(label: &str) -> PathBuf {
    let id = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "tracka_gate8_{}_{}_{}",
        label,
        std::process::id(),
        id
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

struct MockAliveInspector;
impl ProcessInspector for MockAliveInspector {
    fn capture_snapshot(&self) -> ProcessSnapshot {
        let mut processes = HashMap::new();
        processes.insert(8101, (100, "claude.exe".to_string()));
        ProcessSnapshot {
            snapshot_valid: true,
            processes,
        }
    }
}

#[test]
fn gate8_four_platforms_exact_reconciliation_idempotency_pricing_and_bloat_watermark() {
    let root = temp_dir("telemetry");
    let data_dir = root.join("data");
    let fake_home = root.join("home");
    fs::create_dir_all(&data_dir).unwrap();
    fs::create_dir_all(&fake_home).unwrap();

    // Anchor test timestamp: 2026-12-09T14:30:00Z (`2026-12-09T22:30:00+08:00`)
    let now_ms: i64 = 1_796_826_600_000;
    let tz_cst_ms: i64 = 8 * 3_600_000;

    // 1. Seed Claude Code transcript (`~/.claude/projects/d--Coding-TrackA/sess-cc-1.jsonl`)
    // Includes:
    // - Two streaming `"assistant"` lines with IDENTICAL `message.id = "msg_01MAIN"` (output grows 18 -> 420)
    // - One `"isSidechain": true` subagent turn (`message.id = "msg_02SUB"`, small 3K context that must NOT overwrite 165K main watermark!)
    let claude_dir = fake_home
        .join(".claude")
        .join("projects")
        .join("d--Coding-TrackA");
    fs::create_dir_all(&claude_dir).unwrap();
    let claude_tp = claude_dir.join("sess-cc-1.jsonl");
    let claude_lines = [
        json!({
            "type": "assistant",
            "cwd": "D:/Coding/my_project/TrackA",
            "gitBranch": "main",
            "timestamp": "2026-12-09T14:00:00Z",
            "message": {
                "id": "msg_01MAIN",
                "model": "claude-sonnet-4-5",
                "content": [{"type": "text", "text": "正在分析上下文..."}],
                "usage": {
                    "input_tokens": 20000,
                    "cache_creation_input_tokens": 5000,
                    "cache_read_input_tokens": 140000,
                    "output_tokens": 18
                }
            }
        })
        .to_string(),
        json!({
            "type": "assistant",
            "cwd": "D:/Coding/my_project/TrackA",
            "gitBranch": "main",
            "timestamp": "2026-12-09T14:00:02Z",
            "message": {
                "id": "msg_01MAIN",
                "model": "claude-sonnet-4-5",
                "content": [{"type": "text", "text": "已完成多平台账本归一化校验。"}],
                "usage": {
                    "input_tokens": 20000,
                    "cache_creation_input_tokens": 5000,
                    "cache_read_input_tokens": 140000,
                    "output_tokens": 420
                }
            }
        })
        .to_string(),
        json!({
            "type": "assistant",
            "isSidechain": true,
            "cwd": "D:/Coding/my_project/TrackA",
            "timestamp": "2026-12-09T14:00:05Z",
            "message": {
                "id": "msg_02SUB",
                "model": "claude-haiku-4-5",
                "content": [{"type": "text", "text": "Subagent check ok"}],
                "usage": {
                    "input_tokens": 3000,
                    "cache_creation_input_tokens": 0,
                    "cache_read_input_tokens": 0,
                    "output_tokens": 200
                }
            }
        })
        .to_string(),
    ];
    fs::write(&claude_tp, format!("{}\n", claude_lines.join("\n"))).unwrap();

    // 2. Seed Antigravity transcript (`~/.gemini/antigravity/brain/conv-agy-1/.system_generated/logs/transcript.jsonl`)
    // Disjoint `input_tokens` (uncached) + `cache_read_tokens`
    let agy_logs = fake_home
        .join(".gemini")
        .join("antigravity")
        .join("brain")
        .join("conv-agy-1")
        .join(".system_generated")
        .join("logs");
    fs::create_dir_all(&agy_logs).unwrap();
    let agy_tp = agy_logs.join("transcript.jsonl");
    let agy_lines = [
        json!({
            "step_index": 1,
            "type": "PLANNER_RESPONSE",
            "created_at": "2026-12-09T14:05:00Z",
            "model": "gemini-4-neon",
            "input_tokens": 25000,
            "cache_read_tokens": 0,
            "output_tokens": 1500,
            "content": "Step 1 done."
        })
        .to_string(),
        json!({
            "step_index": 2,
            "type": "PLANNER_RESPONSE",
            "created_at": "2026-12-09T14:06:00Z",
            "model": "gemini-4-neon",
            "input_tokens": 10000,
            "cache_read_tokens": 25000,
            "output_tokens": 800,
            "content": "Step 2 done."
        })
        .to_string(),
    ];
    fs::write(&agy_tp, format!("{}\n", agy_lines.join("\n"))).unwrap();

    // 3. Seed Codex CLI rollout transcript (`~/.codex/sessions/2026/12/09/rollout-...-11111111-2222-3333-4444-555555555555.jsonl`)
    // OpenAI inclusive `input_tokens` (includes `cached_input_tokens`) + duplicate `token_count` snapshot
    let codex_dir = fake_home
        .join(".codex")
        .join("sessions")
        .join("2026")
        .join("12")
        .join("09");
    fs::create_dir_all(&codex_dir).unwrap();
    let codex_tp = codex_dir
        .join("rollout-2026-12-09T14-10-00-11111111-2222-3333-4444-555555555555.jsonl");
    let codex_lines = [
        json!({
            "timestamp": "2026-12-09T14:10:00Z",
            "type": "session_meta",
            "payload": {
                "cwd": "D:/Coding/BillingService",
                "model": "gpt-5",
                "git": { "branch": "feat/ledger" }
            }
        })
        .to_string(),
        json!({
            "timestamp": "2026-12-09T14:10:15Z",
            "type": "event_msg",
            "payload": {
                "type": "token_count",
                "info": {
                    "total_token_usage": {
                        "input_tokens": 30000,
                        "cached_input_tokens": 24000,
                        "output_tokens": 1200,
                        "total_tokens": 31200
                    },
                    "last_token_usage": {
                        "input_tokens": 30000,
                        "cached_input_tokens": 24000,
                        "output_tokens": 1200,
                        "total_tokens": 31200
                    }
                }
            }
        })
        .to_string(),
        // Duplicate snapshot with identical `total_tokens` must NOT double-count!
        json!({
            "timestamp": "2026-12-09T14:10:16Z",
            "type": "event_msg",
            "payload": {
                "type": "token_count",
                "info": {
                    "total_token_usage": {
                        "input_tokens": 30000,
                        "cached_input_tokens": 24000,
                        "output_tokens": 1200,
                        "total_tokens": 31200
                    },
                    "last_token_usage": {
                        "input_tokens": 30000,
                        "cached_input_tokens": 24000,
                        "output_tokens": 1200,
                        "total_tokens": 31200
                    }
                }
            }
        })
        .to_string(),
    ];
    fs::write(&codex_tp, format!("{}\n", codex_lines.join("\n"))).unwrap();

    // 4. Seed Gemini CLI monolithic session JSON (`~/.gemini/tmp/proj1/chats/session-gem-1.json`)
    // `input` includes `cached`; `thoughts` billed together with `output`
    let gem_dir = fake_home
        .join(".gemini")
        .join("tmp")
        .join("proj1")
        .join("chats");
    fs::create_dir_all(&gem_dir).unwrap();
    let gem_tp = gem_dir.join("session-gem-1.json");
    fs::write(
        &gem_tp,
        serde_json::to_string_pretty(&json!({
            "sessionId": "gem-1",
            "messages": [
                {
                    "id": "m-user-1",
                    "type": "user",
                    "content": "Optimize query"
                },
                {
                    "id": "m-gem-1",
                    "type": "gemini",
                    "timestamp": "2026-12-09T14:15:00Z",
                    "model": "gemini-2.5-pro",
                    "content": "Added covering index.",
                    "tokens": {
                        "input": 40000,
                        "cached": 30000,
                        "output": 900,
                        "thoughts": 600,
                        "total": 41500
                    }
                }
            ]
        }))
        .unwrap(),
    )
    .unwrap();

    // Start isolated TrackaEngine (`watchdog_interval_ms: 0` disables real-HOME auto-scan)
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
        Box::new(MockAliveInspector),
    )
    .expect("start engine");

    // Also register a live Claude session pointing to `claude_tp` to verify live context bloat watermark!
    engine.ingest_envelope(&RawHookEnvelope {
        agent: AgentKind::ClaudeCode,
        raw_event_name: "Stop".to_string(),
        environment: EnvContext::WindowsNative,
        cwd: Some("D:/Coding/my_project/TrackA".to_string()),
        client_pid: 8101,
        parent_pid: Some(100),
        agent_pid: Some(8101),
        host_app: Some("WindowsTerminal.exe".to_string()),
        captured_at_ms: now_ms - 10_000,
        stdin_truncated: false,
        stdin_json: json!({
            "session_id": "sess-cc-1",
            "cwd": "D:/Coding/my_project/TrackA",
            "transcript_path": claude_tp.to_string_lossy()
        }),
    });

    let cc_session = engine
        .get_session("claude:sess-cc-1")
        .expect("live claude session");
    // Main turn context window: 20_000 + 5_000 + 140_000 = 165_000 (>= 160K bloat alert!), NOT clobbered by 3K sidechain!
    assert_eq!(cc_session.latest_context_tokens, 165_000);
    assert!(cc_session.latest_context_tokens >= DEFAULT_CONTEXT_CRITICAL_TOKENS);
    // Total session tokens: (20_000 + 5_000 + 140_000 + 420) + (3_000 + 200) = 168_620
    assert_eq!(cc_session.total_session_tokens, 168_620);

    let handoff_md = engine
        .export_handoff_markdown("claude:sess-cc-1")
        .expect("export handoff");
    assert!(handoff_md.contains("165000 tok"));

    // Run 30-day backfill scanner on `fake_home`
    let roots = vec![(EnvContext::WindowsNative, fake_home.clone())];
    let first_pass = engine.rescan_usage_logs_in_roots(&roots, now_ms);
    assert!(first_pass >= 4, "First backfill pass should ingest turns: {first_pass}");

    // Second pass with unchanged mtime & file size must read 0 turns (`telemetry_scan_cursors` fast skip!)
    let second_pass = engine.rescan_usage_logs_in_roots(&roots, now_ms);
    assert_eq!(second_pass, 0, "Unchanged files must be skipped idempotently");

    // Verify exact reconciled totals across all 4 platforms:
    // - Claude Code: 168,620
    // - Antigravity: (25,000 + 1,500) + (10,000 + 25,000 + 800) = 62,300
    // - Codex CLI:   (6,000 uncached + 24,000 cache_read + 1,200 out) = 31,200
    // - Gemini CLI:  (10,000 uncached + 30,000 cache_read + 1,500 out) = 41,500
    // Grand Total = 303,620 tokens!
    let report = engine.get_usage_report_at(1, now_ms, tz_cst_ms);
    assert_eq!(report.totals.total_tokens, 303_620);
    assert_eq!(report.totals.uncached_input_tokens, 23_000 + 35_000 + 6_000 + 10_000);
    assert_eq!(report.totals.cache_write_tokens, 5_000);
    assert_eq!(report.totals.cache_read_tokens, 140_000 + 25_000 + 24_000 + 30_000);
    assert_eq!(report.totals.output_tokens, 620 + 2_300 + 1_200 + 1_500);
    assert!(
        report.totals.cache_hit_pct > 70.0 && report.totals.cache_hit_pct <= 100.0,
        "Cache hit pct out of range: {}",
        report.totals.cache_hit_pct
    );
    assert_eq!(report.by_agent.len(), 4);
    assert!(report
        .by_project
        .iter()
        .any(|p| p.project_name == "TrackA" && p.total_tokens == 168_620));
    assert!(report
        .by_project
        .iter()
        .any(|p| p.project_name == "BillingService" && p.total_tokens == 31_200));

    // Verify custom `~/.tracka/pricing.json` override works immediately without restart
    let baseline_cost = report.totals.estimated_cost_usd;
    fs::write(
        data_dir.join("pricing.json"),
        serde_json::to_string_pretty(&json!({
            "models": {
                "claude-sonnet-4-5": {
                    "input": 100.0,
                    "cache_write": 100.0,
                    "cache_read": 10.0,
                    "output": 500.0
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();
    let custom_report = engine.get_usage_report_at(1, now_ms, tz_cst_ms);
    assert!(
        custom_report.totals.estimated_cost_usd > baseline_cost + 2.0,
        "Custom pricing.json must override built-in rate ({} vs {})",
        custom_report.totals.estimated_cost_usd,
        baseline_cost
    );

    drop(engine);
    let _ = fs::remove_dir_all(&root);
}
