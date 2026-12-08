use std::fs;
use std::path::{Path, PathBuf};
use tracka_protocol::{is_valid_identifier, EnvContext};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WslDistroInfo {
    pub distro: String,
    pub username: String,
    pub home_unc_path: PathBuf,
}

/// Decodes raw UTF-16LE stdout produced by Windows `wsl.exe -l -q`, stripping BOM, NUL, and
/// filtering out Docker internal distributions (`docker-desktop`, `docker-desktop-data`).
pub fn parse_wsl_list_utf16le(raw_bytes: &[u8]) -> Vec<String> {
    if raw_bytes.is_empty() {
        return Vec::new();
    }

    // `wsl -l -q` on Windows emits UTF-16LE (often with NUL bytes between ASCII chars).
    // If the buffer has an even length and contains NUL bytes, decode as UTF-16LE; otherwise fallback to UTF-8.
    let decoded = if raw_bytes.len() >= 2 && raw_bytes.contains(&0) {
        let units: Vec<u16> = raw_bytes
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16_lossy(&units)
    } else {
        String::from_utf8_lossy(raw_bytes).into_owned()
    };

    decoded
        .lines()
        .map(|l| {
            l.trim_matches(|c: char| c.is_whitespace() || c == '\0' || c == '\u{feff}')
                .to_string()
        })
        .filter(|name| {
            is_valid_identifier(name)
                && !name.eq_ignore_ascii_case("docker-desktop")
                && !name.eq_ignore_ascii_case("docker-desktop-data")
        })
        .collect()
}

/// Converts a Windows path (`C:\Users\wudon\.tracka\bin\tracka-hook.exe`) into its WSL mount path
/// (`/mnt/c/Users/wudon/.tracka/bin/tracka-hook.exe`) for zero-firewall WSL Interop invocation.
pub fn windows_to_wsl_path(win_path: &Path) -> Option<String> {
    let s = win_path.to_string_lossy().replace('\\', "/");
    let trimmed = s.strip_prefix("//?/").unwrap_or(&s);
    if trimmed.len() >= 2 && trimmed.as_bytes()[1] == b':' {
        let drive = (trimmed.as_bytes()[0] as char).to_ascii_lowercase();
        if drive.is_ascii_alphabetic() {
            let rest = trimmed[2..].trim_start_matches('/');
            return Some(format!("/mnt/{}/{}", drive, rest));
        }
    }
    if trimmed.starts_with('/') {
        return Some(trimmed.to_string());
    }
    None
}

/// Maps a Linux path from inside a WSL distro into a Windows-host-readable path so the Windows
/// Watchdog can directly tail JSONL transcripts stored inside WSL2!
/// - `/mnt/d/Coding/app` -> `D:\Coding\app`
/// - `/home/wudon/.claude/...` -> `\\wsl.localhost\<distro>\home\wudon\.claude\...`
pub fn wsl_to_windows_host_path(distro: &str, linux_path: &str) -> PathBuf {
    let trimmed = linux_path.trim().replace('\\', "/");
    if trimmed.starts_with("/mnt/") && trimmed.len() >= 7 {
        let bytes = trimmed.as_bytes();
        let drive = bytes[5] as char;
        if drive.is_ascii_alphabetic() && bytes[6] == b'/' {
            let rest = trimmed[7..].replace('/', "\\");
            return PathBuf::from(format!("{}:\\{}", drive.to_ascii_uppercase(), rest));
        }
    }
    if trimmed.starts_with('/') {
        if !is_valid_identifier(distro) {
            return PathBuf::new();
        }
        let rel = trimmed.trim_start_matches('/').replace('/', "\\");
        return PathBuf::from(format!(r"\\wsl.localhost\{}\{}", distro, rel));
    }
    PathBuf::from(linux_path)
}

/// Resolves any transcript or workspace path into a host-readable `PathBuf` based on `EnvContext`.
pub fn resolve_host_readable_path(raw_path: &str, env: &EnvContext) -> PathBuf {
    match env {
        EnvContext::Wsl { distro } => wsl_to_windows_host_path(distro, raw_path),
        _ => PathBuf::from(raw_path),
    }
}

/// Resolves the home directory for a given WSL distro (e.g., `\\wsl.localhost\Ubuntu\home\wudon`).
pub fn resolve_wsl_home_unc(distro: &str) -> Option<WslDistroInfo> {
    if !is_valid_identifier(distro) {
        return None;
    }
    let home_root = PathBuf::from(format!(r"\\wsl.localhost\{}\home", distro));
    let entries = fs::read_dir(&home_root).ok()?;
    let mut users: Vec<(String, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if !ft.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if name.is_empty() || name == "lost+found" || name.starts_with('.') {
            continue;
        }
        users.push((name, entry.path()));
    }

    if users.len() == 1 {
        let (username, home_unc_path) = users.remove(0);
        return Some(WslDistroInfo {
            distro: distro.to_string(),
            username,
            home_unc_path,
        });
    }

    if users.len() > 1 {
        // Disambiguate multiple Linux users by asking `wsl.exe -d <distro> -- id -un` silently.
        if let Some(active_user) = query_wsl_default_user(distro) {
            if let Some((username, home_unc_path)) =
                users.into_iter().find(|(u, _)| u == &active_user)
            {
                return Some(WslDistroInfo {
                    distro: distro.to_string(),
                    username,
                    home_unc_path,
                });
            }
        }
    }

    None
}

#[cfg(windows)]
fn query_wsl_default_user(distro: &str) -> Option<String> {
    use std::os::windows::process::CommandExt;
    use std::process::Command;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let out = Command::new("wsl.exe")
        .args(["-d", distro, "--", "id", "-un"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let user = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if user.is_empty() {
        None
    } else {
        Some(user)
    }
}

#[cfg(not(windows))]
fn query_wsl_default_user(_distro: &str) -> Option<String> {
    None
}

/// Discovers installed WSL2 Linux distributions and their accessible UNC home directories on Windows.
#[cfg(windows)]
pub fn discover_wsl_distros() -> Vec<WslDistroInfo> {
    use std::os::windows::process::CommandExt;
    use std::process::Command;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let Ok(out) = Command::new("wsl.exe")
        .args(["-l", "-q"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
    else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }

    let distros = parse_wsl_list_utf16le(&out.stdout);
    distros
        .into_iter()
        .filter_map(|d| resolve_wsl_home_unc(&d))
        .collect()
}

#[cfg(not(windows))]
pub fn discover_wsl_distros() -> Vec<WslDistroInfo> {
    Vec::new()
}

/// Resolves the home directory for an `EnvContext` (native `%USERPROFILE%`/`$HOME` or `\\wsl.localhost\<distro>\home\<user>`).
pub fn resolve_home_for_env(env: &EnvContext) -> Option<PathBuf> {
    match env {
        EnvContext::Wsl { distro } => resolve_wsl_home_unc(distro).map(|i| i.home_unc_path),
        _ => std::env::var_os("USERPROFILE")
            .or_else(|| std::env::var_os("HOME"))
            .map(PathBuf::from),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf16le_wsl_list_filters_docker_distros_and_strips_bom() {
        // Real raw UTF-16LE bytes matching `wsl -l -q` output on Windows 11
        let sample = "\u{feff}Ubuntu\r\ndocker-desktop\r\ndocker-desktop-data\r\nDebian\r\n";
        let bytes: Vec<u8> = sample
            .encode_utf16()
            .flat_map(|u| u.to_le_bytes())
            .collect();
        let parsed = parse_wsl_list_utf16le(&bytes);
        assert_eq!(parsed, vec!["Ubuntu", "Debian"]);
    }

    #[test]
    fn bidirectional_wsl_and_windows_path_mapping() {
        assert_eq!(
            windows_to_wsl_path(Path::new(r"C:\Users\wudon\.tracka\bin\tracka-hook.exe")).as_deref(),
            Some("/mnt/c/Users/wudon/.tracka/bin/tracka-hook.exe")
        );
        assert_eq!(
            wsl_to_windows_host_path("Ubuntu", "/home/wudon/.claude/projects/demo/s1.jsonl"),
            PathBuf::from(r"\\wsl.localhost\Ubuntu\home\wudon\.claude\projects\demo\s1.jsonl")
        );
        assert_eq!(
            wsl_to_windows_host_path("Ubuntu", "/mnt/d/Coding/TrackA/session.jsonl"),
            PathBuf::from(r"D:\Coding\TrackA\session.jsonl")
        );
    }
}
