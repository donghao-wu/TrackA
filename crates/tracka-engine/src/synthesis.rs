use crate::engine::AppSettings;
use crate::git_diff::{collect_workspace_git_diff, GitDiffCache};
use crate::handoff::export_multi_session_handoff_markdown;
use crate::llm::{invoke_llm_completion, strip_think_blocks};
use crate::storage::SessionStore;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Mutex;
use tracka_adapters::cleaner::scrub_secrets;
use tracka_platform::CredentialVault;
use tracka_protocol::{
    now_epoch_ms, CommandRiskLevel, CrossSessionSynthesis, EnvContext, FileCollision,
    FileCollisionSessionRef, GitDiffSnapshot, SessionRecord, SessionStatus, WorkspaceAgentCount,
    WorkspaceBriefSnapshot, WorkspaceDecisionItem,
};

pub const MAX_SYNTHESIS_CONTEXT_BYTES: usize = 6 * 1024;
pub const MAX_SYNTHESIS_SESSIONS: usize = 12;
const RECENT_BRIEF_WINDOW_MS: i64 = 24 * 3_600 * 1_000;

fn fnv1a_64_hex(input: &str) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &b in input.as_bytes() {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{:016x}", hash)
}

fn truncate_utf8_bytes(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_string()
}

fn truncate_chars_clean(raw: &str, max_chars: usize) -> String {
    let single: String = raw
        .replace(['\r', '\n', '\t'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let chars: Vec<char> = single.chars().collect();
    if chars.len() <= max_chars {
        single
    } else {
        let mut out: String = chars[..max_chars.saturating_sub(1)].iter().collect();
        out.push('…');
        out
    }
}

pub fn session_display_title(s: &SessionRecord) -> String {
    if let Some(ref t) = s.session_title {
        let trimmed = t.trim();
        if !trimmed.is_empty() {
            return scrub_secrets(&truncate_chars_clean(trimmed, 72));
        }
    }
    if let Some(ref g) = s.context.goal {
        let trimmed = g.trim();
        if !trimmed.is_empty() {
            return scrub_secrets(&truncate_chars_clean(trimmed, 72));
        }
    }
    s.project_name.clone()
}

pub fn normalize_workspace_key(workspace_path: Option<&str>, project_name: &str) -> String {
    match workspace_path.map(str::trim).filter(|w| !w.is_empty()) {
        Some(wp) => format!(
            "ws:{}",
            wp.replace('\\', "/").trim_end_matches('/').to_lowercase()
        ),
        None => format!("proj:{}", project_name.trim().to_lowercase()),
    }
}

fn normalize_modified_file_path(raw_file: &str, workspace_path: Option<&str>) -> Option<(String, String)> {
    let cleaned = raw_file.trim().replace('\\', "/");
    if cleaned.is_empty() {
        return None;
    }
    let mut rel = cleaned.as_str();
    if let Some(wp) = workspace_path {
        let wp_norm = wp.trim().replace('\\', "/");
        let wp_trim = wp_norm.trim_end_matches('/');
        if !wp_trim.is_empty() {
            let rel_lower = rel.to_lowercase();
            let wp_lower = format!("{}/", wp_trim.to_lowercase());
            if rel_lower.starts_with(&wp_lower) && rel.len() > wp_trim.len() + 1 {
                rel = &rel[wp_trim.len() + 1..];
            }
        }
    }
    while let Some(stripped) = rel.strip_prefix("./") {
        rel = stripped;
    }
    let rel = rel.trim_start_matches('/').trim();
    if rel.is_empty() {
        return None;
    }
    Some((rel.to_lowercase(), rel.to_string()))
}

fn resolve_root_session_id<'a>(
    sid: &'a str,
    by_id: &'a HashMap<String, &'a SessionRecord>,
) -> &'a str {
    let mut cur = sid;
    let mut seen = HashSet::with_capacity(4);
    seen.insert(cur);
    while let Some(rec) = by_id.get(cur) {
        let Some(parent) = rec.parent_session_id.as_deref() else {
            break;
        };
        if !by_id.contains_key(parent) || !seen.insert(parent) {
            break;
        }
        cur = parent;
    }
    cur
}

/// Detects files modified by `>= 2` distinct root sessions (folding child subagents into their parent
/// so a parent and its own subagent never falsely trigger a self-collision).
pub fn detect_file_collisions(
    all_sessions: &[SessionRecord],
    target_root_ids: &HashSet<String>,
) -> (Vec<FileCollision>, usize) {
    let by_id: HashMap<String, &SessionRecord> = all_sessions
        .iter()
        .map(|s| (s.session_id.clone(), s))
        .collect();

    // Map normalized file key -> (display_rel_path, root_session_id -> FileCollisionSessionRef)
    let mut file_map: HashMap<String, (String, HashMap<String, FileCollisionSessionRef>)> =
        HashMap::new();

    for rec in all_sessions {
        let root_id = resolve_root_session_id(&rec.session_id, &by_id);
        if !target_root_ids.contains(root_id) {
            continue;
        }
        let Some(root_rec) = by_id.get(root_id).copied() else {
            continue;
        };
        let ws = root_rec
            .workspace_path
            .as_deref()
            .or(rec.workspace_path.as_deref());
        for f in &rec.context.modified_files {
            let Some((norm_key, display_rel)) = normalize_modified_file_path(f, ws) else {
                continue;
            };
            let entry = file_map
                .entry(norm_key)
                .or_insert_with(|| (display_rel.clone(), HashMap::new()));
            let ref_entry = entry
                .1
                .entry(root_rec.session_id.clone())
                .or_insert_with(|| FileCollisionSessionRef {
                    session_id: root_rec.session_id.clone(),
                    title: session_display_title(root_rec),
                    agent: root_rec.agent.clone(),
                    status: root_rec.status,
                    updated_at_ms: root_rec.status_changed_at_ms.max(rec.status_changed_at_ms),
                });
            if rec.status_changed_at_ms > ref_entry.updated_at_ms {
                ref_entry.updated_at_ms = rec.status_changed_at_ms;
            }
        }
    }

    let merged_files_count = file_map.len();
    let mut collisions: Vec<FileCollision> = file_map
        .into_values()
        .filter_map(|(rel_path, owners)| {
            if owners.len() < 2 {
                return None;
            }
            let mut sessions: Vec<FileCollisionSessionRef> = owners.into_values().collect();
            sessions.sort_by(|a, b| b.updated_at_ms.cmp(&a.updated_at_ms));
            Some(FileCollision { rel_path, sessions })
        })
        .collect();

    collisions.sort_by(|a, b| {
        b.sessions
            .len()
            .cmp(&a.sessions.len())
            .then_with(|| a.rel_path.cmp(&b.rel_path))
    });
    collisions.truncate(20);
    (collisions, merged_files_count)
}

fn status_cn(status: SessionStatus) -> &'static str {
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

fn is_waiting_or_blocked(status: SessionStatus) -> bool {
    matches!(
        status,
        SessionStatus::WaitingApproval
            | SessionStatus::WaitingInput
            | SessionStatus::Error
            | SessionStatus::Stalled
    )
}

fn decision_urgency_rank(item: &WorkspaceDecisionItem) -> u8 {
    match item.status {
        SessionStatus::WaitingApproval if item.risk_level == Some(CommandRiskLevel::High) => 0,
        SessionStatus::WaitingApproval => 1,
        SessionStatus::Error => 2,
        SessionStatus::WaitingInput => 3,
        SessionStatus::Stalled => 4,
        _ => 5,
    }
}

fn cached_workspace_git_diff(
    cache: Option<&Mutex<GitDiffCache>>,
    env: &EnvContext,
    ws: &str,
) -> Option<GitDiffSnapshot> {
    if let Some(c) = cache {
        if let Ok(mut guard) = c.lock() {
            if let Some(hit) = guard.get_fresh(env, ws) {
                return Some(hit);
            }
        }
    }
    let snap = collect_workspace_git_diff(env, ws).ok()?;
    if let Some(c) = cache {
        if let Ok(mut guard) = c.lock() {
            guard.put(env, ws, snap.clone());
        }
    }
    Some(snap)
}

/// Computes zero-token real-time Workspace Situation Snapshots across all active & recent (24h) sessions.
pub fn build_workspace_briefs(
    store: &SessionStore,
    git_cache: Option<&Mutex<GitDiffCache>>,
    now_ms: i64,
) -> Vec<WorkspaceBriefSnapshot> {
    let Ok(all_sessions) = store.list_sessions(true) else {
        return Vec::new();
    };
    let by_id: HashMap<String, &SessionRecord> = all_sessions
        .iter()
        .map(|s| (s.session_id.clone(), s))
        .collect();

    let cutoff = now_ms.saturating_sub(RECENT_BRIEF_WINDOW_MS);
    let eligible_roots: Vec<&SessionRecord> = all_sessions
        .iter()
        .filter(|s| {
            let is_root = match s.parent_session_id.as_deref() {
                None => true,
                Some(pid) => !by_id.contains_key(pid),
            };
            is_root && (!s.flags.archived || s.status_changed_at_ms >= cutoff)
        })
        .collect();

    struct RawWorkspaceGroup<'a> {
        workspace_key: String,
        base_name: String,
        workspace_path: Option<String>,
        environment: EnvContext,
        roots: Vec<&'a SessionRecord>,
    }

    let mut groups: BTreeMap<String, RawWorkspaceGroup<'_>> = BTreeMap::new();
    for s in eligible_roots {
        let key = normalize_workspace_key(s.workspace_path.as_deref(), &s.project_name);
        let entry = groups.entry(key.clone()).or_insert_with(|| RawWorkspaceGroup {
            workspace_key: key,
            base_name: s.project_name.clone(),
            workspace_path: s.workspace_path.clone(),
            environment: s.environment.clone(),
            roots: Vec::new(),
        });
        if entry.workspace_path.is_none() && s.workspace_path.is_some() {
            entry.workspace_path = s.workspace_path.clone();
        }
        entry.roots.push(s);
    }

    // Disambiguate colliding folder basenames across distinct paths (e.g. `work/app` vs `personal/app`)
    let mut name_counts: HashMap<String, usize> = HashMap::new();
    for g in groups.values() {
        *name_counts.entry(g.base_name.to_lowercase()).or_insert(0) += 1;
    }

    let mut snapshots: Vec<(i64, WorkspaceBriefSnapshot)> = Vec::with_capacity(groups.len());

    for mut g in groups.into_values() {
        g.roots
            .sort_by(|a, b| b.status_changed_at_ms.cmp(&a.status_changed_at_ms));
        let latest_ts = g
            .roots
            .first()
            .map(|r| r.status_changed_at_ms)
            .unwrap_or(0);

        let mut display_name = g.base_name.clone();
        if name_counts
            .get(&g.base_name.to_lowercase())
            .copied()
            .unwrap_or(0)
            > 1
        {
            if let Some(ref wp) = g.workspace_path {
                let norm = wp.replace('\\', "/");
                let parts: Vec<&str> = norm
                    .trim_end_matches('/')
                    .split('/')
                    .filter(|seg| !seg.is_empty())
                    .collect();
                if parts.len() >= 2 {
                    display_name = format!("{} ({})", g.base_name, parts[parts.len() - 2]);
                }
            }
        }

        let mut agent_map: HashMap<String, WorkspaceAgentCount> = HashMap::new();
        let mut branches_set: BTreeSet<String> = BTreeSet::new();
        let mut active_count = 0u32;
        let mut waiting_count = 0u32;
        let mut completed_count = 0u32;
        let mut decision_queue: Vec<WorkspaceDecisionItem> = Vec::new();
        let mut root_id_set: HashSet<String> = HashSet::with_capacity(g.roots.len());
        let mut session_ids: Vec<String> = Vec::with_capacity(g.roots.len());
        let mut has_unarchived = false;

        for s in &g.roots {
            root_id_set.insert(s.session_id.clone());
            session_ids.push(s.session_id.clone());
            if !s.flags.archived {
                has_unarchived = true;
            }
            if let Some(ref br) = s.git_branch {
                let b = br.trim();
                if !b.is_empty() {
                    branches_set.insert(b.to_string());
                }
            }

            let ag_entry = agent_map
                .entry(s.agent.as_str().to_string())
                .or_insert_with(|| WorkspaceAgentCount {
                    agent: s.agent.clone(),
                    active: 0,
                    waiting: 0,
                    completed: 0,
                    total: 0,
                });
            ag_entry.total += 1;

            if is_waiting_or_blocked(s.status) && !s.flags.archived {
                waiting_count += 1;
                ag_entry.waiting += 1;
                decision_queue.push(WorkspaceDecisionItem {
                    session_id: s.session_id.clone(),
                    title: session_display_title(s),
                    agent: s.agent.clone(),
                    status: s.status,
                    risk_level: s.risk_level,
                    reason: s
                        .status_reason
                        .as_deref()
                        .map(|r| scrub_secrets(&truncate_chars_clean(r, 96))),
                    status_changed_at_ms: s.status_changed_at_ms,
                });
            } else if s.status == SessionStatus::Running && !s.flags.archived {
                active_count += 1;
                ag_entry.active += 1;
            } else if s.status == SessionStatus::Completed || s.flags.archived {
                completed_count += 1;
                ag_entry.completed += 1;
            }
        }

        decision_queue.sort_by(|a, b| {
            decision_urgency_rank(a)
                .cmp(&decision_urgency_rank(b))
                .then_with(|| b.status_changed_at_ms.cmp(&a.status_changed_at_ms))
        });

        let mut agent_counts: Vec<WorkspaceAgentCount> = agent_map.into_values().collect();
        agent_counts.sort_by(|a, b| {
            (b.waiting + b.active)
                .cmp(&(a.waiting + a.active))
                .then_with(|| b.total.cmp(&a.total))
                .then_with(|| a.agent.as_str().cmp(b.agent.as_str()))
        });

        let (file_collisions, merged_files_count) =
            detect_file_collisions(&all_sessions, &root_id_set);

        // Reuse 5s-cached Git diff for workspaces with live or recent activity
        let (mut git_dirty_files, mut git_insertions, mut git_deletions) = (0u32, 0u64, 0u64);
        if has_unarchived || latest_ts >= cutoff {
            if let Some(ref wp) = g.workspace_path {
                if let Some(diff) = cached_workspace_git_diff(git_cache, &g.environment, wp) {
                    if diff.is_git_repo {
                        if let Some(br) = diff.branch.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                            branches_set.insert(br.to_string());
                        }
                        git_dirty_files = diff.files.len() as u32;
                        git_insertions = diff.total_insertions;
                        git_deletions = diff.total_deletions;
                    }
                }
            }
        }

        let cached_synthesis = store
            .get_latest_synthesis_for_scope("workspace", &g.workspace_key)
            .ok()
            .flatten();

        let snap = WorkspaceBriefSnapshot {
            workspace_key: g.workspace_key,
            project_name: display_name,
            workspace_path: g.workspace_path,
            environment: g.environment,
            branches: branches_set.into_iter().collect(),
            agent_counts,
            active_count,
            waiting_count,
            completed_count,
            total_sessions: g.roots.len() as u32,
            merged_files_count: merged_files_count as u32,
            git_dirty_files,
            git_insertions,
            git_deletions,
            file_collisions,
            decision_queue,
            session_ids,
            cached_synthesis,
        };
        snapshots.push((latest_ts, snap));
    }

    snapshots.sort_by(|(ts_a, a), (ts_b, b)| {
        b.waiting_count
            .cmp(&a.waiting_count)
            .then_with(|| b.file_collisions.len().cmp(&a.file_collisions.len()))
            .then_with(|| b.active_count.cmp(&a.active_count))
            .then_with(|| ts_b.cmp(ts_a))
    });

    snapshots.into_iter().map(|(_, s)| s).collect()
}

fn build_cross_session_sampling_context(
    selected: &[SessionRecord],
    collisions: &[FileCollision],
    git_diffs: &[(String, GitDiffSnapshot)],
) -> (String, String) {
    let mut raw = String::with_capacity(2048);
    let mut sorted_ids: Vec<&str> = selected.iter().map(|s| s.session_id.as_str()).collect();
    sorted_ids.sort_unstable();

    raw.push_str(&format!("涉及会话数: {}\n", selected.len()));
    if !git_diffs.is_empty() {
        raw.push_str("工作区实时 Git 状态:\n");
        for (proj, gd) in git_diffs {
            let br = gd.branch.as_deref().unwrap_or("HEAD");
            raw.push_str(&format!(
                "- {} ({}): {} 个变更文件 (+{} / -{})\n",
                proj,
                br,
                gd.files.len(),
                gd.total_insertions,
                gd.total_deletions
            ));
        }
    }

    if !collisions.is_empty() {
        raw.push_str("多会话文件碰撞:\n");
        for c in collisions.iter().take(8) {
            let actors: Vec<String> = c
                .sessions
                .iter()
                .map(|r| format!("{}[{}]", r.title, r.agent.display_name()))
                .collect();
            raw.push_str(&format!("- {}: {}\n", c.rel_path, actors.join(" vs ")));
        }
    }

    raw.push_str("会话明细:\n");
    for s in selected.iter().take(MAX_SYNTHESIS_SESSIONS) {
        raw.push_str(&format!(
            "\n### {} | {} | {} | {}\n",
            session_display_title(s),
            s.project_name,
            s.agent.display_name(),
            status_cn(s.status)
        ));
        if let Some(ref br) = s.git_branch {
            raw.push_str(&format!("分支: {br}\n"));
        }
        if let Some(ref reason) = s.status_reason {
            if !reason.trim().is_empty() {
                raw.push_str(&format!("卡点/原因: {}\n", reason.trim()));
            }
        }
        if let Some(ref anchor) = s.memory_anchor {
            raw.push_str(&format!(
                "锚点意图: {}\n锚点进展: {}\n锚点下一步: {}\n",
                anchor.intent, anchor.progress, anchor.next_action
            ));
        } else {
            if let Some(ref g) = s.context.goal {
                if !g.trim().is_empty() {
                    raw.push_str(&format!("目标: {}\n", g.trim()));
                }
            }
            if let Some(ref f) = s.context.current_focus {
                if !f.trim().is_empty() {
                    raw.push_str(&format!("当前焦点: {}\n", f.trim()));
                }
            }
            if let Some(ref c) = s.context.last_agent_conclusion {
                if !c.trim().is_empty() {
                    raw.push_str(&format!("最新结论: {}\n", c.trim()));
                }
            }
        }
        if let Some(ref note) = s.context.user_note {
            if !note.trim().is_empty() {
                raw.push_str(&format!("开发者备忘: {}\n", note.trim()));
            }
        }
        if !s.context.steps.is_empty() {
            let done_cnt = s
                .context
                .steps
                .iter()
                .filter(|st| st.status == "done" || st.status == "completed")
                .count();
            raw.push_str(&format!(
                "步骤进度: {}/{}\n",
                done_cnt,
                s.context.steps.len()
            ));
        }
        if !s.context.modified_files.is_empty() {
            let sample: Vec<&str> = s
                .context
                .modified_files
                .iter()
                .rev()
                .take(8)
                .map(String::as_str)
                .collect();
            raw.push_str(&format!("改动文件: {}\n", sample.join(", ")));
        }
    }

    // Security redline: ALWAYS scrub secrets BEFORE byte truncation
    let scrubbed = scrub_secrets(&raw);
    let bounded = truncate_utf8_bytes(&scrubbed, MAX_SYNTHESIS_CONTEXT_BYTES);
    let hash_input = format!("{}|{}", sorted_ids.join(","), bounded);
    let hash = fnv1a_64_hex(&hash_input);
    (bounded, hash)
}

fn build_local_deterministic_synthesis(
    synthesis_id: String,
    scope_kind: String,
    scope_key: String,
    title: String,
    selected: &[SessionRecord],
    collisions: &[FileCollision],
    git_diffs: &[(String, GitDiffSnapshot)],
    source_hash: String,
    now_ms: i64,
) -> CrossSessionSynthesis {
    let mut projects: BTreeSet<String> = BTreeSet::new();
    let mut agents: BTreeSet<String> = BTreeSet::new();
    let mut active = 0usize;
    let mut waiting = 0usize;
    let mut completed = 0usize;

    let mut completed_items: Vec<String> = Vec::new();
    let mut open_risks: Vec<String> = Vec::new();
    let mut next_steps: Vec<String> = Vec::new();

    for s in selected {
        projects.insert(s.project_name.clone());
        agents.insert(s.agent.display_name().to_string());
        let stitle = session_display_title(s);
        let ag = s.agent.display_name();

        if is_waiting_or_blocked(s.status) {
            waiting += 1;
            let detail = s
                .status_reason
                .as_deref()
                .or(s.memory_anchor.as_ref().map(|a| a.next_action.as_str()))
                .unwrap_or("等待开发者介入");
            open_risks.push(scrub_secrets(&format!(
                "[{} · {}] {}: {}",
                ag,
                status_cn(s.status),
                stitle,
                truncate_chars_clean(detail, 72)
            )));
            next_steps.push(scrub_secrets(&format!(
                "优先处理「{}」({}) 的{}阻塞",
                stitle,
                ag,
                status_cn(s.status)
            )));
        } else if s.status == SessionStatus::Running {
            active += 1;
            let focus = s
                .context
                .current_focus
                .as_deref()
                .or(s.memory_anchor.as_ref().map(|a| a.progress.as_str()))
                .unwrap_or("正在推进中");
            open_risks.push(scrub_secrets(&format!(
                "[{} · 进行中] {}: {}",
                ag,
                stitle,
                truncate_chars_clean(focus, 72)
            )));
        } else {
            completed += 1;
            let summary = s
                .memory_anchor
                .as_ref()
                .map(|a| a.progress.as_str())
                .or(s.context.last_agent_conclusion.as_deref())
                .or(s.context.goal.as_deref())
                .unwrap_or("已完成阶段性改动");
            completed_items.push(scrub_secrets(&format!(
                "[{}] {}: {}",
                ag,
                stitle,
                truncate_chars_clean(summary, 76)
            )));
            if let Some(ref anchor) = s.memory_anchor {
                if !anchor.next_action.trim().is_empty() && next_steps.len() < 4 {
                    next_steps.push(scrub_secrets(&format!(
                        "「{}」后续: {}",
                        stitle,
                        truncate_chars_clean(&anchor.next_action, 64)
                    )));
                }
            }
        }
    }

    for c in collisions.iter().take(4) {
        let owners: Vec<String> = c
            .sessions
            .iter()
            .map(|r| format!("{}({})", r.title, r.agent.display_name()))
            .collect();
        open_risks.insert(
            0,
            scrub_secrets(&format!(
                "文件碰撞 `{}`：同时被 {} 修改，建议先核对 Git Diff",
                c.rel_path,
                owners.join(" / ")
            )),
        );
    }

    if !collisions.is_empty() {
        next_steps.insert(
            0,
            format!(
                "核对 {} 个跨会话碰撞文件（首项 `{}`）防止覆盖",
                collisions.len(),
                collisions[0].rel_path
            ),
        );
    }

    let git_suffix = if let Some((_, gd)) = git_diffs.first() {
        if gd.files.is_empty() {
            "；工作区 Git 干净".to_string()
        } else {
            format!(
                "；工作区当前 {} 个未提交改动 (+{} / -{})",
                gd.files.len(),
                gd.total_insertions,
                gd.total_deletions
            )
        }
    } else {
        String::new()
    };

    let overview = format!(
        "覆盖 {} 个项目（{}），共 {} 个会话（{}）：{} 待处理、{} 进行中、{} 已完成{}。",
        projects.len(),
        projects.into_iter().collect::<Vec<_>>().join(" / "),
        selected.len(),
        agents.into_iter().collect::<Vec<_>>().join(" + "),
        waiting,
        active,
        completed,
        git_suffix
    );

    if completed_items.is_empty() {
        completed_items.push("当前选中会话尚无已归档交付，均在推进或等待处理中。".to_string());
    }
    if open_risks.is_empty() {
        open_risks.push("暂无阻塞卡点或跨 Agent 文件碰撞。".to_string());
    }
    if next_steps.is_empty() {
        next_steps.push("复核已改动文件并通过测试后提交推送，或复制合并接力 Prompt 继续推进。".to_string());
    }

    completed_items.truncate(6);
    open_risks.truncate(6);
    next_steps.truncate(5);

    CrossSessionSynthesis {
        synthesis_id,
        scope_kind,
        scope_key,
        title,
        session_ids: selected.iter().map(|s| s.session_id.clone()).collect(),
        source_hash,
        overview,
        completed_items,
        open_risks,
        next_steps,
        file_collisions: collisions.to_vec(),
        provider_label: "local".to_string(),
        generated_at_ms: now_ms,
    }
}

fn extract_json_object_tolerant(raw: &str) -> Option<Value> {
    let stripped = strip_think_blocks(raw);
    let trimmed = stripped.trim();
    if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
        if v.is_object() {
            return Some(v);
        }
    }
    let start = trimmed.find('{')?;
    let end = trimmed.rfind('}')?;
    if end <= start {
        return None;
    }
    serde_json::from_str::<Value>(&trimmed[start..=end])
        .ok()
        .filter(|v| v.is_object())
}

fn collect_git_diffs_for_sessions(
    sessions: &[SessionRecord],
    git_cache: Option<&Mutex<GitDiffCache>>,
) -> Vec<(String, GitDiffSnapshot)> {
    let mut seen_ws: HashSet<String> = HashSet::new();
    let mut out = Vec::new();
    for s in sessions {
        let Some(ref wp) = s.workspace_path else {
            continue;
        };
        let key = normalize_workspace_key(Some(wp), &s.project_name);
        if !seen_ws.insert(key) {
            continue;
        }
        if let Some(gd) = cached_workspace_git_diff(git_cache, &s.environment, wp) {
            if gd.is_git_repo {
                out.push((s.project_name.clone(), gd));
            }
        }
        if out.len() >= 3 {
            break;
        }
    }
    out
}

/// Synthesizes multiple sessions (or an entire workspace) into a structured 4-part situation brief,
/// backed by SQLite `source_hash` idempotent caching and optional LLM deep distillation.
#[allow(clippy::too_many_arguments)]
pub fn synthesize_sessions(
    store: &SessionStore,
    git_cache: Option<&Mutex<GitDiffCache>>,
    settings: &AppSettings,
    vault: &dyn CredentialVault,
    session_ids: &[String],
    scope_kind: &str,
    scope_key: &str,
    use_llm: bool,
    force_refresh: bool,
) -> Result<CrossSessionSynthesis, String> {
    if session_ids.is_empty() {
        return Err("请至少选择一个会话进行跨会话综合".to_string());
    }

    let all_sessions = store.list_sessions(true).map_err(|e| e.to_string())?;
    let id_set: HashSet<&str> = session_ids.iter().map(String::as_str).collect();
    let mut selected: Vec<SessionRecord> = all_sessions
        .iter()
        .filter(|s| id_set.contains(s.session_id.as_str()))
        .cloned()
        .collect();
    if selected.is_empty() {
        return Err("未找到所选会话记录".to_string());
    }
    selected.sort_by(|a, b| b.status_changed_at_ms.cmp(&a.status_changed_at_ms));
    selected.truncate(MAX_SYNTHESIS_SESSIONS);

    let root_id_set: HashSet<String> = selected.iter().map(|s| s.session_id.clone()).collect();
    let (collisions, _merged_cnt) = detect_file_collisions(&all_sessions, &root_id_set);
    let git_diffs = collect_git_diffs_for_sessions(&selected, git_cache);
    let (bounded_ctx, source_hash) =
        build_cross_session_sampling_context(&selected, &collisions, &git_diffs);

    let norm_scope_kind = if scope_kind.eq_ignore_ascii_case("workspace") {
        "workspace".to_string()
    } else {
        "selection".to_string()
    };
    let effective_scope_key = if scope_key.trim().is_empty() {
        let mut sorted: Vec<&str> = selected.iter().map(|s| s.session_id.as_str()).collect();
        sorted.sort_unstable();
        format!("sel:{}", fnv1a_64_hex(&sorted.join(",")))
    } else {
        scope_key.trim().to_string()
    };

    let llm_available =
        !settings.llm_mode.trim().is_empty() && !settings.llm_mode.eq_ignore_ascii_case("off");
    let want_llm = use_llm && llm_available;

    // Cache hit check (0 Token!)
    if !force_refresh {
        if let Ok(Some(cached)) =
            store.get_latest_synthesis_for_scope(&norm_scope_kind, &effective_scope_key)
        {
            let hash_matches = cached.source_hash == source_hash;
            let provider_ok = !want_llm || cached.provider_label != "local";
            if hash_matches && provider_ok {
                return Ok(cached);
            }
        }
    }

    let now_ms = now_epoch_ms();
    let projects: BTreeSet<&str> = selected.iter().map(|s| s.project_name.as_str()).collect();
    let title = if norm_scope_kind == "workspace" {
        format!(
            "{} 工作区综合态势",
            projects.iter().next().copied().unwrap_or("项目")
        )
    } else if projects.len() == 1 {
        format!(
            "{} ({} 会话综合)",
            projects.iter().next().copied().unwrap_or("项目"),
            selected.len()
        )
    } else {
        format!("跨项目综合 ({} 项目 · {} 会话)", projects.len(), selected.len())
    };

    let synthesis_id = format!(
        "syn:{}:{}",
        norm_scope_kind,
        fnv1a_64_hex(&effective_scope_key)
    );

    let local_fallback = build_local_deterministic_synthesis(
        synthesis_id.clone(),
        norm_scope_kind.clone(),
        effective_scope_key.clone(),
        title.clone(),
        &selected,
        &collisions,
        &git_diffs,
        source_hash.clone(),
        now_ms,
    );

    let result = if want_llm {
        let system_prompt = "你是极简精准的研发态势中枢。请将下面来自多个 AI 编码会话与 Git 工作区的上下文综合为严格 JSON（仅输出 JSON 对象，不含 Markdown 代码块，简体中文，0 emoji，不编造事实）：\n\
        {\"overview\":\"1-2句概括全局主线与当前总体状态(<=110字)\",\"completed\":[\"已完成交付条目(附Agent名，最多5条)\"],\"open_risks\":[\"未完成项/文件碰撞冲突/待拍板卡点(最多5条)\"],\"next_steps\":[\"按优先级排序的明确下一步(最多4条)\"]}";
        let user_prompt = format!("请综合以下跨会话研发态势：\n\n{bounded_ctx}");
        let (raw_reply, provider_label) =
            invoke_llm_completion(settings, vault, system_prompt, &user_prompt, 1400)?;
        let parsed = extract_json_object_tolerant(&raw_reply)
            .ok_or_else(|| "模型未返回合法的跨会话综合 JSON 结构".to_string())?;

        let parse_list = |key: &str, max_items: usize, fallback: Vec<String>| -> Vec<String> {
            let items: Vec<String> = parsed
                .get(key)
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(|s| scrub_secrets(&truncate_chars_clean(s, 110)))
                        .filter(|s| !s.is_empty())
                        .take(max_items)
                        .collect()
                })
                .unwrap_or_default();
            if items.is_empty() {
                fallback
            } else {
                items
            }
        };

        let overview = parsed
            .get("overview")
            .and_then(Value::as_str)
            .map(|s| scrub_secrets(&truncate_chars_clean(s, 140)))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| local_fallback.overview.clone());

        CrossSessionSynthesis {
            synthesis_id,
            scope_kind: norm_scope_kind,
            scope_key: effective_scope_key,
            title,
            session_ids: selected.iter().map(|s| s.session_id.clone()).collect(),
            source_hash,
            overview,
            completed_items: parse_list("completed", 6, local_fallback.completed_items),
            open_risks: parse_list("open_risks", 6, local_fallback.open_risks),
            next_steps: parse_list("next_steps", 5, local_fallback.next_steps),
            file_collisions: collisions,
            provider_label,
            generated_at_ms: now_ms,
        }
    } else {
        local_fallback
    };

    let _ = store.upsert_cross_session_synthesis(&result);
    Ok(result)
}

/// Generates a unified, secret-scrubbed, zero-emoji Multi-Session Handoff Prompt Markdown
/// (optionally compressed via configured LLM to <= 600 chars for fresh chat injection).
pub fn build_multi_session_handoff(
    store: &SessionStore,
    git_cache: Option<&Mutex<GitDiffCache>>,
    settings: &AppSettings,
    vault: &dyn CredentialVault,
    session_ids: &[String],
    use_llm: bool,
) -> Result<String, String> {
    if session_ids.is_empty() {
        return Err("请至少选择一个会话以生成合并接力 Prompt".to_string());
    }
    let all_sessions = store.list_sessions(true).map_err(|e| e.to_string())?;
    let id_set: HashSet<&str> = session_ids.iter().map(String::as_str).collect();
    let mut selected: Vec<SessionRecord> = all_sessions
        .iter()
        .filter(|s| id_set.contains(s.session_id.as_str()))
        .cloned()
        .collect();
    if selected.is_empty() {
        return Err("未找到所选会话记录".to_string());
    }
    selected.sort_by(|a, b| b.status_changed_at_ms.cmp(&a.status_changed_at_ms));
    selected.truncate(MAX_SYNTHESIS_SESSIONS);

    let root_id_set: HashSet<String> = selected.iter().map(|s| s.session_id.clone()).collect();
    let (collisions, _) = detect_file_collisions(&all_sessions, &root_id_set);
    let git_diffs = collect_git_diffs_for_sessions(&selected, git_cache);

    let base_md = export_multi_session_handoff_markdown(&selected, &collisions, &git_diffs);

    let llm_available =
        !settings.llm_mode.trim().is_empty() && !settings.llm_mode.eq_ignore_ascii_case("off");
    if use_llm && llm_available {
        let sys = "你是资深架构师，请将下面多 Agent 合并交接文档压缩成一份高密度、可直接粘贴到全新编码会话开头的接力 Prompt（Markdown，简体中文，0 emoji，不超过 600 字），必须保留：1) 总体目标；2) 已完成交付与关键改动文件；3) 文件冲突提醒与当前未完成卡点；4) 立即执行的下一步。";
        let scrubbed = scrub_secrets(&base_md);
        let bounded = truncate_utf8_bytes(&scrubbed, MAX_SYNTHESIS_CONTEXT_BYTES);
        if let Ok((compressed, _)) = invoke_llm_completion(settings, vault, sys, &bounded, 1600) {
            let clean = scrub_secrets(strip_think_blocks(&compressed).trim());
            if !clean.is_empty() {
                return Ok(clean);
            }
        }
    }

    Ok(base_md)
}
