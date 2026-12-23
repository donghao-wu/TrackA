//! Allowlisted HTTPS client and system-proxy helper for Official Quota Sync (v0.5.1).
//! Strictly restricted to hardcoded official provider hosts (zero SSRF, zero redirects, native TLS).

use crate::llm::{
    build_pinned_http_agent, parse_http_url, resolve_and_validate_endpoint,
    shared_native_tls_connector, EndpointMode,
};
use serde_json::Value;
use std::env;
use std::io::Read;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tracka_adapters::cleaner::scrub_secrets;
#[cfg(windows)]
use tracka_adapters::discover_wsl_distros;

const MAX_QUOTA_RESP_BYTES: u64 = 128 * 1024;
const QUOTA_CONNECT_TIMEOUT_SECS: u64 = 7;
const QUOTA_TOTAL_TIMEOUT_SECS: u64 = 12;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Strict host allowlist for official provider quota endpoints.
pub fn is_allowed_official_quota_host(host: &str) -> bool {
    matches!(
        host.trim().to_ascii_lowercase().as_str(),
        "chatgpt.com"
            | "api.anthropic.com"
            | "api2.cursor.sh"
            | "cursor.com"
            | "cloudcode-pa.googleapis.com"
    )
}

/// Normalizes an HTTP proxy string (env var or Windows Internet Settings `ProxyServer`)
/// into a `ureq::Proxy`-compatible `http://...` URL, skipping SOCKS schemes cleanly.
pub fn normalize_http_proxy_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    // Handle Windows multi-protocol ProxyServer strings like `http=127.0.0.1:7897;https=127.0.0.1:7897`
    let candidate = if trimmed.contains('=') {
        let mut https_val = None;
        let mut http_val = None;
        for part in trimmed.split(';') {
            let p = part.trim();
            if let Some((k, v)) = p.split_once('=') {
                let kl = k.trim().to_ascii_lowercase();
                if kl == "https" {
                    https_val = Some(v.trim());
                } else if kl == "http" {
                    http_val = Some(v.trim());
                }
            }
        }
        https_val.or(http_val)?
    } else {
        trimmed
    };

    let lower = candidate.to_ascii_lowercase();
    if lower.starts_with("socks") {
        return None;
    }
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return Some(candidate.to_string());
    }
    if candidate.contains(':') && !candidate.contains(char::is_whitespace) {
        return Some(format!("http://{candidate}"));
    }
    None
}

pub(crate) fn detect_system_http_proxy() -> Option<String> {
    for key in ["HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy"] {
        if let Ok(val) = env::var(key) {
            if let Some(norm) = normalize_http_proxy_url(&val) {
                return Some(norm);
            }
        }
    }

    #[cfg(windows)]
    {
        static WIN_PROXY_CACHE: Mutex<Option<(Instant, Option<String>)>> = Mutex::new(None);
        if let Ok(g) = WIN_PROXY_CACHE.lock() {
            if let Some((ts, ref cached)) = *g {
                if ts.elapsed() < Duration::from_secs(30) {
                    return cached.clone();
                }
            }
        }
        let detected = query_windows_system_http_proxy();
        if let Ok(mut g) = WIN_PROXY_CACHE.lock() {
            *g = Some((Instant::now(), detected.clone()));
        }
        return detected;
    }

    #[cfg(target_os = "macos")]
    {
        static MAC_PROXY_CACHE: Mutex<Option<(Instant, Option<String>)>> = Mutex::new(None);
        if let Ok(g) = MAC_PROXY_CACHE.lock() {
            if let Some((ts, ref cached)) = *g {
                if ts.elapsed() < Duration::from_secs(30) {
                    return cached.clone();
                }
            }
        }
        let detected = query_macos_system_http_proxy();
        if let Ok(mut g) = MAC_PROXY_CACHE.lock() {
            *g = Some((Instant::now(), detected.clone()));
        }
        return detected;
    }

    #[cfg(all(not(windows), not(target_os = "macos")))]
    {
        None
    }
}

/// Parses `/usr/sbin/scutil --proxy` dictionary output on macOS (preferring `HTTPSEnable : 1`
/// + `HTTPSProxy`/`HTTPSPort`, falling back to `HTTPEnable : 1` + `HTTPProxy`/`HTTPPort`).
pub fn parse_macos_scutil_proxy_output(txt: &str) -> Option<String> {
    let mut https_enable = false;
    let mut https_host: Option<&str> = None;
    let mut https_port: Option<u16> = None;
    let mut http_enable = false;
    let mut http_host: Option<&str> = None;
    let mut http_port: Option<u16> = None;

    for line in txt.lines() {
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim();
        if val.is_empty() {
            continue;
        }
        match key {
            "HTTPSEnable" => https_enable = val == "1",
            "HTTPSProxy" => https_host = Some(val),
            "HTTPSPort" => https_port = val.parse::<u16>().ok(),
            "HTTPEnable" => http_enable = val == "1",
            "HTTPProxy" => http_host = Some(val),
            "HTTPPort" => http_port = val.parse::<u16>().ok(),
            _ => {}
        }
    }

    if https_enable {
        if let (Some(h), Some(p)) = (https_host, https_port) {
            if p > 0 {
                if let Some(url) = normalize_http_proxy_url(&format!("{h}:{p}")) {
                    return Some(url);
                }
            }
        }
    }
    if http_enable {
        if let (Some(h), Some(p)) = (http_host, http_port) {
            if p > 0 {
                if let Some(url) = normalize_http_proxy_url(&format!("{h}:{p}")) {
                    return Some(url);
                }
            }
        }
    }
    None
}

#[cfg(target_os = "macos")]
fn query_macos_system_http_proxy() -> Option<String> {
    use std::process::{Command, Stdio};

    let out = Command::new("/usr/sbin/scutil")
        .arg("--proxy")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let txt = String::from_utf8_lossy(&out.stdout);
    parse_macos_scutil_proxy_output(&txt)
}

#[cfg(windows)]
fn query_windows_system_http_proxy() -> Option<String> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};

    let output = Command::new("reg")
        .args([
            "query",
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings",
            "/v",
            "ProxyEnable",
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    let enable_txt = String::from_utf8_lossy(&output.stdout);
    if !enable_txt.contains("0x1") {
        return None;
    }

    let srv_out = Command::new("reg")
        .args([
            "query",
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings",
            "/v",
            "ProxyServer",
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    let srv_txt = String::from_utf8_lossy(&srv_out.stdout);
    for line in srv_txt.lines() {
        let t = line.trim();
        if t.starts_with("ProxyServer") {
            let parts: Vec<&str> = t.split_whitespace().collect();
            if parts.len() >= 3 {
                return normalize_http_proxy_url(parts[2]);
            }
        }
    }
    None
}

fn build_official_agent_for_url(url: &str) -> Result<ureq::Agent, String> {
    let parsed = parse_http_url(url)?;
    if parsed.scheme != "https" {
        return Err("官方额度查询强制要求 https:// 协议".to_string());
    }
    if !is_allowed_official_quota_host(&parsed.host) {
        return Err(format!("拒绝请求非官方允许列表域名: {}", parsed.host));
    }

    if let Some(proxy_url) = detect_system_http_proxy() {
        if let Ok(proxy) = ureq::Proxy::new(&proxy_url) {
            let tls = shared_native_tls_connector()?;
            return Ok(ureq::AgentBuilder::new()
                .tls_connector(tls)
                .proxy(proxy)
                .timeout_connect(Duration::from_secs(QUOTA_CONNECT_TIMEOUT_SECS))
                .timeout(Duration::from_secs(QUOTA_TOTAL_TIMEOUT_SECS))
                .redirects(0)
                .build());
        }
    }

    let (_p, addrs) = resolve_and_validate_endpoint(url, EndpointMode::CloudHttps)?;
    build_pinned_http_agent(addrs)
}

#[derive(Debug)]
pub enum QuotaHttpError {
    Unauthorized(u16),
    RateLimited,
    Status(u16, String),
    Transport(String),
}

impl QuotaHttpError {
    pub fn to_user_message(&self) -> String {
        match self {
            Self::Unauthorized(code) => format!("登录凭据已失效 (HTTP {code})，请先打开对应工具刷新登录"),
            Self::RateLimited => "触发官方接口限流 (HTTP 429)，稍后自动重试".to_string(),
            Self::Status(code, snippet) => {
                if snippet.is_empty() {
                    format!("官方接口返回 HTTP {code}")
                } else {
                    format!("官方接口返回 HTTP {code}: {}", scrub_secrets(snippet))
                }
            }
            Self::Transport(msg) => format!("网络请求失败: {}", scrub_secrets(msg)),
        }
    }
}

pub fn official_http_json(
    method: &str,
    url: &str,
    headers: &[(&str, &str)],
    body: Option<&Value>,
) -> Result<Value, QuotaHttpError> {
    let agent = build_official_agent_for_url(url).map_err(QuotaHttpError::Transport)?;
    let mut req = match method {
        "POST" => agent.post(url),
        _ => agent.get(url),
    }
    .set("Accept", "application/json");
    for (k, v) in headers {
        req = req.set(k, v);
    }

    let resp_res = if let Some(b) = body {
        req.set("Content-Type", "application/json")
            .send_json(b.clone())
    } else {
        req.call()
    };

    let resp = match resp_res {
        Ok(r) => r,
        Err(ureq::Error::Status(code, r)) => {
            if code == 401 || code == 403 {
                return Err(QuotaHttpError::Unauthorized(code));
            }
            if code == 429 {
                return Err(QuotaHttpError::RateLimited);
            }
            let mut snippet = String::new();
            let _ = r.into_reader().take(256).read_to_string(&mut snippet);
            return Err(QuotaHttpError::Status(code, snippet.trim().to_string()));
        }
        Err(ureq::Error::Transport(t)) => {
            let detail = t
                .message()
                .map(|m| format!("{} ({})", t.kind(), scrub_secrets(m)))
                .unwrap_or_else(|| t.kind().to_string());
            return Err(QuotaHttpError::Transport(detail));
        }
    };

    if (300..400).contains(&resp.status()) {
        return Err(QuotaHttpError::Status(
            resp.status(),
            "已拦截重定向以保护本地凭据".to_string(),
        ));
    }

    let mut raw = String::new();
    resp.into_reader()
        .take(MAX_QUOTA_RESP_BYTES)
        .read_to_string(&mut raw)
        .map_err(|e| QuotaHttpError::Transport(e.to_string()))?;

    serde_json::from_str::<Value>(&raw)
        .map_err(|e| QuotaHttpError::Transport(format!("响应 JSON 解析失败: {e}")))
}

/// Discovers native home directory plus WSL2 Linux user homes (on Windows) for credential lookup.
pub fn discover_candidate_homes() -> Vec<PathBuf> {
    let mut homes: Vec<PathBuf> = Vec::new();
    if let Some(h) = env::var_os("USERPROFILE").or_else(|| env::var_os("HOME")) {
        let p = PathBuf::from(h);
        if p.is_dir() {
            homes.push(p);
        }
    }

    #[cfg(windows)]
    {
        for wsl in discover_wsl_distros() {
            let home_root = PathBuf::from(format!(r"\\wsl.localhost\{}\home", wsl.distro));
            let entries = std::fs::read_dir(&home_root).or_else(|_| {
                std::fs::read_dir(format!(r"\\wsl$\{}\home", wsl.distro))
            });
            if let Ok(rd) = entries {
                for ent in rd.flatten() {
                    let p = ent.path();
                    if p.is_dir() && !homes.contains(&p) {
                        homes.push(p);
                    }
                }
            }
        }
    }

    homes
}

/// Pure-Rust base64url decoder for reading non-secret JWT payload claims (e.g. Cursor `sub` user_id).
pub fn base64url_decode(input: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut buf: u32 = 0;
    let mut bits: u8 = 0;
    for b in input.bytes() {
        let val = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'-' | b'+' => 62,
            b'_' | b'/' => 63,
            b'=' | b'\r' | b'\n' | b' ' => continue,
            _ => return None,
        };
        buf = (buf << 6) | (val as u32);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xff) as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_allowlist_and_proxy_normalizer_work_strictly() {
        assert!(is_allowed_official_quota_host("chatgpt.com"));
        assert!(is_allowed_official_quota_host("api.anthropic.com"));
        assert!(is_allowed_official_quota_host("api2.cursor.sh"));
        assert!(is_allowed_official_quota_host("cursor.com"));
        assert!(is_allowed_official_quota_host("cloudcode-pa.googleapis.com"));
        assert!(!is_allowed_official_quota_host("127.0.0.1"));
        assert!(!is_allowed_official_quota_host("evil-chatgpt.com"));

        assert_eq!(
            normalize_http_proxy_url("http://127.0.0.1:7897").as_deref(),
            Some("http://127.0.0.1:7897")
        );
        assert_eq!(
            normalize_http_proxy_url("127.0.0.1:7897").as_deref(),
            Some("http://127.0.0.1:7897")
        );
        assert_eq!(
            normalize_http_proxy_url("http=127.0.0.1:7890;https=127.0.0.1:7897").as_deref(),
            Some("http://127.0.0.1:7897")
        );
        assert!(normalize_http_proxy_url("socks5://127.0.0.1:7891").is_none());

        let scutil_sample = "\
<dictionary> {
  HTTPEnable : 1
  HTTPPort : 7890
  HTTPProxy : 127.0.0.1
  HTTPSEnable : 1
  HTTPSPort : 7897
  HTTPSProxy : 127.0.0.1
}";
        assert_eq!(
            parse_macos_scutil_proxy_output(scutil_sample).as_deref(),
            Some("http://127.0.0.1:7897")
        );
        let scutil_disabled = "<dictionary> {\n  HTTPEnable : 0\n  HTTPSEnable : 0\n}";
        assert_eq!(parse_macos_scutil_proxy_output(scutil_disabled), None);
    }
}
