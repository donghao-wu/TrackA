use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use tracka_engine::{IngestConfig, IngestServer};
use tracka_protocol::{now_epoch_ms, DATA_DIR_ENV};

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

#[test]
fn gate0_end_to_end_hook_cli_against_live_and_dead_ingest_server() {
    let hook_bin = release_or_debug_hook_bin();
    assert!(
        hook_bin.exists(),
        "tracka-hook binary must be built before running E2E test: {:?}",
        hook_bin
    );

    let temp_dir = std::env::temp_dir().join(format!(
        "tracka-gate0-e2e-{}-{}",
        std::process::id(),
        now_epoch_ms()
    ));
    fs::create_dir_all(&temp_dir).unwrap();

    let mut server = IngestServer::start(IngestConfig {
        data_dir: temp_dir.clone(),
        port_start: 0,
        port_end: 0,
        ring_capacity: 128,
    })
    .expect("IngestServer starts");

    let payload = br#"{"session_id":"e2e-1","cwd":"D:/Coding/TrackA","tool_name":"Bash"}"#;

    // Warmup OS process loader cache
    {
        let mut child = Command::new(&hook_bin)
            .args(["emit", "--agent", "claude_code", "--event", "SessionStart"])
            .env(DATA_DIR_ENV, &temp_dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.as_mut().unwrap().write_all(payload).unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success());
    }

    // 50x native OS process cold-start benchmark against real Rust IngestServer
    let mut samples_ms = Vec::with_capacity(50);
    for _ in 0..50 {
        let t0 = Instant::now();
        let mut child = Command::new(&hook_bin)
            .args(["emit", "--agent", "claude_code", "--event", "PreToolUse"])
            .env(DATA_DIR_ENV, &temp_dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.as_mut().unwrap().write_all(payload).unwrap();
        let out = child.wait_with_output().unwrap();
        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;

        assert!(out.status.success());
        assert!(out.stdout.is_empty(), "ClaudeCode must emit 0 stdout bytes");
        assert!(out.stderr.is_empty(), "stderr must be 0 bytes");
        samples_ms.push(elapsed_ms);
    }

    std::thread::sleep(Duration::from_millis(20));
    assert_eq!(
        server.stats().events_accepted,
        51,
        "All 51 hook events must be ingested without loss"
    );

    samples_ms.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let mean = samples_ms.iter().sum::<f64>() / (samples_ms.len() as f64);
    let p50 = samples_ms[24];
    let p95 = samples_ms[47];
    let p99 = samples_ms[49];
    println!(
        "[Gate0 Native Rust E2E] 50x cold-start -> mean={:.2}ms, p50={:.2}ms, p95={:.2}ms, max={:.2}ms",
        mean, p50, p95, p99
    );

    // Shut down server cleanly (removes runtime.json) and verify instant fail-open + contracts
    server.shutdown();

    let contract_cases: &[(&str, &str, &[u8])] = &[
        ("claude_code", "UserPromptSubmit", b""),
        ("antigravity", "Stop", b"{\"decision\":\"stop\"}"),
        ("antigravity", "PostToolUse", b"{}"),
        ("cursor", "afterFileEdit", b"{}"),
        ("codex_cli", "Stop", b""),
        ("gemini_cli", "AfterAgent", b"{}"),
    ];

    for &(agent, event, expected_stdout) in contract_cases {
        let t0 = Instant::now();
        let mut child = Command::new(&hook_bin)
            .args(["emit", "--agent", agent, "--event", event])
            .env(DATA_DIR_ENV, &temp_dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.as_mut().unwrap().write_all(payload).unwrap();
        let out = child.wait_with_output().unwrap();
        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;

        assert!(out.status.success());
        assert_eq!(out.stdout.as_slice(), expected_stdout);
        assert!(out.stderr.is_empty());
        println!(
            "[Gate0 Fail-Open] {}/{} -> {:.2}ms, stdout={:?}",
            agent,
            event,
            elapsed_ms,
            String::from_utf8_lossy(&out.stdout)
        );
    }

    let _ = fs::remove_dir_all(&temp_dir);
}
