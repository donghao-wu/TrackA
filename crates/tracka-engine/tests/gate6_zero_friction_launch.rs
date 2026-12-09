use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use tracka_engine::{EngineConfig, IngestConfig, TrackaEngine};
use tracka_protocol::{
    now_epoch_ms, spool_dir_in, wake_lock_path_in, write_launcher_config_in, LauncherConfig,
    DATA_DIR_ENV,
};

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
fn gate6_hook_spools_first_prompt_when_offline_respects_quit_cooldown_and_engine_replays_on_boot() {
    let hook_bin = release_or_debug_hook_bin();
    assert!(hook_bin.exists(), "tracka-hook binary must exist: {:?}", hook_bin);

    let temp_dir = std::env::temp_dir().join(format!(
        "tracka-gate6-e2e-{}-{}",
        std::process::id(),
        now_epoch_ms()
    ));
    let _ = fs::remove_dir_all(&temp_dir);
    fs::create_dir_all(&temp_dir).unwrap();

    // Create a safe harmless stub named `tracka-desktop(.exe)` (copies `tracka-hook` which exits 0 immediately on `--woken-by-hook`)
    let stub_name = if cfg!(windows) {
        "tracka-desktop.exe"
    } else {
        "tracka-desktop"
    };
    let stub_exe = temp_dir.join(stub_name);
    fs::copy(&hook_bin, &stub_exe).unwrap();

    // 1. Manual-quit 60s cooldown active -> hook MUST NOT spool and MUST NOT acquire wake.lock
    write_launcher_config_in(
        &temp_dir,
        &LauncherConfig {
            desktop_exe: stub_exe.to_string_lossy().into_owned(),
            auto_wake: true,
            quit_cooldown_until_ms: now_epoch_ms() + 60_000,
        },
    )
    .unwrap();

    let payload_suppressed =
        br#"{"session_id":"cooldown-1","cwd":"D:/Coding/TrackA","prompt":"should be suppressed"}"#;
    {
        let mut child = Command::new(&hook_bin)
            .args([
                "emit",
                "--agent",
                "claude_code",
                "--event",
                "UserPromptSubmit",
            ])
            .env(DATA_DIR_ENV, &temp_dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(payload_suppressed)
            .unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success());
    }
    assert!(
        !wake_lock_path_in(&temp_dir).exists(),
        "Manual-quit cooldown must suppress auto-wake"
    );

    // 2. Cooldown expired & auto_wake enabled -> hook spools first prompt + acquires wake.lock
    write_launcher_config_in(
        &temp_dir,
        &LauncherConfig {
            desktop_exe: stub_exe.to_string_lossy().into_owned(),
            auto_wake: true,
            quit_cooldown_until_ms: 0,
        },
    )
    .unwrap();

    let payload_wake = br#"{"session_id":"wake-s1","cwd":"D:/Coding/TrackA","prompt":"Implement zero-friction startup"}"#;
    {
        let mut child = Command::new(&hook_bin)
            .args([
                "emit",
                "--agent",
                "claude_code",
                "--event",
                "UserPromptSubmit",
            ])
            .env(DATA_DIR_ENV, &temp_dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(payload_wake)
            .unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success());
        assert!(out.stdout.is_empty());
        assert!(out.stderr.is_empty());
    }

    assert!(
        wake_lock_path_in(&temp_dir).exists(),
        "wake.lock must be created on auto-wake"
    );
    let spooled_files: Vec<_> = fs::read_dir(spool_dir_in(&temp_dir))
        .unwrap()
        .filter_map(|e| e.ok())
        .collect();
    assert_eq!(
        spooled_files.len(),
        1,
        "First prompt must be spooled when TrackA Desktop was offline"
    );

    // 3. Boot TrackaEngine -> spooled prompt is automatically replayed into live sessions and spool dir is drained!
    let engine = TrackaEngine::start(EngineConfig {
        ingest: IngestConfig {
            data_dir: temp_dir.clone(),
            port_start: 0,
            port_end: 0,
            ring_capacity: 64,
        },
        db_path: None,
        watchdog_interval_ms: 0,
    })
    .expect("TrackaEngine starts");

    let sessions = engine.list_sessions(false);
    assert_eq!(sessions.len(), 1, "Spooled session must be recovered on boot");
    assert_eq!(
        sessions[0].context.goal.as_deref(),
        Some("Implement zero-friction startup")
    );

    let remaining: Vec<_> = fs::read_dir(spool_dir_in(&temp_dir))
        .unwrap()
        .filter_map(|e| e.ok())
        .collect();
    assert!(
        remaining.is_empty(),
        "Spool directory must be drained after boot replay"
    );

    drop(engine);
    let _ = fs::remove_dir_all(&temp_dir);
}
