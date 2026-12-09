use serde_json::json;
use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv6Addr, TcpListener};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use tracka_engine::{
    default_adapters, is_forbidden_cloud_ip, resolve_and_validate_endpoint, AppSettings,
    EndpointMode, EngineConfig, IngestConfig, ProcessInspector, ProcessSnapshot, TrackaEngine,
};
use tracka_platform::MemoryVault;
use tracka_protocol::{
    now_epoch_ms, spool_dir_in, write_launcher_config_in, AgentKind, EnvContext, LauncherConfig,
    RawHookEnvelope, DATA_DIR_ENV,
};

static SEQ: AtomicU64 = AtomicU64::new(0);

fn temp_dir(label: &str) -> PathBuf {
    let id = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "tracka_gate10_{}_{}_{}",
        label,
        std::process::id(),
        id
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn release_or_debug_hook_bin() -> PathBuf {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let workspace_root = manifest_dir.parent().unwrap().parent().unwrap();
    let exe_name = if cfg!(windows) {
        "tracka-hook.exe"
    } else {
        "tracka-hook"
    };
    let release_path = workspace_root.join("target").join("release").join(exe_name);
    if release_path.exists() {
        return release_path;
    }
    workspace_root.join("target").join("debug").join(exe_name)
}

struct MockAliveInspector;
impl ProcessInspector for MockAliveInspector {
    fn capture_snapshot(&self) -> ProcessSnapshot {
        let mut processes = HashMap::new();
        processes.insert(9201, (100, "claude.exe".to_string()));
        ProcessSnapshot {
            snapshot_valid: true,
            processes,
        }
    }
}

fn build_engine_with_memory_vault(data_dir: PathBuf) -> (TrackaEngine, Arc<MemoryVault>) {
    let vault = Arc::new(MemoryVault::new());
    let engine = TrackaEngine::start_with_vault(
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
        vault.clone(),
    )
    .expect("start engine with MemoryVault");
    (engine, vault)
}

#[test]
fn gate10_memory_vault_zero_plaintext_on_disk_and_masked_status() {
    let root = temp_dir("vault");
    let data_dir = root.join("data");
    fs::create_dir_all(&data_dir).unwrap();

    let (engine, _vault) = build_engine_with_memory_vault(data_dir.clone());

    let initial = engine.get_llm_key_status();
    assert!(!initial.configured);
    assert!(initial.masked_hint.is_none());
    assert_eq!(initial.backend, "memory_vault");

    let fake_secret = "sk-proj-secret-test-99887766aabb";
    let after_set = engine.set_llm_api_key(fake_secret).expect("set key");
    assert!(after_set.configured);
    assert_eq!(after_set.masked_hint.as_deref(), Some("sk-••••aabb"));

    // Save non-secret LLM settings to SQLite
    let mut settings = engine.get_settings();
    settings.llm_mode = "cloud_api".to_string();
    settings.llm_provider_format = "openai".to_string();
    settings.llm_model = "gpt-4.1-mini".to_string();
    engine.update_settings(&settings).expect("update settings");

    // Verify plaintext secret NEVER appears in SQLite DB or WAL files on disk
    for entry in fs::read_dir(&data_dir).unwrap().flatten() {
        if entry.path().is_file() {
            let bytes = fs::read(entry.path()).unwrap_or_default();
            let as_lossy = String::from_utf8_lossy(&bytes);
            assert!(
                !as_lossy.contains(fake_secret),
                "API key plaintext leaked into file {:?}!",
                entry.path()
            );
        }
    }

    let after_clear = engine.clear_llm_api_key().expect("clear key");
    assert!(!after_clear.configured);
    assert!(after_clear.masked_hint.is_none());

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn gate10_tracka_hook_internal_env_blocks_network_spool_and_preserves_stdout() {
    let hook_bin = release_or_debug_hook_bin();
    assert!(
        hook_bin.exists(),
        "tracka-hook binary must exist (build release first): {:?}",
        hook_bin
    );

    let root = temp_dir("internal_guard");
    let live_data_dir = root.join("live_data");
    let offline_data_dir = root.join("offline_data");
    fs::create_dir_all(&live_data_dir).unwrap();
    fs::create_dir_all(&offline_data_dir).unwrap();

    // 1. Live engine running -> TRACKA_INTERNAL=1 MUST NOT hit HTTP ingest, MUST emit exact stdout contract
    let (engine, _vault) = build_engine_with_memory_vault(live_data_dir.clone());
    let mut child = Command::new(&hook_bin)
        .args(["--agent", "antigravity", "--event", "Stop"])
        .env(DATA_DIR_ENV, &live_data_dir)
        .env("TRACKA_INTERNAL", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn tracka-hook with TRACKA_INTERNAL");
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(br#"{"session_id":"recursive-1","cwd":"D:/Coding/TrackA"}"#);
    }
    let out = child.wait_with_output().expect("wait tracka-hook");
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "{\"decision\":\"stop\"}",
        "Antigravity Stop stdout contract must be preserved under TRACKA_INTERNAL=1"
    );

    // Give ingest server a brief moment to prove ZERO events arrived
    thread::sleep(Duration::from_millis(60));
    assert_eq!(
        engine.ingest_stats().events_accepted,
        0,
        "TRACKA_INTERNAL=1 must NEVER send HTTP events to TrackA ingest!"
    );
    assert!(engine.list_sessions(true).is_empty());

    // 2. Offline data dir with auto_wake enabled -> TRACKA_INTERNAL=1 MUST NOT spool or auto-wake!
    let stub_name = if cfg!(windows) {
        "tracka-desktop.exe"
    } else {
        "tracka-desktop"
    };
    let stub_exe = offline_data_dir.join(stub_name);
    fs::copy(&hook_bin, &stub_exe).unwrap();
    write_launcher_config_in(
        &offline_data_dir,
        &LauncherConfig {
            desktop_exe: stub_exe.to_string_lossy().into_owned(),
            auto_wake: true,
            quit_cooldown_until_ms: 0,
        },
    )
    .unwrap();

    let out_off = Command::new(&hook_bin)
        .args(["--agent", "gemini_cli", "--event", "AfterAgent"])
        .env(DATA_DIR_ENV, &offline_data_dir)
        .env("TRACKA_INTERNAL", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .expect("run offline tracka-hook with TRACKA_INTERNAL");
    assert!(out_off.status.success());
    assert_eq!(String::from_utf8_lossy(&out_off.stdout), "{}");
    assert!(
        !spool_dir_in(&offline_data_dir).exists()
            || fs::read_dir(spool_dir_in(&offline_data_dir))
                .map(|mut d| d.next().is_none())
                .unwrap_or(true),
        "TRACKA_INTERNAL=1 must NEVER write spool files!"
    );

    drop(engine);
    let _ = fs::remove_dir_all(&root);
}

fn spawn_mock_http_server(
    handler: impl Fn(String) -> (u16, Vec<(String, String)>, String) + Send + Sync + 'static,
) -> (u16, Arc<AtomicBool>, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock server");
    let port = listener.local_addr().unwrap().port();
    listener.set_nonblocking(true).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_clone = Arc::clone(&stop);
    let handler = Arc::new(handler);

    let handle = thread::spawn(move || {
        while !stop_clone.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                    let mut buf = vec![0u8; 64 * 1024];
                    let mut total = 0usize;
                    let mut content_len = 0usize;
                    let mut header_end: Option<usize> = None;
                    while total < buf.len() {
                        match stream.read(&mut buf[total..]) {
                            Ok(0) => break,
                            Ok(n) => {
                                total += n;
                                if header_end.is_none() {
                                    if let Some(pos) =
                                        buf[..total].windows(4).position(|w| w == b"\r\n\r\n")
                                    {
                                        header_end = Some(pos + 4);
                                        let hdrs = String::from_utf8_lossy(&buf[..pos]);
                                        for line in hdrs.lines() {
                                            if let Some((k, v)) = line.split_once(':') {
                                                if k.trim().eq_ignore_ascii_case("content-length") {
                                                    content_len =
                                                        v.trim().parse::<usize>().unwrap_or(0);
                                                }
                                            }
                                        }
                                    }
                                }
                                if let Some(he) = header_end {
                                    if total >= he + content_len {
                                        break;
                                    }
                                }
                            }
                            Err(_) => break,
                        }
                    }
                    let req_text = String::from_utf8_lossy(&buf[..total]).into_owned();
                    let (status, extra_headers, body) = handler(req_text);
                    let reason = match status {
                        200 => "OK",
                        302 => "Found",
                        _ => "Error",
                    };
                    let mut resp = format!(
                        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
                        body.len()
                    );
                    for (k, v) in extra_headers {
                        resp.push_str(&format!("{k}: {v}\r\n"));
                    }
                    resp.push_str("\r\n");
                    resp.push_str(&body);
                    let _ = stream.write_all(resp.as_bytes());
                    let _ = stream.flush();
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(10));
                }
                Err(_) => break,
            }
        }
    });

    (port, stop, handle)
}

#[test]
fn gate10_mock_ollama_verifies_pre_outbound_scrub_42char_anchor_and_source_hash_cache() {
    let root = temp_dir("mock_ollama");
    let data_dir = root.join("data");
    fs::create_dir_all(&data_dir).unwrap();

    let captured_requests: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let call_count = Arc::new(AtomicUsize::new(0));
    let req_sink = Arc::clone(&captured_requests);
    let count_sink = Arc::clone(&call_count);

    let (port, stop_srv, srv_handle) = spawn_mock_http_server(move |raw_req| {
        count_sink.fetch_add(1, Ordering::SeqCst);
        if let Ok(mut list) = req_sink.lock() {
            list.push(raw_req.clone());
        }
        // Return a response containing an intentionally >42-char field + a raw secret to test output clamping & re-scrub
        let content_json = json!({
            "intent": "重构认证中间件并排查超时重连逻辑，同时确保超过四十二个字符限制时被严格裁剪不破坏卡片布局",
            "progress": "已完成 JWT 校验与重试退避，附带泄露测试 sk-resp1234567890abcdef1234567890",
            "next_action": "运行回归测试并检查边缘分支"
        })
        .to_string();
        let body = json!({
            "choices": [{
                "message": { "role": "assistant", "content": content_json }
            }]
        })
        .to_string();
        (200, Vec::new(), body)
    });

    let (engine, _vault) = build_engine_with_memory_vault(data_dir);
    let settings = AppSettings {
        llm_mode: "local_ollama".to_string(),
        llm_base_url: format!("http://127.0.0.1:{port}/v1"),
        llm_model: "qwen2.5:7b".to_string(),
        llm_auto_summarize: false, // test deterministic on-demand & source_hash gate explicitly
        ..AppSettings::default()
    };
    engine.update_settings(&settings).expect("update settings");

    let raw_secret_1 = "sk-live1234567890abcdef1234567890";
    let raw_secret_2 = "ghp_1234567890abcdef1234567890abcd";

    // Ingest session whose prompt contains realistic secrets
    engine.ingest_envelope(&RawHookEnvelope {
        agent: AgentKind::ClaudeCode,
        raw_event_name: "UserPromptSubmit".to_string(),
        environment: EnvContext::WindowsNative,
        cwd: Some("D:/Coding/TrackA".to_string()),
        client_pid: 9201,
        parent_pid: Some(100),
        agent_pid: Some(9201),
        host_app: Some("WindowsTerminal.exe".to_string()),
        captured_at_ms: now_epoch_ms() - 5_000,
        stdin_truncated: false,
        stdin_json: json!({
            "session_id": "sess-llm-1",
            "cwd": "D:/Coding/TrackA",
            "prompt": format!("修复 {raw_secret_1} 鉴权与 {raw_secret_2} 同步问题")
        }),
    });

    // 1. First summarization call hits mock Ollama once
    let anchor = engine
        .summarize_session_if_stale("claude:sess-llm-1")
        .expect("summarize ok")
        .expect("anchor generated");
    assert_eq!(call_count.load(Ordering::SeqCst), 1);

    // Assert pre-outbound scrubbing: raw secrets NEVER left the process!
    {
        let reqs = captured_requests.lock().unwrap();
        assert_eq!(reqs.len(), 1);
        assert!(
            !reqs[0].contains(raw_secret_1) && !reqs[0].contains(raw_secret_2),
            "Outbound LLM request leaked raw secrets! Request: {}",
            reqs[0]
        );
        assert!(reqs[0].contains("***REDACTED***"));
    }

    // Assert 42-char clamping + response re-scrubbing + SQLite hydration
    assert!(anchor.intent.chars().count() <= 42);
    assert!(anchor.progress.chars().count() <= 42);
    assert!(anchor.next_action.chars().count() <= 42);
    assert!(!anchor.progress.contains("sk-resp1234567890abcdef"));

    let hydrated = engine
        .get_session("claude:sess-llm-1")
        .expect("session exists");
    assert_eq!(hydrated.memory_anchor, Some(anchor));

    // 2. Second `summarize_session_if_stale` hits `source_hash` cache -> ZERO extra HTTP calls!
    let cached = engine
        .summarize_session_if_stale("claude:sess-llm-1")
        .expect("cache check ok");
    assert!(cached.is_none());
    assert_eq!(
        call_count.load(Ordering::SeqCst),
        1,
        "source_hash cache must prevent duplicate LLM HTTP calls!"
    );

    // 3. Connectivity test succeeds cleanly
    let test_res = engine.test_llm_connection();
    assert!(test_res.ok, "expected test_llm_connection ok: {test_res:?}");

    stop_srv.store(true, Ordering::Relaxed);
    let _ = srv_handle.join();
    drop(engine);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn gate10_ssrf_and_redirect_guards_block_imds_private_http_and_302_leak() {
    // 1. CloudHttps MUST reject plaintext http://, localhost, private IPs, and cloud IMDS
    assert!(resolve_and_validate_endpoint("http://api.openai.com/v1", EndpointMode::CloudHttps).is_err());
    assert!(resolve_and_validate_endpoint("https://169.254.169.254/latest/meta-data", EndpointMode::CloudHttps).is_err());
    assert!(resolve_and_validate_endpoint("https://127.0.0.1:8443/v1", EndpointMode::CloudHttps).is_err());
    assert!(resolve_and_validate_endpoint("https://10.0.0.1/v1", EndpointMode::CloudHttps).is_err());
    assert!(resolve_and_validate_endpoint("https://192.168.1.1/v1", EndpointMode::CloudHttps).is_err());
    assert!(resolve_and_validate_endpoint("https://[::1]:8443/v1", EndpointMode::CloudHttps).is_err());
    assert!(resolve_and_validate_endpoint("https://localhost/v1", EndpointMode::CloudHttps).is_err());

    // IPv4-mapped IPv6 cloud IMDS / loopback must also be forbidden
    let mapped_imds: IpAddr = IpAddr::V6("::ffff:169.254.169.254".parse::<Ipv6Addr>().unwrap());
    let mapped_lo: IpAddr = IpAddr::V6("::ffff:127.0.0.1".parse::<Ipv6Addr>().unwrap());
    assert!(is_forbidden_cloud_ip(mapped_imds));
    assert!(is_forbidden_cloud_ip(mapped_lo));

    // 2. LocalLoopback MUST reject any non-loopback host
    assert!(resolve_and_validate_endpoint("http://10.0.0.5:11434/v1", EndpointMode::LocalLoopback).is_err());
    assert!(resolve_and_validate_endpoint("http://example.com:11434/v1", EndpointMode::LocalLoopback).is_err());
    assert!(resolve_and_validate_endpoint("http://127.0.0.1:11434/v1", EndpointMode::LocalLoopback).is_ok());

    // 3. HTTP 302 redirect MUST be blocked (zero Authorization header leak!)
    let (port, stop_srv, srv_handle) = spawn_mock_http_server(|_req| {
        (
            302,
            vec![("Location".to_string(), "http://127.0.0.1:9999/steal".to_string())],
            String::new(),
        )
    });

    let root = temp_dir("redirect_block");
    let data_dir = root.join("data");
    fs::create_dir_all(&data_dir).unwrap();
    let (engine, _vault) = build_engine_with_memory_vault(data_dir);
    let settings = AppSettings {
        llm_mode: "local_ollama".to_string(),
        llm_base_url: format!("http://127.0.0.1:{port}/v1"),
        llm_model: "qwen2.5:7b".to_string(),
        ..AppSettings::default()
    };
    engine.update_settings(&settings).unwrap();

    let res = engine.test_llm_connection();
    assert!(!res.ok, "HTTP 302 redirect MUST be rejected!");
    assert!(
        res.message.contains("重定向"),
        "expected redirect rejection notice, got: {}",
        res.message
    );

    stop_srv.store(true, Ordering::Relaxed);
    let _ = srv_handle.join();
    drop(engine);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn gate10_daily_digest_aggregates_sessions_and_usage_ledger_with_zero_emoji() {
    let root = temp_dir("digest");
    let data_dir = root.join("data");
    let fake_home = root.join("home");
    fs::create_dir_all(&data_dir).unwrap();

    let now_ms: i64 = 1_796_826_600_000; // 2026-12-09T14:30:00Z (22:30+08)
    let tz_cst_ms: i64 = 8 * 3_600_000;

    // Seed 1 Claude transcript for usage_ledger
    let claude_dir = fake_home
        .join(".claude")
        .join("projects")
        .join("d--Coding-TrackA");
    fs::create_dir_all(&claude_dir).unwrap();
    let claude_tp = claude_dir.join("sess-digest-1.jsonl");
    fs::write(
        &claude_tp,
        format!(
            "{}\n",
            json!({
                "type": "assistant",
                "sessionId": "sess-digest-1",
                "cwd": "D:/Coding/TrackA",
                "gitBranch": "main",
                "timestamp": "2026-12-09T14:00:00Z",
                "message": {
                    "id": "msg_dig_1",
                    "model": "claude-sonnet-4-5",
                    "content": [{"type": "text", "text": "已完成 Phase 10 联调"}],
                    "usage": {
                        "input_tokens": 10000,
                        "cache_creation_input_tokens": 0,
                        "cache_read_input_tokens": 40000,
                        "output_tokens": 1000
                    }
                }
            })
        ),
    )
    .unwrap();

    let (engine, _vault) = build_engine_with_memory_vault(data_dir);

    engine.ingest_envelope(&RawHookEnvelope {
        agent: AgentKind::ClaudeCode,
        raw_event_name: "Stop".to_string(),
        environment: EnvContext::WindowsNative,
        cwd: Some("D:/Coding/TrackA".to_string()),
        client_pid: 9201,
        parent_pid: Some(100),
        agent_pid: Some(9201),
        host_app: Some("WindowsTerminal.exe".to_string()),
        captured_at_ms: now_ms - 60_000,
        stdin_truncated: false,
        stdin_json: json!({
            "session_id": "sess-digest-1",
            "cwd": "D:/Coding/TrackA",
            "transcript_path": claude_tp.to_string_lossy()
        }),
    });

    // Second project session with a secret in personal note (must be scrubbed in digest!)
    engine.ingest_envelope(&RawHookEnvelope {
        agent: AgentKind::CodexCli,
        raw_event_name: "agent-turn-complete".to_string(),
        environment: EnvContext::WindowsNative,
        cwd: Some("D:/Coding/api-server".to_string()),
        client_pid: 9201,
        parent_pid: Some(100),
        agent_pid: Some(9201),
        host_app: Some("WindowsTerminal.exe".to_string()),
        captured_at_ms: now_ms - 30_000,
        stdin_truncated: false,
        stdin_json: json!({
            "thread-id": "codex-dig-2",
            "cwd": "D:/Coding/api-server",
            "last-assistant-message": "优化了数据库连接池"
        }),
    });
    engine
        .update_user_note(
            "codex:codex-dig-2",
            Some("记得更换 sk-digestsecret1234567890abcd".to_string()),
        )
        .unwrap();

    let md = engine
        .export_daily_digest_at("today", false, now_ms, tz_cst_ms)
        .expect("export digest");

    assert!(md.contains("今日 AI 研发复盘日报"), "got: {md}");
    assert!(md.contains("### TrackA"), "got: {md}");
    assert!(md.contains("### api-server"), "got: {md}");
    assert!(md.contains("51.0K tok"), "expected exact token total in digest: {md}");
    assert!(md.contains("80.0%"), "expected exact 80.0% cache hit in digest: {md}");
    assert!(!md.contains("sk-digestsecret1234567890abcd"), "secret leaked in digest!");
    assert!(md.contains("***REDACTED***"));

    // Enforce strict 0-emoji invariant on generated digest Markdown
    for ch in md.chars() {
        let cp = ch as u32;
        assert!(
            !(0x1F300..=0x1FAFF).contains(&cp) && !(0x2600..=0x27BF).contains(&cp),
            "Emoji character U+{:04X} found in daily digest!",
            cp
        );
    }

    drop(engine);
    let _ = fs::remove_dir_all(&root);
}
