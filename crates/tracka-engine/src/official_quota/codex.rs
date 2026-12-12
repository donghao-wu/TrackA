//! Codex CLI official quota fetcher (`chatgpt.com/backend-api/wham/usage`)
//! plus zero-network passive fallback scanning `~/.codex/sessions/**/rollout-*.jsonl`.

use super::http::{discover_candidate_homes, official_http_json};
use serde_json::Value;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;
use tracka_protocol::{AgentKind, OfficialProviderQuota, QuotaWindowBucket};

const CODEX_USAGE_URL: &str = "https://chatgpt.com/backend-api/wham/usage";
const ROLLOUT_TAIL_BYTES: u64 = 64 * 1024;

struct CodexCredentials {
    access_token: String,
    account_id: Option<String>,
}

fn load_codex_credentials() -> Option<CodexCredentials> {
    for home in discover_candidate_homes() {
        let path = home.join(".codex").join("auth.json");
        let Ok(raw) = fs::read_to_string(&path) else {
            continue;
        };
        let Ok(val) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        let tokens = val.get("tokens").unwrap_or(&val);
        let access_token = tokens
            .get("access_token")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let Some(token) = access_token else {
            continue;
        };
        let account_id = tokens
            .get("account_id")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        return Some(CodexCredentials {
            access_token: token,
            account_id,
        });
    }
    None
}

fn format_window_label(secs: Option<i64>, default_label: &str) -> String {
    match secs {
        Some(s) if s >= 25 * 86_400 => "30d 月限".to_string(),
        Some(s) if s >= 6 * 86_400 => "7d 周限".to_string(),
        Some(s) if s >= 86_400 => {
            let days = ((s as f64) / 86_400.0).round() as u32;
            format!("{days}d 窗口")
        }
        Some(s) if s >= 3_600 => {
            let hrs = ((s as f64) / 3600.0).round() as u32;
            format!("{hrs}h 窗口")
        }
        _ => default_label.to_string(),
    }
}

fn parse_wham_window(win: &Value, default_label: &str, now_ms: i64) -> Option<QuotaWindowBucket> {
    let used_pct = win
        .get("used_percent")
        .and_then(|v| v.as_f64())?
        .clamp(0.0, 100.0);
    let limit_secs = win
        .get("limit_window_seconds")
        .or_else(|| win.get("window_minutes").and_then(|_| None))
        .and_then(|v| v.as_i64())
        .or_else(|| {
            win.get("window_minutes")
                .and_then(|v| v.as_i64())
                .map(|m| m * 60)
        });
    let reset_at_ms = win
        .get("reset_at")
        .or_else(|| win.get("resets_at"))
        .and_then(|v| v.as_i64())
        .map(|ts| if ts < 10_000_000_000 { ts * 1000 } else { ts })
        .or_else(|| {
            win.get("reset_after_seconds")
                .and_then(|v| v.as_i64())
                .map(|s| now_ms + s.max(0) * 1000)
        });
    let remaining_ms = reset_at_ms.map(|r| (r - now_ms).max(0) as u64);
    Some(QuotaWindowBucket {
        label: format_window_label(limit_secs, default_label),
        used_pct,
        reset_at_ms,
        remaining_ms,
        detail: None,
    })
}

fn format_plan_label(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "plus" => "Plus".to_string(),
        "pro" => "Pro".to_string(),
        "team" => "Team".to_string(),
        "enterprise" => "Enterprise".to_string(),
        "free" => "Free".to_string(),
        other if !other.is_empty() => other.to_string(),
        _ => String::new(),
    }
}

/// Parses `GET https://chatgpt.com/backend-api/wham/usage` response JSON into `OfficialProviderQuota`.
pub fn parse_codex_wham_usage(val: &Value, now_ms: i64) -> Option<OfficialProviderQuota> {
    let plan_label = val
        .get("plan_type")
        .and_then(|v| v.as_str())
        .map(format_plan_label)
        .filter(|s| !s.is_empty());

    let rl = val.get("rate_limit").or_else(|| val.get("rate_limits"));
    let primary = rl
        .and_then(|r| r.get("primary_window").or_else(|| r.get("primary")))
        .and_then(|w| parse_wham_window(w, "5h 窗口", now_ms));
    let secondary = rl
        .and_then(|r| r.get("secondary_window").or_else(|| r.get("secondary")))
        .and_then(|w| parse_wham_window(w, "7d 周限", now_ms));

    let extra_label = val.get("credits").and_then(|c| {
        if c.get("unlimited").and_then(|v| v.as_bool()) == Some(true) {
            Some("Credits 无限".to_string())
        } else if let Some(bal) = c.get("balance").and_then(|v| {
            v.as_f64()
                .or_else(|| v.as_str().and_then(|s| s.parse::<f64>().ok()))
        }) {
            if bal > 0.0 {
                Some(format!("Credits ${bal:.2}"))
            } else {
                None
            }
        } else {
            None
        }
    });

    if primary.is_none() && secondary.is_none() && extra_label.is_none() {
        return None;
    }

    Some(OfficialProviderQuota {
        agent: AgentKind::CodexCli,
        source: "official_api".to_string(),
        plan_label,
        primary,
        secondary,
        extra_label,
        fetched_at_ms: now_ms,
        stale: false,
        error: None,
    })
}

/// Actively fetches real Codex CLI quota via `chatgpt.com/backend-api/wham/usage`.
pub fn fetch_codex_official_quota(now_ms: i64) -> OfficialProviderQuota {
    let Some(creds) = load_codex_credentials() else {
        // Zero-network fallback: check recent rollout JSONL logs if user logged out or runs API mode
        if let Some(passive) = scan_latest_codex_rollout_rate_limits(now_ms) {
            return passive;
        }
        return OfficialProviderQuota {
            agent: AgentKind::CodexCli,
            source: "unavailable".to_string(),
            plan_label: None,
            primary: None,
            secondary: None,
            extra_label: None,
            fetched_at_ms: now_ms,
            stale: false,
            error: Some("未检测到 ~/.codex/auth.json 登录凭据".to_string()),
        };
    };

    let auth_val = format!("Bearer {}", creds.access_token);
    let mut headers: Vec<(&str, &str)> = vec![
        ("Authorization", auth_val.as_str()),
        ("User-Agent", "codex-cli/0.1"),
    ];
    if let Some(ref acct) = creds.account_id {
        headers.push(("ChatGPT-Account-Id", acct.as_str()));
    }

    match official_http_json("GET", CODEX_USAGE_URL, &headers, None) {
        Ok(json) => match parse_codex_wham_usage(&json, now_ms) {
            Some(q) => q,
            None => OfficialProviderQuota {
                agent: AgentKind::CodexCli,
                source: "unavailable".to_string(),
                plan_label: None,
                primary: None,
                secondary: None,
                extra_label: None,
                fetched_at_ms: now_ms,
                stale: false,
                error: Some("Codex 官方响应缺少配额窗口字段".to_string()),
            },
        },
        Err(err) => {
            if let Some(mut passive) = scan_latest_codex_rollout_rate_limits(now_ms) {
                passive.stale = true;
                passive.error = Some(err.to_user_message());
                return passive;
            }
            OfficialProviderQuota {
                agent: AgentKind::CodexCli,
                source: "unavailable".to_string(),
                plan_label: None,
                primary: None,
                secondary: None,
                extra_label: None,
                fetched_at_ms: now_ms,
                stale: false,
                error: Some(err.to_user_message()),
            }
        }
    }
}

/// Passive zero-network fallback: scans the newest `~/.codex/sessions/**/rollout-*.jsonl` tail
/// for server-emitted `rate_limits` snapshots.
pub fn scan_latest_codex_rollout_rate_limits(now_ms: i64) -> Option<OfficialProviderQuota> {
    let mut newest: Option<(std::time::SystemTime, PathBuf)> = None;
    for home in discover_candidate_homes() {
        let root = home.join(".codex").join("sessions");
        if !root.is_dir() {
            continue;
        }
        collect_newest_jsonl(&root, 4, &mut newest);
    }
    let (_, path) = newest?;
    let mut file = File::open(&path).ok()?;
    let len = file.metadata().ok()?.len();
    if len > ROLLOUT_TAIL_BYTES {
        let _ = file.seek(SeekFrom::Start(len - ROLLOUT_TAIL_BYTES));
    }
    let mut buf = String::new();
    let _ = file.read_to_string(&mut buf);

    for line in buf.lines().rev() {
        if !line.contains("rate_limits") {
            continue;
        }
        let Ok(val) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let rl = val
            .get("payload")
            .and_then(|p| p.get("rate_limits"))
            .or_else(|| val.get("rate_limits"));
        let Some(rl_obj) = rl else {
            continue;
        };
        if rl_obj.is_null() {
            continue;
        }
        let primary = rl_obj
            .get("primary")
            .or_else(|| rl_obj.get("primary_window"))
            .and_then(|w| parse_wham_window(w, "5h 窗口", now_ms));
        let secondary = rl_obj
            .get("secondary")
            .or_else(|| rl_obj.get("secondary_window"))
            .and_then(|w| parse_wham_window(w, "7d 周限", now_ms));
        if primary.is_some() || secondary.is_some() {
            return Some(OfficialProviderQuota {
                agent: AgentKind::CodexCli,
                source: "official_rollout_log".to_string(),
                plan_label: rl_obj
                    .get("plan_type")
                    .and_then(|v| v.as_str())
                    .map(format_plan_label)
                    .filter(|s| !s.is_empty()),
                primary,
                secondary,
                extra_label: None,
                fetched_at_ms: now_ms,
                stale: false,
                error: None,
            });
        }
    }
    None
}

fn collect_newest_jsonl(
    dir: &PathBuf,
    depth: u8,
    newest: &mut Option<(std::time::SystemTime, PathBuf)>,
) {
    if depth == 0 {
        return;
    }
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    for ent in rd.flatten() {
        let p = ent.path();
        if p.is_dir() {
            collect_newest_jsonl(&p, depth - 1, newest);
        } else if p.extension().and_then(|e| e.to_str()) == Some("jsonl") {
            if let Ok(mtime) = ent.metadata().and_then(|m| m.modified()) {
                let replace = newest.as_ref().map(|(prev, _)| mtime > *prev).unwrap_or(true);
                if replace {
                    *newest = Some((mtime, p));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_codex_wham_usage_primary_secondary_and_credits() {
        let now = 1_784_520_000_000i64;
        let sample = json!({
            "plan_type": "pro",
            "rate_limit": {
                "allowed": true,
                "primary_window": {
                    "used_percent": 18.5,
                    "limit_window_seconds": 18000,
                    "reset_at": 1_784_530_000
                },
                "secondary_window": {
                    "used_percent": 42.0,
                    "limit_window_seconds": 604800,
                    "reset_at": 1_785_100_000
                }
            },
            "credits": {
                "has_credits": true,
                "unlimited": false,
                "balance": 14.5
            }
        });
        let parsed = parse_codex_wham_usage(&sample, now).expect("parse codex");
        assert_eq!(parsed.agent, AgentKind::CodexCli);
        assert_eq!(parsed.source, "official_api");
        assert_eq!(parsed.plan_label.as_deref(), Some("Pro"));
        let p = parsed.primary.unwrap();
        assert_eq!(p.label, "5h 窗口");
        assert!((p.used_pct - 18.5).abs() < 0.01);
        assert_eq!(p.reset_at_ms, Some(1_784_530_000_000));
        let s = parsed.secondary.unwrap();
        assert_eq!(s.label, "7d 周限");
        assert!((s.used_pct - 42.0).abs() < 0.01);
        assert_eq!(parsed.extra_label.as_deref(), Some("Credits $14.50"));
    }
}
