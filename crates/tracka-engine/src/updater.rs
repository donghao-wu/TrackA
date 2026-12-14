//! Local-First manual update checker against official TrackA GitHub Releases.
//! Strictly manual on user click (zero background startup network traffic), SSRF-pinned
//! to `api.github.com` with native TLS, system proxy parity, and strict release URL allowlisting.

use crate::llm::{
    build_pinned_http_agent, resolve_and_validate_endpoint, shared_native_tls_connector,
    EndpointMode,
};
use crate::official_quota::http::detect_system_http_proxy;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::Read;
use std::time::Duration;
use tracka_adapters::cleaner::{scrub_secrets, truncate_chars};
use tracka_platform::is_allowed_release_url;

const GITHUB_LATEST_RELEASE_API: &str =
    "https://api.github.com/repos/donghao-wu/TrackA/releases/latest";
const FALLBACK_RELEASES_URL: &str = "https://github.com/donghao-wu/TrackA/releases";
const MAX_RELEASE_RESP_BYTES: u64 = 128 * 1024;
const CONNECT_TIMEOUT_SECS: u64 = 7;
const TOTAL_TIMEOUT_SECS: u64 = 12;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateCheckResult {
    pub current_version: String,
    pub latest_version: Option<String>,
    pub has_update: bool,
    pub release_url: Option<String>,
    pub asset_name: Option<String>,
    pub asset_url: Option<String>,
    pub published_at: Option<String>,
    pub notes_preview: Option<String>,
    pub error: Option<String>,
}

/// Parses a SemVer string (`"v0.5.5"`, `"0.5.5"`, `"0.5.5-rc.1"`) into `(major, minor, patch)`.
pub fn parse_semver(raw: &str) -> Option<(u64, u64, u64)> {
    let trimmed = raw.trim().strip_prefix('v').or_else(|| raw.trim().strip_prefix('V')).unwrap_or(raw.trim());
    let core = trimmed.split(['-', '+']).next()?.trim();
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    Some((major, minor, patch))
}

/// Returns `true` when `candidate` is strictly newer than `current` in SemVer order.
pub fn is_newer_version(current: &str, candidate: &str) -> bool {
    match (parse_semver(current), parse_semver(candidate)) {
        (Some(cur), Some(cand)) => cand > cur,
        _ => false,
    }
}

fn select_platform_asset(
    assets: &[Value],
    is_windows: bool,
    is_macos: bool,
) -> Option<(String, String)> {
    for asset in assets {
        let Some(name) = asset.get("name").and_then(Value::as_str).map(str::trim) else {
            continue;
        };
        let Some(url) = asset
            .get("browser_download_url")
            .and_then(Value::as_str)
            .map(str::trim)
        else {
            continue;
        };
        if !is_allowed_release_url(url) {
            continue;
        }
        let lower = name.to_ascii_lowercase();
        let matched = if is_windows {
            lower.ends_with("-setup.exe") || lower.ends_with(".exe")
        } else if is_macos {
            lower.ends_with(".dmg")
        } else {
            lower.ends_with(".appimage") || lower.ends_with(".deb")
        };
        if matched {
            return Some((name.to_string(), url.to_string()));
        }
    }
    None
}

/// Parses a GitHub `/releases/latest` JSON payload into a safe, allowlisted `UpdateCheckResult`.
pub fn parse_github_release_payload(
    current_version: &str,
    val: &Value,
    is_windows: bool,
    is_macos: bool,
) -> UpdateCheckResult {
    let tag_raw = val
        .get("tag_name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let Some(tag) = tag_raw else {
        return UpdateCheckResult {
            current_version: current_version.to_string(),
            latest_version: None,
            has_update: false,
            release_url: Some(FALLBACK_RELEASES_URL.to_string()),
            asset_name: None,
            asset_url: None,
            published_at: None,
            notes_preview: None,
            error: Some("远端 Release 数据缺少 tag_name 字段".to_string()),
        };
    };

    let clean_latest = tag.trim_start_matches(['v', 'V']).to_string();
    let has_update = is_newer_version(current_version, tag);

    let release_url = val
        .get("html_url")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|u| is_allowed_release_url(u))
        .map(str::to_string)
        .or_else(|| Some(FALLBACK_RELEASES_URL.to_string()));

    let (asset_name, asset_url) = val
        .get("assets")
        .and_then(Value::as_array)
        .and_then(|arr| select_platform_asset(arr, is_windows, is_macos))
        .map(|(n, u)| (Some(n), Some(u)))
        .unwrap_or((None, None));

    let published_at = val
        .get("published_at")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let notes_preview = val
        .get("body")
        .and_then(Value::as_str)
        .map(|b| {
            let concise: Vec<&str> = b
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty() && !l.starts_with('#'))
                .take(4)
                .collect();
            scrub_secrets(&truncate_chars(&concise.join(" · "), 220))
        })
        .filter(|s| !s.is_empty());

    UpdateCheckResult {
        current_version: current_version.to_string(),
        latest_version: Some(clean_latest),
        has_update,
        release_url,
        asset_name,
        asset_url,
        published_at,
        notes_preview,
        error: None,
    }
}

fn build_github_api_agent() -> Result<ureq::Agent, String> {
    if let Some(proxy_url) = detect_system_http_proxy() {
        if let Ok(proxy) = ureq::Proxy::new(&proxy_url) {
            let tls = shared_native_tls_connector()?;
            return Ok(ureq::AgentBuilder::new()
                .tls_connector(tls)
                .proxy(proxy)
                .timeout_connect(Duration::from_secs(CONNECT_TIMEOUT_SECS))
                .timeout(Duration::from_secs(TOTAL_TIMEOUT_SECS))
                .redirects(0)
                .build());
        }
    }
    let (_parsed, addrs) =
        resolve_and_validate_endpoint(GITHUB_LATEST_RELEASE_API, EndpointMode::CloudHttps)?;
    build_pinned_http_agent(addrs)
}

/// Queries the official TrackA GitHub Releases API once on explicit user demand.
pub fn check_latest_github_release(current_version: &str) -> UpdateCheckResult {
    let err_res = |msg: String| UpdateCheckResult {
        current_version: current_version.to_string(),
        latest_version: None,
        has_update: false,
        release_url: Some(FALLBACK_RELEASES_URL.to_string()),
        asset_name: None,
        asset_url: None,
        published_at: None,
        notes_preview: None,
        error: Some(msg),
    };

    let agent = match build_github_api_agent() {
        Ok(a) => a,
        Err(e) => return err_res(format!("初始化更新请求失败: {}", scrub_secrets(&e))),
    };

    let ua = format!("TrackA/{}", current_version.trim());
    let resp = match agent
        .get(GITHUB_LATEST_RELEASE_API)
        .set("User-Agent", &ua)
        .set("Accept", "application/vnd.github+json")
        .call()
    {
        Ok(r) => r,
        Err(ureq::Error::Status(404, _)) => {
            return err_res("远端尚未发布正式 Release（可稍后重试或前往 Releases 页查看）".to_string());
        }
        Err(ureq::Error::Status(403, _)) => {
            return err_res("GitHub API 暂时限流，请稍后再试或直接打开 Releases 页面".to_string());
        }
        Err(ureq::Error::Status(code, _)) => {
            return err_res(format!("GitHub Releases 接口返回 HTTP {code}"));
        }
        Err(ureq::Error::Transport(t)) => {
            let detail = t
                .message()
                .map(|m| format!("{} ({})", t.kind(), scrub_secrets(m)))
                .unwrap_or_else(|| t.kind().to_string());
            return err_res(format!("无法连接 GitHub 检查更新: {detail}"));
        }
    };

    let mut raw = String::new();
    if let Err(e) = resp
        .into_reader()
        .take(MAX_RELEASE_RESP_BYTES)
        .read_to_string(&mut raw)
    {
        return err_res(format!("读取更新响应失败: {e}"));
    }

    match serde_json::from_str::<Value>(&raw) {
        Ok(val) => parse_github_release_payload(
            current_version,
            &val,
            cfg!(windows),
            cfg!(target_os = "macos"),
        ),
        Err(e) => err_res(format!("解析 GitHub Release JSON 失败: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn semver_parsing_and_comparison_work_across_prefixes_and_prereleases() {
        assert_eq!(parse_semver("v0.5.5"), Some((0, 5, 5)));
        assert_eq!(parse_semver("0.10.2-beta.1"), Some((0, 10, 2)));
        assert_eq!(parse_semver("invalid"), None);

        assert!(is_newer_version("0.5.4", "v0.5.5"));
        assert!(is_newer_version("0.5.9", "v0.10.0"));
        assert!(!is_newer_version("0.5.5", "v0.5.5"));
        assert!(!is_newer_version("0.6.0", "v0.5.9"));
    }

    #[test]
    fn parses_github_release_selects_os_asset_and_blocks_untrusted_urls() {
        let payload = json!({
            "tag_name": "v0.5.5",
            "html_url": "https://github.com/donghao-wu/TrackA/releases/tag/v0.5.5",
            "published_at": "2026-12-14T15:00:00Z",
            "body": "## TrackA v0.5.5\n- Add dual-platform auto release pipeline\n- Add manual in-app update check",
            "assets": [
                {
                    "name": "TrackA_0.5.5_x64-setup.exe",
                    "browser_download_url": "https://github.com/donghao-wu/TrackA/releases/download/v0.5.5/TrackA_0.5.5_x64-setup.exe"
                },
                {
                    "name": "TrackA_0.5.5_aarch64.dmg",
                    "browser_download_url": "https://github.com/donghao-wu/TrackA/releases/download/v0.5.5/TrackA_0.5.5_aarch64.dmg"
                },
                {
                    "name": "evil.exe",
                    "browser_download_url": "https://evil.example/evil.exe"
                }
            ]
        });

        let win = parse_github_release_payload("0.5.4", &payload, true, false);
        assert!(win.has_update);
        assert_eq!(win.latest_version.as_deref(), Some("0.5.5"));
        assert_eq!(win.asset_name.as_deref(), Some("TrackA_0.5.5_x64-setup.exe"));
        assert!(win.asset_url.as_deref().unwrap().ends_with("-setup.exe"));

        let mac = parse_github_release_payload("0.5.4", &payload, false, true);
        assert!(mac.has_update);
        assert_eq!(mac.asset_name.as_deref(), Some("TrackA_0.5.5_aarch64.dmg"));
        assert!(mac.asset_url.as_deref().unwrap().ends_with(".dmg"));

        let same = parse_github_release_payload("0.5.5", &payload, true, false);
        assert!(!same.has_update);

        assert!(is_allowed_release_url(
            "https://github.com/donghao-wu/TrackA/releases/tag/v0.5.5"
        ));
        assert!(!is_allowed_release_url("https://evil.example/releases/v0.5.5"));
        assert!(!is_allowed_release_url("javascript:alert(1)"));
        assert!(!is_allowed_release_url(
            "https://github.com/donghao-wu/TrackA/releases/../../../evil"
        ));
    }
}
