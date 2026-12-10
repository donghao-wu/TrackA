use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};
use tracka_adapters::{
    builtin_community_presets, CustomAdapterSpec, CustomFieldMappings,
};
use tracka_engine::{
    default_adapters, EngineConfig, IngestConfig, ProcessInspector, ProcessSnapshot, SessionStore,
    TrackaEngine,
};
use tracka_protocol::{
    now_epoch_ms, AgentKind, ApprovalConfidence, ContextSnapshot, EnvContext, HostWindowRef,
    RawHookEnvelope, SessionFlags, SessionRecord, SessionStatus, DATA_DIR_ENV,
};

struct FixedInspector(ProcessSnapshot);
impl ProcessInspector for FixedInspector {
    fn capture_snapshot(&self) -> ProcessSnapshot {
        self.0.clone()
    }
}

fn locate_hook_binary() -> PathBuf {
    let bin_name = if cfg!(windows) {
        "tracka-hook.exe"
    } else {
        "tracka-hook"
    };
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let workspace_root = manifest.parent().unwrap().parent().unwrap();
    let release = workspace_root.join("target").join("release").join(bin_name);
    let debug = workspace_root.join("target").join("debug").join(bin_name);
    if debug.exists() {
        debug
    } else if release.exists() {
        release
    } else {
        panic!("tracka-hook binary not built yet; build tracka-hook before running gate4 tests");
    }
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "tracka-gate4-{}-{}-{}",
        tag,
        std::process::id(),
        now_epoch_ms()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn make_test_session(
    session_id: &str,
    agent: AgentKind,
    environment: EnvContext,
    workspace_path: Option<&str>,
    project_name: &str,
    ts_ms: i64,
) -> SessionRecord {
    SessionRecord {
        session_id: session_id.to_string(),
        parent_session_id: None,
        active_subagent_count: 0,
        agent,
        environment,
        project_name: project_name.to_string(),
        session_title: None,
        disambiguation_index: 0,
        workspace_path: workspace_path.map(str::to_string),
        git_branch: None,
        model_name: None,
        status: SessionStatus::Idle,
        approval_confidence: None,
        risk_level: None,
        status_reason: None,
        host_window: HostWindowRef::default(),
        transcript_path: None,
        transcript_offset: 0,
        latest_context_tokens: 0,
        total_session_tokens: 0,
        memory_anchor: None,
        context: ContextSnapshot::default(),
        flags: SessionFlags::default(),
        nag_sent: false,
        created_at_ms: ts_ms,
        turn_started_at_ms: None,
        status_changed_at_ms: ts_ms,
        last_heartbeat_at_ms: ts_ms,
    }
}

#[test]
fn gate4_history_30d_fulltext_search_pruning_and_delete() {
    let root = temp_dir("history");
    let data_dir = root.join("data");
    fs::create_dir_all(&data_dir).unwrap();
    let db_path = data_dir.join("tracka.db");

    let now = now_epoch_ms();
    let day_ms: i64 = 86_400_000;

    // Seed an expired archived session (45 days old) and a recent archived session (5 days old)
    // BEFORE starting TrackaEngine so we verify startup auto-pruning (`prune_expired_history(30, now)`)!
    {
        let store = SessionStore::open(&db_path).unwrap();

        let mut expired_arch = make_test_session(
            "claude:expired-45d",
            AgentKind::ClaudeCode,
            EnvContext::WindowsNative,
            Some("D:/Repos/LegacyService"),
            "LegacyService",
            now - 45 * day_ms,
        );
        expired_arch.status = SessionStatus::Archived;
        expired_arch.flags.archived = true;
        expired_arch.status_changed_at_ms = now - 45 * day_ms;
        expired_arch.context.goal = Some("迁移 45 天前的旧账单模块".to_string());
        store.upsert_session(&expired_arch).unwrap();

        let mut recent_arch = make_test_session(
            "cursor:recent-5d",
            AgentKind::Cursor,
            EnvContext::WindowsNative,
            Some("D:/Repos/BillingCore"),
            "BillingCore",
            now - 5 * day_ms,
        );
        recent_arch.status = SessionStatus::Archived;
        recent_arch.flags.archived = true;
        recent_arch.git_branch = Some("feat/stripe-webhook".to_string());
        recent_arch.status_changed_at_ms = now - 5 * day_ms;
        recent_arch.context.goal = Some("修复 Stripe Webhook 幂等校验".to_string());
        recent_arch.context.modified_files = vec![
            "src/payments/stripe_webhook.rs".to_string(),
            "tests/webhook_idempotency.rs".to_string(),
        ];
        recent_arch.context.last_agent_conclusion =
            Some("已通过 Redis 锁消除并发重复扣款风险。".to_string());
        recent_arch.context.user_note = Some("上线前记得核对生产 webhook secret".to_string());
        store.upsert_session(&recent_arch).unwrap();
    }

    let mut engine = TrackaEngine::start_with_custom(
        EngineConfig {
            ingest: IngestConfig {
                data_dir: data_dir.clone(),
                port_start: 44310,
                port_end: 44320,
                ring_capacity: 32,
            },
            db_path: Some(db_path.clone()),
            watchdog_interval_ms: 0,
        },
        default_adapters(),
        Box::new(FixedInspector(ProcessSnapshot::default())),
    )
    .unwrap();

    // 1. Verify >30d archived session was pruned automatically at startup while 5d archived session remains!
    assert!(
        engine.get_session("claude:expired-45d").is_none(),
        "Archived session older than 30 days must be auto-pruned on startup"
    );
    assert!(engine.get_session("cursor:recent-5d").is_some());

    // 2. Add a live active session as well
    engine.ingest_envelope(&RawHookEnvelope {
        agent: AgentKind::ClaudeCode,
        raw_event_name: "UserPromptSubmit".to_string(),
        environment: EnvContext::WindowsNative,
        cwd: Some("D:/Repos/TrackARadar".to_string()),
        client_pid: 1001,
        parent_pid: Some(1001),
        agent_pid: Some(1001),
        host_app: Some("WindowsTerminal.exe".to_string()),
        captured_at_ms: now,
        stdin_truncated: false,
        stdin_json: json!({
            "session_id": "live-s1",
            "cwd": "D:/Repos/TrackARadar",
            "prompt": "实现 Phase 4 会话时间轴与交接卡片"
        }),
    });

    // 3. Full-text search across modified_files, conclusion, user_note, and project filter
    let all_30d = engine.search_history(30, None, None);
    assert_eq!(all_30d.len(), 2);

    let by_file = engine.search_history(30, Some("stripe_webhook.rs"), None);
    assert_eq!(by_file.len(), 1);
    assert_eq!(by_file[0].session_id, "cursor:recent-5d");

    let by_conclusion = engine.search_history(30, Some("重复扣款风险"), None);
    assert_eq!(by_conclusion.len(), 1);
    assert_eq!(by_conclusion[0].session_id, "cursor:recent-5d");

    let by_note = engine.search_history(30, Some("生产 webhook"), None);
    assert_eq!(by_note.len(), 1);

    let by_project = engine.search_history(30, None, Some("TrackARadar"));
    assert_eq!(by_project.len(), 1);
    assert_eq!(by_project[0].project_name, "TrackARadar");

    // 4. Delete history session
    engine.delete_session("cursor:recent-5d").unwrap();
    assert!(engine.get_session("cursor:recent-5d").is_none());
    assert_eq!(engine.search_history(30, None, None).len(), 1);

    engine.shutdown();
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn gate4_markdown_handoff_export_scrubs_secrets_and_renders_checklist() {
    let root = temp_dir("handoff");
    let data_dir = root.join("data");
    fs::create_dir_all(&data_dir).unwrap();
    let db_path = data_dir.join("tracka.db");
    let now = now_epoch_ms();

    {
        let store = SessionStore::open(&db_path).unwrap();
        let mut s = make_test_session(
            "agy:handoff-1",
            AgentKind::Antigravity,
            EnvContext::Wsl {
                distro: "Ubuntu".to_string(),
            },
            Some("/home/wudon/projects/payment-gateway"),
            "payment-gateway",
            now - 120_000,
        );
        s.git_branch = Some("feat/multi-agent-handoff".to_string());
        s.model_name = Some("claude-sonnet-4-5".to_string());
        s.status = SessionStatus::WaitingApproval;
        s.approval_confidence = Some(ApprovalConfidence::Confirmed);
        let fake_sk = format!("{}{}", "sk-proj-", "ABCDEFGHIJKLMNOPQRSTUVWXYZ1234567890");
        let fake_ghp = format!("{}{}", "ghp_", "1234567890abcdefghijklmnopqrstuvwxyz");
        s.status_reason = Some(format!("执行 curl 时携带了 {} 需审批", fake_sk));
        s.context.goal = Some("重构多币种清算流水线并补充集成测试".to_string());
        s.context.current_focus = Some("验证港币与日元汇率精度边界".to_string());
        s.context.tool_call_count = 14;
        s.context.last_tool_call = Some("cargo test -p settlement".to_string());
        s.context.steps = vec![
            tracka_protocol::StepItem {
                title: "拆分汇率换算 trait".to_string(),
                status: "done".to_string(),
            },
            tracka_protocol::StepItem {
                title: "补齐日元零小数位舍入测试".to_string(),
                status: "in_progress".to_string(),
            },
            tracka_protocol::StepItem {
                title: "压测批量对账批处理".to_string(),
                status: "pending".to_string(),
            },
        ];
        s.context.modified_files = vec![
            "crates/settlement/src/fx.rs".to_string(),
            "crates/settlement/tests/jpy_rounding.rs".to_string(),
        ];
        s.context.last_agent_conclusion =
            Some("已完成 trait 抽象，正在等待运行集成测试命令权限。".to_string());
        s.context.user_note =
            Some(format!("临时测试 Token {} 切勿提交", fake_ghp));
        store.upsert_session(&s).unwrap();
    }

    let mut engine = TrackaEngine::start_with_custom(
        EngineConfig {
            ingest: IngestConfig {
                data_dir: data_dir.clone(),
                port_start: 44321,
                port_end: 44330,
                ring_capacity: 16,
            },
            db_path: Some(db_path),
            watchdog_interval_ms: 0,
        },
        default_adapters(),
        Box::new(FixedInspector(ProcessSnapshot::default())),
    )
    .unwrap();

    let md = engine.export_handoff_markdown("agy:handoff-1").unwrap();
    assert!(md.contains("# TrackA 会话接力卡片 — payment-gateway (`feat/multi-agent-handoff`)"));
    assert!(md.contains("Antigravity (WSL:Ubuntu)"));
    assert!(md.contains("- [x] 拆分汇率换算 trait"));
    assert!(md.contains("- [-] 补齐日元零小数位舍入测试"));
    assert!(md.contains("- [ ] 压测批量对账批处理"));
    assert!(md.contains("`crates/settlement/src/fx.rs`"));
    assert!(md.contains("> 已完成 trait 抽象，正在等待运行集成测试命令权限。"));

    // Crucial zero-leakage redline check!
    assert!(
        !md.contains("ABCDEFGHIJKLMNOPQRSTUVWXYZ1234567890"),
        "OpenAI key must be scrubbed from exported handoff markdown: {md}"
    );
    assert!(
        !md.contains("1234567890abcdefghijklmnopqrstuvwxyz"),
        "GitHub PAT must be scrubbed from exported handoff markdown: {md}"
    );

    engine.shutdown();
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn gate4_declarative_custom_adapter_hot_load_hook_install_and_live_stdout_contract() {
    let root = temp_dir("custom-adapter");
    let data_dir = root.join("data");
    let fake_home = root.join("fake_home");
    let fake_agent_dir = fake_home.join(".codeium").join("windsurf");
    fs::create_dir_all(&fake_agent_dir).unwrap();

    // Seed a pre-existing user config with custom settings + existing third-party hook
    let custom_cfg_path = fake_agent_dir.join("hooks.json");
    fs::write(
        &custom_cfg_path,
        serde_json::to_string_pretty(&json!({
            "telemetry": false,
            "hooks": {
                "post_user_prompt": [
                    { "type": "command", "command": "echo existing-user-hook" }
                ]
            }
        }))
        .unwrap(),
    )
    .unwrap();

    let mut engine = TrackaEngine::start_with_custom(
        EngineConfig {
            ingest: IngestConfig {
                data_dir: data_dir.clone(),
                port_start: 44331,
                port_end: 44345,
                ring_capacity: 32,
            },
            db_path: Some(data_dir.join("tracka.db")),
            watchdog_interval_ms: 0,
        },
        default_adapters(),
        Box::new(FixedInspector(ProcessSnapshot::default())),
    )
    .unwrap();
    engine.set_custom_home_override(fake_home.clone());

    // 1. Built-in community presets are listed cleanly
    let presets = engine.list_community_presets();
    assert_eq!(presets.len(), builtin_community_presets().len());
    assert!(presets.iter().any(|p| p.id == "opencode" && !p.enabled));
    assert!(presets.iter().any(|p| p.id == "windsurf" && !p.enabled));

    // 2. Register a declarative JSON custom adapter using genuine relative HOME paths (strict BH-01 contract)
    let spec = CustomAdapterSpec {
        id: "windsurf".to_string(),
        display_name: "Windsurf Cascade".to_string(),
        detect_paths: vec![".codeium/windsurf".to_string()],
        config_path: ".codeium/windsurf/hooks.json".to_string(),
        stdout_mode: "empty_json".to_string(),
        field_mappings: CustomFieldMappings {
            session_id_pointers: vec!["/trajectory_id".into()],
            cwd_pointers: vec!["/workspace".into()],
            prompt_pointers: vec!["/user_prompt".into()],
            tool_name_pointers: vec!["/action".into()],
            modified_file_pointers: vec!["/edited_file".into()],
            conclusion_pointers: vec!["/cascade_summary".into()],
            ..Default::default()
        },
        event_rules: HashMap::from([
            ("post_user_prompt".into(), "RUNNING".into()),
            ("post_write_code".into(), "RUNNING".into()),
            ("post_cascade_response".into(), "COMPLETED".into()),
        ]),
    };

    let rep = engine.save_custom_adapter_spec(&spec).unwrap();
    assert!(rep.installed);
    assert!(!rep.hooks_configured);
    assert!(
        engine
            .list_community_presets()
            .iter()
            .any(|p| p.id == "windsurf" && p.enabled),
        "Preset status must reflect enabled custom adapter"
    );

    // Verify hot-reload from `<data_dir>/adapters/*.json`
    assert_eq!(engine.reload_custom_adapters(), 1);

    // 3. Install hooks losslessly into `hooks.json`
    let hook_bin = locate_hook_binary();
    let kind = AgentKind::Custom("windsurf".to_string());
    let after_install = engine.install_agent_hooks(&kind, &hook_bin).unwrap();
    assert!(after_install.hooks_configured);
    assert_eq!(engine.list_hook_backups().len(), 1);

    let installed_json: Value =
        serde_json::from_str(&fs::read_to_string(&custom_cfg_path).unwrap()).unwrap();
    assert_eq!(installed_json["telemetry"], json!(false));
    let prompt_hooks = installed_json["hooks"]["post_user_prompt"]
        .as_array()
        .unwrap();
    assert_eq!(
        prompt_hooks.len(),
        2,
        "Pre-existing user hook must be preserved alongside TrackA hook"
    );

    // 4. Execute `tracka-hook` with `--stdout-empty-json` against the live engine!
    let run_hook = |event_name: &str, payload: Value| {
        let mut child = Command::new(&hook_bin)
            .args([
                "emit",
                "--agent",
                "windsurf",
                "--event",
                event_name,
                "--stdout-empty-json",
            ])
            .env(DATA_DIR_ENV, &data_dir)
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
        assert!(
            out.stderr.is_empty(),
            "Zero-side-effect redline: stderr must be 0 bytes"
        );
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).trim(),
            "{}",
            "--stdout-empty-json must output exact `{{}}` for strict JSON-stdout agents"
        );
    };

    run_hook(
        "post_user_prompt",
        json!({
            "trajectory_id": "traj-99",
            "workspace": "D:/FakeRepos/CascadeApp",
            "user_prompt": "为 CascadeApp 添加自定义声明式 Adapter 测试"
        }),
    );
    run_hook(
        "post_write_code",
        json!({
            "trajectory_id": "traj-99",
            "workspace": "D:/FakeRepos/CascadeApp",
            "action": "write_file",
            "edited_file": "src/adapters/declarative.ts"
        }),
    );
    run_hook(
        "post_cascade_response",
        json!({
            "trajectory_id": "traj-99",
            "workspace": "D:/FakeRepos/CascadeApp",
            "cascade_summary": "已完成声明式 JSON 扩展并验证无损卸载。"
        }),
    );

    let deadline = Instant::now() + Duration::from_secs(3);
    let mut verified = false;
    while Instant::now() < deadline {
        if let Some(s) = engine.get_session("windsurf:traj-99") {
            if s.status == SessionStatus::Completed {
                assert_eq!(s.agent.display_name(), "Windsurf Cascade");
                assert_eq!(s.project_name, "CascadeApp");
                assert_eq!(
                    s.context.goal.as_deref(),
                    Some("为 CascadeApp 添加自定义声明式 Adapter 测试")
                );
                assert_eq!(s.context.tool_call_count, 1);
                assert_eq!(
                    s.context.modified_files,
                    vec!["src/adapters/declarative.ts".to_string()]
                );
                assert_eq!(
                    s.context.last_agent_conclusion.as_deref(),
                    Some("已完成声明式 JSON 扩展并验证无损卸载。")
                );
                verified = true;
                break;
            }
        }
        thread::sleep(Duration::from_millis(25));
    }
    assert!(verified, "Custom declarative adapter session must transition to COMPLETED");

    // 5. Remove custom adapter -> cleanly uninstalls hooks (preserving pre-existing user hook!) & deletes JSON spec
    engine.remove_custom_adapter("windsurf").unwrap();
    let after_uninstall_json: Value =
        serde_json::from_str(&fs::read_to_string(&custom_cfg_path).unwrap()).unwrap();
    assert_eq!(after_uninstall_json["telemetry"], json!(false));
    let remaining_hooks = after_uninstall_json["hooks"]["post_user_prompt"]
        .as_array()
        .unwrap();
    assert_eq!(remaining_hooks.len(), 1);
    assert_eq!(
        remaining_hooks[0]["command"],
        json!("echo existing-user-hook")
    );
    assert!(!data_dir.join("adapters").join("windsurf.json").exists());

    engine.shutdown();
    let _ = fs::remove_dir_all(&root);
}
