//! Gemini CLI official quota fetcher:
//! Reads `~/.gemini/oauth_creds.json` (native + WSL2) and queries Google Code Assist
//! `loadCodeAssist` + `retrieveUserQuota` for per-model remaining fractions and reset times.

use super::http::{discover_candidate_homes, official_http_json};
use serde_json::{json, Value};
use std::fs;
use tracka_adapters::cleaner::parse_iso8601_to_epoch_ms;
use tracka_protocol::{AgentKind, OfficialProviderQuota, QuotaWindowBucket};

const GEMINI_LOAD_ASSIST_URL: &str =
    "https://cloudcode-pa.googleapis.com/v1internal:loadCodeAssist";
const GEMINI_RETRIEVE_QUOTA_URL: &str =
    "https://cloudcode-pa.googleapis.com/v1internal:retrieveUserQuota";

struct GeminiOAuthCreds {
    access_token: String,
    expiry_date_ms: Option<i64>,
}

fn load_gemini_oauth_creds() -> Option<GeminiOAuthCreds> {
    for home in discover_candidate_homes() {
        let path = home.join(".gemini").join("oauth_creds.json");
        let Ok(raw) = fs::read_to_string(&path) else {
            continue;
        };
        let Ok(val) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        let token = val
            .get("access_token")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let Some(access_token) = token else {
            continue;
        };
        let expiry_date_ms = val.get("expiry_date").and_then(|v| v.as_i64());
        return Some(GeminiOAuthCreds {
            access_token,
            expiry_date_ms,
        });
    }
    None
}

fn short_gemini_model_label(model_id: &str) -> String {
    let lower = model_id.to_ascii_lowercase();
    if lower.contains("pro") {
        "Pro 池".to_string()
    } else if lower.contains("flash") {
        "Flash 池".to_string()
    } else {
        model_id.chars().take(18).collect()
    }
}

/// Parses `POST https://cloudcode-pa.googleapis.com/v1internal:retrieveUserQuota` JSON response.
pub fn parse_gemini_user_quota(
    val: &Value,
    plan_label: Option<String>,
    now_ms: i64,
) -> Option<OfficialProviderQuota> {
    let buckets = val.get("buckets").and_then(|v| v.as_array())?;
    if buckets.is_empty() {
        return None;
    }

    let mut pro_worst: Option<QuotaWindowBucket> = None;
    let mut flash_worst: Option<QuotaWindowBucket> = None;
    let mut others: Vec<QuotaWindowBucket> = Vec::new();

    for b in buckets {
        let Some(model_id) = b.get("modelId").and_then(|v| v.as_str()) else {
            continue;
        };
        let Some(rem_frac) = b.get("remainingFraction").and_then(|v| v.as_f64()) else {
            continue;
        };
        let used_pct = ((1.0 - rem_frac.clamp(0.0, 1.0)) * 100.0).clamp(0.0, 100.0);
        let reset_at_ms = b
            .get("resetTime")
            .and_then(|v| v.as_str())
            .and_then(parse_iso8601_to_epoch_ms);
        let remaining_ms = reset_at_ms.map(|r| (r - now_ms).max(0) as u64);
        let bucket = QuotaWindowBucket {
            label: short_gemini_model_label(model_id),
            used_pct,
            reset_at_ms,
            remaining_ms,
            detail: Some(model_id.to_string()),
        };

        let lower = model_id.to_ascii_lowercase();
        if lower.contains("pro") {
            if pro_worst
                .as_ref()
                .map(|cur| bucket.used_pct > cur.used_pct)
                .unwrap_or(true)
            {
                pro_worst = Some(bucket);
            }
        } else if lower.contains("flash") {
            if flash_worst
                .as_ref()
                .map(|cur| bucket.used_pct > cur.used_pct)
                .unwrap_or(true)
            {
                flash_worst = Some(bucket);
            }
        } else {
            others.push(bucket);
        }
    }

    let primary = pro_worst.or_else(|| others.first().cloned());
    let secondary = flash_worst.or_else(|| others.get(1).cloned());
    if primary.is_none() && secondary.is_none() {
        return None;
    }

    Some(OfficialProviderQuota {
        agent: AgentKind::GeminiCli,
        source: "official_api".to_string(),
        plan_label: plan_label.or_else(|| Some("Code Assist".to_string())),
        primary,
        secondary,
        extra_label: None,
        fetched_at_ms: now_ms,
        stale: false,
        error: None,
    })
}

/// Actively fetches real Gemini CLI user quota via Google Cloud Code Assist endpoints.
pub fn fetch_gemini_official_quota(now_ms: i64) -> OfficialProviderQuota {
    let Some(creds) = load_gemini_oauth_creds() else {
        return OfficialProviderQuota {
            agent: AgentKind::GeminiCli,
            source: "unavailable".to_string(),
            plan_label: None,
            primary: None,
            secondary: None,
            extra_label: None,
            fetched_at_ms: now_ms,
            stale: false,
            error: Some("未检测到 ~/.gemini/oauth_creds.json（仅 OAuth 登录模式有官方额度池）".to_string()),
        };
    };

    if let Some(exp) = creds.expiry_date_ms {
        if exp > 0 && exp < now_ms {
            return OfficialProviderQuota {
                agent: AgentKind::GeminiCli,
                source: "unavailable".to_string(),
                plan_label: None,
                primary: None,
                secondary: None,
                extra_label: None,
                fetched_at_ms: now_ms,
                stale: false,
                error: Some("Gemini OAuth Token 已过期，请运行一次 gemini 命令自动续期".to_string()),
            };
        }
    }

    let auth = format!("Bearer {}", creds.access_token);
    let headers = [
        ("Authorization", auth.as_str()),
        ("User-Agent", "gemini-cli/0.1"),
    ];

    let mut project_id: Option<String> = None;
    let mut plan_label: Option<String> = None;
    let load_body = json!({
        "metadata": {
            "ideType": "GEMINI_CLI",
            "pluginType": "GEMINI"
        }
    });
    if let Ok(assist) = official_http_json("POST", GEMINI_LOAD_ASSIST_URL, &headers, Some(&load_body))
    {
        project_id = assist
            .get("cloudaicompanionProject")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        plan_label = assist
            .get("currentTier")
            .and_then(|t| t.get("name").or_else(|| t.get("id")))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
    }

    let quota_body = match project_id {
        Some(ref proj) => json!({ "project": proj }),
        None => json!({}),
    };
    match official_http_json("POST", GEMINI_RETRIEVE_QUOTA_URL, &headers, Some(&quota_body)) {
        Ok(json) => match parse_gemini_user_quota(&json, plan_label, now_ms) {
            Some(q) => q,
            None => OfficialProviderQuota {
                agent: AgentKind::GeminiCli,
                source: "unavailable".to_string(),
                plan_label: None,
                primary: None,
                secondary: None,
                extra_label: None,
                fetched_at_ms: now_ms,
                stale: false,
                error: Some("Gemini 官方响应未包含额度分桶数据".to_string()),
            },
        },
        Err(err) => OfficialProviderQuota {
            agent: AgentKind::GeminiCli,
            source: "unavailable".to_string(),
            plan_label,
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

    #[test]
    fn parses_gemini_retrieve_user_quota_buckets() {
        let now = 1_792_000_000_000i64;
        let sample = json!({
            "buckets": [
                {
                    "modelId": "gemini-2.5-pro",
                    "remainingFraction": 0.72,
                    "resetTime": "2026-10-25T12:00:00Z"
                },
                {
                    "modelId": "gemini-2.5-flash",
                    "remainingFraction": 0.94,
                    "resetTime": "2026-10-25T16:00:00Z"
                }
            ]
        });
        let q = parse_gemini_user_quota(&sample, Some("Standard".into()), now).expect("parse");
        assert_eq!(q.agent, AgentKind::GeminiCli);
        assert_eq!(q.plan_label.as_deref(), Some("Standard"));
        let p = q.primary.unwrap();
        assert_eq!(p.label, "Pro 池");
        assert!((p.used_pct - 28.0).abs() < 0.01);
        let s = q.secondary.unwrap();
        assert_eq!(s.label, "Flash 池");
        assert!((s.used_pct - 6.0).abs() < 0.01);
    }
}
