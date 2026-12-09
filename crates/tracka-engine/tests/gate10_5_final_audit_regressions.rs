use serde_json::json;
use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv6Addr, TcpListener};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use tracka_engine::{
    build_pinned_http_agent, collect_file_diff_preview, collect_workspace_git_diff,
    default_adapters, is_forbidden_cloud_ip, parse_http_url, strip_think_blocks,
    validate_git_rel_path, AppSettings, EngineConfig, IngestConfig, ProcessInspector,
    ProcessSnapshot, TrackaEngine,
};
use tracka_platform::{is_allowed_deep_link_uri, MemoryVault};
use tracka_protocol::{AgentKind, EnvContext, RawHookEnvelope};

static SEQ: AtomicU64 = AtomicU64::new(0);

fn temp_dir(label: &str) -> PathBuf {
    let id = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "tracka_gate10_5_{}_{}_{}",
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
        processes.insert(9501, (100, "claude.exe".to_string()));
        ProcessSnapshot {
            snapshot_valid: true,
            processes,
        }
    }
}

fn build_engine(data_dir: PathBuf) -> TrackaEngine {
    let vault = Arc::new(MemoryVault::new());
    TrackaEngine::start_with_vault(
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
        vault,
    )
    .expect("start engine")
}

fn spawn_mock_ollama(
    captured_reqs: Arc<Mutex<Vec<String>>>,
    counter: Arc<AtomicUsize>,
) -> (u16, Arc<AtomicBool>, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock server");
    let port = listener.local_addr().unwrap().port();
    listener.set_nonblocking(true).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_c = Arc::clone(&stop);

    let handle = thread::spawn(move || {
        while !stop_c.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                    let mut buf = vec![0u8; 32 * 1024];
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
                    let req = String::from_utf8_lossy(&buf[..total]).into_owned();
                    let seq = counter.fetch_add(1, Ordering::SeqCst) + 1;
                    if let Ok(mut g) = captured_reqs.lock() {
                        g.push(req);
                    }
                    let anchor_json = json!({
                        "intent": format!("意图快照 #{seq}"),
                        "progress": format!("已同步结论 #{seq}"),
                        "next_action": "继续核验"
                    })
                    .to_string();
                    let body = json!({
                        "choices": [{
                            "message": { "role": "assistant", "content": anchor_json }
                        }]
                    })
                    .to_string();
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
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
fn bh2_01_local_ollama_never_leaks_stored_cloud_api_key_over_plaintext_http() {
    let root = temp_dir("bh2_01");
    let engine = build_engine(root.join("data"));

    // Assemble synthetic secret dynamically so static scanners never flag test source
    let cloud_secret = format!("{}-{}", "sk", "cloudVaultKey9988776655443322");
    engine.set_llm_api_key(&cloud_secret).expect("store cloud key");
    assert!(engine.get_llm_key_status().configured);

    let captured = Arc::new(Mutex::new(Vec::<String>::new()));
    let count = Arc::new(AtomicUsize::new(0));
    let (port, stop, srv) = spawn_mock_ollama(Arc::clone(&captured), Arc::clone(&count));

    // User switches to `local_ollama` over plaintext HTTP without clearing their cloud vault key
    engine
        .update_settings(&AppSettings {
            llm_mode: "local_ollama".to_string(),
            llm_base_url: format!("http://127.0.0.1:{port}/v1"),
            llm_model: "qwen2.5:7b".to_string(),
            ..AppSettings::default()
        })
        .unwrap();

    let ping = engine.test_llm_connection();
    assert!(ping.ok, "expected local_ollama ping ok: {ping:?}");

    let reqs = captured.lock().unwrap();
    assert_eq!(reqs.len(), 1);
    let raw_wire = &reqs[0];
    assert!(
        !raw_wire.contains(&cloud_secret)
            && !raw_wire.to_ascii_lowercase().contains("authorization:"),
        "CRITICAL: Cloud API key or Authorization header leaked to plaintext local_ollama! Wire:\n{raw_wire}"
    );

    stop.store(true, Ordering::Relaxed);
    let _ = srv.join();
    drop(engine);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn bh2_02_url_backslash_authority_percent_and_nat64_6to4_siit_ipv6_ssrf_blocked() {
    // 1. URL backslash authority confusion & percent-encoded host/zone-id rejected
    for bad_url in [
        r"https://api.openai.com\evil.example/v1",
        r"http://127.0.0.1\@evil.example/v1",
        "http://[::1%25eth0]:11434/v1",
        "https://api%2eopenai.com/v1",
        "https://169.254.169.254\\public.example/v1",
    ] {
        assert!(
            parse_http_url(bad_url).is_err(),
            "expected URL rejected: {bad_url}"
        );
    }

    // 2. IPv6 transition prefixes embedding private / loopback / cloud IMDS IPv4 must be forbidden
    for forbidden_v6 in [
        "64:ff9b::a9fe:a9fe",                  // NAT64 -> 169.254.169.254
        "64:ff9b::7f00:1",                     // NAT64 -> 127.0.0.1
        "64:ff9b:1::a00:1",                    // NAT64 local-use -> 10.0.0.1
        "2002:a9fe:a9fe::1",                   // 6to4 -> 169.254.169.254
        "2002:c0a8:0101::1",                   // 6to4 -> 192.168.1.1
        "::ffff:0:169.254.169.254",            // SIIT -> 169.254.169.254
        "::10.0.0.1",                          // IPv4-compatible -> 10.0.0.1
        "2001:db8::1",                         // Documentation
        "2001:0000:4136:e378:8000:63bf:3fff:fdd2", // Teredo
    ] {
        let ip = IpAddr::V6(forbidden_v6.parse::<Ipv6Addr>().expect(forbidden_v6));
        assert!(
            is_forbidden_cloud_ip(ip),
            "expected IPv6 SSRF vector blocked: {forbidden_v6}"
        );
    }

    // Legitimate public global unicast IPv6 (e.g. Cloudflare DNS / NAT64 to public 1.1.1.1) remains allowed
    let public_v6 = IpAddr::V6("2606:4700:4700::1111".parse::<Ipv6Addr>().unwrap());
    assert!(!is_forbidden_cloud_ip(public_v6));
}

#[test]
fn bh2_03_llm_sandbox_transcripts_excluded_from_usage_ledger_backfill() {
    let root = temp_dir("bh2_03");
    let fake_home = root.join("home");
    let engine = build_engine(root.join("data"));
    let now_ms: i64 = 1_796_826_600_000;
    let tz_cst_ms: i64 = 8 * 3_600_000;

    // 1. Internal CLI sandbox transcript under slug containing `llm_sandbox`
    let sandbox_proj = fake_home
        .join(".claude")
        .join("projects")
        .join("c--Users-dev--tracka-llm_sandbox");
    fs::create_dir_all(&sandbox_proj).unwrap();
    fs::write(
        sandbox_proj.join("internal-sum-1.jsonl"),
        format!(
            "{}\n",
            json!({
                "type": "assistant",
                "sessionId": "internal-sum-1",
                "cwd": "C:/Users/dev/.tracka/llm_sandbox",
                "timestamp": "2026-12-09T14:00:00Z",
                "message": {
                    "id": "msg_internal_1",
                    "model": "claude-haiku-4-5",
                    "content": [{"type": "text", "text": "{}"}],
                    "usage": { "input_tokens": 88888, "output_tokens": 1111 }
                }
            })
        ),
    )
    .unwrap();

    // 2. Normal user coding transcript
    let real_proj = fake_home
        .join(".claude")
        .join("projects")
        .join("d--Coding-real-app");
    fs::create_dir_all(&real_proj).unwrap();
    fs::write(
        real_proj.join("real-sess-1.jsonl"),
        format!(
            "{}\n",
            json!({
                "type": "assistant",
                "sessionId": "real-sess-1",
                "cwd": "D:/Coding/real-app",
                "timestamp": "2026-12-09T14:01:00Z",
                "message": {
                    "id": "msg_real_1",
                    "model": "claude-sonnet-4-5",
                    "content": [{"type": "text", "text": "done"}],
                    "usage": { "input_tokens": 2000, "output_tokens": 300 }
                }
            })
        ),
    )
    .unwrap();

    let added = engine.rescan_usage_logs_in_roots(
        &[(EnvContext::WindowsNative, fake_home)],
        now_ms,
    );
    assert_eq!(added, 1, "only real user transcript should be ingested");
    let rep = engine.get_usage_report_at(1, now_ms, tz_cst_ms);
    assert_eq!(rep.totals.total_tokens, 2_300);

    drop(engine);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn bh2_04_and_bh2_05_multibyte_cjk_slice_no_panic_and_strict_deep_link_authority() {
    // BH2-04: `prefix` = `"D:/中文/"` (10 bytes), while `"D:/一二三四/a.rs"` has a 3-byte char spanning bytes 9..12!
    // Must NEVER panic!
    assert_eq!(
        validate_git_rel_path("D:/一二三四/a.rs", Some("D:/中文")),
        None
    );
    assert_eq!(
        validate_git_rel_path("D:/中文/src/模块.rs", Some("D:/中文")),
        Some("src/模块.rs".to_string())
    );

    // BH2-05: Strict deep-link authority blocks IDE extension URI handlers, queries, fragments, raw spaces & backslashes
    for bad_uri in [
        "vscode://vscode.git/clone?url=https://evil.example/repo.git",
        "cursor://anysphere.cursor-deeplink/mcp?cmd=calc",
        "vscode://file/D:/repo/a.rs?line=1",
        "vscode://file/D:/repo/a.rs#L10",
        "vscode://file/D:/my repo/a.rs",
        r"vscode://file/D:\repo\a.rs",
        "vscode://file/D:%5Crepo%5Ca.rs",
        "vscode://vscode-remote/wsl+../evil/home/u/a.rs",
    ] {
        assert!(
            !is_allowed_deep_link_uri(bad_uri),
            "expected unsafe deep-link rejected: {bad_uri}"
        );
    }

    assert!(is_allowed_deep_link_uri(
        "cursor://file/D:/My%20Repo/src/a.rs"
    ));
    assert!(is_allowed_deep_link_uri(
        "vscode://vscode-remote/wsl+Ubuntu/home/u/app/src/main.rs"
    ));
}

#[test]
fn bh2_06_yesterday_digest_retains_cross_day_sessions_exact_turns_30d_and_disambiguates_projects() {
    let root = temp_dir("bh2_06");
    let fake_home = root.join("home");
    let engine = build_engine(root.join("data"));

    let now_ms: i64 = 1_796_826_600_000; // 2026-12-09T22:30:00+08:00
    let tz_cst_ms: i64 = 8 * 3_600_000;
    let day_ms: i64 = 86_400_000;

    // Session created YESTERDAY with a yesterday usage turn, then continued TODAY!
    let claude_dir = fake_home.join(".claude").join("projects").join("cross-day");
    fs::create_dir_all(&claude_dir).unwrap();
    let cross_tp = claude_dir.join("sess-cross.jsonl");
    fs::write(
        &cross_tp,
        format!(
            "{}\n",
            json!({
                "type": "assistant",
                "sessionId": "sess-cross",
                "cwd": "D:/work/app",
                "timestamp": "2026-12-08T10:00:00Z",
                "message": {
                    "id": "msg_yesterday_1",
                    "model": "claude-sonnet-4-5",
                    "content": [{"type": "text", "text": "昨日完成核心接口"}],
                    "usage": {
                        "input_tokens": 10000,
                        "cache_read_input_tokens": 40000,
                        "output_tokens": 500
                    }
                }
            })
        ),
    )
    .unwrap();

    // First event yesterday
    engine.ingest_envelope(&RawHookEnvelope {
        agent: AgentKind::ClaudeCode,
        raw_event_name: "Stop".to_string(),
        environment: EnvContext::WindowsNative,
        cwd: Some("D:/work/app".to_string()),
        client_pid: 9501,
        parent_pid: Some(100),
        agent_pid: Some(9501),
        host_app: Some("WindowsTerminal.exe".to_string()),
        captured_at_ms: now_ms - day_ms,
        stdin_truncated: false,
        stdin_json: json!({
            "session_id": "sess-cross",
            "cwd": "D:/work/app",
            "transcript_path": cross_tp.to_string_lossy()
        }),
    });

    // Continued TODAY (overwrites `status_changed_at_ms` & `last_heartbeat_at_ms` to today!)
    engine.ingest_envelope(&RawHookEnvelope {
        agent: AgentKind::ClaudeCode,
        raw_event_name: "Stop".to_string(),
        environment: EnvContext::WindowsNative,
        cwd: Some("D:/work/app".to_string()),
        client_pid: 9501,
        parent_pid: Some(100),
        agent_pid: Some(9501),
        host_app: Some("WindowsTerminal.exe".to_string()),
        captured_at_ms: now_ms - 30_000,
        stdin_truncated: false,
        stdin_json: json!({
            "session_id": "sess-cross",
            "cwd": "D:/work/app",
            "transcript_path": cross_tp.to_string_lossy()
        }),
    });

    // Second distinct workspace sharing basename `"app"` today (`D:/personal/app`)
    engine.ingest_envelope(&RawHookEnvelope {
        agent: AgentKind::CodexCli,
        raw_event_name: "agent-turn-complete".to_string(),
        environment: EnvContext::WindowsNative,
        cwd: Some("D:/personal/app".to_string()),
        client_pid: 9501,
        parent_pid: Some(100),
        agent_pid: Some(9501),
        host_app: Some("WindowsTerminal.exe".to_string()),
        captured_at_ms: now_ms - 10_000,
        stdin_truncated: false,
        stdin_json: json!({
            "thread-id": "codex-personal-1",
            "cwd": "D:/personal/app",
            "last-assistant-message": "完成个人侧工具"
        }),
    });

    // 1. Yesterday digest MUST still retain `sess-cross` AND exact `1 轮对话` + `50.5K tok`
    let yesterday_md = engine
        .export_daily_digest_at("yesterday", false, now_ms, tz_cst_ms)
        .unwrap();
    assert!(yesterday_md.contains("昨日 AI 研发复盘日报"), "got: {yesterday_md}");
    assert!(yesterday_md.contains("### app"), "cross-day session missing from yesterday digest: {yesterday_md}");
    assert!(yesterday_md.contains("50.5K tok"), "got: {yesterday_md}");
    assert!(yesterday_md.contains("1 轮对话"), "yesterday turn_count missing: {yesterday_md}");

    // 2. Today & 30d digests disambiguate `app (work)` vs `app (personal)`
    let month_md = engine
        .export_daily_digest_at("30d", false, now_ms, tz_cst_ms)
        .unwrap();
    assert!(month_md.contains("近 30 天 AI 研发复盘月报"), "got: {month_md}");
    assert!(month_md.contains("### app (work)"), "got: {month_md}");
    assert!(month_md.contains("### app (personal)"), "got: {month_md}");

    drop(engine);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn bh2_07_delayed_post_completion_conclusion_triggers_auto_summarize_and_invalid_urls_rejected() {
    let root = temp_dir("bh2_07");
    let engine = build_engine(root.join("data"));

    // 1. Invalid URLs in `update_settings` fail immediately instead of saving broken config silently
    assert!(engine
        .update_settings(&AppSettings {
            llm_mode: "cloud_api".to_string(),
            llm_base_url: "http://api.openai.com/v1".to_string(),
            ..AppSettings::default()
        })
        .is_err());
    assert!(engine
        .update_settings(&AppSettings {
            llm_mode: "local_ollama".to_string(),
            llm_base_url: "http://192.168.1.50:11434/v1".to_string(),
            ..AppSettings::default()
        })
        .is_err());

    // 2. Delayed post-completion JSONL conclusion flush (and muted session!) still triggers background worker
    let captured = Arc::new(Mutex::new(Vec::<String>::new()));
    let count = Arc::new(AtomicUsize::new(0));
    let (port, stop, srv) = spawn_mock_ollama(Arc::clone(&captured), Arc::clone(&count));

    engine
        .update_settings(&AppSettings {
            llm_mode: "local_ollama".to_string(),
            llm_base_url: format!("http://127.0.0.1:{port}/v1"),
            llm_model: "qwen2.5:7b".to_string(),
            llm_auto_summarize: true,
            ..AppSettings::default()
        })
        .unwrap();

    let tp = root.join("delayed.jsonl");
    fs::write(
        &tp,
        format!(
            "{}\n",
            json!({
                "type": "user",
                "sessionId": "sess-delayed",
                "cwd": "D:/Coding/delayed",
                "message": { "content": "实现缓存层" }
            })
        ),
    )
    .unwrap();

    let now_ms = 1_796_826_600_000i64;
    engine.ingest_envelope(&RawHookEnvelope {
        agent: AgentKind::ClaudeCode,
        raw_event_name: "Stop".to_string(),
        environment: EnvContext::WindowsNative,
        cwd: Some("D:/Coding/delayed".to_string()),
        client_pid: 9501,
        parent_pid: Some(100),
        agent_pid: Some(9501),
        host_app: Some("WindowsTerminal.exe".to_string()),
        captured_at_ms: now_ms - 5_000,
        stdin_truncated: false,
        stdin_json: json!({
            "session_id": "sess-delayed",
            "cwd": "D:/Coding/delayed",
            "transcript_path": tp.to_string_lossy()
        }),
    });

    // Wait for initial summary #1
    let deadline1 = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline1 && count.load(Ordering::SeqCst) < 1 {
        thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(count.load(Ordering::SeqCst), 1);

    // Mute session AND append delayed assistant conclusion AFTER Stop already completed
    engine.set_muted("claude:sess-delayed", true).unwrap();
    {
        let mut f = fs::OpenOptions::new().append(true).open(&tp).unwrap();
        writeln!(
            f,
            "{}",
            json!({
                "type": "assistant",
                "sessionId": "sess-delayed",
                "cwd": "D:/Coding/delayed",
                "message": {
                    "id": "msg_late_1",
                    "model": "claude-sonnet-4-5",
                    "content": [{"type": "text", "text": "延迟刷盘的最终结论：缓存层已上线并通过压测"}]
                }
            })
        )
        .unwrap();
    }

    // Watchdog tails the new conclusion (status stays `Completed`, no transition!) -> MUST re-summarize!
    engine.tick_watchdog_now(now_ms).unwrap();
    let deadline2 = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline2 && count.load(Ordering::SeqCst) < 2 {
        thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        count.load(Ordering::SeqCst),
        2,
        "delayed post-completion conclusion must trigger fresh Memory Anchor distillation"
    );
    let anchor = engine
        .get_session("claude:sess-delayed")
        .unwrap()
        .memory_anchor
        .unwrap();
    assert_eq!(anchor.progress, "已同步结论 #2");

    stop.store(true, Ordering::Relaxed);
    let _ = srv.join();
    drop(engine);
    let _ = fs::remove_dir_all(&root);
}

fn run_git(repo: &Path, args: &[&str]) {
    let st = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .status()
        .expect("spawn git");
    assert!(st.success());
}

#[test]
fn bh2_08_no_head_staged_plus_unstaged_preview_and_untracked_truncation_flag() {
    let root = temp_dir("bh2_08");
    let repo = root.join("fresh");
    fs::create_dir_all(&repo).unwrap();
    run_git(&repo, &["init", "-b", "main"]);

    // 1. Stage `a.txt` with `staged_line`, then append `unstaged_line` without staging in no-HEAD repo
    fs::write(repo.join("a.txt"), "staged_line\n").unwrap();
    run_git(&repo, &["add", "a.txt"]);
    fs::write(repo.join("a.txt"), "staged_line\nunstaged_line\n").unwrap();

    let env = EnvContext::current_native();
    let preview =
        collect_file_diff_preview(&env, &repo.to_string_lossy(), "a.txt").expect("preview");
    assert!(
        preview.contains("+staged_line") && preview.contains("+unstaged_line"),
        "expected both staged and unstaged lines in no-HEAD preview, got:\n{preview}"
    );

    // 2. Create 55 untracked files (> MAX_UNTRACKED_FILES_SCAN = 50) -> `snap.truncated` MUST be true!
    for i in 0..55 {
        fs::write(repo.join(format!("untracked_{i:02}.txt")), "x\n").unwrap();
    }
    let snap = collect_workspace_git_diff(&env, &repo.to_string_lossy()).expect("snapshot");
    assert!(
        snap.truncated,
        "exceeding 50 untracked files cap must set truncated = true"
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn bh2_09_https_native_tls_connector_registered_and_thinking_model_compatible() {
    // 1. Bind a plaintext TCP socket and send an `https://` request via `build_pinned_http_agent`:
    //    If native-tls TlsConnector is properly wired, ureq attempts a real TLS handshake and
    //    returns a TLS/connection error — NEVER `UnknownScheme` ("Unknown Scheme")!
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let local_addr = listener.local_addr().unwrap();
    let srv = thread::spawn(move || {
        if let Ok((mut s, _)) = listener.accept() {
            let mut buf = [0u8; 64];
            let _ = s.read(&mut buf);
            let _ = s.write_all(b"NOT_TLS\r\n");
        }
    });

    let agent = build_pinned_http_agent(vec![local_addr]).expect("init native-tls agent");
    let err = agent
        .post("https://kspmas.ksyun.com/v1/chat/completions")
        .send_string("{}")
        .expect_err("non-TLS socket must fail TLS handshake");
    let err_str = err.to_string();
    assert!(
        !err_str.contains("Unknown Scheme") && !err_str.to_ascii_lowercase().contains("unknown scheme"),
        "CRITICAL REGRESSION: https:// failed with Unknown Scheme (TlsConnector not wired!): {err_str}"
    );
    let _ = srv.join();

    // 2. Verify `<think>...</think>` stripping for DeepSeek / Qwen reasoning models
    let raw_think = "<think>\n用户希望提炼三行记忆锚点，包含 {干扰花括号}\n</think>\n{\"intent\":\"接入金山云 DeepSeek\",\"progress\":\"已修复原生 TLS 连接器\",\"next_action\":\"点击测试连接验证\"}";
    let cleaned = strip_think_blocks(raw_think);
    let parsed: serde_json::Value = serde_json::from_str(&cleaned).expect("valid JSON after stripping <think>");
    assert_eq!(parsed["intent"], "接入金山云 DeepSeek");
    assert_eq!(parsed["progress"], "已修复原生 TLS 连接器");
}

