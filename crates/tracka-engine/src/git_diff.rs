use std::collections::{BTreeMap, HashMap};
use std::env;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::thread;
use std::time::{Duration, Instant};
use tracka_adapters::cleaner::{is_safe_local_file_path, read_git_branch, scrub_secrets};
use tracka_platform::is_allowed_deep_link_uri;
use tracka_protocol::{
    is_valid_identifier, now_epoch_ms, AgentKind, EnvContext, GitDiffSnapshot, GitFileStat,
};

pub const GIT_CACHE_TTL_SECS: u64 = 5;
pub const GIT_CACHE_MAX_ENTRIES: usize = 64;
pub const NATIVE_GIT_TIMEOUT_MS: u64 = 400;
pub const WSL_GIT_TIMEOUT_MS: u64 = 800;
pub const MAX_DIFF_FILES: usize = 100;
pub const MAX_PREVIEW_LINES: usize = 40;
pub const MAX_PREVIEW_BYTES: usize = 8 * 1024;
const MAX_NUMSTAT_STDOUT_BYTES: usize = 256 * 1024;
const MAX_PREVIEW_STDOUT_BYTES: usize = 32 * 1024;
const MAX_UNTRACKED_FILES_SCAN: usize = 50;
const MAX_UNTRACKED_LINE_COUNT_FILES: usize = 20;
const MAX_UNTRACKED_TEXT_FILE_BYTES: u64 = 64 * 1024;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug, Clone)]
enum ResolvedGitTarget {
    Native {
        canonical_root: PathBuf,
        git_cwd: PathBuf,
    },
    Wsl {
        distro: String,
        linux_path: String,
    },
}

struct BoundedCmdOutput {
    success: bool,
    stdout: Vec<u8>,
}

fn strip_windows_verbatim_prefix(path: &Path) -> PathBuf {
    let s = path.to_string_lossy();
    if let Some(stripped) = s.strip_prefix(r"\\?\") {
        if !stripped.to_ascii_lowercase().starts_with("unc\\") {
            return PathBuf::from(stripped);
        }
    }
    path.to_path_buf()
}

fn is_windows_reserved_device_segment(seg: &str) -> bool {
    let stem = seg.split('.').next().unwrap_or(seg).to_ascii_uppercase();
    matches!(
        stem.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

pub(crate) fn normalize_wsl_linux_workspace(distro: &str, raw_workspace: &str) -> Option<String> {
    if !is_valid_identifier(distro) {
        return None;
    }
    let trimmed = raw_workspace.trim();
    if trimmed.is_empty()
        || trimmed.len() > 1024
        || trimmed.bytes().any(|b| b < 0x20 || b == 0x7f)
    {
        return None;
    }
    let norm = trimmed.replace('\\', "/");
    let lower = norm.to_ascii_lowercase();
    let unc_prefix = format!("//wsl.localhost/{}/", distro.to_ascii_lowercase());
    let linux_path = if lower.starts_with(&unc_prefix) {
        format!("/{}", &norm[unc_prefix.len()..])
    } else if norm.starts_with('/') && !norm.starts_with("//") {
        norm
    } else if norm.len() >= 3
        && norm.as_bytes()[0].is_ascii_alphabetic()
        && norm.as_bytes()[1] == b':'
        && norm.as_bytes()[2] == b'/'
    {
        // Adapters normalize WSL `/mnt/<drive>/...` paths into `D:/...` for unified display/grouping;
        // map them cleanly back to `/mnt/<drive>/...` when invoking WSL git or building WSL paths.
        let drive = (norm.as_bytes()[0] as char).to_ascii_lowercase();
        let rest = norm[3..].trim_start_matches('/');
        if rest.is_empty() {
            format!("/mnt/{drive}")
        } else {
            format!("/mnt/{drive}/{rest}")
        }
    } else {
        return None;
    };

    if linux_path.starts_with('-')
        || linux_path.split('/').any(|seg| seg == "..")
    {
        return None;
    }
    Some(linux_path.trim_end_matches('/').to_string()).filter(|s| !s.is_empty())
}

fn resolve_git_target(env: &EnvContext, raw_workspace: &str) -> Result<ResolvedGitTarget, String> {
    let trimmed = raw_workspace.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('-')
        || trimmed.bytes().any(|b| b < 0x20 || b == 0x7f)
    {
        return Err("Invalid workspace path".to_string());
    }

    match env {
        EnvContext::Wsl { distro } => {
            let linux_path = normalize_wsl_linux_workspace(distro, trimmed)
                .ok_or_else(|| "Rejected unsafe WSL workspace path".to_string())?;
            Ok(ResolvedGitTarget::Wsl {
                distro: distro.clone(),
                linux_path,
            })
        }
        _ => {
            let norm = trimmed.replace('\\', "/");
            if norm.split('/').any(|seg| seg == "..") {
                return Err("Path traversal rejected in workspace path".to_string());
            }
            let raw_path = Path::new(trimmed);
            if !is_safe_local_file_path(raw_path, env) {
                return Err("Rejected unsafe UNC or device workspace path".to_string());
            }
            if !raw_path.is_dir() {
                return Err("Workspace directory does not exist".to_string());
            }
            let canonical_root = fs::canonicalize(raw_path)
                .map_err(|e| format!("Failed to canonicalize workspace: {e}"))?;
            let git_cwd = strip_windows_verbatim_prefix(&canonical_root);
            if !is_safe_local_file_path(&git_cwd, env) {
                return Err("Canonical workspace path failed safety validation".to_string());
            }
            Ok(ResolvedGitTarget::Native {
                canonical_root,
                git_cwd,
            })
        }
    }
}

/// Validates and normalizes a workspace-relative path for safe Git invocation and IDE deep-links.
/// Blocks Git option injection (`-output=...`), path traversal (`..`), control characters,
/// Windows drive letters / ADS colons, `.git` internal access, and reserved device filenames.
pub fn validate_git_rel_path(raw_rel_path: &str, workspace_path: Option<&str>) -> Option<String> {
    let trimmed = raw_rel_path.trim();
    if trimmed.is_empty()
        || trimmed.len() > 1024
        || trimmed.bytes().any(|b| b < 0x20 || b == 0x7f)
    {
        return None;
    }

    let mut norm = trimmed.replace('\\', "/");

    // If caller passed a full path located inside `workspace_path`, normalize to workspace-relative.
    if let Some(ws_raw) = workspace_path {
        let ws_norm = ws_raw.trim().replace('\\', "/");
        let ws_clean = ws_norm.trim_end_matches('/');
        if !ws_clean.is_empty() {
            let prefix = format!("{ws_clean}/");
            if cfg!(windows) {
                if norm.len() > prefix.len()
                    && norm.is_char_boundary(prefix.len())
                    && norm[..prefix.len()].eq_ignore_ascii_case(&prefix)
                {
                    norm = norm[prefix.len()..].to_string();
                }
            } else if let Some(stripped) = norm.strip_prefix(&prefix) {
                norm = stripped.to_string();
            }
        }
    }

    while let Some(stripped) = norm.strip_prefix("./") {
        norm = stripped.to_string();
    }

    if norm.is_empty()
        || norm.starts_with('-')
        || norm.starts_with('/')
        || norm.starts_with('~')
        || norm.ends_with('/')
        || norm.contains(':')
    {
        return None;
    }

    let mut clean_segments = Vec::new();
    for seg in norm.split('/') {
        if seg.is_empty()
            || seg == "."
            || seg == ".."
            || seg.eq_ignore_ascii_case(".git")
            || is_windows_reserved_device_segment(seg)
        {
            return None;
        }
        clean_segments.push(seg);
    }

    if clean_segments.is_empty() {
        return None;
    }
    Some(clean_segments.join("/"))
}

/// Resolves `git` strictly from absolute PATH / standard system directories (excluding CWD
/// to block Windows CWD binary planting CWE-426, BH2-03).
pub fn resolve_safe_git_executable() -> Option<PathBuf> {
    static GIT_EXE: OnceLock<Option<PathBuf>> = OnceLock::new();
    GIT_EXE
        .get_or_init(|| {
            let cwd_canon = env::current_dir()
                .ok()
                .and_then(|p| fs::canonicalize(p).ok());
            let exe_name = if cfg!(windows) { "git.exe" } else { "git" };
            let mut dirs: Vec<PathBuf> = Vec::new();
            if let Some(path_var) = env::var_os("PATH") {
                for dir in env::split_paths(&path_var) {
                    if !dir.as_os_str().is_empty() && dir.is_absolute() {
                        dirs.push(dir);
                    }
                }
            }
            if cfg!(windows) {
                dirs.push(PathBuf::from(r"C:\Program Files\Git\cmd"));
                dirs.push(PathBuf::from(r"C:\Program Files\Git\bin"));
            } else {
                dirs.push(PathBuf::from("/opt/homebrew/bin"));
                dirs.push(PathBuf::from("/usr/local/bin"));
                dirs.push(PathBuf::from("/usr/bin"));
            }

            let native_env = EnvContext::current_native();
            for dir in dirs {
                if cfg!(windows) {
                    if let (Some(ref cwd_c), Ok(dir_c)) = (&cwd_canon, fs::canonicalize(&dir)) {
                        if cwd_c == &dir_c {
                            continue;
                        }
                    }
                }
                let cand = dir.join(exe_name);
                if cand.is_file() && is_safe_local_file_path(&cand, &native_env) {
                    if let Ok(canon) = fs::canonicalize(&cand) {
                        let clean = strip_windows_verbatim_prefix(&canon);
                        if is_safe_local_file_path(&clean, &native_env) {
                            return Some(clean);
                        }
                    }
                }
            }
            None
        })
        .clone()
}

fn resolve_safe_wsl_executable() -> Option<PathBuf> {
    if cfg!(windows) {
        let sys_root = env::var_os("SystemRoot")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        let wsl_bin = sys_root.join("System32").join("wsl.exe");
        if wsl_bin.is_file() {
            return Some(wsl_bin);
        }
        None
    } else {
        None
    }
}

fn build_git_command(target: &ResolvedGitTarget, git_args: &[&str]) -> Result<(Command, u64), String> {
    // Hardened git flags:
    // - Absolute resolved binary paths prevent Windows CWD binary planting (`git.exe` / `wsl.exe`)
    // - `--no-optional-locks` + `GIT_OPTIONAL_LOCKS=0`: never contend with agent's `.git/index.lock`
    // - `-c core.fsmonitor=false -c diff.external= -c protocol.allow=never -c core.pager=cat`: prevent untrusted repo RCE
    // - `-c core.quotepath=false`: emit clean UTF-8 filenames instead of octal escapes
    match target {
        ResolvedGitTarget::Native { git_cwd, .. } => {
            let git_bin = resolve_safe_git_executable()
                .ok_or_else(|| "未找到系统安全路径下的 Git 可执行文件".to_string())?;
            let mut cmd = Command::new(git_bin);
            cmd.args([
                "-c",
                "core.fsmonitor=false",
                "-c",
                "core.quotepath=false",
                "-c",
                "core.pager=cat",
                "-c",
                "diff.external=",
                "-c",
                "protocol.allow=never",
                "-C",
            ])
            .arg(git_cwd)
            .arg("--no-optional-locks")
            .args(git_args)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_OPTIONAL_LOCKS", "0")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                cmd.creation_flags(CREATE_NO_WINDOW);
            }
            Ok((cmd, NATIVE_GIT_TIMEOUT_MS))
        }
        ResolvedGitTarget::Wsl { distro, linux_path } => {
            let wsl_bin = resolve_safe_wsl_executable()
                .ok_or_else(|| "未找到 Windows System32\\wsl.exe".to_string())?;
            let mut cmd = Command::new(wsl_bin);
            cmd.args([
                "-d",
                distro,
                "--",
                "git",
                "-c",
                "core.fsmonitor=false",
                "-c",
                "core.quotepath=false",
                "-c",
                "core.pager=cat",
                "-c",
                "diff.external=",
                "-c",
                "protocol.allow=never",
                "-C",
                linux_path,
                "--no-optional-locks",
            ])
            .args(git_args)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_OPTIONAL_LOCKS", "0")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                cmd.creation_flags(CREATE_NO_WINDOW);
            }
            Ok((cmd, WSL_GIT_TIMEOUT_MS))
        }
    }
}

fn run_command_bounded(
    mut cmd: Command,
    timeout_ms: u64,
    max_stdout_bytes: usize,
) -> Result<BoundedCmdOutput, String> {
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Failed to spawn git command: {e}"))?;

    let stdout_pipe = child.stdout.take();
    let reader_handle = thread::spawn(move || {
        let mut collected = Vec::new();
        if let Some(mut pipe) = stdout_pipe {
            let mut chunk = [0u8; 4096];
            while collected.len() < max_stdout_bytes {
                let remaining = max_stdout_bytes - collected.len();
                let to_read = remaining.min(chunk.len());
                match pipe.read(&mut chunk[..to_read]) {
                    Ok(0) => break,
                    Ok(n) => collected.extend_from_slice(&chunk[..n]),
                    Err(_) => break,
                }
            }
            // Drop pipe immediately after hitting cap so child receives EPIPE cleanly
        }
        collected
    });

    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let exit_status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                thread::sleep(Duration::from_millis(8));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };

    let stdout = reader_handle.join().unwrap_or_default();
    let Some(status) = exit_status else {
        return Err(format!("Git command timed out after {timeout_ms}ms"));
    };

    Ok(BoundedCmdOutput {
        success: status.success(),
        stdout,
    })
}

fn parse_numstat_into(raw: &[u8], out: &mut BTreeMap<String, GitFileStat>) {
    let text = String::from_utf8_lossy(raw);
    for line in text.lines() {
        let mut parts = line.splitn(3, '\t');
        let Some(add_str) = parts.next() else {
            continue;
        };
        let Some(del_str) = parts.next() else {
            continue;
        };
        let Some(path_str) = parts.next() else {
            continue;
        };
        let Some(rel_path) = validate_git_rel_path(path_str, None) else {
            continue;
        };

        let is_binary = add_str.trim() == "-" || del_str.trim() == "-";
        let insertions = if is_binary {
            0
        } else {
            add_str.trim().parse::<u64>().unwrap_or(0)
        };
        let deletions = if is_binary {
            0
        } else {
            del_str.trim().parse::<u64>().unwrap_or(0)
        };

        let entry = out.entry(rel_path.clone()).or_insert_with(|| GitFileStat {
            rel_path,
            insertions: 0,
            deletions: 0,
            is_binary: false,
            is_untracked: false,
        });
        entry.insertions = entry.insertions.saturating_add(insertions);
        entry.deletions = entry.deletions.saturating_add(deletions);
        entry.is_binary |= is_binary;
        entry.is_untracked = false;
    }
}

fn count_small_text_file_lines(canonical_root: &Path, rel_path: &str) -> Option<(u64, bool)> {
    let candidate = canonical_root.join(rel_path);
    let canonical_file = fs::canonicalize(&candidate).ok()?;
    if !canonical_file.starts_with(canonical_root) {
        return None;
    }
    let meta = fs::metadata(&canonical_file).ok()?;
    if !meta.is_file() || meta.len() > MAX_UNTRACKED_TEXT_FILE_BYTES {
        return None;
    }
    let mut f = File::open(&canonical_file).ok()?;
    let mut buf = Vec::with_capacity(meta.len() as usize);
    f.read_to_end(&mut buf).ok()?;
    if buf.iter().take(4096).any(|&b| b == 0) {
        return Some((0, true));
    }
    let lines = buf.iter().filter(|&&b| b == b'\n').count() as u64
        + if !buf.is_empty() && !buf.ends_with(b"\n") {
            1
        } else {
            0
        };
    Some((lines, false))
}

/// Collects an on-demand workspace Git diff snapshot (`--numstat` + untracked files)
/// without holding Git locks or ever scanning remote SMB/UNC shares.
pub fn collect_workspace_git_diff(
    env: &EnvContext,
    raw_workspace: &str,
) -> Result<GitDiffSnapshot, String> {
    let target = resolve_git_target(env, raw_workspace)?;
    let now = now_epoch_ms();

    let mut file_map: BTreeMap<String, GitFileStat> = BTreeMap::new();
    let mut is_git_repo = false;

    // 1. Fast path: single `git diff --numstat --no-renames HEAD` covers both staged & unstaged edits.
    let (cmd_head, timeout_ms) = build_git_command(
        &target,
        &[
            "diff",
            "--numstat",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
            "HEAD",
        ],
    )?;
    match run_command_bounded(cmd_head, timeout_ms, MAX_NUMSTAT_STDOUT_BYTES) {
        Ok(res) if res.success => {
            is_git_repo = true;
            parse_numstat_into(&res.stdout, &mut file_map);
        }
        Ok(_) => {
            // Possibly a brand-new repository without an initial commit (`HEAD` does not exist yet)
            // OR a non-git directory. Verify cleanly with `rev-parse --is-inside-work-tree`.
            let (cmd_check, t_check) =
                build_git_command(&target, &["rev-parse", "--is-inside-work-tree"])?;
            if let Ok(check_res) = run_command_bounded(cmd_check, t_check, 1024) {
                let inside = String::from_utf8_lossy(&check_res.stdout)
                    .trim()
                    .eq_ignore_ascii_case("true");
                if check_res.success && inside {
                    is_git_repo = true;
                    // Combine staged (`--cached`) and unstaged numstat
                    let (cmd_staged, t_s) = build_git_command(
                        &target,
                        &[
                            "diff",
                            "--cached",
                            "--numstat",
                            "--no-renames",
                            "--no-ext-diff",
                            "--no-textconv",
                        ],
                    )?;
                    if let Ok(r) = run_command_bounded(cmd_staged, t_s, MAX_NUMSTAT_STDOUT_BYTES) {
                        if r.success {
                            parse_numstat_into(&r.stdout, &mut file_map);
                        }
                    }
                    let (cmd_unstaged, t_u) = build_git_command(
                        &target,
                        &[
                            "diff",
                            "--numstat",
                            "--no-renames",
                            "--no-ext-diff",
                            "--no-textconv",
                        ],
                    )?;
                    if let Ok(r) = run_command_bounded(cmd_unstaged, t_u, MAX_NUMSTAT_STDOUT_BYTES)
                    {
                        if r.success {
                            parse_numstat_into(&r.stdout, &mut file_map);
                        }
                    }
                }
            }
        }
        Err(err) => return Err(err),
    }

    if !is_git_repo {
        return Ok(GitDiffSnapshot {
            is_git_repo: false,
            branch: None,
            files: Vec::new(),
            total_insertions: 0,
            total_deletions: 0,
            truncated: false,
            captured_at_ms: now,
        });
    }

    // 2. Append untracked new files so brand-new agent-created files are immediately visible
    let mut untracked_truncated = false;
    let (cmd_untracked, t_un) =
        build_git_command(&target, &["ls-files", "--others", "--exclude-standard"])?;
    if let Ok(un_res) = run_command_bounded(cmd_untracked, t_un, MAX_NUMSTAT_STDOUT_BYTES) {
        if un_res.success {
            let mut counted = 0usize;
            let mut added_untracked = 0usize;
            for line in String::from_utf8_lossy(&un_res.stdout).lines() {
                let Some(rel_path) = validate_git_rel_path(line, None) else {
                    continue;
                };
                if file_map.contains_key(&rel_path) {
                    continue;
                }
                if added_untracked >= MAX_UNTRACKED_FILES_SCAN {
                    untracked_truncated = true;
                    break;
                }
                let (ins, is_bin) = match &target {
                    ResolvedGitTarget::Native { canonical_root, .. }
                        if counted < MAX_UNTRACKED_LINE_COUNT_FILES =>
                    {
                        counted += 1;
                        count_small_text_file_lines(canonical_root, &rel_path).unwrap_or((0, false))
                    }
                    _ => (0, false),
                };
                file_map.insert(
                    rel_path.clone(),
                    GitFileStat {
                        rel_path,
                        insertions: ins,
                        deletions: 0,
                        is_binary: is_bin,
                        is_untracked: true,
                    },
                );
                added_untracked += 1;
            }
        }
    }

    let branch = match &target {
        ResolvedGitTarget::Native { git_cwd, .. } => read_git_branch(&git_cwd.to_string_lossy()),
        ResolvedGitTarget::Wsl { .. } => {
            if let Ok((cmd_br, t_br)) =
                build_git_command(&target, &["rev-parse", "--abbrev-ref", "HEAD"])
            {
                run_command_bounded(cmd_br, t_br, 512)
                    .ok()
                    .filter(|r| r.success)
                    .map(|r| String::from_utf8_lossy(&r.stdout).trim().to_string())
                    .filter(|s| !s.is_empty() && s != "HEAD")
            } else {
                None
            }
        }
    };

    let mut files: Vec<GitFileStat> = file_map.into_values().collect();
    let total_insertions: u64 = files.iter().map(|f| f.insertions).sum();
    let total_deletions: u64 = files.iter().map(|f| f.deletions).sum();

    files.sort_by(|a, b| {
        a.is_untracked
            .cmp(&b.is_untracked)
            .then_with(|| {
                b.insertions
                    .saturating_add(b.deletions)
                    .cmp(&a.insertions.saturating_add(a.deletions))
            })
            .then_with(|| a.rel_path.cmp(&b.rel_path))
    });

    let over_max = files.len() > MAX_DIFF_FILES;
    if over_max {
        files.truncate(MAX_DIFF_FILES);
    }
    let truncated = over_max || untracked_truncated;

    Ok(GitDiffSnapshot {
        is_git_repo: true,
        branch,
        files,
        total_insertions,
        total_deletions,
        truncated,
        captured_at_ms: now,
    })
}

fn read_untracked_native_preview(canonical_root: &Path, rel_path: &str) -> Result<String, String> {
    let candidate = canonical_root.join(rel_path);
    let canonical_file = fs::canonicalize(&candidate)
        .map_err(|_| "Target file not found in workspace".to_string())?;
    if !canonical_file.starts_with(canonical_root) {
        return Err("Symlink or path escape outside workspace rejected".to_string());
    }
    let meta = fs::metadata(&canonical_file).map_err(|e| e.to_string())?;
    if !meta.is_file() {
        return Err("Target path is not a regular file".to_string());
    }
    let mut f = File::open(&canonical_file).map_err(|e| e.to_string())?;
    let mut buf = vec![0u8; MAX_PREVIEW_BYTES + 1024];
    let n = f.read(&mut buf).map_err(|e| e.to_string())?;
    buf.truncate(n);
    if buf.iter().take(4096).any(|&b| b == 0) {
        return Ok("[二进制新文件，不支持文本预览]".to_string());
    }
    let text = String::from_utf8_lossy(&buf);
    let mut out = String::new();
    for line in text.lines() {
        out.push('+');
        out.push_str(line);
        out.push('\n');
    }
    Ok(out)
}

fn truncate_and_scrub_diff_preview(raw_diff: &str) -> String {
    let trimmed = raw_diff.trim_matches('\r');
    if trimmed.trim().is_empty() {
        return String::new();
    }
    if trimmed.contains("GIT binary patch")
        || (trimmed.contains("Binary files ") && trimmed.contains(" differ"))
    {
        return "[二进制文件变更，不支持文本预览]".to_string();
    }

    // Scrub secrets BEFORE truncating so a secret straddling the 8 KB byte boundary is never partially leaked!
    let pre_scrubbed = scrub_secrets(trimmed);
    let mut out = String::new();
    let mut line_count = 0usize;
    let mut truncated = false;

    for line in pre_scrubbed.lines() {
        if line_count >= MAX_PREVIEW_LINES {
            truncated = true;
            break;
        }
        let clean_line = line.trim_end_matches('\r');
        let projected_bytes = out.len() + clean_line.len() + 1;
        if projected_bytes > MAX_PREVIEW_BYTES {
            let budget = MAX_PREVIEW_BYTES.saturating_sub(out.len());
            if budget > 0 {
                let mut end = budget.min(clean_line.len());
                while end > 0 && !clean_line.is_char_boundary(end) {
                    end -= 1;
                }
                if end > 0 {
                    out.push_str(&clean_line[..end]);
                    out.push('\n');
                }
            }
            truncated = true;
            break;
        }
        out.push_str(clean_line);
        out.push('\n');
        line_count += 1;
    }

    let mut final_text = out.trim_end_matches('\n').to_string();
    if truncated {
        final_text.push_str("\n... (已截断，仅预览前 40 行 / 8 KB)");
    }
    final_text
}

/// Collects a single-file unified diff preview (max 40 lines / 8 KB, secrets scrubbed via `scrub_secrets`).
pub fn collect_file_diff_preview(
    env: &EnvContext,
    raw_workspace: &str,
    raw_rel_path: &str,
) -> Result<String, String> {
    let target = resolve_git_target(env, raw_workspace)?;
    let rel_path = validate_git_rel_path(raw_rel_path, Some(raw_workspace))
        .ok_or_else(|| "Rejected invalid or unsafe relative file path".to_string())?;

    // Security check on native workspaces: if path exists, verify it does not symlink-escape outside workspace
    if let ResolvedGitTarget::Native { canonical_root, .. } = &target {
        let candidate = canonical_root.join(&rel_path);
        if candidate.exists() {
            if let Ok(canon) = fs::canonicalize(&candidate) {
                if !canon.starts_with(canonical_root) {
                    return Err("Symlink escape outside workspace rejected".to_string());
                }
            }
        }
    }

    let (cmd_head, t_head) = build_git_command(
        &target,
        &[
            "diff",
            "-U2",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
            "HEAD",
            "--",
            &rel_path,
        ],
    )?;
    let mut raw_text = match run_command_bounded(cmd_head, t_head, MAX_PREVIEW_STDOUT_BYTES)? {
        res if res.success => String::from_utf8_lossy(&res.stdout).into_owned(),
        _ => {
            // Repo without HEAD yet -> combine BOTH staged (`--cached`) and unstaged working-tree diffs (BH2-08)
            let mut combined = String::new();
            let (cmd_cached, t_c) = build_git_command(
                &target,
                &[
                    "diff",
                    "--cached",
                    "-U2",
                    "--no-renames",
                    "--no-ext-diff",
                    "--no-textconv",
                    "--",
                    &rel_path,
                ],
            )?;
            if let Ok(r) = run_command_bounded(cmd_cached, t_c, MAX_PREVIEW_STDOUT_BYTES) {
                if r.success {
                    combined.push_str(&String::from_utf8_lossy(&r.stdout));
                }
            }
            let (cmd_wt, t_w) = build_git_command(
                &target,
                &[
                    "diff",
                    "-U2",
                    "--no-renames",
                    "--no-ext-diff",
                    "--no-textconv",
                    "--",
                    &rel_path,
                ],
            )?;
            if let Ok(r) = run_command_bounded(cmd_wt, t_w, MAX_PREVIEW_STDOUT_BYTES) {
                if r.success {
                    let wt_text = String::from_utf8_lossy(&r.stdout);
                    if !wt_text.trim().is_empty() {
                        if !combined.is_empty() && !combined.ends_with('\n') {
                            combined.push('\n');
                        }
                        combined.push_str(&wt_text);
                    }
                }
            }
            combined
        }
    };

    // Fallback for brand-new untracked files
    if raw_text.trim().is_empty() {
        match &target {
            ResolvedGitTarget::Native { canonical_root, .. } => {
                if let Ok(untracked_preview) =
                    read_untracked_native_preview(canonical_root, &rel_path)
                {
                    raw_text = untracked_preview;
                }
            }
            ResolvedGitTarget::Wsl { .. } => {
                if let Ok((cmd_no_idx, t_ni)) = build_git_command(
                    &target,
                    &[
                        "diff",
                        "--no-index",
                        "-U2",
                        "--no-ext-diff",
                        "--no-textconv",
                        "--",
                        "/dev/null",
                        &rel_path,
                    ],
                ) {
                    // `git diff --no-index` returns exit code 1 when files differ, which is expected
                    if let Ok(r) = run_command_bounded(cmd_no_idx, t_ni, MAX_PREVIEW_STDOUT_BYTES) {
                        raw_text = String::from_utf8_lossy(&r.stdout).into_owned();
                    }
                }
            }
        }
    }

    let cleaned = truncate_and_scrub_diff_preview(&raw_text);
    if cleaned.is_empty() {
        Ok("该文件当前相对 HEAD 无未提交文本变更。".to_string())
    } else {
        Ok(cleaned)
    }
}

fn percent_encode_uri_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len() + 16);
    for &b in path.as_bytes() {
        let safe = b.is_ascii_alphanumeric()
            || matches!(b, b'/' | b':' | b'-' | b'_' | b'.' | b'~');
        if safe {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

fn detect_ide_uri_scheme(agent: &AgentKind, host_app: Option<&str>) -> &'static str {
    if let Some(host) = host_app {
        let lower = host.trim().to_ascii_lowercase();
        if lower.contains("cursor") {
            return "cursor";
        }
        if lower.contains("windsurf") {
            return "windsurf";
        }
        if lower.contains("antigravity") {
            return "antigravity";
        }
        if lower.contains("code - insiders") || lower.contains("code-insiders") {
            return "vscode-insiders";
        }
        if lower.contains("code") || lower.contains("vscode") {
            return "vscode";
        }
    }
    match agent {
        AgentKind::Cursor => "cursor",
        AgentKind::Antigravity => "antigravity",
        _ => "vscode",
    }
}

/// Constructs an allowlist-verified IDE deep-link URI for a modified file inside a session workspace.
/// Matches `cursor://`, `windsurf://`, `antigravity://`, `vscode-insiders://`, or `vscode://`
/// and automatically formats WSL2 remote URIs (`vscode://vscode-remote/wsl+<distro>/...`).
pub fn build_ide_file_deep_link(
    agent: &AgentKind,
    host_app: Option<&str>,
    env: &EnvContext,
    raw_workspace: &str,
    raw_rel_path: &str,
) -> Option<String> {
    let rel_path = validate_git_rel_path(raw_rel_path, Some(raw_workspace))?;
    let scheme = detect_ide_uri_scheme(agent, host_app);

    let uri = match env {
        EnvContext::Wsl { distro } => {
            let linux_ws = normalize_wsl_linux_workspace(distro, raw_workspace)?;
            // If workspace is a Windows drive mounted under `/mnt/<drive>/...`, open as direct local file URI
            let bytes = linux_ws.as_bytes();
            if linux_ws.starts_with("/mnt/")
                && bytes.len() >= 7
                && (bytes[5] as char).is_ascii_alphabetic()
                && bytes[6] == b'/'
            {
                let drive = (bytes[5] as char).to_ascii_uppercase();
                let rest = &linux_ws[7..];
                let joined = format!("{drive}:/{rest}/{rel_path}");
                let encoded = percent_encode_uri_path(&joined);
                format!("{scheme}://file/{encoded}")
            } else {
                let joined = format!("{linux_ws}/{rel_path}");
                let encoded = percent_encode_uri_path(&joined);
                format!("{scheme}://vscode-remote/wsl+{distro}{encoded}")
            }
        }
        _ => {
            let ws_trimmed = raw_workspace.trim();
            if ws_trimmed.is_empty()
                || !is_safe_local_file_path(Path::new(ws_trimmed), env)
            {
                return None;
            }
            let ws_norm = ws_trimmed.replace('\\', "/");
            if ws_norm.split('/').any(|seg| seg == "..") {
                return None;
            }
            let ws_clean = ws_norm
                .strip_prefix("//?/")
                .unwrap_or(&ws_norm)
                .trim_end_matches('/');
            if ws_clean.is_empty() {
                return None;
            }
            let joined = format!("{ws_clean}/{rel_path}");
            let encoded = percent_encode_uri_path(&joined);
            let encoded_no_leading = encoded.trim_start_matches('/');
            format!("{scheme}://file/{encoded_no_leading}")
        }
    };

    if is_allowed_deep_link_uri(&uri) {
        Some(uri)
    } else {
        None
    }
}

/// Bounded in-memory 5-second TTL cache keyed by `(env_key, normalized_workspace)`.
#[derive(Default)]
pub struct GitDiffCache {
    entries: HashMap<String, (Instant, GitDiffSnapshot)>,
}

impl GitDiffCache {
    fn make_key(env: &EnvContext, workspace_path: &str) -> String {
        let ws = workspace_path
            .trim()
            .replace('\\', "/")
            .trim_end_matches('/')
            .to_ascii_lowercase();
        format!("{}::{}", env.to_db_key(), ws)
    }

    pub fn get_fresh(&mut self, env: &EnvContext, workspace_path: &str) -> Option<GitDiffSnapshot> {
        let key = Self::make_key(env, workspace_path);
        let ttl = Duration::from_secs(GIT_CACHE_TTL_SECS);
        if let Some((ts, snap)) = self.entries.get(&key) {
            if ts.elapsed() < ttl {
                return Some(snap.clone());
            }
        }
        self.entries.remove(&key);
        None
    }

    pub fn put(&mut self, env: &EnvContext, workspace_path: &str, snapshot: GitDiffSnapshot) {
        if self.entries.len() >= GIT_CACHE_MAX_ENTRIES {
            let ttl = Duration::from_secs(GIT_CACHE_TTL_SECS);
            self.entries.retain(|_, (ts, _)| ts.elapsed() < ttl);
            if self.entries.len() >= GIT_CACHE_MAX_ENTRIES {
                if let Some(oldest_key) = self
                    .entries
                    .iter()
                    .min_by_key(|(_, (ts, _))| *ts)
                    .map(|(k, _)| k.clone())
                {
                    self.entries.remove(&oldest_key);
                }
            }
        }
        let key = Self::make_key(env, workspace_path);
        self.entries.insert(key, (Instant::now(), snapshot));
    }
}
