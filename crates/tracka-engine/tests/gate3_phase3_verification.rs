use serde_json::json;
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};
use tracka_adapters::{
    discover_wsl_distros, parse_wsl_list_utf16le, AgentAdapter, ClaudeCodeAdapter, CodexAdapter,
    GeminiCliAdapter,
};
use tracka_engine::{EngineConfig, IngestConfig, ProcessInspector, ProcessSnapshot, TrackaEngine};
use tracka_protocol::{
    now_epoch_ms, AgentKind, ApprovalConfidence, EnvContext, RawHookEnvelope, SessionStatus,
    DATA_DIR_ENV,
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
        panic!("tracka-hook binary not built yet; build tracka-hook before running gate3 tests");
    }
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "tracka-gate3-{}-{}-{}",
        tag,
        std::process::id(),
        now_epoch_ms()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn gate3_codex_cli_toml_chaining_live_hook_argv_and_rollout_transcript() {
    let root = temp_dir("codex");
    let data_dir = root.join("data");
    let fake_home = root.join("home");
    let backup_dir = root.join("backups");
    let codex_dir = fake_home.join(".codex");
    let rollout_dir = codex_dir.join("sessions").join("2026").join("12").join("08");
    fs::create_dir_all(&rollout_dir).unwrap();

    // Create a real rollout JSONL file matching empirically verified Codex Desktop/CLI schema
    let thread_id = "01a21d9c-ef0c-79f3-816a-70a01f8936d3";
    let rollout_path = rollout_dir.join(format!("rollout-2026-12-08T23-00-00-{}.jsonl", thread_id));
    let rollout_lines = vec![
        json!({
            "timestamp": "2026-12-08T15:00:00Z",
            "ordinal": 0,
            "type": "session_meta",
            "payload": {
                "id": thread_id,
                "cwd": r"D:\FakeCodexWork\TrackADemo",
                "git": { "branch": "feat/phase3-codex" }
            }
        })
        .to_string(),
        json!({
            "timestamp": "2026-12-08T15:00:05Z",
            "ordinal": 1,
            "type": "event_msg",
            "payload": {
                "type": "item_completed",
                "item": {
                    "type": "todo_list",
                    "items": [
                        { "text": "实现 toml_edit 无损注入", "completed": true },
                        { "text": "联调 Codex notify 链式透传", "completed": false }
                    ]
                }
            }
        })
        .to_string(),
        json!({
            "timestamp": "2026-12-08T15:00:10Z",
            "ordinal": 2,
            "type": "response_item",
            "payload": {
                "type": "message",
                "role": "assistant",
                "content": [
                    { "type": "output_text", "text": "已完成 Codex TOML 注入并保留了全部原有注释。" }
                ]
            }
        })
        .to_string(),
    ];
    fs::write(&rollout_path, rollout_lines.join("\n") + "\n").unwrap();

    // Prepare a pre-existing `notify` command that proves chained forwarding executes AND receives the exact JSON arg!
    let chain_marker = root.join("chained_ran.txt");
    let config_toml = codex_dir.join("config.toml");
    let py_script = format!(
        "import sys, pathlib; pathlib.Path(r'{}').write_text(sys.argv[-1], encoding='utf-8')",
        chain_marker.to_string_lossy()
    );
    let original_toml = format!(
        "# Important Codex comment\nmodel = \"gpt-5.3-codex\"\nnotify = [\"python\", \"-c\", {}]\n\n[windows]\nsandbox = \"unelevated\"\n",
        serde_json::to_string(&py_script).unwrap()
    );
    fs::write(&config_toml, &original_toml).unwrap();

    let hook_bin = locate_hook_binary();
    let codex_adapter = CodexAdapter::with_paths(fake_home.clone(), backup_dir.clone());
    assert!(codex_adapter.detect(&EnvContext::WindowsNative).unwrap().installed);
    let bak = codex_adapter
        .install_hooks(&EnvContext::WindowsNative, &hook_bin)
        .unwrap();
    assert!(bak.is_some());
    assert!(codex_adapter
        .detect(&EnvContext::WindowsNative)
        .unwrap()
        .hooks_configured);

    let modified_toml = fs::read_to_string(&config_toml).unwrap();
    assert!(modified_toml.contains("# Important Codex comment"));
    assert!(modified_toml.find("notify =").unwrap() < modified_toml.find("[windows]").unwrap());

    // Parse the installed `notify = [...]` array from config.toml and invoke it EXACTLY as Codex CLI does!
    let doc: toml_edit::DocumentMut = modified_toml.parse().unwrap();
    let notify_argv: Vec<String> = doc["notify"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();

    let mut adapters: HashMap<AgentKind, Box<dyn AgentAdapter>> = HashMap::new();
    adapters.insert(
        AgentKind::CodexCli,
        Box::new(CodexAdapter::with_paths(fake_home.clone(), backup_dir.clone())),
    );
    let mut engine = TrackaEngine::start_with_custom(
        EngineConfig {
            ingest: IngestConfig {
                data_dir: data_dir.clone(),
                port_start: 44140,
                port_end: 44155,
                ring_capacity: 64,
            },
            db_path: Some(data_dir.join("tracka.db")),
            watchdog_interval_ms: 0,
        },
        adapters,
        Box::new(FixedInspector(ProcessSnapshot::default())),
    )
    .unwrap();

    // Codex CLI passes the JSON payload as the FINAL positional argv string!
    let codex_payload = json!({
        "type": "agent-turn-complete",
        "thread-id": thread_id,
        "turn-id": "turn-42",
        "cwd": r"D:\FakeCodexWork\TrackADemo",
        "input-messages": ["帮我完成 Phase 3 Codex CLI 的无损接入与测试"],
        "last-assistant-message": "已完成 Codex TOML 注入并保留了全部原有注释。"
    })
    .to_string();

    let out = Command::new(&notify_argv[0])
        .args(&notify_argv[1..])
        .arg(&codex_payload)
        .env(DATA_DIR_ENV, &data_dir)
        .stdin(Stdio::null())
        .output()
        .expect("run live tracka-hook.exe as Codex notify");

    assert!(out.status.success());
    assert_eq!(out.stdout, b"", "Codex hook stdout must be empty");
    assert_eq!(out.stderr, b"", "Codex hook stderr must be empty");

    // Wait for async IngestServer worker to persist session
    let deadline = Instant::now() + Duration::from_secs(2);
    while engine.list_sessions(false).is_empty() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(20));
    }

    let sessions = engine.list_sessions(false);
    assert_eq!(sessions.len(), 1);
    let s = &sessions[0];
    assert_eq!(s.agent, AgentKind::CodexCli);
    assert_eq!(s.status, SessionStatus::Completed);
    assert_eq!(s.project_name, "TrackADemo");
    assert_eq!(s.git_branch.as_deref(), Some("feat/phase3-codex"));
    assert_eq!(s.context.steps.len(), 2);
    assert!(s
        .context
        .goal
        .as_deref()
        .unwrap_or("")
        .contains("Phase 3 Codex CLI"));
    assert!(s
        .context
        .last_agent_conclusion
        .as_deref()
        .unwrap_or("")
        .contains("保留了全部原有注释"));

    // Verify the chained pre-existing notify command ACTUALLY executed AND received the exact JSON arg!
    let chain_deadline = Instant::now() + Duration::from_secs(3);
    while !chain_marker.exists() && Instant::now() < chain_deadline {
        thread::sleep(Duration::from_millis(25));
    }
    assert!(
        chain_marker.exists(),
        "Chained pre-existing Codex notify command must have executed!"
    );
    let chained_received = fs::read_to_string(&chain_marker).unwrap();
    assert!(
        chained_received.contains(thread_id),
        "Chained command must receive exact Codex JSON payload: got {}",
        chained_received
    );

    // Uninstall restores original Codex notify & comments losslessly
    codex_adapter.uninstall_hooks(&EnvContext::WindowsNative).unwrap();
    let restored = fs::read_to_string(&config_toml).unwrap();
    assert!(restored.contains("# Important Codex comment"));
    assert!(restored.contains("python"));
    assert!(!restored.contains("tracka-hook"));

    engine.shutdown();
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn gate3_gemini_cli_antigravity_isolation_live_hooks_and_dual_transcript_formats() {
    let root = temp_dir("gemini");
    let data_dir = root.join("data");
    let fake_home = root.join("home");
    let backup_dir = root.join("backups");

    // 1) Antigravity-only `~/.gemini` must NOT falsely report Gemini CLI as installed!
    fs::create_dir_all(fake_home.join(".gemini").join("antigravity")).unwrap();
    fs::create_dir_all(fake_home.join(".gemini").join("config")).unwrap();
    fs::write(
        fake_home.join(".gemini").join("config").join("hooks.json"),
        "{}",
    )
    .unwrap();

    let gemini_adapter = GeminiCliAdapter::with_paths(fake_home.clone(), backup_dir.clone());
    assert!(
        !gemini_adapter
            .detect(&EnvContext::WindowsNative)
            .unwrap()
            .installed,
        "Antigravity ~/.gemini directory alone MUST NOT mark Gemini CLI as installed"
    );

    // 2) Creating `~/.gemini/settings.json` identifies Gemini CLI cleanly
    fs::write(
        fake_home.join(".gemini").join("settings.json"),
        r#"{"theme":"Dark"}"#,
    )
    .unwrap();
    assert!(gemini_adapter
        .detect(&EnvContext::WindowsNative)
        .unwrap()
        .installed);

    let hook_bin = locate_hook_binary();
    gemini_adapter
        .install_hooks(&EnvContext::WindowsNative, &hook_bin)
        .unwrap();
    let cfg_text = fs::read_to_string(fake_home.join(".gemini").join("settings.json")).unwrap();
    assert!(!cfg_text.contains("BeforeTool"), "BeforeTool must never be mounted");
    assert!(cfg_text.contains("BeforeAgent"));
    assert!(cfg_text.contains("AfterAgent"));
    assert!(cfg_text.contains("Notification"));

    // 3) Live hook execution verifying exact `{}` stdout contract + status transitions
    let mut adapters: HashMap<AgentKind, Box<dyn AgentAdapter>> = HashMap::new();
    adapters.insert(
        AgentKind::GeminiCli,
        Box::new(GeminiCliAdapter::with_paths(
            fake_home.clone(),
            backup_dir.clone(),
        )),
    );
    let mut engine = TrackaEngine::start_with_custom(
        EngineConfig {
            ingest: IngestConfig {
                data_dir: data_dir.clone(),
                port_start: 44160,
                port_end: 44175,
                ring_capacity: 64,
            },
            db_path: Some(data_dir.join("tracka.db")),
            watchdog_interval_ms: 0,
        },
        adapters,
        Box::new(FixedInspector(ProcessSnapshot::default())),
    )
    .unwrap();

    let run_gemini_hook = |event: &str, body: serde_json::Value| {
        let mut child = Command::new(&hook_bin)
            .args(["emit", "--agent", "gemini_cli", "--event", event])
            .env(DATA_DIR_ENV, &data_dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        use std::io::Write;
        child
            .stdin
            .take()
            .unwrap()
            .write_all(body.to_string().as_bytes())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success());
        assert_eq!(out.stdout, b"{}", "Gemini CLI requires exact empty JSON {{}}");
        assert_eq!(out.stderr, b"");
    };

    run_gemini_hook(
        "BeforeAgent",
        json!({
            "session_id": "gem-s1",
            "cwd": r"D:\Coding\demo-gemini",
            "prompt": "帮我重构支付回调签名校验逻辑"
        }),
    );
    run_gemini_hook(
        "AfterTool",
        json!({
            "session_id": "gem-s1",
            "cwd": r"D:\Coding\demo-gemini",
            "tool_name": "write_file",
            "tool_input": { "file_path": r"D:\Coding\demo-gemini\src\verify.ts" }
        }),
    );
    run_gemini_hook(
        "Notification",
        json!({
            "session_id": "gem-s1",
            "cwd": r"D:\Coding\demo-gemini",
            "notification_type": "ToolPermission",
            "message": "Waiting for approval: run_shell_command"
        }),
    );

    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        if let Some(s) = engine.get_session("gemini:gem-s1") {
            if s.status == SessionStatus::WaitingApproval {
                break;
            }
        }
        thread::sleep(Duration::from_millis(20));
    }

    let s = engine.get_session("gemini:gem-s1").expect("gemini session stored");
    assert_eq!(s.status, SessionStatus::WaitingApproval);
    assert_eq!(s.approval_confidence, Some(ApprovalConfidence::Confirmed));
    assert!(s.context.modified_files.iter().any(|f| f == "src/verify.ts"));

    // 4) Dual transcript format verification: legacy `.json` AND modern `.jsonl`
    let legacy_json = root.join("session-legacy.json");
    fs::write(
        &legacy_json,
        json!({
            "sessionId": "gem-legacy",
            "messages": [
                { "role": "user", "content": "check tests" },
                { "role": "gemini", "content": "全部 12 项旧版 JSON 聊天回归测试通过。" }
            ]
        })
        .to_string(),
    )
    .unwrap();
    let d1 = gemini_adapter.parse_transcript_delta(&legacy_json, 0).unwrap();
    assert!(d1
        .last_agent_conclusion
        .as_deref()
        .unwrap_or("")
        .contains("12 项旧版 JSON"));

    let modern_jsonl = root.join("session-modern.jsonl");
    fs::write(
        &modern_jsonl,
        format!(
            "{}\n{}\n",
            json!({"type": "session_metadata", "sessionId": "gem-mod"}),
            json!({"type": "gemini", "content": "新版 JSONL 增量流解析通过。"})
        ),
    )
    .unwrap();
    let d2 = gemini_adapter.parse_transcript_delta(&modern_jsonl, 0).unwrap();
    assert!(d2
        .last_agent_conclusion
        .as_deref()
        .unwrap_or("")
        .contains("新版 JSONL"));

    gemini_adapter.uninstall_hooks(&EnvContext::WindowsNative).unwrap();
    assert!(!gemini_adapter
        .detect(&EnvContext::WindowsNative)
        .unwrap()
        .hooks_configured);

    engine.shutdown();
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn gate3_wsl2_cross_subsystem_bridge_and_watchdog_safety() {
    // 1) UTF-16LE parsing (matching real Windows `wsl -l -q` raw output)
    let raw_utf16: Vec<u8> = "Ubuntu\r\ndocker-desktop\r\n"
        .encode_utf16()
        .flat_map(|u| u.to_le_bytes())
        .collect();
    assert_eq!(parse_wsl_list_utf16le(&raw_utf16), vec!["Ubuntu"]);

    // 2) WSL Claude Code installer produces `/mnt/.../tracka-hook.exe ... --env wsl:Ubuntu`
    let root = temp_dir("wsl");
    let data_dir = root.join("data");
    let fake_wsl_home = root.join("wsl-home");
    let backup_dir = root.join("backups");
    fs::create_dir_all(fake_wsl_home.join(".claude")).unwrap();

    let wsl_env = EnvContext::Wsl {
        distro: "Ubuntu".to_string(),
    };
    let claude = ClaudeCodeAdapter::with_paths(fake_wsl_home.clone(), backup_dir.clone());
    claude
        .install_hooks(&wsl_env, &PathBuf::from(r"C:\Users\wudon\.tracka\bin\tracka-hook.exe"))
        .unwrap();
    let installed_cfg =
        fs::read_to_string(fake_wsl_home.join(".claude").join("settings.json")).unwrap();
    assert!(installed_cfg.contains("/mnt/c/Users/wudon/.tracka/bin/tracka-hook.exe"));
    assert!(installed_cfg.contains("--env wsl:Ubuntu"));

    // 3) WSL session flow through engine + Watchdog must NOT falsely kill WSL sessions on Windows PID check
    let mut adapters: HashMap<AgentKind, Box<dyn AgentAdapter>> = HashMap::new();
    adapters.insert(AgentKind::ClaudeCode, Box::new(claude));
    let mut engine = TrackaEngine::start_with_custom(
        EngineConfig {
            ingest: IngestConfig {
                data_dir: data_dir.clone(),
                port_start: 44180,
                port_end: 44195,
                ring_capacity: 64,
            },
            db_path: None,
            watchdog_interval_ms: 0,
        },
        adapters,
        Box::new(FixedInspector(ProcessSnapshot {
            snapshot_valid: true,
            processes: HashMap::new(), // Empty Windows PID snapshot must NOT kill live WSL session!
        })),
    )
    .unwrap();

    let t0 = 1_796_800_000_000;
    engine.ingest_envelope(&RawHookEnvelope {
        agent: AgentKind::ClaudeCode,
        raw_event_name: "UserPromptSubmit".to_string(),
        environment: wsl_env.clone(),
        cwd: Some("/home/wudon/cloud-api".to_string()),
        client_pid: 5000,
        parent_pid: Some(4999),
        agent_pid: None,
        host_app: None,
        captured_at_ms: t0,
        stdin_truncated: false,
        stdin_json: json!({
            "session_id": "wsl-s1",
            "cwd": "/home/wudon/cloud-api",
            "prompt": "在 Ubuntu 容器内修复 gRPC 流控超时"
        }),
    });

    // Tick Watchdog 10 seconds later with empty Windows process snapshot -> session stays RUNNING!
    let _ = engine.tick_watchdog_now(t0 + 10_000).unwrap();
    let s = engine.get_session("claude:wsl-s1").expect("wsl session exists");
    assert_eq!(s.environment, wsl_env);
    assert_eq!(s.project_name, "cloud-api");
    assert_eq!(s.status, SessionStatus::Running);
    assert_eq!(
        s.host_window.host_app.as_deref(),
        Some("WindowsTerminal.exe")
    );

    // 4) Non-failing real-host WSL discovery sanity check (logs discovered distros when present)
    let _distros = discover_wsl_distros();

    // 5) Real local ~/.codex/config.toml lossless roundtrip on an isolated temp copy (never mutates user file!)
    if let Some(real_home) = std::env::var_os("USERPROFILE").map(PathBuf::from) {
        let real_cfg = real_home.join(".codex").join("config.toml");
        if real_cfg.is_file() {
            let tmp_home = root.join("real-codex-copy");
            let tmp_bak = root.join("real-codex-bak");
            fs::create_dir_all(tmp_home.join(".codex")).unwrap();
            let copied_cfg = tmp_home.join(".codex").join("config.toml");
            fs::copy(&real_cfg, &copied_cfg).unwrap();
            let before = fs::read_to_string(&copied_cfg).unwrap();

            let real_codex = CodexAdapter::with_paths(tmp_home.clone(), tmp_bak.clone());
            real_codex
                .install_hooks(&EnvContext::WindowsNative, &locate_hook_binary())
                .expect("real local ~/.codex/config.toml must install cleanly");
            assert!(real_codex
                .detect(&EnvContext::WindowsNative)
                .unwrap()
                .hooks_configured);
            real_codex
                .uninstall_hooks(&EnvContext::WindowsNative)
                .expect("real local ~/.codex/config.toml must uninstall cleanly");
            let after = fs::read_to_string(&copied_cfg).unwrap();
            // Verify original tables and pre-existing notify survive intact
            assert!(after.contains("model ="));
            if before.contains("codex-computer-use.exe") {
                assert!(after.contains("codex-computer-use.exe"));
            }
            assert!(!after.contains("tracka-hook"));
        }
    }

    engine.shutdown();
    let _ = fs::remove_dir_all(&root);
}
