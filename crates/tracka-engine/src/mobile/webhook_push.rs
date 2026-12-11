//! Lightweight 1-way mobile push channels for personal WeChat (WxPusher / ServerChan Turbo)
//! and SSRF-hardened custom HTTPS webhooks (v0.5 M3).

use crate::llm::{build_pinned_http_agent, resolve_and_validate_endpoint, EndpointMode};
use crate::settings::AppSettings;
use serde_json::{json, Value};
use std::io::Read;
use tracka_adapters::cleaner::scrub_secrets;
use tracka_platform::{CredentialVault, MOBILE_WEBHOOK_SECRET_SLOT};
use tracka_protocol::now_epoch_ms;

const MAX_WEBHOOK_RESP_BYTES: u64 = 16 * 1024;

#[derive(Debug, Clone)]
pub struct WebhookAlertPayload {
    pub event: String,
    pub title: String,
    pub body_markdown: String,
    pub session_id: Option<String>,
    pub project_name: Option<String>,
    pub status: Option<String>,
    pub risk_level: Option<String>,
}

fn post_json_checked(
    url: &str,
    headers: &[(&str, &str)],
    body: &Value,
) -> Result<String, String> {
    let (_parsed, addrs) = resolve_and_validate_endpoint(url, EndpointMode::CloudHttps)?;
    let agent = build_pinned_http_agent(addrs)?;
    let mut req = agent
        .post(url)
        .set("Content-Type", "application/json")
        .set("User-Agent", "TrackA/0.5");
    for (k, v) in headers {
        req = req.set(k, v);
    }

    let resp = match req.send_json(body.clone()) {
        Ok(r) => r,
        Err(ureq::Error::Status(code, r)) => {
            if (300..400).contains(&code) {
                return Err(format!("已拦截 HTTP {code} 重定向以保护推送密钥"));
            }
            let mut snippet = String::new();
            let _ = r.into_reader().take(512).read_to_string(&mut snippet);
            return Err(format!("推送通道返回 HTTP {code}: {}", scrub_secrets(snippet.trim())));
        }
        Err(ureq::Error::Transport(t)) => {
            let detail = t
                .message()
                .map(|m| format!("{} ({})", t.kind(), scrub_secrets(m)))
                .unwrap_or_else(|| t.kind().to_string());
            return Err(format!("推送网络失败: {detail}"));
        }
    };

    if (300..400).contains(&resp.status()) {
        return Err(format!("已拦截 HTTP {} 重定向", resp.status()));
    }
    let mut raw = String::new();
    let _ = resp
        .into_reader()
        .take(MAX_WEBHOOK_RESP_BYTES)
        .read_to_string(&mut raw);
    Ok(raw)
}

/// Dispatches a secret-scrubbed alert to the configured personal WeChat / custom HTTPS webhook channel.
pub fn send_webhook_alert(
    settings: &AppSettings,
    vault: &dyn CredentialVault,
    payload: &WebhookAlertPayload,
) -> Result<String, String> {
    let kind = settings.mobile_webhook_kind.trim().to_ascii_lowercase();
    if kind.is_empty() || kind == "off" {
        return Err("个人微信 / Webhook 推送通道未开启".to_string());
    }

    let safe_title: String = scrub_secrets(&payload.title).chars().take(120).collect();
    let safe_body: String = scrub_secrets(&payload.body_markdown)
        .chars()
        .take(1600)
        .collect();

    match kind.as_str() {
        "wxpusher" => {
            let uid = settings.mobile_wxpusher_uid.trim();
            if uid.is_empty() {
                return Err("WxPusher 尚未填写接收者 UID（例如 UID_xxx）".to_string());
            }
            let app_token = vault
                .get_api_key(MOBILE_WEBHOOK_SECRET_SLOT)
                .map_err(|e| e.to_string())?
                .unwrap_or_default();
            if app_token.trim().is_empty() {
                return Err("WxPusher 尚未存入 AppToken（请在设置中写入系统凭据库）".to_string());
            }
            let body = json!({
                "appToken": app_token.trim(),
                "content": safe_body,
                "summary": safe_title,
                "contentType": 3,
                "uids": [uid],
            });
            let raw = post_json_checked(
                "https://wxpusher.zjiecode.com/api/send/message",
                &[],
                &body,
            )?;
            if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                let code = v.get("code").and_then(|c| c.as_i64()).unwrap_or(1000);
                if code != 1000 {
                    let msg = v.get("msg").and_then(|m| m.as_str()).unwrap_or("发送失败");
                    return Err(format!("WxPusher 返回错误 ({code}): {}", scrub_secrets(msg)));
                }
            }
            Ok("WxPusher 微信推送已送达".to_string())
        }
        "serverchan" => {
            let sendkey = vault
                .get_api_key(MOBILE_WEBHOOK_SECRET_SLOT)
                .map_err(|e| e.to_string())?
                .unwrap_or_default();
            let key = sendkey.trim();
            if key.is_empty() {
                return Err("Server酱尚未存入 SendKey（请在设置中写入系统凭据库）".to_string());
            }
            if !key
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
            {
                return Err("无效的 Server酱 SendKey 格式".to_string());
            }
            let url = format!("https://sctapi.ftqq.com/{key}.send");
            let body = json!({
                "title": safe_title,
                "desp": safe_body,
            });
            let raw = post_json_checked(&url, &[], &body)?;
            if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                let code = v.get("code").and_then(|c| c.as_i64()).unwrap_or(0);
                if code != 0 {
                    let msg = v
                        .get("message")
                        .and_then(|m| m.as_str())
                        .unwrap_or("发送失败");
                    return Err(format!("Server酱返回错误 ({code}): {}", scrub_secrets(msg)));
                }
            }
            Ok("Server酱微信推送已送达".to_string())
        }
        "custom_webhook" => {
            let url = settings.mobile_custom_webhook_url.trim();
            if url.is_empty() {
                return Err("自定义 HTTPS Webhook 地址为空".to_string());
            }
            let secret_opt = vault
                .get_api_key(MOBILE_WEBHOOK_SECRET_SLOT)
                .map_err(|e| e.to_string())?
                .filter(|s| !s.trim().is_empty());
            let auth_hdr = secret_opt.map(|s| format!("Bearer {}", s.trim()));
            let mut headers: Vec<(&str, &str)> = Vec::new();
            if let Some(ref a) = auth_hdr {
                headers.push(("Authorization", a.as_str()));
            }
            let body = json!({
                "source": "TrackA",
                "event": payload.event,
                "title": safe_title,
                "body": safe_body,
                "session_id": payload.session_id,
                "project_name": payload.project_name,
                "status": payload.status,
                "risk_level": payload.risk_level,
                "timestamp_ms": now_epoch_ms(),
            });
            let _ = post_json_checked(url, &headers, &body)?;
            Ok("自定义 HTTPS Webhook 推送成功".to_string())
        }
        other => Err(format!("未知的推送通道类型: {other}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tracka_platform::MemoryVault;

    #[test]
    fn custom_webhook_blocks_plaintext_and_ssrf_targets() {
        let vault = MemoryVault::new();
        let mut settings = AppSettings::default();
        settings.mobile_webhook_kind = "custom_webhook".to_string();
        settings.mobile_custom_webhook_url = "https://127.0.0.1/hook".to_string();
        let payload = WebhookAlertPayload {
            event: "test".to_string(),
            title: "Test".to_string(),
            body_markdown: "Hello".to_string(),
            session_id: None,
            project_name: None,
            status: None,
            risk_level: None,
        };
        let err = send_webhook_alert(&settings, &vault, &payload).unwrap_err();
        assert!(err.contains("拦截") || err.contains("SSRF"));

        settings.mobile_custom_webhook_url = "http://example.com/hook".to_string();
        let err2 = send_webhook_alert(&settings, &vault, &payload).unwrap_err();
        assert!(err2.contains("https://"));
    }

    #[test]
    fn serverchan_rejects_path_traversal_sendkey() {
        let vault = MemoryVault::new();
        vault
            .set_api_key(MOBILE_WEBHOOK_SECRET_SLOT, "../evil/path")
            .unwrap();
        let mut settings = AppSettings::default();
        settings.mobile_webhook_kind = "serverchan".to_string();
        let payload = WebhookAlertPayload {
            event: "test".to_string(),
            title: "Test".to_string(),
            body_markdown: "Hello".to_string(),
            session_id: None,
            project_name: None,
            status: None,
            risk_level: None,
        };
        let err = send_webhook_alert(&settings, &vault, &payload).unwrap_err();
        assert!(err.contains("SendKey"));
    }
}
