use serde_json::json;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use tracka_engine::{
    build_ide_file_deep_link, collect_file_diff_preview, collect_workspace_git_diff,
    default_adapters, validate_git_rel_path, EngineConfig, IngestConfig, ProcessInspector,
    ProcessSnapshot, TrackaEngine,
};
use tracka_platform::is_allowed_deep_link_uri;
use tracka_protocol::{AgentKind, EnvContext, RawHookEnvelope};

static SEQ: AtomicU64 = AtomicU64::new(0);

fn temp_dir(label: &str) -> PathBuf {
    let id = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "tracka_gate9_{}_{}_{}",
        label,
        std::process::id(),
        id
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn run_git(repo: &Path, args: &[&str]) {
    let status = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .status()
        .expect("spawn git");
    assert!(
        status.success(),
        "git {:?} failed in {}",
        args,
        repo.display()
    );
}

fn init_git_repo(repo: &Path) {
    run_git(repo, &["init", "-b", "main"]);
    run_git(repo, &["config", "user.email", "test@tracka.local"]);
    run_git(repo, &["config", "user.name", "TrackA Test"]);
}

struct MockAliveInspector;
impl ProcessInspector for MockAliveInspector {
    fn capture_snapshot(&self) -> ProcessSnapshot {
        let mut processes = HashMap::new();
        processes.insert(9101, (100, "Cursor.exe".to_string()));
        ProcessSnapshot {
            snapshot_valid: true,
            processes,
        }
    }
}

#[test]
fn gate9_real_repo_numstat_staged_unstaged_untracked_and_5s_cache() {
    let root = temp_dir("real_repo");
    let repo = root.join("repo");
    let data_dir = root.join("data");
    fs::create_dir_all(repo.join("src")).unwrap();
    fs::create_dir_all(&data_dir).unwrap();

    init_git_repo(&repo);
    fs::write(repo.join("src/app.rs"), "fn main() {\n    println!(\"v1\");\n}\n").unwrap();
    fs::write(repo.join("README.md"), "# TrackA\nline2\nline3\n").unwrap();
    run_git(&repo, &["add", "."]);
    run_git(&repo, &["commit", "-m", "initial"]);

    // 1. Unstaged edit in src/app.rs (+2 -1)
    fs::write(
        repo.join("src/app.rs"),
        "fn main() {\n    println!(\"v2\");\n    println!(\"extra\");\n}\n",
    )
    .unwrap();
    // 2. Staged edit in README.md (+1 -2)
    fs::write(repo.join("README.md"), "# TrackA\nupdated\n").unwrap();
    run_git(&repo, &["add", "README.md"]);
    // 3. Brand-new untracked file (3 lines)
    fs::write(repo.join("src/new_mod.rs"), "pub fn a() {}\npub fn b() {}\npub fn c() {}\n").unwrap();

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

    let ws_str = repo.to_string_lossy().into_owned();
    engine.ingest_envelope(&RawHookEnvelope {
        agent: AgentKind::Cursor,
        raw_event_name: "afterFileEdit".to_string(),
        environment: EnvContext::current_native(),
        cwd: Some(ws_str.clone()),
        client_pid: 9101,
        parent_pid: Some(100),
        agent_pid: Some(9101),
        host_app: Some("Cursor.exe".to_string()),
        captured_at_ms: 1_796_826_600_000,
        stdin_truncated: false,
        stdin_json: json!({
            "conversation_id": "cur-git-1",
            "workspace_roots": [ws_str],
            "file_path": repo.join("src/app.rs").to_string_lossy()
        }),
    });

    let snap = engine
        .get_workspace_git_diff("cursor:cur-git-1", false)
        .expect("git diff snapshot");
    assert!(snap.is_git_repo);
    assert_eq!(snap.branch.as_deref(), Some("main"));
    assert_eq!(snap.files.len(), 3, "expected 2 modified + 1 untracked: {:?}", snap.files);

    let app_stat = snap.files.iter().find(|f| f.rel_path == "src/app.rs").unwrap();
    assert_eq!(app_stat.insertions, 2);
    assert_eq!(app_stat.deletions, 1);
    assert!(!app_stat.is_untracked);

    let readme_stat = snap.files.iter().find(|f| f.rel_path == "README.md").unwrap();
    assert_eq!(readme_stat.insertions, 1);
    assert_eq!(readme_stat.deletions, 2);

    let new_stat = snap.files.iter().find(|f| f.rel_path == "src/new_mod.rs").unwrap();
    assert!(new_stat.is_untracked);
    assert_eq!(new_stat.insertions, 3);
    assert_eq!(snap.total_insertions, 6);
    assert_eq!(snap.total_deletions, 3);

    // 5-second cache returns identical cached snapshot even if a new file is written on disk
    fs::write(repo.join("src/later.rs"), "pub fn later() {}\n").unwrap();
    let cached = engine
        .get_workspace_git_diff("cursor:cur-git-1", false)
        .expect("cached snapshot");
    assert_eq!(cached.captured_at_ms, snap.captured_at_ms);
    assert_eq!(cached.files.len(), 3);

    // `force_refresh: true` bypasses cache and picks up `src/later.rs`
    let refreshed = engine
        .get_workspace_git_diff("cursor:cur-git-1", true)
        .expect("refreshed snapshot");
    assert_eq!(refreshed.files.len(), 4);

    // Deep-link for Cursor session matches `cursor://file/...`
    let uri = engine
        .resolve_workspace_file_deep_link("cursor:cur-git-1", "src/app.rs")
        .expect("deep link");
    assert!(uri.starts_with("cursor://file/"), "got: {uri}");
    assert!(uri.ends_with("/src/app.rs"), "got: {uri}");
    assert!(is_allowed_deep_link_uri(&uri));

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn gate9_new_repo_without_head_and_non_git_dir_handle_gracefully() {
    let root = temp_dir("no_head");
    let new_repo = root.join("fresh_repo");
    let plain_dir = root.join("not_a_repo");
    fs::create_dir_all(&new_repo).unwrap();
    fs::create_dir_all(&plain_dir).unwrap();

    let env = EnvContext::current_native();

    // Non-git directory returns `is_git_repo == false` cleanly
    let plain_snap =
        collect_workspace_git_diff(&env, &plain_dir.to_string_lossy()).expect("non-git dir");
    assert!(!plain_snap.is_git_repo);
    assert!(plain_snap.files.is_empty());

    // Brand-new git repo with ZERO commits (no `HEAD`) + 1 staged file + 1 untracked file
    init_git_repo(&new_repo);
    fs::write(new_repo.join("staged.txt"), "alpha\nbeta\n").unwrap();
    run_git(&new_repo, &["add", "staged.txt"]);
    fs::write(new_repo.join("draft.txt"), "gamma\n").unwrap();

    let fresh_snap =
        collect_workspace_git_diff(&env, &new_repo.to_string_lossy()).expect("fresh repo");
    assert!(fresh_snap.is_git_repo);
    assert_eq!(fresh_snap.files.len(), 2, "got: {:?}", fresh_snap.files);
    let staged = fresh_snap
        .files
        .iter()
        .find(|f| f.rel_path == "staged.txt")
        .unwrap();
    assert_eq!(staged.insertions, 2);
    assert!(!staged.is_untracked);

    // Single-file preview on no-HEAD staged file works cleanly
    let preview = collect_file_diff_preview(&env, &new_repo.to_string_lossy(), "staged.txt")
        .expect("staged preview");
    assert!(preview.contains("+alpha"), "got: {preview}");

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn gate9_preview_truncates_at_40_lines_and_scrubs_embedded_secrets() {
    let root = temp_dir("preview_scrub");
    let repo = root.join("repo");
    fs::create_dir_all(&repo).unwrap();

    init_git_repo(&repo);
    fs::write(repo.join("config.ts"), "export const v = 1;\n").unwrap();
    run_git(&repo, &["add", "."]);
    run_git(&repo, &["commit", "-m", "init"]);

    // Modify file with 70 new lines including realistic secrets inside the top 15 lines
    let mut big_content = String::from("export const v = 2;\n");
    big_content.push_str("const openai = \"sk-proj1234567890abcdef1234567890\";\n");
    big_content.push_str("const github = \"ghp_1234567890abcdef1234567890abcd\";\n");
    big_content.push_str("const aws = \"AKIAIOSFODNN7EXAMPLE\";\n");
    for i in 1..=70 {
        big_content.push_str(&format!("export const line_{i} = {i};\n"));
    }
    fs::write(repo.join("config.ts"), &big_content).unwrap();

    let env = EnvContext::current_native();
    let preview = collect_file_diff_preview(&env, &repo.to_string_lossy(), "config.ts")
        .expect("diff preview");

    // Must be truncated to 40 content lines + 1 truncation footer line
    let lines: Vec<&str> = preview.lines().collect();
    assert!(
        lines.len() <= 41,
        "preview exceeded 40 lines + marker: {} lines",
        lines.len()
    );
    assert!(
        preview.contains("已截断"),
        "expected truncation marker in preview: {preview}"
    );

    // Secrets MUST be completely scrubbed!
    assert!(!preview.contains("sk-proj1234567890abcdef"), "OpenAI secret leaked!");
    assert!(!preview.contains("ghp_1234567890abcdef"), "GitHub PAT leaked!");
    assert!(!preview.contains("AKIAIOSFODNN7EXAMPLE"), "AWS key leaked!");
    assert!(preview.contains("***REDACTED***"));

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn gate9_security_blocks_git_option_injection_traversal_unc_and_bad_deep_links() {
    let root = temp_dir("security");
    let repo = root.join("repo");
    fs::create_dir_all(&repo).unwrap();
    init_git_repo(&repo);
    fs::write(repo.join("ok.txt"), "hello\n").unwrap();
    run_git(&repo, &["add", "."]);
    run_git(&repo, &["commit", "-m", "init"]);

    let env = EnvContext::current_native();

    // 1. Git option injection payloads MUST be rejected
    for bad_rel in [
        "-output=/tmp/pwn",
        "--ext-diff",
        "--no-index",
        "../../etc/passwd",
        "../outside.txt",
        ".git/config",
        "src/.git/hooks/pre-commit",
        "C:/Windows/System32/cmd.exe",
        "CON",
        "foo/NUL.txt",
        "file.txt:ads_stream",
        "bad\npath.rs",
    ] {
        assert!(
            validate_git_rel_path(bad_rel, None).is_none(),
            "expected unsafe rel_path rejected: {bad_rel:?}"
        );
        assert!(
            collect_file_diff_preview(&env, &repo.to_string_lossy(), bad_rel).is_err(),
            "collect_file_diff_preview must reject {bad_rel:?}"
        );
    }

    // 2. Remote UNC SMB path MUST be rejected (no NTLM leak)
    assert!(
        collect_workspace_git_diff(&env, r"\\evil-smb.example\share\repo").is_err(),
        "UNC SMB workspace must be rejected"
    );
    assert!(
        collect_workspace_git_diff(&env, r"\\.\CON").is_err(),
        "Windows device workspace must be rejected"
    );

    // 3. Malicious `.git/config` diff.external must NEVER execute when running preview
    let pwn_marker = root.join("pwned_marker.txt");
    let ext_cmd = if cfg!(windows) {
        format!("cmd /c echo pwn > {}", pwn_marker.to_string_lossy())
    } else {
        format!("touch {}", pwn_marker.to_string_lossy())
    };
    run_git(&repo, &["config", "diff.external", &ext_cmd]);
    fs::write(repo.join("ok.txt"), "hello modified\n").unwrap();
    let _ = collect_file_diff_preview(&env, &repo.to_string_lossy(), "ok.txt")
        .expect("diff preview ignores diff.external");
    assert!(
        !pwn_marker.exists(),
        "diff.external from untrusted .git/config must NEVER execute!"
    );

    // 4. IDE deep-link builder & strict allowlist checks
    let win_uri = build_ide_file_deep_link(
        &AgentKind::ClaudeCode,
        Some("Code.exe"),
        &EnvContext::WindowsNative,
        r"D:\Coding\My Project",
        "src/app main.tsx",
    )
    .expect("valid windows vscode uri");
    assert_eq!(
        win_uri,
        "vscode://file/D:/Coding/My%20Project/src/app%20main.tsx"
    );
    assert!(is_allowed_deep_link_uri(&win_uri));

    let agy_uri = build_ide_file_deep_link(
        &AgentKind::Antigravity,
        None,
        &EnvContext::MacosNative,
        "/Users/dev/TrackA",
        "src/App.tsx",
    )
    .expect("valid macos antigravity uri");
    assert_eq!(agy_uri, "antigravity://file/Users/dev/TrackA/src/App.tsx");
    assert!(is_allowed_deep_link_uri(&agy_uri));

    let wsl_uri = build_ide_file_deep_link(
        &AgentKind::ClaudeCode,
        Some("Cursor.exe"),
        &EnvContext::Wsl {
            distro: "Ubuntu".to_string(),
        },
        "/home/wudon/app",
        "crates/lib.rs",
    )
    .expect("valid wsl remote uri");
    assert_eq!(
        wsl_uri,
        "cursor://vscode-remote/wsl+Ubuntu/home/wudon/app/crates/lib.rs"
    );
    assert!(is_allowed_deep_link_uri(&wsl_uri));

    // Reject malicious / non-IDE schemes & encoded traversal
    assert!(!is_allowed_deep_link_uri("file:///C:/Windows/System32/calc.exe"));
    assert!(!is_allowed_deep_link_uri("cmd:///c/whoami"));
    assert!(!is_allowed_deep_link_uri("vscode://file/D:/repo/%2e%2e/secret.env"));
    assert!(build_ide_file_deep_link(
        &AgentKind::Cursor,
        None,
        &EnvContext::WindowsNative,
        r"\\evil\share\repo",
        "src/app.rs",
    )
    .is_none());

    let _ = fs::remove_dir_all(&root);
}
