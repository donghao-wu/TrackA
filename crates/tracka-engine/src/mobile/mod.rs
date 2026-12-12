//! Mobile Two-Way Bridge Manager (v0.5 M3).
//!
//! - Outbound-only Feishu/Lark official WebSocket long connection (`pbbp2` over `wss://`, zero public IP).
//! - Lightweight 1-way push for personal WeChat (`wxpusher` / `serverchan`) and SSRF-hardened custom HTTPS webhooks.
//! - Zero outbound traffic by default (`mobile_bridge_enabled = false`); all secrets live strictly in OS Credential Vault.
//! - Manual AFK mode support (`mobile_push_policy = "always" | "afk_only" | "manual_only"`).

pub mod feishu;
pub mod feishu_proto;
pub mod webhook_push;
pub mod wss_client;

use crate::engine::{StatusTransitionEvent, TrackaEngine};
use crate::settings::AppSettings;
use crate::transcript_tail::extract_latest_decision_snippet;
use feishu::{
    build_alert_card, build_resolved_card, fetch_ws_endpoint, patch_interactive_card,
    run_feishu_ws_session, send_interactive_card, send_text_message, FeishuInboundEvent,
    FeishuTokenCache,
};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use tracka_adapters::cleaner::{scrub_secrets, truncate_chars};
use tracka_platform::{PlatformBridge, MOBILE_FEISHU_SECRET_SLOT};
use tracka_protocol::{
    now_epoch_ms, ApprovalGateDecision, CommandRiskLevel, MobileBridgeStatus, MobilePairingCode,
    MobileTestResult, PendingApprovalView, SessionRecord, SessionStatus, StaleNagEvent,
};
use webhook_push::{send_webhook_alert, WebhookAlertPayload};

const PAIRING_CODE_TTL_MS: i64 = 5 * 60 * 1000;
const PUSH_QUEUE_CAPACITY: usize = 32;
const CARD_SESSION_MAP_CAPACITY: usize = 128;
const DEDUPE_COOLDOWN_SECS: u64 = 10;

#[derive(Debug, Clone)]
enum OutboundPushJob {
    Approval {
        approval: PendingApprovalView,
        session: Option<SessionRecord>,
    },
    StatusTransition {
        event: StatusTransitionEvent,
    },
    StaleNag {
        event: StaleNagEvent,
    },
}

#[derive(Debug, Default)]
struct MobileRuntimeState {
    feishu_state: String,
    feishu_last_error: Option<String>,
    feishu_connected_at_ms: Option<i64>,
    last_push_at_ms: Option<i64>,
    last_push_summary: Option<String>,
    active_pairing: Option<MobilePairingCode>,
    card_session_order: VecDeque<String>,
    card_session_map: HashMap<String, String>,
    recent_push_dedupe: HashMap<(String, String), Instant>,
    pushed_approval_ids: HashSet<String>,
}

impl MobileRuntimeState {
    fn new() -> Self {
        Self {
            feishu_state: "disabled".to_string(),
            ..Default::default()
        }
    }

    fn remember_card_session(&mut self, message_id: String, session_id: String) {
        if message_id.trim().is_empty() || session_id.trim().is_empty() {
            return;
        }
        if !self.card_session_map.contains_key(&message_id) {
            if self.card_session_order.len() >= CARD_SESSION_MAP_CAPACITY {
                if let Some(old_id) = self.card_session_order.pop_front() {
                    self.card_session_map.remove(&old_id);
                }
            }
            self.card_session_order.push_back(message_id.clone());
        }
        self.card_session_map.insert(message_id, session_id);
    }

    fn resolve_card_session(&self, message_id: &str) -> Option<String> {
        self.card_session_map.get(message_id).cloned()
    }
}

#[derive(Debug, Clone)]
pub struct InboundActionPlan {
    pub card_ack: Option<Value>,
    pub reply_to_open_id: Option<(String, String)>,
    pub patch_card: Option<(String, Value)>,
}

impl InboundActionPlan {
    fn empty() -> Self {
        Self {
            card_ack: None,
            reply_to_open_id: None,
            patch_card: None,
        }
    }
}

struct MobileShared {
    engine: Arc<TrackaEngine>,
    platform: Arc<dyn PlatformBridge>,
    token_cache: Arc<FeishuTokenCache>,
    runtime: Mutex<MobileRuntimeState>,
    push_queue: (Mutex<VecDeque<OutboundPushJob>>, Condvar),
    reload_signal: (Mutex<u64>, Condvar),
    session_stop: Mutex<Arc<AtomicBool>>,
    shutdown_flag: AtomicBool,
    generation: AtomicU64,
}

impl MobileShared {
    fn record_push_result(&self, summary: String, feishu_err: Option<String>) {
        if let Ok(mut rt) = self.runtime.lock() {
            rt.last_push_at_ms = Some(now_epoch_ms());
            rt.last_push_summary = Some(truncate_chars(&scrub_secrets(&summary), 160));
            if let Some(err) = feishu_err {
                rt.feishu_last_error = Some(truncate_chars(&scrub_secrets(&err), 200));
            }
        }
    }

    fn set_feishu_state(&self, state: &str, err: Option<String>, connected: bool) {
        if let Ok(mut rt) = self.runtime.lock() {
            rt.feishu_state = state.to_string();
            if connected {
                rt.feishu_connected_at_ms = Some(now_epoch_ms());
                rt.feishu_last_error = None;
            } else if let Some(e) = err {
                rt.feishu_last_error = Some(truncate_chars(&scrub_secrets(&e), 200));
            } else if state == "disabled" {
                rt.feishu_last_error = None;
            }
        }
    }

    fn check_push_policy(&self, settings: &AppSettings) -> bool {
        if !settings.mobile_bridge_enabled || settings.dnd {
            return false;
        }
        evaluate_push_policy(
            &settings.mobile_push_policy,
            settings.mobile_afk_idle_mins,
            self.platform.user_idle_secs(),
        )
    }

    fn should_dedupe(&self, session_id: &str, tag: &str) -> bool {
        let Ok(mut rt) = self.runtime.lock() else {
            return false;
        };
        let now = Instant::now();
        rt.recent_push_dedupe
            .retain(|_, ts| now.duration_since(*ts) < Duration::from_secs(DEDUPE_COOLDOWN_SECS * 6));
        let key = (session_id.to_string(), tag.to_string());
        if let Some(prev) = rt.recent_push_dedupe.get(&key) {
            if now.duration_since(*prev) < Duration::from_secs(DEDUPE_COOLDOWN_SECS) {
                return true;
            }
        }
        rt.recent_push_dedupe.insert(key, now);
        false
    }

    fn mark_approval_pushed(&self, approval_id: &str) -> bool {
        let Ok(mut rt) = self.runtime.lock() else {
            return true;
        };
        if rt.pushed_approval_ids.len() > 256 {
            rt.pushed_approval_ids.clear();
        }
        rt.pushed_approval_ids.insert(approval_id.to_string())
    }

    fn format_quota_footer(&self) -> Option<String> {
        let q = self.engine.get_quota_radar().ok()?;
        let live_official: Vec<String> = q
            .official
            .iter()
            .filter(|o| o.source != "unavailable")
            .filter_map(|o| {
                let p = o.primary.as_ref()?;
                let rem = p
                    .remaining_ms
                    .map(|ms| format!(" ({} 重置)", format_duration_short_ms(ms)))
                    .unwrap_or_default();
                Some(format!(
                    "{} {} {:.0}%{}",
                    o.agent.display_name(),
                    p.label,
                    p.used_pct,
                    rem
                ))
            })
            .collect();
        if !live_official.is_empty() {
            return Some(format!("官方额度: {}", live_official.join(" · ")));
        }
        let o = &q.overall;
        if o.block_tokens == 0 && !o.active {
            return None;
        }
        let rem = format_duration_short_ms(o.remaining_ms);
        Some(format!(
            "{}h 估算 {:.0}% · 速率 {}/m · {} 后重置",
            q.window_hours,
            o.utilization_pct,
            format_compact_tokens(o.burn_rate_tokens_per_min.round() as u64),
            rem
        ))
    }

    fn execute_outbound_job(&self, job: OutboundPushJob) {
        let settings = self.engine.get_settings();
        if !self.check_push_policy(&settings) {
            return;
        }
        let vault = self.engine.vault_arc();
        let quota_footer = self.format_quota_footer();

        let (
            template_color,
            header_title,
            subtitle,
            md_body,
            session_id,
            approval_id,
            risk_level,
            cmd_preview,
            webhook_event,
            project_name,
            status_str,
        ) = match job {
            OutboundPushJob::Approval { approval, session } => {
                let is_high = approval.risk_level == CommandRiskLevel::High;
                let color = if is_high { "red" } else { "orange" };
                let title = if is_high {
                    format!("高危命令待审批 · {}", approval.project_name)
                } else {
                    format!("待审批 · {}", approval.project_name)
                };
                let sub = format!(
                    "{} · 工具 {} · 风险 {}",
                    approval.agent.display_name(),
                    approval.tool_name,
                    risk_label(approval.risk_level)
                );
                let mut body = format!(
                    "**待执行操作**：`{}`\n",
                    truncate_chars(&scrub_secrets(&approval.command_summary), 280)
                );
                if let Some(ref s) = session {
                    if let Some(snippet) = extract_latest_decision_snippet(s, 320) {
                        body.push_str(&format!(
                            "\n**近期对话上下文**：\n{}\n",
                            truncate_chars(&scrub_secrets(&snippet), 320)
                        ));
                    }
                }
                if is_high {
                    body.push_str("\n**高危提示**：点击放行后将弹出二次确认框；也可直接回复 `/approve` 或 `/deny`。");
                }
                (
                    color,
                    title,
                    sub,
                    body,
                    Some(approval.session_id.clone()),
                    Some(approval.approval_id.clone()),
                    Some(approval.risk_level),
                    Some(approval.command_summary.clone()),
                    "approval_requested".to_string(),
                    Some(approval.project_name.clone()),
                    Some("waiting_approval".to_string()),
                )
            }
            OutboundPushJob::StatusTransition { event } => {
                let s = &event.session;
                let (color, label) = match s.status {
                    SessionStatus::WaitingApproval => ("orange", "等待审批"),
                    SessionStatus::WaitingInput => ("yellow", "等待回复"),
                    SessionStatus::Error => ("red", "执行报错"),
                    SessionStatus::Completed => ("green", "任务已完成"),
                    SessionStatus::Stalled => ("grey", "会话疑似停滞"),
                    _ => return,
                };
                let display_title = s
                    .session_title
                    .as_deref()
                    .filter(|t| !t.trim().is_empty())
                    .unwrap_or(&s.project_name);
                let header = format!("{label} · {}", truncate_chars(display_title, 48));
                let sub = format!(
                    "{} · {}",
                    s.agent.display_name(),
                    s.git_branch
                        .as_deref()
                        .map(|b| format!("{} ({b})", s.project_name))
                        .unwrap_or_else(|| s.project_name.clone())
                );
                let mut body = String::new();
                if let Some(ref reason) = s.status_reason {
                    if !reason.trim().is_empty() {
                        body.push_str(&format!(
                            "**原因**：{}\n",
                            truncate_chars(&scrub_secrets(reason.trim()), 260)
                        ));
                    }
                }
                if let Some(ref anchor) = s.memory_anchor {
                    body.push_str(&format!(
                        "**目标**：{}\n**进展**：{}\n**下一步**：{}\n",
                        anchor.intent, anchor.progress, anchor.next_action
                    ));
                } else if let Some(snippet) = extract_latest_decision_snippet(s, 320) {
                    body.push_str(&format!(
                        "**最新摘要**：{}\n",
                        truncate_chars(&scrub_secrets(&snippet), 320)
                    ));
                } else if let Some(ref goal) = s.context.goal {
                    body.push_str(&format!(
                        "**目标**：{}\n",
                        truncate_chars(&scrub_secrets(goal), 200)
                    ));
                }
                if body.trim().is_empty() {
                    body.push_str("会话状态已更新，请查看桌面端或回复 `/tail` 获取近期对话。");
                }
                (
                    color,
                    header,
                    sub,
                    body,
                    Some(s.session_id.clone()),
                    None,
                    s.risk_level,
                    None,
                    format!("status_{}", s.status.as_str()),
                    Some(s.project_name.clone()),
                    Some(s.status.as_str().to_string()),
                )
            }
            OutboundPushJob::StaleNag { event } => {
                let mins = event.waited_ms / 60_000;
                let header = format!("持续等待已超 {mins} 分钟 · {}", event.project_name);
                let sub = format!(
                    "{} · {}",
                    event.agent.display_name(),
                    status_cn(event.status)
                );
                let body = format!(
                    "会话 `{}` 仍处于 **{}** 状态。可回复 `/tail` 查看上下文或直接引用回复消息。",
                    truncate_chars(&event.project_name, 40),
                    status_cn(event.status)
                );
                (
                    "orange",
                    header,
                    sub,
                    body,
                    Some(event.session_id.clone()),
                    None,
                    None,
                    None,
                    "stale_nag".to_string(),
                    Some(event.project_name.clone()),
                    Some(event.status.as_str().to_string()),
                )
            }
        };

        let mut delivered_channels: Vec<String> = Vec::new();
        let mut feishu_err_opt: Option<String> = None;

        // 1. Feishu interactive card delivery
        if settings.mobile_feishu_enabled {
            let app_id = settings.mobile_feishu_app_id.trim();
            let bound_open_id = settings
                .mobile_feishu_bound_open_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            if !app_id.is_empty() {
                if let Some(open_id) = bound_open_id {
                    if let Ok(Some(secret)) = vault.get_api_key(MOBILE_FEISHU_SECRET_SLOT) {
                        if !secret.trim().is_empty() {
                            match self.token_cache.get_token(
                                &settings.mobile_feishu_domain,
                                app_id,
                                &secret,
                            ) {
                                Ok(token) => {
                                    let card = build_alert_card(
                                        template_color,
                                        &header_title,
                                        &subtitle,
                                        &md_body,
                                        session_id.as_deref(),
                                        approval_id.as_deref(),
                                        risk_level,
                                        cmd_preview.as_deref(),
                                        &settings.quick_reply_presets,
                                        quota_footer.as_deref(),
                                    );
                                    match send_interactive_card(
                                        &settings.mobile_feishu_domain,
                                        &token,
                                        "open_id",
                                        open_id,
                                        &card,
                                    ) {
                                        Ok(msg_id) => {
                                            if let Some(ref sid) = session_id {
                                                if let Ok(mut rt) = self.runtime.lock() {
                                                    rt.remember_card_session(msg_id, sid.clone());
                                                }
                                            }
                                            delivered_channels.push("飞书".to_string());
                                        }
                                        Err(e) => feishu_err_opt = Some(e),
                                    }
                                }
                                Err(e) => feishu_err_opt = Some(e),
                            }
                        }
                    }
                }
            }
        }

        // 2. Personal WeChat (WxPusher / ServerChan) or Custom HTTPS Webhook
        if !settings.mobile_webhook_kind.eq_ignore_ascii_case("off")
            && !settings.mobile_webhook_kind.trim().is_empty()
        {
            let mut full_md = format!("**{}**\n\n{}", subtitle, md_body);
            if let Some(ref qf) = quota_footer {
                full_md.push_str(&format!("\n\n---\n{qf}"));
            }
            let payload = WebhookAlertPayload {
                event: webhook_event,
                title: header_title.clone(),
                body_markdown: full_md,
                session_id: session_id.clone(),
                project_name,
                status: status_str,
                risk_level: risk_level.map(|r| r.as_str().to_string()),
            };
            if send_webhook_alert(&settings, vault.as_ref(), &payload).is_ok() {
                delivered_channels.push(webhook_label(&settings.mobile_webhook_kind).to_string());
            }
        }

        if !delivered_channels.is_empty() || feishu_err_opt.is_some() {
            let summary = if delivered_channels.is_empty() {
                format!("推送失败: {}", feishu_err_opt.as_deref().unwrap_or("未知错误"))
            } else {
                format!("已推送至 {}: {}", delivered_channels.join(" + "), header_title)
            };
            self.record_push_result(summary, feishu_err_opt);
        }
    }

    fn active_ranked_sessions(&self) -> Vec<SessionRecord> {
        let mut sessions: Vec<SessionRecord> = self
            .engine
            .list_sessions(false)
            .into_iter()
            .filter(|s| !s.flags.archived && s.parent_session_id.is_none())
            .collect();
        sessions.sort_by(|a, b| {
            status_priority(a.status)
                .cmp(&status_priority(b.status))
                .then_with(|| b.last_heartbeat_at_ms.cmp(&a.last_heartbeat_at_ms))
        });
        sessions
    }

    fn process_inbound_event(&self, event: FeishuInboundEvent) -> InboundActionPlan {
        let settings = self.engine.get_settings();
        match event {
            FeishuInboundEvent::TextMessage {
                parent_id,
                chat_id,
                sender_open_id,
                text,
                ..
            } => {
                let trimmed = text.trim();
                // 1. Pairing command `/bind <6-digit>` is allowed BEFORE owner binding
                if let Some(code_arg) = strip_command_prefix(trimmed, &["/bind", "/pair"]) {
                    return self.handle_bind_command(&sender_open_id, &chat_id, code_arg);
                }

                // 2. Strict owner verification for every other message
                let bound = settings
                    .mobile_feishu_bound_open_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                if bound != Some(sender_open_id.as_str()) {
                    return InboundActionPlan::empty();
                }

                let reply_text = self.execute_owner_text_command(trimmed, parent_id.as_deref());
                InboundActionPlan {
                    card_ack: None,
                    reply_to_open_id: Some((sender_open_id, reply_text)),
                    patch_card: None,
                }
            }
            FeishuInboundEvent::CardAction {
                open_message_id,
                operator_open_id,
                action_value,
                ..
            } => {
                let bound = settings
                    .mobile_feishu_bound_open_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                if bound != Some(operator_open_id.as_str()) {
                    return InboundActionPlan {
                        card_ack: Some(feishu_toast("error", "未授权操作者：请先在桌面端配对本人账号")),
                        reply_to_open_id: None,
                        patch_card: None,
                    };
                }
                self.execute_owner_card_action(&open_message_id, &action_value)
            }
        }
    }

    fn handle_bind_command(
        &self,
        sender_open_id: &str,
        chat_id: &str,
        code_arg: &str,
    ) -> InboundActionPlan {
        let provided = code_arg.trim();
        let now = now_epoch_ms();
        let matched = {
            let Ok(mut rt) = self.runtime.lock() else {
                return InboundActionPlan::empty();
            };
            match rt.active_pairing.as_ref() {
                Some(active) if active.expires_at_ms >= now && active.code == provided => {
                    rt.active_pairing = None;
                    true
                }
                Some(active) if active.expires_at_ms < now => {
                    rt.active_pairing = None;
                    false
                }
                _ => false,
            }
        };

        if !matched {
            return InboundActionPlan {
                card_ack: None,
                reply_to_open_id: Some((
                    sender_open_id.to_string(),
                    "配对码无效或已过期，请在 TrackA 桌面端重新生成 6 位配对码后再试。".to_string(),
                )),
                patch_card: None,
            };
        }

        match self.engine.bind_mobile_feishu_owner(sender_open_id, chat_id) {
            Ok(_) => InboundActionPlan {
                card_ack: None,
                reply_to_open_id: Some((
                    sender_open_id.to_string(),
                    "绑定成功。后续仅响应您本人的审批与回复指令。\n可用指令：/status · /tail #1 · /approve #1 · /deny #1 · /reply #1 <内容> · /help"
                        .to_string(),
                )),
                patch_card: None,
            },
            Err(e) => InboundActionPlan {
                card_ack: None,
                reply_to_open_id: Some((
                    sender_open_id.to_string(),
                    format!("保存绑定关系失败: {e}"),
                )),
                patch_card: None,
            },
        }
    }

    fn execute_owner_text_command(&self, text: &str, parent_id: Option<&str>) -> String {
        if strip_command_prefix(text, &["/help", "/h"]).is_some() {
            return [
                "TrackA 移动端指令手册：",
                "/status (或 /s) — 查看活跃会话、待审批列表与 5h 配额雷达",
                "/tail [#N] (或 /t) — 查看会话近期 6 条脱敏对话上下文",
                "/approve [#N] (或 /y) — 远程批准挂起的工具命令（含高危二次指令）",
                "/deny [#N] [原因] (或 /n) — 远程拒绝挂起的工具命令",
                "/reply [#N] <内容> (或 /r) — 向指定会话发送回复",
                "引用回复任意提醒卡片，可直接将文本回复发送到对应会话。",
            ]
            .join("\n");
        }

        if strip_command_prefix(text, &["/status", "/s"]).is_some() {
            return self.format_status_response();
        }

        if let Some(arg) = strip_command_prefix(text, &["/tail", "/t"]) {
            return self.format_tail_response(arg);
        }

        if let Some(arg) = strip_command_prefix(text, &["/approve", "/allow", "/y"]) {
            return self.handle_text_approval(arg, ApprovalGateDecision::Allow);
        }

        if let Some(arg) = strip_command_prefix(text, &["/deny", "/reject", "/n"]) {
            return self.handle_text_approval(arg, ApprovalGateDecision::Deny);
        }

        if let Some(arg) = strip_command_prefix(text, &["/reply", "/r"]) {
            return self.handle_text_reply_command(arg);
        }

        if text.starts_with('/') {
            return "未识别的指令。发送 /help 查看全部可用命令。".to_string();
        }

        // Bare text message: route via quoted card parent_id first, then single actionable session fallback
        if let Some(pid) = parent_id {
            let mapped_sid = self
                .runtime
                .lock()
                .ok()
                .and_then(|rt| rt.resolve_card_session(pid));
            if let Some(sid) = mapped_sid {
                return self.dispatch_mobile_reply(&sid, text);
            }
        }

        let sessions = self.active_ranked_sessions();
        let actionable: Vec<&SessionRecord> = sessions
            .iter()
            .filter(|s| {
                matches!(
                    s.status,
                    SessionStatus::WaitingInput
                        | SessionStatus::WaitingApproval
                        | SessionStatus::Error
                        | SessionStatus::Running
                )
            })
            .collect();
        if actionable.len() == 1 {
            return self.dispatch_mobile_reply(&actionable[0].session_id, text);
        }
        if sessions.len() == 1 {
            return self.dispatch_mobile_reply(&sessions[0].session_id, text);
        }
        if sessions.is_empty() {
            return "当前没有活跃中的 AI 会话。发送 /status 查看最新状态。".to_string();
        }

        let mut lines = vec!["当前存在多个活跃会话，请指定编号或引用某张提醒卡片回复：".to_string()];
        for (idx, s) in sessions.iter().take(5).enumerate() {
            lines.push(format!(
                "#{} [{}] {} ({})",
                idx + 1,
                status_cn(s.status),
                session_display_name(s),
                s.agent.display_name()
            ));
        }
        lines.push("示例：/reply #1 继续实现并跑完测试".to_string());
        lines.join("\n")
    }

    fn format_status_response(&self) -> String {
        let sessions = self.active_ranked_sessions();
        let approvals = self.engine.list_pending_approvals();
        let mut lines: Vec<String> = Vec::new();

        if sessions.is_empty() {
            lines.push("当前无活跃 AI 会话。".to_string());
        } else {
            lines.push(format!("活跃会话 ({})：", sessions.len()));
            for (idx, s) in sessions.iter().take(6).enumerate() {
                let summary = s
                    .memory_anchor
                    .as_ref()
                    .map(|a| a.next_action.clone())
                    .or_else(|| s.status_reason.clone())
                    .or_else(|| s.context.current_focus.clone())
                    .or_else(|| s.context.goal.clone())
                    .unwrap_or_else(|| "进行中".to_string());
                lines.push(format!(
                    "#{} [{}] {} ({}) — {}",
                    idx + 1,
                    status_cn(s.status),
                    truncate_chars(&session_display_name(s), 28),
                    s.agent.display_name(),
                    truncate_chars(&scrub_secrets(&summary), 48)
                ));
            }
        }

        if !approvals.is_empty() {
            lines.push(String::new());
            lines.push(format!("挂起审批 ({})：", approvals.len()));
            for (idx, ap) in approvals.iter().take(4).enumerate() {
                lines.push(format!(
                    "A{} [{}] {} · {}: {}",
                    idx + 1,
                    risk_label(ap.risk_level),
                    ap.project_name,
                    ap.tool_name,
                    truncate_chars(&scrub_secrets(&ap.command_summary), 64)
                ));
            }
            lines.push("快速操作：/approve #1 或 /deny #1 [原因]".to_string());
        }

        if let Some(qf) = self.format_quota_footer() {
            lines.push(String::new());
            lines.push(format!("配额雷达：{qf}"));
        }

        lines.join("\n")
    }

    fn format_tail_response(&self, arg: &str) -> String {
        let sessions = self.active_ranked_sessions();
        if sessions.is_empty() {
            return "当前没有可查看上下文的活跃会话。".to_string();
        }
        let idx = parse_session_index(arg).unwrap_or(1);
        let Some(target) = sessions.get(idx.saturating_sub(1)) else {
            return format!("未找到编号 #{idx} 的会话（当前共 {} 个活跃会话）。", sessions.len());
        };
        let snap = match self.engine.get_session_transcript_tail(&target.session_id, 6) {
            Ok(s) => s,
            Err(e) => return format!("读取近期对话失败: {e}"),
        };
        let mut lines = vec![format!(
            "#{} {} ({}) [{}]",
            idx,
            session_display_name(target),
            target.agent.display_name(),
            status_cn(target.status)
        )];
        if snap.turns.is_empty() {
            lines.push("暂无可提取的近期对话上下文。".to_string());
        } else {
            for turn in &snap.turns {
                let role_tag = match turn.role.as_str() {
                    "user" => "你",
                    "assistant" => "Agent",
                    "tool" => "工具",
                    "error" => "报错",
                    _ => "记录",
                };
                lines.push(format!(
                    "[{}] {}",
                    role_tag,
                    truncate_chars(&scrub_secrets(&turn.text), 220)
                ));
            }
        }
        lines.join("\n")
    }

    fn handle_text_approval(&self, arg: &str, decision: ApprovalGateDecision) -> String {
        let approvals = self.engine.list_pending_approvals();
        if approvals.is_empty() {
            let settings = self.engine.get_settings();
            if !settings.remote_approval_allow_high_risk {
                return "当前没有等待中的远程审批挂起项（若为高危命令且未开启高危远程确认，请到桌面端确认或在设置中开启）。"
                    .to_string();
            }
            return "当前没有等待中的远程审批挂起项。".to_string();
        }

        let (idx_opt, rest) = split_leading_index(arg);
        let target_approval = if let Some(idx) = idx_opt {
            // Try matching session index first, then approval list index directly
            let sessions = self.active_ranked_sessions();
            sessions
                .get(idx.saturating_sub(1))
                .and_then(|s| approvals.iter().find(|a| a.session_id == s.session_id))
                .or_else(|| approvals.get(idx.saturating_sub(1)))
        } else if approvals.len() == 1 {
            approvals.first()
        } else {
            return format!(
                "当前有 {} 条待审批项，请指定编号（例如 /approve #1 或 /deny #1）。",
                approvals.len()
            );
        };

        let Some(ap) = target_approval else {
            return "未匹配到对应的挂起审批项，请先发送 /status 核对编号。".to_string();
        };

        let reason = if decision == ApprovalGateDecision::Deny {
            let r = rest.trim();
            Some(if r.is_empty() {
                "移动端指令拒绝".to_string()
            } else {
                r.to_string()
            })
        } else {
            None
        };

        if self
            .engine
            .resolve_pending_approval(&ap.approval_id, decision, reason)
        {
            let verb = if decision == ApprovalGateDecision::Allow {
                "已批准执行"
            } else {
                "已拒绝执行"
            };
            format!(
                "{verb}：{} · {} (`{}`)",
                ap.project_name,
                ap.tool_name,
                truncate_chars(&scrub_secrets(&ap.command_summary), 100)
            )
        } else {
            "该审批项已过期或在桌面端处理完成。".to_string()
        }
    }

    fn handle_text_reply_command(&self, arg: &str) -> String {
        let sessions = self.active_ranked_sessions();
        if sessions.is_empty() {
            return "当前没有活跃会话可回复。".to_string();
        }
        let (idx_opt, msg) = split_leading_index(arg);
        let msg = msg.trim();
        if msg.is_empty() {
            return "请附带要发送的回复内容，例如：/reply #1 继续修复测试".to_string();
        }
        let target = if let Some(idx) = idx_opt {
            sessions.get(idx.saturating_sub(1))
        } else if sessions.len() == 1 {
            sessions.first()
        } else {
            return "存在多个活跃会话，请指定会话编号，例如：/reply #1 继续推进".to_string();
        };
        let Some(session) = target else {
            return "未找到该编号对应的会话，请先发送 /status 确认。".to_string();
        };
        self.dispatch_mobile_reply(&session.session_id, msg)
    }

    fn dispatch_mobile_reply(&self, session_id: &str, text: &str) -> String {
        match self.engine.dispatch_quick_reply(
            session_id,
            text,
            None,
            self.platform.as_ref(),
            None,
        ) {
            Ok(outcome) => {
                if outcome.ok {
                    format!("已下发回复：{}", outcome.message)
                } else {
                    format!("回复未能自动注入：{}", outcome.message)
                }
            }
            Err(e) => format!("发送回复失败: {e}"),
        }
    }

    fn execute_owner_card_action(
        &self,
        open_message_id: &str,
        action_value: &Value,
    ) -> InboundActionPlan {
        let action = action_value
            .get("tracka_action")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        match action {
            "approve_allow" | "approve_deny" => {
                let approval_id = action_value
                    .get("approval_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let decision = if action == "approve_allow" {
                    ApprovalGateDecision::Allow
                } else {
                    ApprovalGateDecision::Deny
                };
                let reason = if decision == ApprovalGateDecision::Deny {
                    Some("移动端飞书卡片拒绝".to_string())
                } else {
                    None
                };
                if self
                    .engine
                    .resolve_pending_approval(approval_id, decision, reason)
                {
                    let (toast_txt, header, detail, color) =
                        if decision == ApprovalGateDecision::Allow {
                            (
                                "已远程批准执行",
                                "审批已处理 · 允许执行",
                                "已通过移动端确认放行该操作，Agent 正在继续执行。",
                                "green",
                            )
                        } else {
                            (
                                "已远程拒绝执行",
                                "审批已处理 · 已拒绝",
                                "已拒绝该工具调用，Agent 将停止或改用其他方案。",
                                "grey",
                            )
                        };
                    let resolved_card = build_resolved_card(header, detail, color);
                    InboundActionPlan {
                        card_ack: Some(json!({
                            "toast": { "type": "success", "content": toast_txt },
                            "card": { "type": "raw", "data": resolved_card }
                        })),
                        reply_to_open_id: None,
                        patch_card: Some((open_message_id.to_string(), resolved_card)),
                    }
                } else {
                    InboundActionPlan {
                        card_ack: Some(feishu_toast("warning", "该审批已失效或已在桌面端处理完毕")),
                        reply_to_open_id: None,
                        patch_card: None,
                    }
                }
            }
            "quick_reply" => {
                let session_id = action_value
                    .get("session_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let phrase = action_value
                    .get("phrase")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if session_id.is_empty() || phrase.is_empty() {
                    return InboundActionPlan {
                        card_ack: Some(feishu_toast("error", "快捷短语卡片参数缺失")),
                        reply_to_open_id: None,
                        patch_card: None,
                    };
                }
                let result_msg = self.dispatch_mobile_reply(session_id, phrase);
                InboundActionPlan {
                    card_ack: Some(feishu_toast("info", &truncate_chars(&result_msg, 80))),
                    reply_to_open_id: None,
                    patch_card: None,
                }
            }
            _ => InboundActionPlan {
                card_ack: Some(feishu_toast("info", "已收到卡片操作")),
                reply_to_open_id: None,
                patch_card: None,
            },
        }
    }

    fn execute_inbound_side_effects(&self, plan: InboundActionPlan) -> Option<Value> {
        let settings = self.engine.get_settings();
        let vault = self.engine.vault_arc();
        let app_id = settings.mobile_feishu_app_id.trim();

        let needs_rest = plan.reply_to_open_id.is_some() || plan.patch_card.is_some();
        if needs_rest && !app_id.is_empty() {
            if let Ok(Some(secret)) = vault.get_api_key(MOBILE_FEISHU_SECRET_SLOT) {
                if !secret.trim().is_empty() {
                    if let Ok(token) = self.token_cache.get_token(
                        &settings.mobile_feishu_domain,
                        app_id,
                        &secret,
                    ) {
                        if let Some((open_id, text)) = plan.reply_to_open_id {
                            let _ = send_text_message(
                                &settings.mobile_feishu_domain,
                                &token,
                                "open_id",
                                &open_id,
                                &text,
                            );
                        }
                        if let Some((msg_id, card)) = plan.patch_card {
                            let _ = patch_interactive_card(
                                &settings.mobile_feishu_domain,
                                &token,
                                &msg_id,
                                &card,
                            );
                        }
                    }
                }
            }
        }
        plan.card_ack
    }
}

pub struct MobileBridgeManager {
    shared: Arc<MobileShared>,
    push_worker: Mutex<Option<JoinHandle<()>>>,
    feishu_worker: Mutex<Option<JoinHandle<()>>>,
}

impl MobileBridgeManager {
    pub fn start(engine: Arc<TrackaEngine>, platform: Arc<dyn PlatformBridge>) -> Arc<Self> {
        let shared = Arc::new(MobileShared {
            engine,
            platform,
            token_cache: Arc::new(FeishuTokenCache::default()),
            runtime: Mutex::new(MobileRuntimeState::new()),
            push_queue: (Mutex::new(VecDeque::new()), Condvar::new()),
            reload_signal: (Mutex::new(0), Condvar::new()),
            session_stop: Mutex::new(Arc::new(AtomicBool::new(false))),
            shutdown_flag: AtomicBool::new(false),
            generation: AtomicU64::new(0),
        });

        let push_shared = Arc::clone(&shared);
        let push_handle = thread::Builder::new()
            .name("tracka-mobile-push".to_string())
            .spawn(move || push_worker_loop(push_shared))
            .ok();

        let ws_shared = Arc::clone(&shared);
        let ws_handle = thread::Builder::new()
            .name("tracka-feishu-ws".to_string())
            .spawn(move || feishu_supervisor_loop(ws_shared))
            .ok();

        Arc::new(Self {
            shared,
            push_worker: Mutex::new(push_handle),
            feishu_worker: Mutex::new(ws_handle),
        })
    }

    /// Re-evaluates Mobile Bridge settings and restarts/stops the Feishu WebSocket loop cleanly.
    pub fn on_settings_updated(&self) {
        self.shared.token_cache.clear();
        let next_gen = self.shared.generation.fetch_add(1, Ordering::SeqCst) + 1;
        if let Ok(guard) = self.shared.session_stop.lock() {
            guard.store(true, Ordering::SeqCst);
        }
        let (lock, cvar) = &self.shared.reload_signal;
        if let Ok(mut g) = lock.lock() {
            *g = next_gen;
            cvar.notify_all();
        }
    }

    pub fn generate_pairing_code(&self) -> MobilePairingCode {
        let mut bytes = [0u8; 4];
        let _ = getrandom::getrandom(&mut bytes);
        let num = u32::from_le_bytes(bytes) % 1_000_000;
        let code = MobilePairingCode {
            code: format!("{num:06}"),
            expires_at_ms: now_epoch_ms() + PAIRING_CODE_TTL_MS,
        };
        if let Ok(mut rt) = self.shared.runtime.lock() {
            rt.active_pairing = Some(code.clone());
        }
        code
    }

    pub fn status(&self) -> MobileBridgeStatus {
        let settings = self.shared.engine.get_settings();
        let secrets = self.shared.engine.get_mobile_secret_status();
        let now = now_epoch_ms();
        let rt = self.shared.runtime.lock().ok();
        let active_pairing_code = rt
            .as_ref()
            .and_then(|r| r.active_pairing.clone())
            .filter(|p| p.expires_at_ms > now);
        let webhook_configured = match settings.mobile_webhook_kind.as_str() {
            "wxpusher" => {
                !settings.mobile_wxpusher_uid.trim().is_empty() && secrets.webhook_configured
            }
            "serverchan" => secrets.webhook_configured,
            "custom_webhook" => !settings.mobile_custom_webhook_url.trim().is_empty(),
            _ => false,
        };

        MobileBridgeStatus {
            enabled: settings.mobile_bridge_enabled,
            push_policy: settings.mobile_push_policy.clone(),
            feishu_state: rt
                .as_ref()
                .map(|r| r.feishu_state.clone())
                .unwrap_or_else(|| "disabled".to_string()),
            feishu_bound_user: settings.mobile_feishu_bound_open_id.clone(),
            feishu_last_error: rt.as_ref().and_then(|r| r.feishu_last_error.clone()),
            feishu_connected_at_ms: rt.as_ref().and_then(|r| r.feishu_connected_at_ms),
            webhook_kind: settings.mobile_webhook_kind.clone(),
            webhook_configured,
            last_push_at_ms: rt.as_ref().and_then(|r| r.last_push_at_ms),
            last_push_summary: rt.as_ref().and_then(|r| r.last_push_summary.clone()),
            user_idle_secs: self.shared.platform.user_idle_secs().unwrap_or(0),
            active_pairing_code,
        }
    }

    pub fn notify_status_transition(&self, event: &StatusTransitionEvent) {
        let settings = self.shared.engine.get_settings();
        if !settings.mobile_bridge_enabled {
            return;
        }
        let s = &event.session;
        if s.flags.archived || s.flags.muted {
            return;
        }
        if s.parent_session_id.is_some()
            && !matches!(
                s.status,
                SessionStatus::WaitingApproval | SessionStatus::WaitingInput | SessionStatus::Error
            )
        {
            return;
        }
        let should_enqueue = match s.status {
            SessionStatus::WaitingApproval | SessionStatus::WaitingInput | SessionStatus::Error => {
                true
            }
            SessionStatus::Completed => settings.mobile_notify_completed,
            _ => false,
        };
        if !should_enqueue {
            return;
        }
        if self.shared.should_dedupe(&s.session_id, s.status.as_str()) {
            return;
        }
        self.enqueue_push(OutboundPushJob::StatusTransition {
            event: event.clone(),
        });
    }

    pub fn notify_pending_approval(&self, approval: &PendingApprovalView) {
        let settings = self.shared.engine.get_settings();
        if !settings.mobile_bridge_enabled {
            return;
        }
        if !self.shared.mark_approval_pushed(&approval.approval_id) {
            return;
        }
        let session = self.shared.engine.get_session(&approval.session_id);
        self.enqueue_push(OutboundPushJob::Approval {
            approval: approval.clone(),
            session,
        });
    }

    pub fn notify_stale_nag(&self, event: &StaleNagEvent) {
        let settings = self.shared.engine.get_settings();
        if !settings.mobile_bridge_enabled {
            return;
        }
        if self.shared.should_dedupe(&event.session_id, "stale_nag") {
            return;
        }
        self.enqueue_push(OutboundPushJob::StaleNag {
            event: event.clone(),
        });
    }

    /// Directly evaluates a Feishu inbound event without network I/O (used by WS loop & unit/integration tests).
    pub fn process_inbound_event_for_test(&self, event: FeishuInboundEvent) -> InboundActionPlan {
        self.shared.process_inbound_event(event)
    }

    pub fn send_test_push(&self, channel: &str) -> MobileTestResult {
        let started = Instant::now();
        let ch = channel.trim().to_ascii_lowercase();
        let settings = self.shared.engine.get_settings();
        let vault = self.shared.engine.vault_arc();

        match ch.as_str() {
            "feishu" => {
                let app_id = settings.mobile_feishu_app_id.trim();
                if app_id.is_empty() {
                    return MobileTestResult {
                        ok: false,
                        channel: "feishu".to_string(),
                        latency_ms: started.elapsed().as_millis() as u64,
                        message: "请先填写飞书应用 App ID".to_string(),
                    };
                }
                let secret = match vault.get_api_key(MOBILE_FEISHU_SECRET_SLOT) {
                    Ok(Some(s)) if !s.trim().is_empty() => s,
                    _ => {
                        return MobileTestResult {
                            ok: false,
                            channel: "feishu".to_string(),
                            latency_ms: started.elapsed().as_millis() as u64,
                            message: "尚未存入飞书 App Secret（请先写入系统凭据库）".to_string(),
                        };
                    }
                };
                let token = match self.shared.token_cache.get_token(
                    &settings.mobile_feishu_domain,
                    app_id,
                    &secret,
                ) {
                    Ok(t) => t,
                    Err(e) => {
                        return MobileTestResult {
                            ok: false,
                            channel: "feishu".to_string(),
                            latency_ms: started.elapsed().as_millis() as u64,
                            message: scrub_secrets(&e),
                        };
                    }
                };

                let Some(open_id) = settings
                    .mobile_feishu_bound_open_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    // Verify WS endpoint negotiation too so user knows credentials are valid!
                    return match fetch_ws_endpoint(&settings.mobile_feishu_domain, app_id, &secret)
                    {
                        Ok(_) => MobileTestResult {
                            ok: true,
                            channel: "feishu".to_string(),
                            latency_ms: started.elapsed().as_millis() as u64,
                            message:
                                "飞书应用凭据与长连接校验通过；请点击「生成配对码」并在飞书发 /bind 完成本人绑定"
                                    .to_string(),
                        },
                        Err(e) => MobileTestResult {
                            ok: false,
                            channel: "feishu".to_string(),
                            latency_ms: started.elapsed().as_millis() as u64,
                            message: scrub_secrets(&e),
                        },
                    };
                };

                let card = build_alert_card(
                    "blue",
                    "TrackA 移动端测试卡片",
                    "飞书双向长连接已就绪",
                    "这是一条来自本地 TrackA 桌面端的连通性测试消息。\n你可以直接发送 `/status` 查看活跃会话与 5h 配额雷达。",
                    None,
                    None,
                    None,
                    None,
                    &[],
                    self.shared.format_quota_footer().as_deref(),
                );
                match send_interactive_card(
                    &settings.mobile_feishu_domain,
                    &token,
                    "open_id",
                    open_id,
                    &card,
                ) {
                    Ok(_) => MobileTestResult {
                        ok: true,
                        channel: "feishu".to_string(),
                        latency_ms: started.elapsed().as_millis() as u64,
                        message: "飞书测试卡片已送达".to_string(),
                    },
                    Err(e) => MobileTestResult {
                        ok: false,
                        channel: "feishu".to_string(),
                        latency_ms: started.elapsed().as_millis() as u64,
                        message: scrub_secrets(&e),
                    },
                }
            }
            "webhook" => {
                let payload = WebhookAlertPayload {
                    event: "connectivity_test".to_string(),
                    title: "TrackA 移动端测试推送".to_string(),
                    body_markdown:
                        "本地 TrackA 桌面端连通性测试成功。后续会话进入待审批、等待回复或报错时将按你的策略推送。"
                            .to_string(),
                    session_id: None,
                    project_name: Some("TrackA".to_string()),
                    status: Some("test".to_string()),
                    risk_level: None,
                };
                match send_webhook_alert(&settings, vault.as_ref(), &payload) {
                    Ok(msg) => MobileTestResult {
                        ok: true,
                        channel: "webhook".to_string(),
                        latency_ms: started.elapsed().as_millis() as u64,
                        message: msg,
                    },
                    Err(e) => MobileTestResult {
                        ok: false,
                        channel: "webhook".to_string(),
                        latency_ms: started.elapsed().as_millis() as u64,
                        message: scrub_secrets(&e),
                    },
                }
            }
            other => MobileTestResult {
                ok: false,
                channel: other.to_string(),
                latency_ms: 0,
                message: format!("未知的移动端测试通道: {other}"),
            },
        }
    }

    pub fn shutdown(&self) {
        if let Ok(guard) = self.shared.session_stop.lock() {
            guard.store(true, Ordering::SeqCst);
        }
        {
            let (lock, cvar) = &self.shared.push_queue;
            let _g = lock.lock();
            self.shared.shutdown_flag.store(true, Ordering::SeqCst);
            cvar.notify_all();
        }
        {
            let (lock, cvar) = &self.shared.reload_signal;
            let _g = lock.lock();
            cvar.notify_all();
        }
        if let Ok(mut h) = self.push_worker.lock() {
            if let Some(handle) = h.take() {
                let _ = handle.join();
            }
        }
        if let Ok(mut h) = self.feishu_worker.lock() {
            if let Some(handle) = h.take() {
                let _ = handle.join();
            }
        }
    }

    fn enqueue_push(&self, job: OutboundPushJob) {
        let (lock, cvar) = &self.shared.push_queue;
        if let Ok(mut q) = lock.lock() {
            if q.len() >= PUSH_QUEUE_CAPACITY {
                let _ = q.pop_front();
            }
            q.push_back(job);
            cvar.notify_one();
        }
    }
}

impl Drop for MobileBridgeManager {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn push_worker_loop(shared: Arc<MobileShared>) {
    let (lock, cvar) = &shared.push_queue;
    loop {
        let job_opt = {
            let Ok(mut q) = lock.lock() else {
                break;
            };
            while q.is_empty() && !shared.shutdown_flag.load(Ordering::Acquire) {
                q = match cvar.wait(q) {
                    Ok(g) => g,
                    Err(_) => return,
                };
            }
            if shared.shutdown_flag.load(Ordering::Acquire) {
                break;
            }
            q.pop_front()
        };
        if let Some(job) = job_opt {
            shared.execute_outbound_job(job);
        }
    }
}

fn feishu_supervisor_loop(shared: Arc<MobileShared>) {
    let mut backoff_secs: u64 = 2;

    while !shared.shutdown_flag.load(Ordering::Acquire) {
        let seen_gen = shared.generation.load(Ordering::Acquire);
        let settings = shared.engine.get_settings();
        let app_id = settings.mobile_feishu_app_id.trim().to_string();
        let secret = shared
            .engine
            .vault_arc()
            .get_api_key(MOBILE_FEISHU_SECRET_SLOT)
            .ok()
            .flatten()
            .unwrap_or_default()
            .trim()
            .to_string();

        if !settings.mobile_bridge_enabled
            || !settings.mobile_feishu_enabled
            || app_id.is_empty()
            || secret.is_empty()
        {
            shared.set_feishu_state("disabled", None, false);
            backoff_secs = 2;
            wait_for_reload_or_timeout(&shared, seen_gen, None);
            continue;
        }

        shared.set_feishu_state("connecting", None, false);
        let endpoint = match fetch_ws_endpoint(&settings.mobile_feishu_domain, &app_id, &secret) {
            Ok(ep) => ep,
            Err(e) => {
                shared.set_feishu_state("error", Some(e), false);
                wait_for_reload_or_timeout(
                    &shared,
                    seen_gen,
                    Some(Duration::from_secs(backoff_secs)),
                );
                backoff_secs = (backoff_secs * 2).min(30);
                continue;
            }
        };

        let session_stop = Arc::new(AtomicBool::new(false));
        if let Ok(mut guard) = shared.session_stop.lock() {
            *guard = Arc::clone(&session_stop);
        }
        // Re-check if settings changed while we were fetching endpoint
        if shared.shutdown_flag.load(Ordering::Acquire)
            || shared.generation.load(Ordering::Acquire) != seen_gen
        {
            continue;
        }

        let connected_flag = Arc::new(AtomicBool::new(false));
        let connected_ref = Arc::clone(&connected_flag);
        let shared_on_conn = Arc::clone(&shared);
        let shared_on_ev = Arc::clone(&shared);

        let res = run_feishu_ws_session(
            &endpoint,
            &session_stop,
            move || {
                connected_ref.store(true, Ordering::Release);
                shared_on_conn.set_feishu_state("connected", None, true);
            },
            move |ev| {
                let plan = shared_on_ev.process_inbound_event(ev);
                shared_on_ev.execute_inbound_side_effects(plan)
            },
        );

        if connected_flag.load(Ordering::Acquire) {
            backoff_secs = 2;
        }

        if shared.shutdown_flag.load(Ordering::Acquire) {
            break;
        }
        if shared.generation.load(Ordering::Acquire) != seen_gen {
            backoff_secs = 2;
            continue;
        }

        match res {
            Ok(()) => {
                shared.set_feishu_state("disconnected", None, false);
            }
            Err(e) => {
                shared.set_feishu_state("reconnecting", Some(e), false);
                wait_for_reload_or_timeout(
                    &shared,
                    seen_gen,
                    Some(Duration::from_secs(backoff_secs)),
                );
                backoff_secs = (backoff_secs * 2).min(30);
            }
        }
    }
}

fn wait_for_reload_or_timeout(
    shared: &MobileShared,
    seen_gen: u64,
    timeout: Option<Duration>,
) {
    let (lock, cvar) = &shared.reload_signal;
    let Ok(mut g) = lock.lock() else {
        return;
    };
    if *g != seen_gen || shared.shutdown_flag.load(Ordering::Acquire) {
        return;
    }
    match timeout {
        Some(dur) => {
            let _ = cvar.wait_timeout_while(g, dur, |gen_val| {
                *gen_val == seen_gen && !shared.shutdown_flag.load(Ordering::Acquire)
            });
        }
        None => {
            while *g == seen_gen && !shared.shutdown_flag.load(Ordering::Acquire) {
                g = match cvar.wait(g) {
                    Ok(next) => next,
                    Err(_) => break,
                };
            }
        }
    }
}

/// Evaluates whether proactive mobile notifications should fire under the chosen push policy.
pub fn evaluate_push_policy(
    policy: &str,
    afk_idle_mins: u32,
    user_idle_secs: Option<u64>,
) -> bool {
    match policy.trim().to_ascii_lowercase().as_str() {
        "always" => true,
        "afk_only" => {
            let threshold_secs = u64::from(afk_idle_mins.clamp(1, 60)) * 60;
            user_idle_secs.unwrap_or(0) >= threshold_secs
        }
        "manual_only" => false,
        _ => true,
    }
}

fn strip_command_prefix<'a>(text: &'a str, prefixes: &[&str]) -> Option<&'a str> {
    let trimmed = text.trim();
    for p in prefixes {
        if let Some(rest) = trimmed.strip_prefix(p) {
            if rest.is_empty() || rest.starts_with(char::is_whitespace) {
                return Some(rest.trim());
            }
        }
        let lower_prefix = p.to_ascii_lowercase();
        let bytes_len = p.len();
        if trimmed.len() >= bytes_len
            && trimmed.is_char_boundary(bytes_len)
            && trimmed[..bytes_len].to_ascii_lowercase() == lower_prefix
        {
            let rest = &trimmed[bytes_len..];
            if rest.is_empty() || rest.starts_with(char::is_whitespace) {
                return Some(rest.trim());
            }
        }
    }
    None
}

fn parse_session_index(arg: &str) -> Option<usize> {
    let tok = arg.split_whitespace().next()?;
    let digits = tok.trim_start_matches('#').trim_start_matches('A').trim_start_matches('a');
    let parsed = digits.parse::<usize>().ok()?;
    if parsed == 0 {
        None
    } else {
        Some(parsed)
    }
}

fn split_leading_index(arg: &str) -> (Option<usize>, &str) {
    let trimmed = arg.trim();
    if trimmed.is_empty() {
        return (None, "");
    }
    let first_ws = trimmed.find(char::is_whitespace);
    let first_tok = first_ws.map(|i| &trimmed[..i]).unwrap_or(trimmed);
    let rest = first_ws.map(|i| trimmed[i..].trim()).unwrap_or("");
    let stripped = first_tok
        .trim_start_matches('#')
        .trim_start_matches('A')
        .trim_start_matches('a');
    if !stripped.is_empty() && stripped.chars().all(|c| c.is_ascii_digit()) {
        if let Ok(n) = stripped.parse::<usize>() {
            if n > 0 {
                return (Some(n), rest);
            }
        }
    }
    (None, trimmed)
}

fn feishu_toast(toast_type: &str, content: &str) -> Value {
    json!({
        "toast": {
            "type": toast_type,
            "content": scrub_secrets(content)
        }
    })
}

fn status_priority(status: SessionStatus) -> u8 {
    match status {
        SessionStatus::WaitingApproval => 0,
        SessionStatus::WaitingInput => 1,
        SessionStatus::Error => 2,
        SessionStatus::Stalled => 3,
        SessionStatus::Running => 4,
        SessionStatus::Completed => 5,
        SessionStatus::Idle => 6,
        SessionStatus::Archived => 7,
    }
}

fn status_cn(status: SessionStatus) -> &'static str {
    match status {
        SessionStatus::WaitingApproval => "待审批",
        SessionStatus::WaitingInput => "待回复",
        SessionStatus::Error => "报错",
        SessionStatus::Stalled => "停滞",
        SessionStatus::Running => "运行中",
        SessionStatus::Completed => "已完成",
        SessionStatus::Idle => "空闲",
        SessionStatus::Archived => "已归档",
    }
}

fn risk_label(risk: CommandRiskLevel) -> &'static str {
    match risk {
        CommandRiskLevel::Low => "LOW",
        CommandRiskLevel::Medium => "MED",
        CommandRiskLevel::High => "HIGH",
    }
}

fn webhook_label(kind: &str) -> &'static str {
    match kind {
        "wxpusher" => "微信(WxPusher)",
        "serverchan" => "微信(Server酱)",
        "custom_webhook" => "Webhook",
        _ => "推送通道",
    }
}

fn session_display_name(s: &SessionRecord) -> String {
    s.session_title
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .unwrap_or(&s.project_name)
        .to_string()
}

fn format_compact_tokens(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{:.1}k", n as f64 / 1_000.0)
    } else {
        format!("{n}")
    }
}

fn format_duration_short_ms(ms: u64) -> String {
    let mins = ms / 60_000;
    let h = mins / 60;
    let m = mins % 60;
    if h > 0 {
        format!("{h}h {m:02}m")
    } else {
        format!("{m}m")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::EngineConfig;
    use crate::ingest::IngestConfig;
    use std::path::PathBuf;
    use std::sync::atomic::AtomicU64;
    use tracka_platform::{MemoryVault, NoopPlatformBridge};
    use tracka_protocol::{AgentKind, RawHookEnvelope};

    fn test_engine(tag: &str) -> Arc<TrackaEngine> {
        static SEQ: AtomicU64 = AtomicU64::new(1);
        let dir = std::env::temp_dir().join(format!(
            "tracka-mobile-ut-{}-{}-{}",
            tag,
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = EngineConfig {
            ingest: IngestConfig {
                data_dir: dir.clone(),
                port_start: 0,
                port_end: 0,
                ..IngestConfig::default()
            },
            db_path: Some(dir.join("tracka.db")),
            watchdog_interval_ms: 50,
        };
        let vault: Arc<dyn tracka_platform::CredentialVault> = Arc::new(MemoryVault::new());
        Arc::new(
            TrackaEngine::start_with_vault(
                cfg,
                crate::default_adapters(),
                Box::new(crate::OsProcessInspector),
                vault,
            )
            .expect("start test engine"),
        )
    }

    #[test]
    fn push_policy_honors_always_afk_only_and_manual_only() {
        // Default "always" pushes even while actively typing (idle = 0s)
        assert!(evaluate_push_policy("always", 3, Some(0)));
        // Manual "afk_only" requires idle >= afk_idle_mins * 60
        assert!(!evaluate_push_policy("afk_only", 3, Some(45)));
        assert!(!evaluate_push_policy("afk_only", 3, None));
        assert!(evaluate_push_policy("afk_only", 3, Some(180)));
        assert!(evaluate_push_policy("afk_only", 3, Some(420)));
        // "manual_only" never proactively pushes
        assert!(!evaluate_push_policy("manual_only", 1, Some(9999)));
    }

    #[test]
    fn pairing_flow_enforces_owner_auth_and_blocks_strangers() {
        let engine = test_engine("pairing");
        let platform: Arc<dyn PlatformBridge> = Arc::new(NoopPlatformBridge);
        let mgr = MobileBridgeManager::start(Arc::clone(&engine), platform);

        // Stranger before pairing receives nothing on /status
        let before = mgr.process_inbound_event_for_test(FeishuInboundEvent::TextMessage {
            message_id: "om_1".into(),
            parent_id: None,
            chat_id: "oc_1".into(),
            sender_open_id: "ou_stranger".into(),
            text: "/status".into(),
        });
        assert!(before.reply_to_open_id.is_none());

        // Generate 6-digit pairing code and test wrong code
        let pairing = mgr.generate_pairing_code();
        assert_eq!(pairing.code.len(), 6);
        let wrong = mgr.process_inbound_event_for_test(FeishuInboundEvent::TextMessage {
            message_id: "om_2".into(),
            parent_id: None,
            chat_id: "oc_1".into(),
            sender_open_id: "ou_owner".into(),
            text: "/bind 000000".into(),
        });
        if pairing.code != "000000" {
            assert!(wrong.reply_to_open_id.unwrap().1.contains("无效"));
        }

        // Correct code binds owner
        let ok = mgr.process_inbound_event_for_test(FeishuInboundEvent::TextMessage {
            message_id: "om_3".into(),
            parent_id: None,
            chat_id: "oc_owner_chat".into(),
            sender_open_id: "ou_owner".into(),
            text: format!("/bind {}", pairing.code),
        });
        assert!(ok.reply_to_open_id.unwrap().1.contains("绑定成功"));
        assert_eq!(
            engine.get_settings().mobile_feishu_bound_open_id.as_deref(),
            Some("ou_owner")
        );

        // Owner can query /status, stranger still blocked on both text and card click!
        let owner_status = mgr.process_inbound_event_for_test(FeishuInboundEvent::TextMessage {
            message_id: "om_4".into(),
            parent_id: None,
            chat_id: "oc_owner_chat".into(),
            sender_open_id: "ou_owner".into(),
            text: "/status".into(),
        });
        assert!(owner_status.reply_to_open_id.is_some());

        let stranger_status = mgr.process_inbound_event_for_test(FeishuInboundEvent::TextMessage {
            message_id: "om_5".into(),
            parent_id: None,
            chat_id: "oc_other".into(),
            sender_open_id: "ou_stranger".into(),
            text: "/status".into(),
        });
        assert!(stranger_status.reply_to_open_id.is_none());

        let stranger_card = mgr.process_inbound_event_for_test(FeishuInboundEvent::CardAction {
            open_message_id: "om_c1".into(),
            open_chat_id: None,
            operator_open_id: "ou_stranger".into(),
            action_value: json!({
                "tracka_action": "approve_allow",
                "approval_id": "ap_1"
            }),
        });
        assert!(stranger_card
            .card_ack
            .unwrap()["toast"]["content"]
            .as_str()
            .unwrap()
            .contains("未授权"));

        mgr.shutdown();
    }

    #[test]
    fn owner_commands_return_status_and_scrubbed_tail() {
        let engine = test_engine("tail");
        let platform: Arc<dyn PlatformBridge> = Arc::new(NoopPlatformBridge);
        let mgr = MobileBridgeManager::start(Arc::clone(&engine), platform);
        engine
            .bind_mobile_feishu_owner("ou_me", "oc_me")
            .expect("bind");

        let tr_path = PathBuf::from(std::env::temp_dir()).join(format!(
            "tracka-mobile-tail-{}.jsonl",
            std::process::id()
        ));
        std::fs::write(
            &tr_path,
            concat!(
                "{\"type\":\"user\",\"message\":{\"role\":\"user\",\"content\":\"修复登录接口 token sk-ant-api03-SECRET999999999999999999999\"}}\n",
                "{\"type\":\"assistant\",\"message\":{\"role\":\"assistant\",\"content\":\"已完成 auth.rs 修复并通过全部单测\"}}\n"
            ),
        )
        .unwrap();

        let env = RawHookEnvelope {
            agent: AgentKind::ClaudeCode,
            raw_event_name: "Stop".to_string(),
            environment: tracka_protocol::EnvContext::current_native(),
            cwd: Some("/tmp/demo-api".to_string()),
            client_pid: std::process::id(),
            parent_pid: None,
            agent_pid: None,
            host_app: None,
            captured_at_ms: now_epoch_ms(),
            stdin_truncated: false,
            stdin_json: json!({
                "session_id": "sess-mobile-1",
                "cwd": "/tmp/demo-api",
                "transcript_path": tr_path.to_string_lossy().to_string(),
            }),
        };
        engine.ingest_envelope(&env);

        let status = mgr.process_inbound_event_for_test(FeishuInboundEvent::TextMessage {
            message_id: "om_s".into(),
            parent_id: None,
            chat_id: "oc_me".into(),
            sender_open_id: "ou_me".into(),
            text: "/status".into(),
        });
        let st_txt = status.reply_to_open_id.unwrap().1;
        assert!(st_txt.contains("#1"));
        assert!(st_txt.contains("demo-api"));

        let tail = mgr.process_inbound_event_for_test(FeishuInboundEvent::TextMessage {
            message_id: "om_t".into(),
            parent_id: None,
            chat_id: "oc_me".into(),
            sender_open_id: "ou_me".into(),
            text: "/tail #1".into(),
        });
        let tail_txt = tail.reply_to_open_id.unwrap().1;
        assert!(tail_txt.contains("auth.rs"));
        assert!(!tail_txt.contains("SECRET999999999999999999999"));

        let _ = std::fs::remove_file(&tr_path);
        mgr.shutdown();
    }
}
