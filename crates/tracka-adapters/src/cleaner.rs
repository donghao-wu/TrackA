use regex::Regex;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;
use tracka_protocol::{is_valid_identifier, EnvContext};

struct ScrubberRegexes {
    sk_token: Regex,
    gh_token: Regex,
    google_key: Regex,
    aws_key: Regex,
    vendor_tokens: Regex,
    jwt_token: Regex,
    bearer_or_kv: Regex,
    url_creds: Regex,
}

fn regexes() -> &'static ScrubberRegexes {
    static INSTANCE: OnceLock<ScrubberRegexes> = OnceLock::new();
    INSTANCE.get_or_init(|| ScrubberRegexes {
        sk_token: Regex::new(r"\bsk-[A-Za-z0-9_-]{16,}\b").unwrap(),
        gh_token: Regex::new(r"\b(gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,})\b")
            .unwrap(),
        google_key: Regex::new(r"\bAIza[0-9A-Za-z_-]{30,}\b").unwrap(),
        aws_key: Regex::new(r"\bAKIA[0-9A-Z]{16}\b").unwrap(),
        vendor_tokens: Regex::new(
            r"\b(xox[baprs]-[A-Za-z0-9-]{16,}|hf_[A-Za-z0-9]{20,}|npm_[A-Za-z0-9]{20,}|[srp]k_(?:live|test)_[A-Za-z0-9]{16,})\b",
        )
        .unwrap(),
        jwt_token: Regex::new(r"\beyJ[A-Za-z0-9_-]{10,}\.eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\b")
            .unwrap(),
        bearer_or_kv: Regex::new(
            r#"(?i)\b(Bearer\s+|(?:api[_-]?key|access[_-]?token|auth[_-]?token|secret[_-]?key|client[_-]?secret|secret|password|passwd|pwd|token)\s*[:=]\s*["']?)[A-Za-z0-9._\-/+]{12,}"#,
        )
        .unwrap(),
        url_creds: Regex::new(
            r"(?i)\b([a-z][a-z0-9+.-]{1,15}://)([^/\s:@]*):([^/\s@]+)@",
        )
        .unwrap(),
    })
}

/// Scrubs common API keys, PATs, vendor tokens, JWTs, Bearer/quoted key-value secrets,
/// and embedded URL/database credentials before storage, UI display, or Markdown export.
pub fn scrub_secrets(input: &str) -> String {
    if input.is_empty() {
        return String::new();
    }
    let rx = regexes();
    let out = rx.sk_token.replace_all(input, "sk-***REDACTED***");
    let out = rx.gh_token.replace_all(&out, "gh_***REDACTED***");
    let out = rx.google_key.replace_all(&out, "AIza***REDACTED***");
    let out = rx.aws_key.replace_all(&out, "AKIA***REDACTED***");
    let out = rx.vendor_tokens.replace_all(&out, "***REDACTED***");
    let out = rx.jwt_token.replace_all(&out, "eyJ***REDACTED***");
    let out = rx.bearer_or_kv.replace_all(&out, "${1}***REDACTED***");
    let out = rx.url_creds.replace_all(&out, "${1}***:***@");
    out.into_owned()
}

fn is_windows_reserved_device_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).to_ascii_uppercase();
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

/// Returns `true` if `raw` looks like a remote UNC share (`\\attacker\share`, `//attacker/share`,
/// `\\?\UNC\...`) or Windows device namespace (`\\.\CON`) that must NEVER be opened implicitly.
/// Legitimate WSL2 paths (`\\wsl.localhost\<valid_distro>\...`) are allowed ONLY when `allowed_wsl_distro` permits them.
pub fn is_unsafe_unc_or_device_path(raw: &str, allowed_wsl_distro: Option<&str>) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return true;
    }
    let norm = trimmed.replace('\\', "/");
    let lower = norm.to_ascii_lowercase();

    // Reject Windows device paths (`\\.\...`, `//./...`) and extended UNC (`\\?\UNC\...`)
    if lower.starts_with("//./") || lower.starts_with("//?/unc/") {
        return true;
    }

    // Check reserved Windows device filenames anywhere in components (e.g. `CON`, `NUL`)
    for seg in norm.split('/') {
        if !seg.is_empty() && is_windows_reserved_device_name(seg) {
            return true;
        }
    }

    // Check UNC paths (`//host/share` or `\\host\share`), excluding extended local drive `//?/C:/...`
    if norm.starts_with("//") && !lower.starts_with("//?/") {
        if let Some(expected_distro) = allowed_wsl_distro {
            if is_valid_identifier(expected_distro) {
                let prefix = format!("//wsl.localhost/{}/", expected_distro.to_ascii_lowercase());
                if lower.starts_with(&prefix) && !norm.split('/').any(|seg| seg == "..") {
                    return false;
                }
            }
        }
        return true;
    }

    // For `\\?\` extended local paths, only allow local drive paths like `//?/C:/...`
    if lower.starts_with("//?/") {
        let rest = &norm[4..];
        let b = rest.as_bytes();
        if !(b.len() >= 3 && (b[0] as char).is_ascii_alphabetic() && b[1] == b':' && b[2] == b'/') {
            return true;
        }
    }

    false
}

/// Validates that a host filesystem path is safe to read (blocks remote SMB/UNC NTLM leaks,
/// Windows device paths, and `..` traversal in WSL UNC paths).
pub fn is_safe_local_file_path(path: &Path, env: &EnvContext) -> bool {
    let raw = path.to_string_lossy();
    let allowed_distro = match env {
        EnvContext::Wsl { distro } if is_valid_identifier(distro) => Some(distro.as_str()),
        _ => None,
    };
    !is_unsafe_unc_or_device_path(&raw, allowed_distro)
}

/// Validates a transcript path inside an adapter (where `EnvContext` is not passed directly):
/// permits local paths and well-formed `\\wsl.localhost\<valid_distro>\...` paths, blocking all other UNC/device paths.
pub fn is_safe_transcript_path(path: &Path) -> bool {
    let raw = path.to_string_lossy();
    let norm = raw.trim().replace('\\', "/");
    let lower = norm.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("//wsl.localhost/") {
        if let Some(slash) = rest.find('/') {
            let distro = &norm["//wsl.localhost/".len().."//wsl.localhost/".len() + slash];
            return !is_unsafe_unc_or_device_path(&raw, Some(distro));
        }
        return false;
    }
    !is_unsafe_unc_or_device_path(&raw, None)
}

fn read_bounded_utf8(path: &Path, max_bytes: u64) -> Option<String> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let f = File::open(path).ok()?;
    let mut buf = Vec::new();
    f.take(max_bytes).read_to_end(&mut buf).ok()?;
    String::from_utf8(buf).ok()
}

fn extract_tag_inner<'a>(text: &'a str, open_tag: &str, close_tag: &str) -> Option<&'a str> {
    let start = text.find(open_tag)? + open_tag.len();
    let rest = &text[start..];
    let end = rest.find(close_tag)?;
    Some(rest[..end].trim())
}

fn strip_tag_blocks(mut text: String, open_tag: &str, close_tag: &str) -> String {
    while let Some(start) = text.find(open_tag) {
        if let Some(rel_end) = text[start..].find(close_tag) {
            let end = start + rel_end + close_tag.len();
            text.replace_range(start..end, " ");
        } else {
            break;
        }
    }
    text
}

fn strip_fenced_code_blocks(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_fence = false;
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if !in_fence {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

fn looks_like_js_or_java_stack_frame(t: &str) -> bool {
    let Some(rest) = t.strip_prefix("at ") else {
        return false;
    };
    let trimmed = rest.trim();
    // Real stack frames contain `(` + `)` with line numbers or package/file separators, e.g.:
    // `at Object.openSync (node:fs:581:18)` or `at com.foo.Bar.run(Bar.java:42)` or `at /app/index.js:12:4`
    (trimmed.contains('(') && trimmed.contains(')'))
        || (trimmed.contains(':') && (trimmed.contains('/') || trimmed.contains('\\') || trimmed.contains(".js:") || trimmed.contains(".ts:")))
}

fn is_stack_or_noise_line(line: &str) -> bool {
    let t = line.trim();
    if t.is_empty() {
        return true;
    }
    if t.starts_with("Traceback (most recent call last)")
        || looks_like_js_or_java_stack_frame(t)
        || t.starts_with("File \"")
        || t.starts_with("Caused by:")
        || t.starts_with("--> ")
        || t.starts_with("error[E")
        || t.starts_with("panicked at ")
        || t.starts_with("Exception in thread ")
        || t.starts_with("std::")
    {
        return true;
    }
    // Pure file path lines (e.g., D:\foo\bar\baz.rs:12:4 or /usr/local/lib/node_modules/...)
    if !t.contains(' ')
        && (t.contains("\\") || t.starts_with('/') || t.contains("://"))
        && t.chars().all(|c| c.is_ascii())
    {
        return true;
    }
    false
}

/// Detects short follow-up commands ("继续", "1", "ok", "retry") that must NOT overwrite a session's goal.
pub fn is_trivial_continuation(cleaned: &str) -> bool {
    let lower = cleaned
        .trim()
        .trim_matches(|c: char| c.is_ascii_punctuation() || "。，！？、".contains(c))
        .to_lowercase();

    if lower.chars().count() < 3 {
        return true;
    }

    const TRIVIAL_PHRASES: &[&str] = &[
        "继续",
        "继续吧",
        "接着做",
        "好的",
        "好",
        "可以",
        "没问题",
        "不对",
        "还是不对",
        "再试下",
        "再试一次",
        "重试",
        "再来一次",
        "图片",
        "continue",
        "go on",
        "proceed",
        "yes",
        "yep",
        "okay",
        "ok",
        "retry",
        "try again",
        "lgtm",
        "fix it",
        "image",
    ];
    TRIVIAL_PHRASES.contains(&lower.as_str())
}

pub fn truncate_chars(text: &str, max_chars: usize) -> String {
    let collapsed: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let count = collapsed.chars().count();
    if count <= max_chars {
        collapsed
    } else {
        let prefix: String = collapsed.chars().take(max_chars).collect();
        format!("{}…", prefix.trim_end())
    }
}

/// Deterministically cleans a raw user prompt (which may contain XML tags, code blocks, or 200-line stack traces)
/// into a crisp single-line task goal, or returns `None` if it is only noise / trivial continuation.
pub fn sanitize_prompt_for_goal(raw_prompt: &str) -> Option<String> {
    let base = if let Some(inner) = extract_tag_inner(raw_prompt, "<USER_REQUEST>", "</USER_REQUEST>") {
        inner.to_string()
    } else {
        raw_prompt.to_string()
    };

    let stripped = strip_tag_blocks(base, "<ADDITIONAL_METADATA>", "</ADDITIONAL_METADATA>");
    let stripped = strip_tag_blocks(stripped, "<USER_SETTINGS_CHANGE>", "</USER_SETTINGS_CHANGE>");
    let stripped = strip_tag_blocks(stripped, "<system-reminder>", "</system-reminder>");
    let stripped = strip_tag_blocks(stripped, "<ide_opened_file>", "</ide_opened_file>");
    let stripped = strip_tag_blocks(stripped, "<ide_selection>", "</ide_selection>");
    let stripped = strip_fenced_code_blocks(&stripped);

    let mut meaningful_lines = Vec::new();
    for line in stripped.lines() {
        if !is_stack_or_noise_line(line) {
            let trimmed = line
                .trim()
                .trim_start_matches(|c: char| matches!(c, '#' | '>' | '-' | '*'))
                .trim();
            if !trimmed.is_empty() {
                meaningful_lines.push(trimmed);
                if meaningful_lines.len() >= 2 {
                    break;
                }
            }
        }
    }

    if meaningful_lines.is_empty() {
        return None;
    }

    let candidate = meaningful_lines.join(" ");
    if is_trivial_continuation(&candidate) {
        return None;
    }

    let clean = scrub_secrets(&truncate_chars(&candidate, 72));
    if clean.is_empty() {
        None
    } else {
        Some(clean)
    }
}

/// Extracts the first meaningful natural-language conclusion sentence/paragraph from an assistant response.
pub fn extract_agent_conclusion(raw_response: &str) -> Option<String> {
    let no_code = strip_fenced_code_blocks(raw_response);
    let mut collected = Vec::new();

    for line in no_code.lines() {
        let t = line.trim();
        if t.is_empty() || t == "---" || t.starts_with("![") || t.starts_with("| ---") {
            if !collected.is_empty() {
                break;
            }
            continue;
        }
        let cleaned_line = t
            .trim_start_matches(|c: char| matches!(c, '#' | '>' | '-' | '*'))
            .replace("**", "")
            .replace('`', "");
        let cleaned_line = cleaned_line.trim();
        if cleaned_line.chars().count() >= 4 {
            collected.push(cleaned_line.to_string());
            if collected.len() >= 2 {
                break;
            }
        }
    }

    if collected.is_empty() {
        return None;
    }

    Some(scrub_secrets(&truncate_chars(&collected.join(" "), 110)))
}

/// Normalizes workspace paths across Windows backslashes, trailing slashes, UNC `\\wsl.localhost\<distro>\...`, and WSL `/mnt/<drive>/...` mounts.
pub fn normalize_workspace_path(raw: &str) -> String {
    let mut s = raw.trim().replace('\\', "/");
    while s.len() > 3 && s.ends_with('/') {
        s.pop();
    }
    // Strip Windows extended path prefix `//?/`
    if let Some(rest) = s.strip_prefix("//?/") {
        s = rest.to_string();
    }
    // Normalize `//wsl.localhost/<distro>/home/user/proj` or `//wsl$/<distro>/home/user/proj` -> `/home/user/proj`
    if let Some(rest) = s
        .strip_prefix("//wsl.localhost/")
        .or_else(|| s.strip_prefix("//wsl$/"))
    {
        if let Some(slash) = rest.find('/') {
            s = rest[slash..].to_string();
        }
    }
    // Convert WSL `/mnt/d/Coding/proj` -> `D:/Coding/proj`
    if s.starts_with("/mnt/") && s.len() >= 7 {
        let bytes = s.as_bytes();
        let drive = bytes[5] as char;
        if drive.is_ascii_alphabetic() && bytes[6] == b'/' {
            return format!("{}:/{}", drive.to_ascii_uppercase(), &s[7..]);
        }
    }
    // Strip leading `/` before Windows drive letters emitted by VS Code / Cursor URI paths (`/D:/Coding` -> `D:/Coding`)
    if s.len() >= 3
        && s.as_bytes()[0] == b'/'
        && (s.as_bytes()[1] as char).is_ascii_alphabetic()
        && s.as_bytes()[2] == b':'
    {
        s = s[1..].to_string();
    }
    // Normalize Windows drive letter casing `d:/...` -> `D:/...`
    if s.len() >= 2 && s.as_bytes()[1] == b':' && (s.as_bytes()[0] as char).is_ascii_alphabetic() {
        let mut chars = s.chars();
        if let Some(first) = chars.next() {
            return format!("{}{}", first.to_ascii_uppercase(), chars.as_str());
        }
    }
    s
}

pub fn project_name_from_workspace(workspace_path: Option<&str>) -> String {
    let Some(wp) = workspace_path else {
        return "Untitled Session".to_string();
    };
    let norm = normalize_workspace_path(wp);
    norm.rsplit('/')
        .find(|seg| !seg.is_empty() && !seg.ends_with(':'))
        .unwrap_or("workspace")
        .to_string()
}

/// Fast zero-subprocess `.git/HEAD` branch reader (walks ancestor directories for monorepos and supports git worktrees).
/// Hardened against remote SMB/UNC `gitdir:` NTLM leaks, oversized files, and non-ASCII UTF-8 byte-slicing panics.
pub fn read_git_branch(workspace_path: &str) -> Option<String> {
    // Block remote UNC / device workspace paths immediately (allow valid `\\wsl.localhost\<distro>\...`)
    if !is_safe_transcript_path(Path::new(workspace_path)) {
        return None;
    }

    // Preserve `\\wsl.localhost\<distro>\...` when reading on Windows host; normalize only regular local paths
    let start_buf: PathBuf = {
        let trimmed = workspace_path.trim();
        let lower = trimmed.replace('\\', "/").to_ascii_lowercase();
        if lower.starts_with("//wsl.localhost/") {
            PathBuf::from(trimmed)
        } else {
            PathBuf::from(normalize_workspace_path(trimmed))
        }
    };
    let start_path = start_buf.as_path();

    let (repo_root, dot_git) = start_path.ancestors().find_map(|ancestor| {
        let candidate = ancestor.join(".git");
        if candidate.exists() {
            Some((ancestor, candidate))
        } else {
            None
        }
    })?;

    let head_path: PathBuf = if dot_git.is_dir() {
        dot_git.join("HEAD")
    } else if dot_git.is_file() {
        let pointer = read_bounded_utf8(&dot_git, 4096)?;
        let gitdir_raw = pointer.trim().strip_prefix("gitdir:")?.trim();
        // NEVER allow a `.git` file to redirect to a remote UNC share or Windows device path!
        if is_unsafe_unc_or_device_path(gitdir_raw, None) {
            return None;
        }
        let gitdir = Path::new(gitdir_raw);
        let resolved = if gitdir.is_absolute() {
            gitdir.join("HEAD")
        } else {
            // Keep relative `gitdir:` sane (limit excessive upward traversal)
            let parent_hops = gitdir
                .components()
                .filter(|c| matches!(c, Component::ParentDir))
                .count();
            if parent_hops > 8 {
                return None;
            }
            repo_root.join(gitdir).join("HEAD")
        };
        if !is_safe_transcript_path(&resolved) {
            return None;
        }
        resolved
    } else {
        return None;
    };

    let head = read_bounded_utf8(&head_path, 1024)?;
    let trimmed = head.trim();
    if let Some(branch) = trimmed.strip_prefix("ref: refs/heads/") {
        let clean = branch.trim();
        if !clean.is_empty() && clean.chars().count() <= 128 {
            Some(clean.to_string())
        } else {
            None
        }
    } else if trimmed.len() >= 7 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        // Strictly ASCII hex commit hash -> guaranteed valid char boundary & no garbage branch names
        let short_sha: String = trimmed.chars().take(7).collect();
        Some(format!("detached@{}", short_sha))
    } else {
        None
    }
}

/// Parses an ISO-8601 / RFC3339 timestamp string (`"2026-12-09T22:01:26.123+08:00"`, `"2026-12-09T14:01:26Z"`)
/// or numeric JSON epoch value (seconds or milliseconds) into epoch milliseconds using pure `std` (Howard Hinnant algorithm).
pub fn parse_log_timestamp_ms(val: Option<&serde_json::Value>) -> Option<i64> {
    let v = val?;
    if let Some(n) = v.as_i64() {
        return if n > 100_000_000_000 {
            Some(n)
        } else if n > 1_000_000_000 {
            Some(n * 1000)
        } else {
            None
        };
    }
    if let Some(f) = v.as_f64() {
        if f > 100_000_000_000.0 {
            return Some(f as i64);
        } else if f > 1_000_000_000.0 {
            return Some((f * 1000.0) as i64);
        }
    }
    let s = v.as_str()?.trim();
    parse_iso8601_to_epoch_ms(s)
}

pub fn parse_iso8601_to_epoch_ms(raw: &str) -> Option<i64> {
    let s = raw.trim();
    if s.len() < 19 {
        if let Ok(n) = s.parse::<i64>() {
            return if n > 100_000_000_000 {
                Some(n)
            } else if n > 1_000_000_000 {
                Some(n * 1000)
            } else {
                None
            };
        }
        return None;
    }
    let bytes = s.as_bytes();
    if bytes[4] != b'-'
        || bytes[7] != b'-'
        || (bytes[10] != b'T' && bytes[10] != b' ' && bytes[10] != b't')
    {
        return None;
    }
    let year: i32 = s[0..4].parse().ok()?;
    let month: u32 = s[5..7].parse().ok()?;
    let day: u32 = s[8..10].parse().ok()?;
    let hour: u32 = s[11..13].parse().ok()?;
    let min: u32 = s[14..16].parse().ok()?;
    let sec: u32 = s[17..19].parse().ok()?;
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || min > 59
        || sec > 60
    {
        return None;
    }

    let mut rest = &s[19..];
    let mut millis: i64 = 0;
    if let Some(after_dot) = rest.strip_prefix('.') {
        let digits_len = after_dot
            .bytes()
            .take_while(|b| b.is_ascii_digit())
            .count();
        if digits_len > 0 {
            let frac = &after_dot[..digits_len];
            let mut m = 0i64;
            for idx in 0..3 {
                m *= 10;
                if idx < frac.len() {
                    m += (frac.as_bytes()[idx] - b'0') as i64;
                }
            }
            millis = m;
        }
        rest = &after_dot[digits_len..];
    }

    let tz_offset_sec: i64 = if rest.is_empty() || rest.eq_ignore_ascii_case("Z") {
        0
    } else if (rest.starts_with('+') || rest.starts_with('-')) && rest.len() >= 5 {
        let sign: i64 = if rest.starts_with('-') { -1 } else { 1 };
        let tz_body = &rest[1..];
        let (th, tm) = if tz_body.len() >= 5 && tz_body.as_bytes()[2] == b':' {
            (
                tz_body[0..2].parse::<i64>().ok()?,
                tz_body[3..5].parse::<i64>().ok()?,
            )
        } else if tz_body.len() >= 4 {
            (
                tz_body[0..2].parse::<i64>().ok()?,
                tz_body[2..4].parse::<i64>().ok()?,
            )
        } else {
            return None;
        };
        sign * (th * 3600 + tm * 60)
    } else {
        0
    };

    // Howard Hinnant civil-from-days inverse (`days_from_civil`)
    let y = year - if month <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u32;
    let m_adj = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * m_adj + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = (era as i64) * 146_097 + (doe as i64) - 719_468;

    let utc_secs = days * 86_400
        + (hour as i64) * 3600
        + (min as i64) * 60
        + (sec as i64)
        - tz_offset_sec;
    Some(utc_secs * 1000 + millis)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_dirty_prompt_with_xml_and_stack_trace() {
        let dirty = r#"<USER_REQUEST>
Traceback (most recent call last):
  File "D:\app\auth.py", line 88, in refresh
    at Object.openSync (node:fs:581:18)
```python
def broken():
    pass
```
帮我定位为什么 OAuth refresh_token 并发请求会报 401，并加上分布式锁测试
</USER_REQUEST>
<ADDITIONAL_METADATA>
The current local time is: 2026-12-08T21:00:00+08:00.
</ADDITIONAL_METADATA>"#;

        let goal = sanitize_prompt_for_goal(dirty).expect("extracts clean goal");
        assert!(goal.contains("帮我定位为什么 OAuth refresh_token"));
        assert!(!goal.contains("Traceback"));
        assert!(!goal.contains("ADDITIONAL_METADATA"));
        assert!(!goal.contains("def broken"));
    }

    #[test]
    fn trivial_continuations_are_ignored() {
        assert_eq!(sanitize_prompt_for_goal("继续"), None);
        assert_eq!(sanitize_prompt_for_goal("1"), None);
        assert_eq!(sanitize_prompt_for_goal("ok!"), None);
        assert_eq!(sanitize_prompt_for_goal("再试一次。"), None);
    }

    #[test]
    fn secrets_are_scrubbed() {
        let raw = "Use key sk-proj-1234567890abcdefghijkl and Bearer eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9";
        let clean = scrub_secrets(raw);
        assert!(clean.contains("sk-***REDACTED***"));
        assert!(clean.contains("Bearer ***REDACTED***"));
        assert!(!clean.contains("1234567890abcdefghijkl"));
    }

    #[test]
    fn wsl_and_windows_paths_normalize_consistently() {
        assert_eq!(
            normalize_workspace_path(r"d:\Coding\my_project\TrackA\"),
            "D:/Coding/my_project/TrackA"
        );
        assert_eq!(
            normalize_workspace_path("/mnt/d/Coding/my_project/TrackA"),
            "D:/Coding/my_project/TrackA"
        );
        assert_eq!(
            project_name_from_workspace(Some(r"d:\Coding\my_project\TrackA")),
            "TrackA"
        );
    }

    #[test]
    fn english_sentence_starting_with_at_is_not_dropped_as_stack_trace() {
        let prompt = "at startup the authentication middleware throws 500";
        let goal = sanitize_prompt_for_goal(prompt).expect("must preserve real English prompt");
        assert_eq!(goal, prompt);
    }

    #[test]
    fn iso8601_utc_and_offset_timestamps_parse_to_exact_epoch_ms() {
        assert_eq!(parse_iso8601_to_epoch_ms("1970-01-01T00:00:00Z"), Some(0));
        let utc = parse_iso8601_to_epoch_ms("2026-12-09T14:01:26.250Z").unwrap();
        let cst = parse_iso8601_to_epoch_ms("2026-12-09T22:01:26.250+08:00").unwrap();
        assert_eq!(utc, cst);
        assert_eq!(utc % 1000, 250);
    }
}
