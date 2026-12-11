//! Official Feishu/Lark WebSocket long-connection protocol & Interactive Card REST client (v0.5 M3).
//! Zero public IP required: initiates outbound `POST /callback/ws/endpoint` + `wss://` `pbbp2` stream.

use super::feishu_proto::{
    FrameChunkAssembler, Pbbp2Frame, FRAME_METHOD_CONTROL, FRAME_METHOD_DATA, HEADER_BIZ_RT,
    HEADER_MESSAGE_ID, HEADER_SEQ, HEADER_SUM, HEADER_TYPE,
};
use super::wss_client::{WsMessage, WssClient};
use crate::llm::{build_pinned_http_agent, resolve_and_validate_endpoint, EndpointMode};
use serde_json::{json, Value};
use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tracka_adapters::cleaner::scrub_secrets;
use tracka_protocol::CommandRiskLevel;

const MAX_FEISHU_RESP_BYTES: u64 = 64 * 1024;

pub fn feishu_api_origin(domain: &str) -> &'static str {
    if domain.eq_ignore_ascii_case("lark") {
        "https://open.larksuite.com"
    } else {
        "https://open.feishu.cn"
    }
}

pub fn is_allowed_feishu_host(host: &str) -> bool {
    let h = host.trim().to_ascii_lowercase();
    h == "open.feishu.cn"
        || h.ends_with(".feishu.cn")
        || h == "open.larksuite.com"
        || h.ends_with(".larksuite.com")
}

#[derive(Debug, Clone)]
pub struct FeishuWsEndpoint {
    pub url: String,
    pub service_id: i32,
    pub ping_interval_secs: u64,
}

#[derive(Debug, Clone)]
pub enum FeishuInboundEvent {
    /// Incoming direct/group text message (`im.message.receive_v1`)
    TextMessage {
        message_id: String,
        parent_id: Option<String>,
        chat_id: String,
        sender_open_id: String,
        text: String,
    },
    /// Interactive card button click (`card.action.trigger`)
    CardAction {
        open_message_id: String,
        open_chat_id: Option<String>,
        operator_open_id: String,
        action_value: Value,
    },
}

/// Thread-safe cached `tenant_access_token` with automatic 5-minute pre-expiry refresh.
#[derive(Default)]
pub struct FeishuTokenCache {
    inner: Mutex<Option<(String, String, Instant)>>,
}

impl FeishuTokenCache {
    pub fn clear(&self) {
        if let Ok(mut g) = self.inner.lock() {
            *g = None;
        }
    }

    pub fn get_token(
        &self,
        domain: &str,
        app_id: &str,
        app_secret: &str,
    ) -> Result<String, String> {
        let cache_key = format!("{domain}:{app_id}");
        if let Ok(g) = self.inner.lock() {
            if let Some((ref k, ref tok, exp)) = *g {
                if k == &cache_key && Instant::now() < exp {
                    return Ok(tok.clone());
                }
            }
        }

        let origin = feishu_api_origin(domain);
        let url = format!("{origin}/open-apis/auth/v3/tenant_access_token/internal");
        let resp = feishu_http_json(
            "POST",
            &url,
            None,
            &json!({
                "app_id": app_id.trim(),
                "app_secret": app_secret.trim(),
            }),
        )?;
        let code = resp.get("code").and_then(|c| c.as_i64()).unwrap_or(-1);
        if code != 0 {
            let msg = resp.get("msg").and_then(|m| m.as_str()).unwrap_or("鉴权失败");
            return Err(format!("飞书获取 tenant_access_token 失败 ({code}): {msg}"));
        }
        let token = resp
            .get("tenant_access_token")
            .and_then(|t| t.as_str())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "飞书未返回 tenant_access_token".to_string())?
            .to_string();
        let expire_secs = resp
            .get("expire")
            .and_then(|e| e.as_u64())
            .unwrap_or(7200)
            .saturating_sub(300)
            .max(60);
        if let Ok(mut g) = self.inner.lock() {
            *g = Some((
                cache_key,
                token.clone(),
                Instant::now() + Duration::from_secs(expire_secs),
            ));
        }
        Ok(token)
    }
}

fn feishu_http_json(
    method: &str,
    url: &str,
    bearer_token: Option<&str>,
    body: &Value,
) -> Result<Value, String> {
    let (parsed, addrs) = resolve_and_validate_endpoint(url, EndpointMode::CloudHttps)?;
    if !is_allowed_feishu_host(&parsed.host) {
        return Err(format!("拒绝请求非飞书官方域名: {}", parsed.host));
    }
    let agent = build_pinned_http_agent(addrs)?;
    let mut req = match method {
        "PATCH" => agent.request("PATCH", url),
        _ => agent.post(url),
    }
    .set("Content-Type", "application/json; charset=utf-8")
    .set("User-Agent", "TrackA/0.5");
    if let Some(tok) = bearer_token {
        req = req.set("Authorization", &format!("Bearer {tok}"));
    }

    let resp = match req.send_json(body.clone()) {
        Ok(r) => r,
        Err(ureq::Error::Status(code, r)) => {
            let mut snippet = String::new();
            let _ = r.into_reader().take(512).read_to_string(&mut snippet);
            return Err(format!(
                "飞书接口返回 HTTP {code}: {}",
                scrub_secrets(snippet.trim())
            ));
        }
        Err(ureq::Error::Transport(t)) => {
            let detail = t
                .message()
                .map(|m| format!("{} ({})", t.kind(), scrub_secrets(m)))
                .unwrap_or_else(|| t.kind().to_string());
            return Err(format!("飞书网络请求失败: {detail}"));
        }
    };

    let mut raw = String::new();
    resp.into_reader()
        .take(MAX_FEISHU_RESP_BYTES)
        .read_to_string(&mut raw)
        .map_err(|e| format!("读取飞书响应失败: {e}"))?;
    serde_json::from_str::<Value>(&raw).map_err(|e| format!("解析飞书 JSON 失败: {e}"))
}

/// Calls `POST /callback/ws/endpoint` to negotiate a live Feishu WebSocket URL and heartbeat config.
pub fn fetch_ws_endpoint(
    domain: &str,
    app_id: &str,
    app_secret: &str,
) -> Result<FeishuWsEndpoint, String> {
    let origin = feishu_api_origin(domain);
    let url = format!("{origin}/callback/ws/endpoint");
    let resp = feishu_http_json(
        "POST",
        &url,
        None,
        &json!({
            "AppID": app_id.trim(),
            "AppSecret": app_secret.trim(),
        }),
    )?;
    let code = resp.get("code").and_then(|c| c.as_i64()).unwrap_or(-1);
    if code != 0 {
        let msg = resp
            .get("msg")
            .and_then(|m| m.as_str())
            .unwrap_or("协商长连接失败");
        return Err(format!("飞书长连接协商失败 ({code}): {msg}"));
    }
    let data = resp
        .get("data")
        .ok_or_else(|| "飞书长连接协商响应缺少 data 字段".to_string())?;
    let ws_url = data
        .get("URL")
        .and_then(|u| u.as_str())
        .filter(|s| s.starts_with("wss://"))
        .ok_or_else(|| "飞书未返回有效的 wss:// 长连接地址".to_string())?
        .to_string();
    let ping_interval_secs = data
        .get("ClientConfig")
        .and_then(|c| c.get("PingInterval"))
        .and_then(|p| p.as_u64())
        .unwrap_or(90)
        .clamp(15, 240);
    let service_id = extract_query_param(&ws_url, "service_id")
        .and_then(|s| s.parse::<i32>().ok())
        .unwrap_or(0);
    Ok(FeishuWsEndpoint {
        url: ws_url,
        service_id,
        ping_interval_secs,
    })
}

fn extract_query_param<'a>(url: &'a str, key: &str) -> Option<&'a str> {
    let (_, query) = url.split_once('?')?;
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if k == key {
                return Some(v);
            }
        }
    }
    None
}

pub fn send_text_message(
    domain: &str,
    token: &str,
    receive_id_type: &str,
    receive_id: &str,
    text: &str,
) -> Result<String, String> {
    let origin = feishu_api_origin(domain);
    let url = format!("{origin}/open-apis/im/v1/messages?receive_id_type={receive_id_type}");
    let safe_text: String = scrub_secrets(text).chars().take(3200).collect();
    let content = json!({ "text": safe_text }).to_string();
    let resp = feishu_http_json(
        "POST",
        &url,
        Some(token),
        &json!({
            "receive_id": receive_id,
            "msg_type": "text",
            "content": content,
        }),
    )?;
    let code = resp.get("code").and_then(|c| c.as_i64()).unwrap_or(-1);
    if code != 0 {
        let msg = resp.get("msg").and_then(|m| m.as_str()).unwrap_or("发送失败");
        return Err(format!("飞书发消息失败 ({code}): {msg}"));
    }
    Ok(resp
        .get("data")
        .and_then(|d| d.get("message_id"))
        .and_then(|id| id.as_str())
        .unwrap_or("")
        .to_string())
}

pub fn send_interactive_card(
    domain: &str,
    token: &str,
    receive_id_type: &str,
    receive_id: &str,
    card_json: &Value,
) -> Result<String, String> {
    let origin = feishu_api_origin(domain);
    let url = format!("{origin}/open-apis/im/v1/messages?receive_id_type={receive_id_type}");
    let resp = feishu_http_json(
        "POST",
        &url,
        Some(token),
        &json!({
            "receive_id": receive_id,
            "msg_type": "interactive",
            "content": card_json.to_string(),
        }),
    )?;
    let code = resp.get("code").and_then(|c| c.as_i64()).unwrap_or(-1);
    if code != 0 {
        let msg = resp.get("msg").and_then(|m| m.as_str()).unwrap_or("发送失败");
        return Err(format!("飞书发卡片失败 ({code}): {msg}"));
    }
    Ok(resp
        .get("data")
        .and_then(|d| d.get("message_id"))
        .and_then(|id| id.as_str())
        .unwrap_or("")
        .to_string())
}

pub fn patch_interactive_card(
    domain: &str,
    token: &str,
    message_id: &str,
    card_json: &Value,
) -> Result<(), String> {
    if message_id.trim().is_empty() {
        return Ok(());
    }
    let origin = feishu_api_origin(domain);
    let url = format!("{origin}/open-apis/im/v1/messages/{message_id}");
    let resp = feishu_http_json(
        "PATCH",
        &url,
        Some(token),
        &json!({ "content": card_json.to_string() }),
    )?;
    let code = resp.get("code").and_then(|c| c.as_i64()).unwrap_or(-1);
    if code != 0 {
        let msg = resp.get("msg").and_then(|m| m.as_str()).unwrap_or("更新卡片失败");
        return Err(format!("飞书更新卡片失败 ({code}): {msg}"));
    }
    Ok(())
}

/// Builds a clean, zero-emoji Feishu Interactive Card for session alerts & remote approvals.
/// High-risk approval buttons attach Feishu's native `confirm` modal dialog to prevent accidental taps.
#[allow(clippy::too_many_arguments)]
pub fn build_alert_card(
    template_color: &str,
    header_title: &str,
    subtitle: &str,
    markdown_body: &str,
    session_id: Option<&str>,
    approval_id: Option<&str>,
    risk_level: Option<CommandRiskLevel>,
    command_preview: Option<&str>,
    quick_phrases: &[String],
    quota_footer: Option<&str>,
) -> Value {
    let mut elements: Vec<Value> = vec![json!({
        "tag": "div",
        "text": {
            "tag": "lark_md",
            "content": scrub_secrets(markdown_body),
        }
    })];

    let mut actions: Vec<Value> = Vec::new();
    if let (Some(sid), Some(aid)) = (session_id, approval_id) {
        let is_high = risk_level == Some(CommandRiskLevel::High);
        let mut allow_btn = json!({
            "tag": "button",
            "text": {
                "tag": "plain_text",
                "content": if is_high { "确认高危放行" } else { "允许执行" }
            },
            "type": if is_high { "danger" } else { "primary" },
            "value": {
                "tracka_action": "approve_allow",
                "session_id": sid,
                "approval_id": aid,
                "risk": risk_level.map(|r| r.as_str()).unwrap_or("medium"),
            }
        });
        if is_high {
            let cmd_txt: String = scrub_secrets(command_preview.unwrap_or("高危命令"))
                .chars()
                .take(240)
                .collect();
            allow_btn["confirm"] = json!({
                "title": { "tag": "plain_text", "content": "二次确认：放行高危命令" },
                "text": { "tag": "plain_text", "content": format!("即将放行以下高危操作：\n{cmd_txt}") }
            });
        }
        actions.push(allow_btn);
        actions.push(json!({
            "tag": "button",
            "text": { "tag": "plain_text", "content": "拒绝" },
            "type": if is_high { "default" } else { "danger" },
            "value": {
                "tracka_action": "approve_deny",
                "session_id": sid,
                "approval_id": aid,
            }
        }));
    } else if let Some(sid) = session_id {
        for phrase in quick_phrases.iter().take(3) {
            let short_label: String = phrase.chars().take(16).collect();
            actions.push(json!({
                "tag": "button",
                "text": { "tag": "plain_text", "content": short_label },
                "type": "default",
                "value": {
                    "tracka_action": "quick_reply",
                    "session_id": sid,
                    "phrase": phrase,
                }
            }));
        }
    }

    if !actions.is_empty() {
        elements.push(json!({
            "tag": "action",
            "actions": actions
        }));
    }

    let mut note_parts: Vec<String> = Vec::new();
    if session_id.is_some() {
        note_parts.push("引用回复本消息可直接发送到该会话 · /status 查看全局".to_string());
    }
    if let Some(qf) = quota_footer {
        if !qf.trim().is_empty() {
            note_parts.push(qf.trim().to_string());
        }
    }
    if !note_parts.is_empty() {
        elements.push(json!({
            "tag": "note",
            "elements": [{
                "tag": "plain_text",
                "content": note_parts.join("  |  ")
            }]
        }));
    }

    json!({
        "config": { "wide_screen_mode": true, "update_multi": true },
        "header": {
            "template": template_color,
            "title": { "tag": "plain_text", "content": scrub_secrets(header_title) },
            "subtitle": { "tag": "plain_text", "content": scrub_secrets(subtitle) }
        },
        "elements": elements
    })
}

pub fn build_resolved_card(header_title: &str, status_line: &str, template_color: &str) -> Value {
    json!({
        "config": { "wide_screen_mode": true, "update_multi": true },
        "header": {
            "template": template_color,
            "title": { "tag": "plain_text", "content": scrub_secrets(header_title) }
        },
        "elements": [{
            "tag": "div",
            "text": { "tag": "lark_md", "content": scrub_secrets(status_line) }
        }]
    })
}

/// Parses a decoded Feishu `pbbp2` JSON event/card payload into a strongly-typed `FeishuInboundEvent`.
pub fn parse_feishu_event_payload(payload: &[u8]) -> Option<FeishuInboundEvent> {
    let val: Value = serde_json::from_slice(payload).ok()?;
    let event_type = val
        .get("header")
        .and_then(|h| h.get("event_type"))
        .and_then(|t| t.as_str())
        .unwrap_or("");

    if event_type == "im.message.receive_v1" {
        let ev = val.get("event")?;
        let sender_open_id = ev
            .get("sender")
            .and_then(|s| s.get("sender_id"))
            .and_then(|id| id.get("open_id"))
            .and_then(|v| v.as_str())?
            .to_string();
        let msg = ev.get("message")?;
        let msg_type = msg.get("message_type").and_then(|v| v.as_str()).unwrap_or("");
        if msg_type != "text" {
            return None;
        }
        let message_id = msg.get("message_id").and_then(|v| v.as_str())?.to_string();
        let chat_id = msg.get("chat_id").and_then(|v| v.as_str())?.to_string();
        let parent_id = msg
            .get("parent_id")
            .or_else(|| msg.get("root_id"))
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let content_raw = msg.get("content").and_then(|v| v.as_str())?;
        let parsed_content: Value = serde_json::from_str(content_raw).ok()?;
        let raw_text = parsed_content.get("text").and_then(|t| t.as_str())?;
        // Strip Feishu `@_user_1` mention placeholders cleanly
        let cleaned = strip_feishu_mentions(raw_text);
        if cleaned.is_empty() {
            return None;
        }
        return Some(FeishuInboundEvent::TextMessage {
            message_id,
            parent_id,
            chat_id,
            sender_open_id,
            text: cleaned,
        });
    }

    if event_type == "card.action.trigger" {
        let ev = val.get("event")?;
        let operator_open_id = ev
            .get("operator")
            .and_then(|o| o.get("open_id"))
            .and_then(|v| v.as_str())?
            .to_string();
        let open_message_id = ev
            .get("context")
            .and_then(|c| c.get("open_message_id"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let open_chat_id = ev
            .get("context")
            .and_then(|c| c.get("open_chat_id"))
            .and_then(|v| v.as_str())
            .map(str::to_string);
        let action_value = ev
            .get("action")
            .and_then(|a| a.get("value"))
            .cloned()
            .unwrap_or(Value::Null);
        return Some(FeishuInboundEvent::CardAction {
            open_message_id,
            open_chat_id,
            operator_open_id,
            action_value,
        });
    }

    None
}

fn strip_feishu_mentions(raw: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for tok in raw.split_whitespace() {
        if tok.starts_with("@_user_") || tok.starts_with("@_all") {
            continue;
        }
        parts.push(tok);
    }
    parts.join(" ").trim().to_string()
}

/// Runs a single connected Feishu WebSocket session until `stop_flag` is set or the socket drops.
/// Returns `Ok(())` on graceful stop, or `Err(reason)` on disconnect so the supervisor can reconnect.
pub fn run_feishu_ws_session(
    endpoint: &FeishuWsEndpoint,
    stop_flag: &AtomicBool,
    on_connected: impl FnOnce(),
    mut on_event: impl FnMut(FeishuInboundEvent) -> Option<Value>,
) -> Result<(), String> {
    let mut client = WssClient::connect(
        &endpoint.url,
        Duration::from_secs(12),
        Duration::from_secs(2),
        is_allowed_feishu_host,
    )?;
    on_connected();

    let mut ping_interval = Duration::from_secs(endpoint.ping_interval_secs);
    let mut last_ping = Instant::now();
    let mut last_pong = Instant::now();
    let mut assembler = FrameChunkAssembler::default();

    while !stop_flag.load(Ordering::Relaxed) {
        if last_ping.elapsed() >= ping_interval {
            let ping = Pbbp2Frame::new_ping(endpoint.service_id);
            client.send_binary(&ping.encode())?;
            last_ping = Instant::now();
        }
        if last_pong.elapsed() > ping_interval.mul_f32(3.0) + Duration::from_secs(30) {
            return Err("飞书长连接心跳超时，准备重连".to_string());
        }

        match client.read_message()? {
            None => continue,
            Some(WsMessage::Ping(p)) => {
                let _ = client.send_pong(&p);
                last_pong = Instant::now();
            }
            Some(WsMessage::Pong(_)) => {
                last_pong = Instant::now();
            }
            Some(WsMessage::Close(code, reason)) => {
                return Err(format!("飞书长连接关闭 ({code:?} {reason})"));
            }
            Some(WsMessage::Text(_)) => {
                last_pong = Instant::now();
            }
            Some(WsMessage::Binary(bin)) => {
                last_pong = Instant::now();
                let Ok(frame) = Pbbp2Frame::decode(&bin) else {
                    continue;
                };
                if frame.method == FRAME_METHOD_CONTROL {
                    if frame.header(HEADER_TYPE) == Some("pong") && !frame.payload.is_empty() {
                        if let Ok(cfg) = serde_json::from_slice::<Value>(&frame.payload) {
                            if let Some(iv) = cfg.get("PingInterval").and_then(|v| v.as_u64()) {
                                ping_interval = Duration::from_secs(iv.clamp(15, 240));
                            }
                        }
                    }
                    continue;
                }
                if frame.method != FRAME_METHOD_DATA {
                    continue;
                }

                let started = Instant::now();
                let msg_id = frame.header(HEADER_MESSAGE_ID).unwrap_or("").to_string();
                let sum = frame
                    .header(HEADER_SUM)
                    .and_then(|s| s.parse::<usize>().ok())
                    .unwrap_or(1);
                let seq = frame
                    .header(HEADER_SEQ)
                    .and_then(|s| s.parse::<usize>().ok())
                    .unwrap_or(0);

                let Some(full_payload) = assembler.push(&msg_id, sum, seq, frame.payload.clone())
                else {
                    continue;
                };

                let mut ack_body = json!({ "code": 200 });
                if let Some(ev) = parse_feishu_event_payload(&full_payload) {
                    if let Some(card_toast_or_patch) = on_event(ev) {
                        let encoded_data = super::wss_client::base64_encode(
                            card_toast_or_patch.to_string().as_bytes(),
                        );
                        ack_body = json!({
                            "code": 200,
                            "data": encoded_data,
                        });
                    }
                }

                let mut ack = frame;
                ack.payload = ack_body.to_string().into_bytes();
                ack.set_header(HEADER_BIZ_RT, started.elapsed().as_millis().to_string());
                let _ = client.send_binary(&ack.encode());
            }
        }
    }

    let _ = client.send_close();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_allowlist_permits_only_official_feishu_and_lark_domains() {
        assert!(is_allowed_feishu_host("open.feishu.cn"));
        assert!(is_allowed_feishu_host("msg-frontier.feishu.cn"));
        assert!(is_allowed_feishu_host("open.larksuite.com"));
        assert!(!is_allowed_feishu_host("feishu.cn.evil.com"));
        assert!(!is_allowed_feishu_host("127.0.0.1"));
    }

    #[test]
    fn parses_feishu_text_message_and_card_action_events() {
        let msg_json = r#"{
            "schema":"2.0",
            "header":{"event_type":"im.message.receive_v1"},
            "event":{
                "sender":{"sender_id":{"open_id":"ou_owner123"}},
                "message":{
                    "message_id":"om_1",
                    "parent_id":"om_card0",
                    "chat_id":"oc_chat1",
                    "message_type":"text",
                    "content":"{\"text\":\"@_user_1 /reply #1 继续推进\"}"
                }
            }
        }"#
        .as_bytes();
        let ev = parse_feishu_event_payload(msg_json).expect("parse text event");
        match ev {
            FeishuInboundEvent::TextMessage {
                sender_open_id,
                parent_id,
                text,
                ..
            } => {
                assert_eq!(sender_open_id, "ou_owner123");
                assert_eq!(parent_id.as_deref(), Some("om_card0"));
                assert_eq!(text, "/reply #1 继续推进");
            }
            _ => panic!("expected TextMessage"),
        }

        let card_json = br#"{
            "schema":"2.0",
            "header":{"event_type":"card.action.trigger"},
            "event":{
                "operator":{"open_id":"ou_owner123"},
                "context":{"open_message_id":"om_card9","open_chat_id":"oc_chat1"},
                "action":{"value":{"tracka_action":"approve_allow","session_id":"s1","approval_id":"a1"}}
            }
        }"#;
        let cev = parse_feishu_event_payload(card_json).expect("parse card event");
        match cev {
            FeishuInboundEvent::CardAction {
                operator_open_id,
                open_message_id,
                action_value,
                ..
            } => {
                assert_eq!(operator_open_id, "ou_owner123");
                assert_eq!(open_message_id, "om_card9");
                assert_eq!(
                    action_value.get("tracka_action").and_then(|v| v.as_str()),
                    Some("approve_allow")
                );
            }
            _ => panic!("expected CardAction"),
        }
    }

    #[test]
    fn high_risk_feishu_card_attaches_native_confirm_modal() {
        let card = build_alert_card(
            "red",
            "高危审批",
            "TrackA",
            "待执行命令",
            Some("s1"),
            Some("a1"),
            Some(CommandRiskLevel::High),
            Some("rm -rf dist/"),
            &[],
            None,
        );
        let actions = card["elements"][1]["actions"].as_array().unwrap();
        assert_eq!(actions[0]["type"], "danger");
        assert!(actions[0].get("confirm").is_some());
        assert!(actions[0]["confirm"]["text"]["content"]
            .as_str()
            .unwrap()
            .contains("rm -rf dist/"));
    }
}
