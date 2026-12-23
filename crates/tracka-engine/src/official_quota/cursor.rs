//! Cursor official quota fetcher:
//! Reads `cursorAuth/accessToken` strictly read-only from Cursor's local `state.vscdb`
//! and queries `api2.cursor.sh/aiserver.v1.DashboardService/GetCurrentPeriodUsage`
//! (with fallback to `cursor.com/api/usage-summary`).

use super::http::{base64url_decode, official_http_json};
use rusqlite::{Connection, OpenFlags};
use serde_json::{json, Value};
use std::env;
use std::path::PathBuf;
use tracka_adapters::cleaner::parse_iso8601_to_epoch_ms;
use tracka_platform::{CredentialVault, CURSOR_SESSION_COOKIE_SLOT};
use tracka_protocol::{AgentKind, OfficialProviderQuota, QuotaWindowBucket};

const CURSOR_PERIOD_USAGE_URL: &str =
    "https://api2.cursor.sh/aiserver.v1.DashboardService/GetCurrentPeriodUsage";
const CURSOR_USAGE_SUMMARY_URL: &str = "https://cursor.com/api/usage-summary";

struct CursorLocalAuth {
    access_token: Option<String>,
    token_encrypted_in_vscdb: bool,
    membership_hint: Option<String>,
}

fn is_plaintext_jwt(raw: &str) -> bool {
    let t = raw.trim();
    t.starts_with("eyJ") && t.matches('.').count() == 2
}

/// Normalizes a user-pasted Cursor `WorkosCursorSessionToken` (e.g. `user_01::eyJ...`,
/// `user_01%3A%3AeyJ...`, `WorkosCursorSessionToken=user_01::eyJ...`, or bare `eyJ...` JWT)
/// into `(jwt, optional_cookie_value)`.
pub fn parse_cursor_session_input(raw: &str) -> Option<(String, Option<String>)> {
    let mut s = raw.trim().trim_matches('"').trim();
    if let Some(rest) = s.strip_prefix("WorkosCursorSessionToken=") {
        s = rest.trim();
    }
    if let Some((uid, tok)) = s
        .split_once("::")
        .or_else(|| s.split_once("%3A%3A"))
        .or_else(|| s.split_once("%3a%3a"))
    {
        let u = uid.trim();
        let t = tok.trim();
        if !u.is_empty() && t.len() >= 16 && !t.chars().any(char::is_whitespace) {
            return Some((t.to_string(), Some(format!("{u}%3A%3A{t}"))));
        }
    }
    if is_plaintext_jwt(s) {
        let cookie = extract_jwt_sub_user_id(s).map(|u| format!("{u}%3A%3A{s}"));
        return Some((s.to_string(), cookie));
    }
    None
}

fn candidate_cursor_vscdb_paths() -> Vec<PathBuf> {
    let mut out = Vec::new();
    #[cfg(windows)]
    {
        if let Some(appdata) = env::var_os("APPDATA") {
            out.push(
                PathBuf::from(appdata)
                    .join("Cursor")
                    .join("User")
                    .join("globalStorage")
                    .join("state.vscdb"),
            );
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(home) = env::var_os("HOME") {
            out.push(
                PathBuf::from(home)
                    .join("Library")
                    .join("Application Support")
                    .join("Cursor")
                    .join("User")
                    .join("globalStorage")
                    .join("state.vscdb"),
            );
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Some(home) = env::var_os("HOME") {
            out.push(
                PathBuf::from(home)
                    .join(".config")
                    .join("Cursor")
                    .join("User")
                    .join("globalStorage")
                    .join("state.vscdb"),
            );
        }
    }
    out
}

fn read_cursor_auth_from_sqlite(path: &PathBuf) -> Option<CursorLocalAuth> {
    if !path.is_file() {
        return None;
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(path, flags).ok()?;
    let _ = conn.busy_timeout(std::time::Duration::from_millis(800));

    let raw_token: Option<String> = conn
        .query_row(
            "SELECT value FROM ItemTable WHERE key = 'cursorAuth/accessToken' LIMIT 1",
            [],
            |r| r.get(0),
        )
        .ok()
        .and_then(|s: String| {
            let t = s.trim().trim_matches('"').to_string();
            if t.is_empty() { None } else { Some(t) }
        });

    let membership_hint: Option<String> = conn
        .query_row(
            "SELECT value FROM ItemTable WHERE key = 'cursorAuth/stripeMembershipType' LIMIT 1",
            [],
            |r| r.get(0),
        )
        .ok()
        .and_then(|s: String| {
            let t = s.trim().trim_matches('"').to_string();
            if t.is_empty() { None } else { Some(t) }
        });

    match raw_token {
        Some(t) if is_plaintext_jwt(&t) => Some(CursorLocalAuth {
            access_token: Some(t),
            token_encrypted_in_vscdb: false,
            membership_hint,
        }),
        Some(_) => Some(CursorLocalAuth {
            access_token: None,
            token_encrypted_in_vscdb: true,
            membership_hint,
        }),
        None => membership_hint.map(|m| CursorLocalAuth {
            access_token: None,
            token_encrypted_in_vscdb: false,
            membership_hint: Some(m),
        }),
    }
}

fn load_cursor_local_auth() -> Option<CursorLocalAuth> {
    for p in candidate_cursor_vscdb_paths() {
        if let Some(auth) = read_cursor_auth_from_sqlite(&p) {
            return Some(auth);
        }
    }
    None
}

/// Extracts the `user_...` identifier from the JWT `sub` claim (e.g. `auth0|user_01XYZ` -> `user_01XYZ`).
pub fn extract_jwt_sub_user_id(jwt: &str) -> Option<String> {
    let mut parts = jwt.split('.');
    let _header = parts.next()?;
    let payload_b64 = parts.next()?;
    let decoded = base64url_decode(payload_b64)?;
    let val: Value = serde_json::from_slice(&decoded).ok()?;
    let sub = val.get("sub")?.as_str()?.trim();
    if sub.is_empty() {
        return None;
    }
    let uid = sub.rsplit('|').next().unwrap_or(sub).trim();
    if uid.is_empty() {
        None
    } else {
        Some(uid.to_string())
    }
}

fn parse_cycle_end_ms(val: &Value) -> Option<i64> {
    let v = val
        .get("billingCycleEnd")
        .or_else(|| val.get("billing_cycle_end"))
        .or_else(|| val.get("startOfMonth"))?;
    if let Some(n) = v.as_i64() {
        return Some(if n < 10_000_000_000 { n * 1000 } else { n });
    }
    if let Some(s) = v.as_str() {
        if let Ok(n) = s.trim().parse::<i64>() {
            return Some(if n < 10_000_000_000 { n * 1000 } else { n });
        }
        return parse_iso8601_to_epoch_ms(s);
    }
    None
}

fn format_cursor_plan(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "pro" => "Pro".to_string(),
        "pro_plus" | "pro+" => "Pro+".to_string(),
        "ultra" => "Ultra".to_string(),
        "business" | "team" => "Team".to_string(),
        "enterprise" => "Enterprise".to_string(),
        "free" | "free_trial" => "Free".to_string(),
        other if !other.is_empty() => other.to_string(),
        _ => String::new(),
    }
}

fn format_cents_or_units(val: f64) -> String {
    // Cursor's `used` / `limit` in individualUsage.plan & planUsage are reported in cents (e.g. 2000 = $20.00, 20000 = $200.00)
    format!("${:.2}", val / 100.0)
}

/// Parses Cursor `GetCurrentPeriodUsage` OR `usage-summary` response JSON.
pub fn parse_cursor_usage(
    val: &Value,
    membership_hint: Option<String>,
    now_ms: i64,
) -> Option<OfficialProviderQuota> {
    let plan_label = val
        .get("membershipType")
        .or_else(|| val.get("membership_type"))
        .and_then(|v| v.as_str())
        .map(format_cursor_plan)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            membership_hint
                .as_deref()
                .map(format_cursor_plan)
                .filter(|s| !s.is_empty())
        });

    let reset_at_ms = parse_cycle_end_ms(val);
    let remaining_ms = reset_at_ms.map(|r| (r - now_ms).max(0) as u64);

    // Format A: `individualUsage.plan` (usage-summary) OR `planUsage` (GetCurrentPeriodUsage)
    let plan_obj = val
        .get("individualUsage")
        .and_then(|iu| iu.get("plan"))
        .or_else(|| val.get("planUsage"));

    let mut primary: Option<QuotaWindowBucket> = None;
    let mut secondary: Option<QuotaWindowBucket> = None;
    let mut extra_label: Option<String> = None;

    if let Some(plan) = plan_obj {
        let used = plan
            .get("used")
            .or_else(|| plan.get("totalSpend"))
            .and_then(|v| v.as_f64());
        let limit = plan.get("limit").and_then(|v| v.as_f64());
        // Prefer real billing spend ratio (`used / limit`) whenever available so the progress bar
        // NEVER contradicts the displayed `$used / $limit` detail (Cursor's `totalPercentUsed` field
        // frequently desyncs/freezes at low values like 3% even when spend is at 60%+).
        let spend_pct = match (used, limit) {
            (Some(u), Some(l)) if l > 0.0 && u >= 0.0 => Some((u / l) * 100.0),
            _ => None,
        };
        let api_total_pct = plan
            .get("totalPercentUsed")
            .or_else(|| plan.get("total_percent_used"))
            .and_then(|v| v.as_f64());
        let pct_opt = spend_pct.or(api_total_pct);
        if let Some(pct) = pct_opt {
            let detail = match (used, limit) {
                (Some(u), Some(l)) if l > 0.0 => {
                    Some(format!("{} / {}", format_cents_or_units(u), format_cents_or_units(l)))
                }
                _ => None,
            };
            primary = Some(QuotaWindowBucket {
                label: "账期额度".to_string(),
                used_pct: pct.clamp(0.0, 100.0),
                reset_at_ms,
                remaining_ms,
                detail,
            });
        }

        // Optional Auto vs API breakdown as secondary when available
        let api_pct = plan.get("apiPercentUsed").and_then(|v| v.as_f64());
        let auto_pct = plan.get("autoPercentUsed").and_then(|v| v.as_f64());
        if let Some(api_p) = api_pct {
            let note = auto_pct.map(|a| format!("Auto {:.0}% · API {:.0}%", a, api_p));
            secondary = Some(QuotaWindowBucket {
                label: "API 池占比".to_string(),
                used_pct: api_p.clamp(0.0, 100.0),
                reset_at_ms,
                remaining_ms,
                detail: note,
            });
        }
    }

    // Optional On-Demand / Spend Limit (`individualUsage.onDemand` or `spendLimitUsage`)
    let od = val
        .get("individualUsage")
        .and_then(|iu| iu.get("onDemand"))
        .or_else(|| val.get("spendLimitUsage"));
    if let Some(od_obj) = od {
        let enabled = od_obj
            .get("enabled")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        let od_used = od_obj
            .get("used")
            .or_else(|| od_obj.get("individualUsed"))
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0);
        let od_limit = od_obj
            .get("limit")
            .or_else(|| od_obj.get("individualLimit"))
            .and_then(|v| v.as_f64());
        if enabled && (od_used > 0.0 || od_limit.unwrap_or(0.0) > 0.0) {
            if let Some(lim) = od_limit.filter(|&l| l > 0.0) {
                extra_label = Some(format!(
                    "按量 {} / {}",
                    format_cents_or_units(od_used),
                    format_cents_or_units(lim)
                ));
            } else if od_used > 0.0 {
                extra_label = Some(format!("按量 {}", format_cents_or_units(od_used)));
            }
        }
    }

    // Legacy Format B: `{ "gpt-4": { "numRequests": 120, "maxRequestUsage": 500 } }`
    if primary.is_none() {
        if let Some(g4) = val.get("gpt-4") {
            let num = g4.get("numRequests").and_then(|v| v.as_f64());
            let max = g4.get("maxRequestUsage").and_then(|v| v.as_f64());
            if let (Some(n), Some(m)) = (num, max) {
                if m > 0.0 {
                    primary = Some(QuotaWindowBucket {
                        label: "快速请求".to_string(),
                        used_pct: ((n / m) * 100.0).clamp(0.0, 100.0),
                        reset_at_ms,
                        remaining_ms,
                        detail: Some(format!("{:.0} / {:.0} req", n, m)),
                    });
                }
            }
        }
    }

    if primary.is_none() && secondary.is_none() && extra_label.is_none() {
        return None;
    }

    Some(OfficialProviderQuota {
        agent: AgentKind::Cursor,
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

/// Actively fetches real Cursor billing-period usage using OS Credential Vault token (preferred)
/// or plaintext local `state.vscdb` JWT when available.
pub fn fetch_cursor_official_quota(
    vault: &dyn CredentialVault,
    now_ms: i64,
) -> OfficialProviderQuota {
    let local_auth = load_cursor_local_auth();
    let membership_hint = local_auth
        .as_ref()
        .and_then(|a| a.membership_hint.clone());
    let plan_hint = membership_hint.as_deref().map(format_cursor_plan);

    // 1. Prefer user-stored WorkosCursorSessionToken / JWT from OS Credential Vault
    let vault_pair = vault
        .get_api_key(CURSOR_SESSION_COOKIE_SLOT)
        .ok()
        .flatten()
        .and_then(|raw| parse_cursor_session_input(&raw));

    // 2. Otherwise fall back to plaintext JWT from local state.vscdb (older Cursor versions)
    let resolved = vault_pair.or_else(|| {
        local_auth
            .as_ref()
            .and_then(|a| a.access_token.as_deref())
            .and_then(parse_cursor_session_input)
    });

    let Some((jwt, cookie_val_opt)) = resolved else {
        let encrypted = local_auth
            .as_ref()
            .map(|a| a.token_encrypted_in_vscdb)
            .unwrap_or(false);
        let msg = if encrypted {
            "新版 Cursor 已加密本地 Token；点击上方「Cursor 凭据」粘贴 WorkosCursorSessionToken（存入系统凭据库）即可同步账期额度"
        } else {
            "未检测到本地 Cursor 可用凭据；点击「Cursor 凭据」填入 WorkosCursorSessionToken 即可同步"
        };
        return OfficialProviderQuota {
            agent: AgentKind::Cursor,
            source: "unavailable".to_string(),
            plan_label: plan_hint,
            primary: None,
            secondary: None,
            extra_label: None,
            fetched_at_ms: now_ms,
            stale: false,
            error: Some(msg.to_string()),
        };
    };

    let bearer = format!("Bearer {jwt}");
    // Strategy 1: Connect-JSON RPC `api2.cursor.sh/aiserver.v1.DashboardService/GetCurrentPeriodUsage`
    let rpc_headers = [
        ("Authorization", bearer.as_str()),
        ("Connect-Protocol-Version", "1"),
        ("User-Agent", "Cursor/1.0"),
    ];
    let first_err = match official_http_json(
        "POST",
        CURSOR_PERIOD_USAGE_URL,
        &rpc_headers,
        Some(&json!({})),
    ) {
        Ok(val) => {
            if let Some(q) = parse_cursor_usage(&val, membership_hint.clone(), now_ms) {
                return q;
            }
            None
        }
        Err(e) => Some(e.to_user_message()),
    };

    // Strategy 2: Web dashboard summary endpoint using `WorkosCursorSessionToken`
    if let Some(cookie_val) = cookie_val_opt {
        let cookie = format!("WorkosCursorSessionToken={cookie_val}");
        let web_headers = [
            ("Cookie", cookie.as_str()),
            (
                "User-Agent",
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36",
            ),
        ];
        match official_http_json("GET", CURSOR_USAGE_SUMMARY_URL, &web_headers, None) {
            Ok(val) => {
                if let Some(q) = parse_cursor_usage(&val, membership_hint.clone(), now_ms) {
                    return q;
                }
            }
            Err(e) => {
                return OfficialProviderQuota {
                    agent: AgentKind::Cursor,
                    source: "unavailable".to_string(),
                    plan_label: plan_hint,
                    primary: None,
                    secondary: None,
                    extra_label: None,
                    fetched_at_ms: now_ms,
                    stale: false,
                    error: Some(e.to_user_message()),
                };
            }
        }
    }

    OfficialProviderQuota {
        agent: AgentKind::Cursor,
        source: "unavailable".to_string(),
        plan_label: plan_hint,
        primary: None,
        secondary: None,
        extra_label: None,
        fetched_at_ms: now_ms,
        stale: false,
        error: Some(first_err.unwrap_or_else(|| "Cursor 响应未包含账期额度字段".to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_user_id_from_jwt_sub_claim() {
        // payload: {"sub":"auth0|user_01ABCDEF"}
        let jwt = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiJhdXRoMHx1c2VyXzAxQUJDREVGIn0.sig";
        assert_eq!(
            extract_jwt_sub_user_id(jwt).as_deref(),
            Some("user_01ABCDEF")
        );
    }

    #[test]
    fn parses_cursor_usage_summary_and_period_usage_payloads() {
        let now = 1_790_000_000_000i64;
        let sample = json!({
            "billingCycleEnd": "2026-11-01T00:00:00.000Z",
            "membershipType": "pro",
            "individualUsage": {
                "plan": {
                    "used": 1516,
                    "limit": 20000,
                    "autoPercentUsed": 3.29,
                    "apiPercentUsed": 0.71,
                    "totalPercentUsed": 7.58
                },
                "onDemand": {
                    "enabled": true,
                    "used": 450,
                    "limit": 5000
                }
            }
        });
        let q = parse_cursor_usage(&sample, None, now).expect("parse cursor");
        assert_eq!(q.agent, AgentKind::Cursor);
        assert_eq!(q.plan_label.as_deref(), Some("Pro"));
        let p = q.primary.unwrap();
        assert!((p.used_pct - 7.58).abs() < 0.01);
        assert_eq!(p.detail.as_deref(), Some("$15.16 / $200.00"));
        assert_eq!(q.extra_label.as_deref(), Some("按量 $4.50 / $50.00"));

        // Desynced/frozen `totalPercentUsed` (3.3%) vs real billing spend (`$41.48 / $70.00` = 59.26%):
        // progress bar MUST match real `$used / $limit` ratio instead of showing contradictory 3%!
        let desynced = json!({
            "billingCycleEnd": "2026-12-31T00:00:00.000Z",
            "membershipType": "pro_plus",
            "individualUsage": {
                "plan": {
                    "used": 4148,
                    "limit": 7000,
                    "autoPercentUsed": 3.0,
                    "apiPercentUsed": 3.0,
                    "totalPercentUsed": 3.305
                }
            }
        });
        let q2 = parse_cursor_usage(&desynced, None, now).expect("parse desynced cursor");
        let p2 = q2.primary.unwrap();
        assert!((p2.used_pct - 59.257).abs() < 0.05, "expected ~59.26%, got {}", p2.used_pct);
        assert_eq!(p2.detail.as_deref(), Some("$41.48 / $70.00"));
    }
}
