use crate::engine::AppSettings;
use crate::llm::{invoke_llm_completion, strip_think_blocks, MAX_SAMPLING_CONTEXT_BYTES};
use crate::storage::SessionStore;
use crate::telemetry::{format_local_mm_dd, local_day_start_epoch_ms, PricingCatalog};
use std::collections::{BTreeMap, HashMap};
use tracka_adapters::cleaner::scrub_secrets;
use tracka_platform::CredentialVault;
use tracka_protocol::{SessionRecord, SessionStatus};

const DAY_MS: i64 = 86_400_000;

fn status_cn_label(status: SessionStatus) -> &'static str {
    match status {
        SessionStatus::WaitingApproval => "待审批",
        SessionStatus::WaitingInput => "待回复",
        SessionStatus::Running => "进行中",
        SessionStatus::Completed => "已完成",
        SessionStatus::Error => "异常",
        SessionStatus::Stalled => "疑似卡死",
        SessionStatus::Idle => "待命",
        SessionStatus::Archived => "已归档",
    }
}

fn format_tokens_human(tok: u64) -> String {
    if tok >= 1_000_000 {
        format!("{:.2}M", tok as f64 / 1_000_000.0)
    } else if tok >= 1_000 {
        format!("{:.1}K", tok as f64 / 1_000.0)
    } else {
        tok.to_string()
    }
}

/// Generates a zero-emoji, secret-scrubbed Markdown Daily / Weekly AI Engineering Digest
/// aggregating cross-agent sessions and exact local `usage_ledger` telemetry (PRD v0.2 M6 / Phase 10).
pub fn build_daily_digest(
    store: &SessionStore,
    pricing: &PricingCatalog,
    settings: &AppSettings,
    vault: &dyn CredentialVault,
    range: &str,
    use_llm: bool,
    now_ms: i64,
    tz_offset_ms: i64,
) -> Result<String, String> {
    let today_start = local_day_start_epoch_ms(now_ms, tz_offset_ms);
    let (start_ms, end_ms, title_label) = match range.trim().to_ascii_lowercase().as_str() {
        "yesterday" => (
            today_start - DAY_MS,
            today_start,
            format!(
                "昨日 AI 研发复盘日报 ({})",
                format_local_mm_dd(today_start - DAY_MS, tz_offset_ms)
            ),
        ),
        "7d" | "week" => (
            today_start - 6 * DAY_MS,
            now_ms + 1,
            format!(
                "近 7 天 AI 研发复盘周报 ({} ~ {})",
                format_local_mm_dd(today_start - 6 * DAY_MS, tz_offset_ms),
                format_local_mm_dd(today_start, tz_offset_ms)
            ),
        ),
        "30d" | "month" => (
            today_start - 29 * DAY_MS,
            now_ms + 1,
            format!(
                "近 30 天 AI 研发复盘月报 ({} ~ {})",
                format_local_mm_dd(today_start - 29 * DAY_MS, tz_offset_ms),
                format_local_mm_dd(today_start, tz_offset_ms)
            ),
        ),
        _ => (
            today_start,
            now_ms + 1,
            format!(
                "今日 AI 研发复盘日报 ({})",
                format_local_mm_dd(today_start, tz_offset_ms)
            ),
        ),
    };

    let raw_sessions = store
        .list_sessions_in_time_range(start_ms, end_ms)
        .map_err(|e| e.to_string())?;
    let in_range_ids: std::collections::HashSet<String> =
        raw_sessions.iter().map(|s| s.session_id.clone()).collect();
    let sessions: Vec<SessionRecord> = raw_sessions
        .into_iter()
        .filter(|s| match s.parent_session_id.as_deref() {
            None => true,
            Some(pid) => {
                !in_range_ids.contains(pid) && store.get_session(pid).ok().flatten().is_none()
            }
        })
        .collect();

    let range_totals = store
        .query_usage_totals_in_range(start_ms, end_ms, pricing)
        .unwrap_or_default();
    let total_tokens = range_totals.total_tokens;
    let cache_hit_pct = range_totals.cache_hit_pct;
    let est_cost_usd = range_totals.estimated_cost_usd;
    let turn_count = range_totals.turn_count;

    // Group sessions by normalized workspace_path (when present) and disambiguate colliding basenames (BH2-06 / AUD-10)
    struct ProjectGroup<'a> {
        base_name: String,
        workspace_path: Option<String>,
        items: Vec<&'a SessionRecord>,
    }
    let mut raw_groups: BTreeMap<String, ProjectGroup<'_>> = BTreeMap::new();
    for s in &sessions {
        let key = match s.workspace_path.as_deref().map(str::trim).filter(|w| !w.is_empty()) {
            Some(wp) => format!(
                "ws:{}",
                wp.replace('\\', "/").trim_end_matches('/').to_lowercase()
            ),
            None => format!("proj:{}", s.project_name.trim().to_lowercase()),
        };
        let entry = raw_groups.entry(key).or_insert_with(|| ProjectGroup {
            base_name: s.project_name.clone(),
            workspace_path: s.workspace_path.clone(),
            items: Vec::new(),
        });
        entry.items.push(s);
    }

    let mut name_counts: HashMap<String, usize> = HashMap::new();
    for grp in raw_groups.values() {
        *name_counts
            .entry(grp.base_name.to_lowercase())
            .or_insert(0) += 1;
    }

    let mut by_project: BTreeMap<String, Vec<&SessionRecord>> = BTreeMap::new();
    for grp in raw_groups.into_values() {
        let mut display_name = grp.base_name.clone();
        if name_counts
            .get(&grp.base_name.to_lowercase())
            .copied()
            .unwrap_or(0)
            > 1
        {
            if let Some(ref wp) = grp.workspace_path {
                let norm = wp.replace('\\', "/");
                let parts: Vec<&str> = norm
                    .trim_end_matches('/')
                    .split('/')
                    .filter(|seg| !seg.is_empty())
                    .collect();
                if parts.len() >= 2 {
                    display_name = format!("{} ({})", grp.base_name, parts[parts.len() - 2]);
                }
            }
        }
        by_project
            .entry(display_name)
            .or_default()
            .extend(grp.items);
    }

    let mut md = String::with_capacity(2048);
    md.push_str(&format!("# TrackA {title_label}\n\n"));
    md.push_str("## 1. 算力与会话总览\n\n");
    md.push_str(&format!(
        "- **活跃 / 推进会话**: {} 个（覆盖 {} 个项目仓库）\n",
        sessions.len(),
        by_project.len()
    ));
    let turn_suffix = if turn_count > 0 {
        format!(" · {} 轮对话", turn_count)
    } else {
        String::new()
    };
    md.push_str(&format!(
        "- **Token 消耗**: {} tok（缓存命中率 {:.1}% · 参考成本 ${:.2}{}）\n\n",
        format_tokens_human(total_tokens),
        cache_hit_pct,
        est_cost_usd,
        turn_suffix
    ));

    if by_project.is_empty() {
        md.push_str("该时间段内暂无记录到的 AI 编码会话。\n");
        return Ok(md);
    }

    md.push_str("## 2. 按项目研发进展\n\n");
    for (project, items) in &by_project {
        let mut branches: Vec<&str> = items
            .iter()
            .filter_map(|s| s.git_branch.as_deref())
            .collect();
        branches.sort_unstable();
        branches.dedup();
        let branch_hint = if branches.is_empty() {
            String::new()
        } else {
            format!(" (`{}`)", branches.join(", "))
        };
        md.push_str(&format!("### {project}{branch_hint}\n\n"));

        for s in items {
            let status_cn = status_cn_label(s.status);
            let files_hint = if s.context.modified_files.is_empty() {
                String::new()
            } else {
                format!(" · 改动 {} 文件", s.context.modified_files.len())
            };

            if let Some(ref anchor) = s.memory_anchor {
                md.push_str(&format!(
                    "- **[{} · {}]** {}{}\n  - 进展: {}\n  - 下一步: {}\n",
                    s.agent.display_name(),
                    status_cn,
                    scrub_secrets(&anchor.intent),
                    files_hint,
                    scrub_secrets(&anchor.progress),
                    scrub_secrets(&anchor.next_action)
                ));
            } else {
                let goal = s
                    .context
                    .goal
                    .as_deref()
                    .or(s.context.current_focus.as_deref())
                    .unwrap_or("推进项目任务");
                md.push_str(&format!(
                    "- **[{} · {}]** {}{}\n",
                    s.agent.display_name(),
                    status_cn,
                    scrub_secrets(goal),
                    files_hint
                ));
                if let Some(ref conc) = s.context.last_agent_conclusion {
                    if !conc.trim().is_empty() {
                        md.push_str(&format!("  - 结论: {}\n", scrub_secrets(conc.trim())));
                    }
                }
            }
            if let Some(ref note) = s.context.user_note {
                if !note.trim().is_empty() {
                    md.push_str(&format!("  - 备忘: {}\n", scrub_secrets(note.trim())));
                }
            }
        }
        md.push('\n');
    }

    if use_llm
        && !settings.llm_mode.trim().is_empty()
        && !settings.llm_mode.trim().eq_ignore_ascii_case("off")
    {
        let sys = "你是研发团队效率助理。请基于下面的多 Agent 研发日志，提炼 3 到 5 条可直接用于站会同步的精炼交付要点（Markdown 列表，简体中文，0 emoji，每条不超过 50 字，不编造事实）。";
        let mut bounded = scrub_secrets(&md);
        if bounded.len() > MAX_SAMPLING_CONTEXT_BYTES {
            let mut end = MAX_SAMPLING_CONTEXT_BYTES;
            while end > 0 && !bounded.is_char_boundary(end) {
                end -= 1;
            }
            bounded.truncate(end);
        }
        if let Ok((highlights, _)) = invoke_llm_completion(settings, vault, sys, &bounded, 1024) {
            let clean_hl = scrub_secrets(strip_think_blocks(&highlights).trim());
            if !clean_hl.is_empty() {
                let mut combined = String::with_capacity(md.len() + clean_hl.len() + 64);
                combined.push_str(&format!("# TrackA {title_label}\n\n"));
                combined.push_str("## 站会交付要点 (AI 提炼)\n\n");
                combined.push_str(&clean_hl);
                combined.push_str("\n\n---\n\n");
                // Strip duplicate H1 from `md`
                let body = md
                    .split_once("\n\n")
                    .map(|(_, rest)| rest)
                    .unwrap_or(&md);
                combined.push_str(body);
                return Ok(combined);
            }
        }
    }

    Ok(md)
}
