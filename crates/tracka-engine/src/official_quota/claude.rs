//! Claude Code official quota fetcher — Dual Channel:
//! 1) Zero-network passive official `rate_limits` capture from Claude Code v2.1.80+ `statusLine` / hook payloads.
//! 2) Active OAuth query (`GET https://api.anthropic.com/api/oauth/usage`) via `~/.claude/.credentials.json`
//!    (native + WSL2) or macOS Keychain `"Claude Code-credentials"`.

use super::http::{discover_candidate_homes, official_http_json};
use serde_json::Value;
use std::fs;
use tracka_adapters::cleaner::parse_iso8601_to_epoch_ms;
use tracka_protocol::{AgentKind, OfficialProviderQuota, QuotaWindowBucket};

const CLAUDE_OAUTH_USAGE_URL: &str = "https://api.anthropic.com/api/oauth/usage";

fn parse_reset_timestamp_ms(val: &Value) -> Option<i64> {
    if let Some(n) = val.as_i64() {
        return Some(if n < 10_000_000_000 { n * 1000 } else { n });
    }
    if let Some(f) = val.as_f64() {
        let n = f.round() as i64;
        return Some(if n < 10_000_000_000 { n * 1000 } else { n });
    }
    val.as_str().and_then(parse_iso8601_to_epoch_ms)
}

fn parse_claude_bucket(
    obj: &Value,
    label: &str,
    now_ms: i64,
    detail: Option<String>,
) -> Option<QuotaWindowBucket> {
    if obj.is_null() {
        return None;
    }
    let used_pct = obj
        .get("utilization")
        .or_else(|| obj.get("used_percentage"))
        .and_then(|v| v.as_f64())?
        .clamp(0.0, 100.0);
    let reset_at_ms = obj
        .get("resets_at")
        .or_else(|| obj.get("reset_at"))
        .and_then(parse_reset_timestamp_ms);
    let remaining_ms = reset_at_ms.map(|r| (r - now_ms).max(0) as u64);
    Some(QuotaWindowBucket {
        label: label.to_string(),
        used_pct,
        reset_at_ms,
        remaining_ms,
        detail,
    })
}

/// Parses Claude Code v2.1.80+ `statusLine` or hook stdin JSON containing `rate_limits`.
pub fn parse_claude_statusline_rate_limits(
    payload: &Value,
    now_ms: i64,
) -> Option<OfficialProviderQuota> {
    let rl = payload.get("rate_limits")?;
    if !rl.is_object() {
        return None;
    }
    let primary = rl
        .get("five_hour")
        .and_then(|w| parse_claude_bucket(w, "5h 窗口", now_ms, None));
    let secondary = rl
        .get("seven_day")
        .and_then(|w| parse_claude_bucket(w, "7d 周限", now_ms, None));
    if primary.is_none() && secondary.is_none() {
        return None;
    }
    Some(OfficialProviderQuota {
        agent: AgentKind::ClaudeCode,
        source: "official_statusline".to_string(),
        plan_label: Some("Claude Sub".to_string()),
        primary,
        secondary,
        extra_label: None,
        fetched_at_ms: now_ms,
        stale: false,
        error: None,
    })
}

/// Parses `GET https://api.anthropic.com/api/oauth/usage` response JSON.
pub fn parse_claude_oauth_usage(
    val: &Value,
    plan_hint: Option<String>,
    now_ms: i64,
) -> Option<OfficialProviderQuota> {
    let primary = val
        .get("five_hour")
        .and_then(|w| parse_claude_bucket(w, "5h 窗口", now_ms, None));

    let mut sec_notes: Vec<String> = Vec::new();
    if let Some(opus_u) = val
        .get("seven_day_opus")
        .and_then(|o| o.get("utilization"))
        .and_then(|v| v.as_f64())
    {
        sec_notes.push(format!("Opus {:.0}%", opus_u));
    }
    if let Some(sonnet_u) = val
        .get("seven_day_sonnet")
        .and_then(|o| o.get("utilization"))
        .and_then(|v| v.as_f64())
    {
        sec_notes.push(format!("Sonnet {:.0}%", sonnet_u));
    }
    let sec_detail = if sec_notes.is_empty() {
        None
    } else {
        Some(sec_notes.join(" · "))
    };
    let secondary = val
        .get("seven_day")
        .and_then(|w| parse_claude_bucket(w, "7d 周限", now_ms, sec_detail));

    let extra_label = val.get("extra_usage").and_then(|ex| {
        if ex.get("is_enabled").and_then(|v| v.as_bool()) != Some(true) {
            return None;
        }
        let used = ex.get("used_credits").and_then(|v| v.as_f64());
        let limit = ex.get("monthly_limit").and_then(|v| v.as_f64());
        match (used, limit) {
            (Some(u), Some(l)) if l > 0.0 => {
                // Anthropic returns cents when > 100 or dollars depending on version; format cleanly
                Some(format!("超额 {:.2} / {:.2}", u / 100.0, l / 100.0))
            }
            _ => Some("超额计费已开启".to_string()),
        }
    });

    if primary.is_none() && secondary.is_none() && extra_label.is_none() {
        return None;
    }

    Some(OfficialProviderQuota {
        agent: AgentKind::ClaudeCode,
        source: "official_api".to_string(),
        plan_label: plan_hint.or_else(|| Some("Claude Sub".to_string())),
        primary,
        secondary,
        extra_label,
        fetched_at_ms: now_ms,
        stale: false,
        error: None,
    })
}

fn extract_claude_token_from_json(raw: &str) -> Option<(String, Option<String>)> {
    let val: Value = serde_json::from_str(raw).ok()?;
    let oauth = val.get("claudeAiOauth").unwrap_or(&val);
    let token = oauth
        .get("accessToken")
        .or_else(|| oauth.get("access_token"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_string();
    let tier = oauth
        .get("subscriptionType")
        .or_else(|| oauth.get("rateLimitTier"))
        .and_then(|v| v.as_str())
        .map(|s| {
            let l = s.to_ascii_lowercase();
            if l.contains("max") {
                "Max".to_string()
            } else if l.contains("pro") {
                "Pro".to_string()
            } else if l.contains("team") {
                "Team".to_string()
            } else {
                s.to_string()
            }
        });
    Some((token, tier))
}

fn load_claude_oauth_credentials() -> Option<(String, Option<String>)> {
    for home in discover_candidate_homes() {
        let path = home.join(".claude").join(".credentials.json");
        if let Ok(raw) = fs::read_to_string(&path) {
            if let Some(creds) = extract_claude_token_from_json(&raw) {
                return Some(creds);
            }
        }
    }

    #[cfg(target_os = "macos")]
    {
        use std::process::{Command, Stdio};
        if let Ok(out) = Command::new("/usr/bin/security")
            .args([
                "find-generic-password",
                "-s",
                "Claude Code-credentials",
                "-w",
            ])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
        {
            if out.status.success() {
                let raw = String::from_utf8_lossy(&out.stdout);
                if let Some(creds) = extract_claude_token_from_json(raw.trim()) {
                    return Some(creds);
                }
            }
        }
    }

    None
}

/// Actively fetches real Claude Code OAuth usage via `api.anthropic.com/api/oauth/usage`.
pub fn fetch_claude_official_quota(now_ms: i64) -> OfficialProviderQuota {
    let Some((token, plan_hint)) = load_claude_oauth_credentials() else {
        return OfficialProviderQuota {
            agent: AgentKind::ClaudeCode,
            source: "unavailable".to_string(),
            plan_label: None,
            primary: None,
            secondary: None,
            extra_label: None,
            fetched_at_ms: now_ms,
            stale: false,
            error: Some("未检测到 Claude OAuth 订阅凭据（第三方 API Key 模式无 5h 订阅窗）".to_string()),
        };
    };

    let auth_val = format!("Bearer {token}");
    let headers = [
        ("Authorization", auth_val.as_str()),
        ("anthropic-beta", "oauth-2025-04-20"),
        ("User-Agent", "claude-code/2.1.80"),
    ];
    match official_http_json("GET", CLAUDE_OAUTH_USAGE_URL, &headers, None) {
        Ok(json) => match parse_claude_oauth_usage(&json, plan_hint, now_ms) {
            Some(q) => q,
            None => OfficialProviderQuota {
                agent: AgentKind::ClaudeCode,
                source: "unavailable".to_string(),
                plan_label: None,
                primary: None,
                secondary: None,
                extra_label: None,
                fetched_at_ms: now_ms,
                stale: false,
                error: Some("Claude 官方响应未包含配额窗口数据".to_string()),
            },
        },
        Err(err) => OfficialProviderQuota {
            agent: AgentKind::ClaudeCode,
            source: "unavailable".to_string(),
            plan_label: plan_hint,
            primary: None,
            secondary: None,
            extra_label: None,
            fetched_at_ms: now_ms,
            stale: false,
            error: Some(err.to_user_message()),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_claude_oauth_usage_and_statusline_payloads() {
        let now = 1_775_890_000_000i64;
        let api_json = json!({
            "five_hour": {
                "utilization": 33.0,
                "resets_at": "2026-04-11T07:00:00+00:00"
            },
            "seven_day": {
                "utilization": 13.0,
                "resets_at": "2026-04-17T00:59:59+00:00"
            },
            "seven_day_sonnet": {
                "utilization": 4.0
            },
            "extra_usage": {
                "is_enabled": true,
                "used_credits": 250.0,
                "monthly_limit": 5000.0
            }
        });
        let q = parse_claude_oauth_usage(&api_json, Some("Max".into()), now).expect("parse api");
        assert_eq!(q.source, "official_api");
        assert_eq!(q.plan_label.as_deref(), Some("Max"));
        assert!((q.primary.as_ref().unwrap().used_pct - 33.0).abs() < 0.01);
        assert!(q.primary.as_ref().unwrap().reset_at_ms.is_some());
        assert_eq!(
            q.secondary.as_ref().unwrap().detail.as_deref(),
            Some("Sonnet 4%")
        );
        assert!(q.extra_label.unwrap().contains("2.50"));

        let sl_json = json!({
            "rate_limits": {
                "five_hour": { "used_percentage": 42.3, "resets_at": 1774036800 },
                "seven_day": { "used_percentage": 85.7, "resets_at": 1774580400 }
            }
        });
        let sl = parse_claude_statusline_rate_limits(&sl_json, now).expect("parse statusline");
        assert_eq!(sl.source, "official_statusline");
        assert!((sl.primary.unwrap().used_pct - 42.3).abs() < 0.01);
        assert!((sl.secondary.unwrap().used_pct - 85.7).abs() < 0.01);
    }
}
