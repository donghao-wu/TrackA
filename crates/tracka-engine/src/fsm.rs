use crate::storage::{SessionStore, StorageError};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use tracka_adapters::cleaner::{
    is_safe_local_file_path, project_name_from_workspace, read_git_branch,
    sanitize_prompt_for_goal, scrub_secrets,
};
use tracka_adapters::{resolve_host_readable_path, AgentAdapter, NormalizedEvent};
use tracka_protocol::{
    AgentKind, ApprovalConfidence, CommandRiskLevel, ContextSnapshot, GoalSource, HostWindowRef,
    SessionFlags, SessionRecord, SessionStatus, StepItem, TokenTurnUsage,
};

const MAX_TURN_BASELINE_ENTRIES: usize = 512;

/// Tracks per-turn baseline `(tool_call_count, modified_files_len, turn_started_at_ms)`
/// so the PRD `<8s` short-turn anti-noise rule evaluates **current-turn** delta rather than
/// lifetime totals (preventing Turn 2+ quick Q&As from falsely triggering unread badges).
fn turn_baselines() -> &'static Mutex<HashMap<String, (u32, usize, Option<i64>)>> {
    static MAP: OnceLock<Mutex<HashMap<String, (u32, usize, Option<i64>)>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

fn record_turn_baseline(session_id: &str, tools: u32, files: usize, turn_started_at_ms: Option<i64>) {
    if let Ok(mut map) = turn_baselines().lock() {
        if map.len() >= MAX_TURN_BASELINE_ENTRIES && !map.contains_key(session_id) {
            map.clear();
        }
        map.insert(session_id.to_string(), (tools, files, turn_started_at_ms));
    }
}

fn current_turn_deltas(rec: &SessionRecord) -> (u32, usize) {
    if let Ok(map) = turn_baselines().lock() {
        if let Some(&(base_tools, base_files, base_ts)) = map.get(&rec.session_id) {
            if base_ts == rec.turn_started_at_ms {
                return (
                    rec.context.tool_call_count.saturating_sub(base_tools),
                    rec.context.modified_files.len().saturating_sub(base_files),
                );
            }
        }
    }
    (rec.context.tool_call_count, rec.context.modified_files.len())
}

fn clear_turn_baseline(session_id: &str) {
    if let Ok(mut map) = turn_baselines().lock() {
        map.remove(session_id);
    }
}

fn canonical_cursor_host_app() -> String {
    if cfg!(windows) {
        "Cursor.exe".to_string()
    } else {
        "Cursor".to_string()
    }
}

fn sanitize_host_app_for_agent(agent: &AgentKind, raw: Option<String>) -> Option<String> {
    if *agent == AgentKind::Cursor {
        return match raw {
            Some(ref s) if s.to_ascii_lowercase().contains("cursor") => raw,
            _ => Some(canonical_cursor_host_app()),
        };
    }
    raw
}

fn is_cursor_hooks_dir_workspace(wp: &str) -> bool {
    wp.replace('\\', "/")
        .trim()
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .is_some_and(|seg| seg.eq_ignore_ascii_case(".cursor"))
}

/// If a Cursor session initially captured Cursor's own `~/.cursor` hooks directory (or no workspace),
/// heals `workspace_path`, `project_name`, `host_window.workspace_matcher`, `workspace_ancestors`,
/// `deep_link_uri`, and `git_branch` from Cursor 3.34+ Molten's `molten-search-index.sqlite`.
pub fn heal_cursor_workspace_from_molten(rec: &mut SessionRecord) -> bool {
    if rec.agent != AgentKind::Cursor {
        return false;
    }
    let needs_ws = rec.workspace_path.is_none()
        || rec.project_name.eq_ignore_ascii_case(".cursor")
        || rec
            .workspace_path
            .as_deref()
            .is_some_and(is_cursor_hooks_dir_workspace);
    if !needs_ws {
        return false;
    }
    let Some(meta) = crate::session_title::lookup_cursor_molten_metadata(rec) else {
        return false;
    };
    let mut changed = false;
    if let Some(ws) = meta.workspace {
        if !is_cursor_hooks_dir_workspace(&ws) {
            rec.project_name = project_name_from_workspace(Some(&ws));
            rec.host_window.workspace_matcher = Some(rec.project_name.clone());
            rec.host_window.workspace_ancestors = workspace_ancestors_from_path(Some(&ws));
            rec.host_window.deep_link_uri = Some(build_cursor_deep_link(&ws));
            if rec.context.goal_source == GoalSource::FallbackWorkspace {
                rec.context.goal = Some(format!("{} 会话进行中", rec.project_name));
            }
            let host_wp = resolve_host_readable_path(&ws, &rec.environment);
            rec.git_branch = read_git_branch(&host_wp.to_string_lossy()).or(meta.branch);
            rec.workspace_path = Some(ws);
            changed = true;
        }
    }
    if let Some(title) = meta.title {
        if rec.session_title.as_deref() != Some(title.as_str()) {
            rec.session_title = Some(title.clone());
            rec.host_window.session_title_hint = Some(title);
            changed = true;
        }
    }
    changed
}

fn build_cursor_deep_link(workspace_path: &str) -> String {
    let normalized = workspace_path
        .trim()
        .replace('\\', "/");
    let clean = normalized
        .strip_prefix("//?/")
        .unwrap_or(&normalized)
        .trim_start_matches('/')
        .trim_end_matches('/');
    let mut encoded = String::with_capacity(clean.len() + 24);
    encoded.push_str("cursor://file/");
    for b in clean.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' | b':' => {
                encoded.push(b as char);
            }
            _ => {
                use std::fmt::Write;
                let _ = write!(&mut encoded, "%{:02X}", b);
            }
        }
    }
    encoded
}

const MAX_MODIFIED_FILES: usize = 25;
const TRANSIENT_HEADLESS_THRESHOLD_MS: i64 = 5_000;
const SHORT_TURN_SUPPRESS_MS: i64 = 8_000;

#[derive(Debug, Clone)]
pub enum FsmApplyOutcome {
    /// Event belonged to a background subagent and was folded into parent (no top-level card noise).
    FoldedSubagent { parent_session_id: Option<String> },
    /// Session finished as a transient (<5s, <=1 tool) headless script and was silently archived.
    FilteredTransient { session_id: String },
    /// Top-level session created or updated.
    Updated {
        session: SessionRecord,
        status_changed: bool,
        previous_status: Option<SessionStatus>,
    },
}

pub fn apply_normalized_event(
    store: &SessionStore,
    adapter: &dyn AgentAdapter,
    ev: NormalizedEvent,
) -> Result<FsmApplyOutcome, StorageError> {
    // 1) Subagent folding rule: never pollute top-level HUD with subagent spawns/completions.
    if ev.is_subagent_only {
        let target_parent = ev
            .parent_session_key
            .as_deref()
            .unwrap_or(ev.session_key.as_str());
        if let Some(mut parent) = store.get_session(target_parent)? {
            let next_count = (parent.active_subagent_count as i32 + ev.subagent_delta).max(0) as u32;
            parent.active_subagent_count = next_count;
            parent.last_heartbeat_at_ms = ev.timestamp_ms;
            store.upsert_session(&parent)?;
            return Ok(FsmApplyOutcome::FoldedSubagent {
                parent_session_id: Some(parent.session_id),
            });
        }
        return Ok(FsmApplyOutcome::FoldedSubagent {
            parent_session_id: None,
        });
    }

    let existing = store.get_session(&ev.session_key)?;
    let previous_status = existing.as_ref().map(|r| r.status);

    let mut rec = match existing {
        Some(mut r) => {
            // Unarchive if an old root session resumes actively; keep folded children archived
            // while their ancestor conversation remains archived so winding-down hooks never resurrect orphans.
            if r.flags.archived && !ev.is_session_end {
                let ancestor_archived = r
                    .parent_session_id
                    .as_deref()
                    .or(ev.parent_session_key.as_deref())
                    .and_then(|p| store.is_ancestor_archived(p).ok())
                    .unwrap_or(false);
                if !ancestor_archived {
                    r.flags.archived = false;
                }
            }
            r
        }
        None => {
            let project_name = project_name_from_workspace(ev.workspace_path.as_deref());
            let git_branch = ev.workspace_path.as_deref().and_then(|wp| {
                let host_wp = resolve_host_readable_path(wp, &ev.environment);
                read_git_branch(&host_wp.to_string_lossy())
            });
            let deep_link_uri = match (&ev.agent, ev.workspace_path.as_deref()) {
                (AgentKind::Cursor, Some(wp)) => Some(build_cursor_deep_link(wp)),
                _ => None,
            };

            let (init_ctx, init_tot) = store
                .session_token_watermarks(&ev.session_key)
                .unwrap_or((0, 0));

            let valid_parent = ev
                .parent_session_key
                .as_ref()
                .filter(|p| {
                    !store
                        .would_create_parent_cycle(&ev.session_key, p)
                        .unwrap_or(true)
                })
                .cloned();

            let parent_archived = valid_parent
                .as_deref()
                .and_then(|p| store.is_ancestor_archived(p).ok())
                .unwrap_or(false);

            SessionRecord {
                session_id: ev.session_key.clone(),
                parent_session_id: valid_parent,
                active_subagent_count: 0,
                agent: ev.agent.clone(),
                environment: ev.environment.clone(),
                project_name: project_name.clone(),
                session_title: None,
                disambiguation_index: 0,
                workspace_path: ev.workspace_path.clone(),
                git_branch,
                model_name: ev.model_name.clone(),
                status: if parent_archived {
                    SessionStatus::Archived
                } else {
                    ev.status_transition.unwrap_or(SessionStatus::Idle)
                },
                approval_confidence: None,
                risk_level: None,
                status_reason: None,
                host_window: HostWindowRef {
                    agent_pid: ev.agent_pid,
                    host_app: sanitize_host_app_for_agent(&ev.agent, ev.host_app.clone()),
                    workspace_matcher: Some(project_name.clone()),
                    deep_link_uri,
                    session_title_hint: ev.native_summary_title.clone(),
                    workspace_ancestors: workspace_ancestors_from_path(ev.workspace_path.as_deref()),
                    last_window_hwnd: None,
                    terminal_pane_id: None,
                },
                transcript_path: ev.transcript_path.clone(),
                transcript_offset: 0,
                latest_context_tokens: init_ctx,
                total_session_tokens: init_tot,
                memory_anchor: None,
                context: ContextSnapshot {
                    goal: Some(format!("{} 会话进行中", project_name)),
                    goal_source: GoalSource::FallbackWorkspace,
                    ..Default::default()
                },
                flags: SessionFlags {
                    archived: parent_archived,
                    ..SessionFlags::default()
                },
                nag_sent: false,
                created_at_ms: ev.timestamp_ms,
                turn_started_at_ms: if ev.status_transition == Some(SessionStatus::Running) {
                    Some(ev.timestamp_ms)
                } else {
                    None
                },
                status_changed_at_ms: ev.timestamp_ms,
                last_heartbeat_at_ms: ev.timestamp_ms,
            }
        }
    };

    rec.last_heartbeat_at_ms = ev.timestamp_ms;

    // Update host metadata & late-discovered parent link (rejecting self-parenting and multi-hop cycles)
    if rec.parent_session_id.is_none() {
        if let Some(ref p) = ev.parent_session_key {
            if !store
                .would_create_parent_cycle(&rec.session_id, p)
                .unwrap_or(true)
            {
                rec.parent_session_id = Some(p.clone());
                rec.disambiguation_index = 0;
            }
        }
    }
    if let Some(pid) = ev.agent_pid {
        rec.host_window.agent_pid = Some(pid);
    }
    if let Some(app) = sanitize_host_app_for_agent(&rec.agent, ev.host_app) {
        rec.host_window.host_app = Some(app);
    }
    if let Some(wp) = ev.workspace_path {
        let existing_is_cursor_hooks_dir = rec.agent == AgentKind::Cursor
            && (rec.project_name.eq_ignore_ascii_case(".cursor")
                || rec
                    .workspace_path
                    .as_deref()
                    .is_some_and(is_cursor_hooks_dir_workspace));
        let should_apply_wp = rec.workspace_path.is_none()
            || (existing_is_cursor_hooks_dir && !is_cursor_hooks_dir_workspace(&wp));
        if should_apply_wp {
            rec.project_name = project_name_from_workspace(Some(&wp));
            rec.host_window.workspace_matcher = Some(rec.project_name.clone());
            rec.host_window.workspace_ancestors = workspace_ancestors_from_path(Some(&wp));
            if rec.agent == AgentKind::Cursor {
                rec.host_window.deep_link_uri = Some(build_cursor_deep_link(&wp));
            }
            if rec.context.goal_source == GoalSource::FallbackWorkspace {
                rec.context.goal = Some(format!("{} 会话进行中", rec.project_name));
            }
            let host_wp = resolve_host_readable_path(&wp, &rec.environment);
            rec.git_branch = read_git_branch(&host_wp.to_string_lossy());
            rec.workspace_path = Some(wp);
        } else if rec.git_branch.is_none() {
            rec.git_branch = rec.workspace_path.as_deref().and_then(|existing_wp| {
                let host_wp = resolve_host_readable_path(existing_wp, &rec.environment);
                read_git_branch(&host_wp.to_string_lossy())
            });
        }
    }
    if let Some(tp) = ev.transcript_path {
        rec.transcript_path = Some(tp);
    }
    if let Some(m) = ev.model_name {
        rec.model_name = Some(m);
    }

    // 2) Three-tier deterministic goal fallback chain:
    //    UserNote > AgentSummary > CleanedPrompt > FallbackWorkspace
    if let Some(ref summary) = ev.native_summary_title {
        let clean = scrub_secrets(summary);
        if !clean.is_empty() {
            rec.session_title = Some(clean.clone());
            if rec.context.goal_source != GoalSource::UserNote {
                rec.context.goal = Some(clean);
                rec.context.goal_source = GoalSource::AgentSummary;
            }
        }
    }

    if let Some(ref raw_prompt) = ev.prompt_text {
        if let Some(cleaned_goal) = sanitize_prompt_for_goal(raw_prompt) {
            if rec.context.goal_source == GoalSource::FallbackWorkspace || rec.context.goal.is_none()
            {
                rec.context.goal = Some(cleaned_goal);
                rec.context.goal_source = GoalSource::CleanedPrompt;
            }
        }
    }

    // 3) Context details: focus, steps, modified files, tool count, conclusion
    if let Some(focus) = ev.current_focus {
        rec.context.current_focus = Some(scrub_secrets(&focus));
    }
    if let Some(steps) = ev.steps_update {
        rec.context.steps = steps
            .into_iter()
            .map(|s| StepItem {
                title: scrub_secrets(&s.title),
                status: s.status,
            })
            .collect();
    }
    let pre_event_tool_count = rec.context.tool_call_count;
    let pre_event_file_count = rec.context.modified_files.len();
    let mut this_event_modified_file = false;

    if ev.increment_tool_count {
        rec.context.tool_call_count = rec.context.tool_call_count.saturating_add(1);
    }
    if let Some(tool_sum) = ev.tool_summary {
        rec.context.last_tool_call = Some(scrub_secrets(&tool_sum));
    }
    if let Some(file_raw) = ev.modified_file {
        let rel = relativize_file(&file_raw, rec.workspace_path.as_deref());
        this_event_modified_file = true;
        if !rec.context.modified_files.contains(&rel) {
            if rec.context.modified_files.len() >= MAX_MODIFIED_FILES {
                rec.context.modified_files.remove(0);
            }
            rec.context.modified_files.push(rel);
        }
    }
    let had_hook_conclusion = ev.agent_conclusion.is_some();
    if let Some(conclusion) = ev.agent_conclusion {
        rec.context.last_agent_conclusion = Some(scrub_secrets(&conclusion));
    }
    let mut recorded_hook_exact_tokens = false;
    if let Some(hook_turn) = ev.token_turn {
        if let Ok((ctx_w, tot_w)) = store.record_token_turns(
            &rec.session_id,
            &rec.agent,
            &rec.environment,
            &rec.project_name,
            rec.workspace_path.as_deref(),
            rec.model_name.as_deref(),
            &[hook_turn],
            ev.timestamp_ms,
        ) {
            rec.latest_context_tokens = ctx_w;
            rec.total_session_tokens = tot_w;
            recorded_hook_exact_tokens = true;
        }
    }

    // Detect multi-turn resume even if agent's invocationNum doesn't reset to 1
    let resuming_new_turn = ev.is_new_turn
        || (ev.status_transition == Some(SessionStatus::Running)
            && matches!(
                rec.status,
                SessionStatus::Idle
                    | SessionStatus::Completed
                    | SessionStatus::WaitingInput
                    | SessionStatus::Error
            ));
    if resuming_new_turn {
        rec.turn_started_at_ms = Some(ev.timestamp_ms);
        rec.flags.unread = false;
        rec.nag_sent = false;
        record_turn_baseline(
            &rec.session_id,
            pre_event_tool_count,
            pre_event_file_count,
            rec.turn_started_at_ms,
        );
    }

    // 4) Eager transcript delta sync on Stop / completion so latest conclusion & summary are ready immediately
    if matches!(
        ev.status_transition,
        Some(SessionStatus::Completed) | Some(SessionStatus::Error)
    ) {
        let mut recorded_exact_tokens =
            recorded_hook_exact_tokens || rec.latest_context_tokens > 0;
        if let Some(ref tp) = rec.transcript_path {
            let host_tp = resolve_host_readable_path(tp, &rec.environment);
            if is_safe_local_file_path(&host_tp, &rec.environment) {
                if let Ok(delta) = adapter.parse_transcript_delta(&host_tp, rec.transcript_offset) {
                    rec.transcript_offset = delta.new_offset;
                    if let Some(m) = delta.latest_model {
                        if rec.model_name.is_none() {
                            rec.model_name = Some(m);
                        }
                    }
                    if let Some(sum) = delta.summary_title {
                        rec.session_title = Some(sum.clone());
                        if rec.context.goal_source != GoalSource::UserNote {
                            rec.context.goal = Some(sum);
                            rec.context.goal_source = GoalSource::AgentSummary;
                        }
                    }
                    if let Some(steps) = delta.latest_steps {
                        rec.context.steps = steps;
                    }
                    if let Some(focus) = delta.current_focus {
                        rec.context.current_focus = Some(focus);
                    }
                    if let Some(gb) = delta.git_branch {
                        if rec.git_branch.is_none() {
                            rec.git_branch = Some(gb);
                        }
                    }
                    if !had_hook_conclusion {
                        if let Some(conc) = delta.last_agent_conclusion {
                            rec.context.last_agent_conclusion = Some(conc);
                        }
                    }
                    if !delta.token_turns.is_empty() {
                        if let Ok((ctx_w, tot_w)) = store.record_token_turns(
                            &rec.session_id,
                            &rec.agent,
                            &rec.environment,
                            &rec.project_name,
                            rec.workspace_path.as_deref(),
                            rec.model_name.as_deref(),
                            &delta.token_turns,
                            ev.timestamp_ms,
                        ) {
                            rec.latest_context_tokens = ctx_w;
                            rec.total_session_tokens = tot_w;
                            recorded_exact_tokens = true;
                        }
                    }
                }
            }
        }
        if !recorded_exact_tokens
            && ev.status_transition == Some(SessionStatus::Completed)
            && matches!(rec.agent, AgentKind::Cursor | AgentKind::Custom(_))
        {
            // Hook-only agent without a local transcript file: record heuristic `~` estimated turn
            let prompt_bytes = rec.context.goal.as_ref().map(|g| g.len()).unwrap_or(0);
            let conc_bytes = rec
                .context
                .last_agent_conclusion
                .as_ref()
                .map(|c| c.len())
                .unwrap_or(0);
            if prompt_bytes + conc_bytes > 0 {
                let est_in = ((prompt_bytes as u64) / 4).max(24);
                let est_out = ((conc_bytes as u64) / 4).max(24);
                let turn_key = format!(
                    "hook-est:{}",
                    rec.turn_started_at_ms.unwrap_or(ev.timestamp_ms)
                );
                let est_turn = TokenTurnUsage {
                    turn_uid: turn_key,
                    model_name: rec.model_name.clone(),
                    uncached_input_tokens: est_in,
                    cache_write_tokens: 0,
                    cache_read_tokens: 0,
                    output_tokens: est_out,
                    context_window_tokens: 0,
                    is_estimated: true,
                    updates_main_context: false,
                    is_cumulative_total: false,
                    recorded_at_ms: Some(ev.timestamp_ms),
                };
                if let Ok((ctx_w, tot_w)) = store.record_token_turns(
                    &rec.session_id,
                    &rec.agent,
                    &rec.environment,
                    &rec.project_name,
                    rec.workspace_path.as_deref(),
                    rec.model_name.as_deref(),
                    &[est_turn],
                    ev.timestamp_ms,
                ) {
                    rec.latest_context_tokens = ctx_w;
                    rec.total_session_tokens = tot_w;
                }
            }
        }
    }

    // 5) Status transition, PRD <8s short-turn anti-noise rule, & <5s transient headless filter
    if let Some(next_status) = ev.status_transition {
        if rec.status != next_status || rec.approval_confidence != ev.approval_confidence {
            rec.status = next_status;
            rec.status_changed_at_ms = ev.timestamp_ms;
            rec.nag_sent = false;
        }
        rec.approval_confidence = ev.approval_confidence;
        if next_status == SessionStatus::WaitingApproval {
            rec.risk_level = if ev.approval_confidence == Some(ApprovalConfidence::Confirmed) {
                ev.risk_level.or(Some(CommandRiskLevel::Medium))
            } else {
                ev.risk_level
            };
        } else {
            rec.risk_level = None;
        }
        if let Some(reason) = ev.status_reason {
            rec.status_reason = Some(scrub_secrets(&reason));
        } else if matches!(next_status, SessionStatus::Running | SessionStatus::Idle) {
            rec.status_reason = None;
        }

        match next_status {
            SessionStatus::WaitingApproval
            | SessionStatus::WaitingInput
            | SessionStatus::Error => {
                rec.flags.unread = true;
            }
            SessionStatus::Completed => {
                rec.active_subagent_count = 0;
                // PRD §5 short-turn anti-noise rule: turns <8s with minimal THIS-TURN tool/file work don't spam unread badges
                let turn_elapsed = rec
                    .turn_started_at_ms
                    .map(|start| ev.timestamp_ms.saturating_sub(start))
                    .unwrap_or(SHORT_TURN_SUPPRESS_MS);
                let (turn_tools, turn_new_files) = current_turn_deltas(&rec);
                let is_substantive = turn_elapsed >= SHORT_TURN_SUPPRESS_MS
                    || turn_tools >= 2
                    || turn_new_files > 0
                    || this_event_modified_file;
                rec.flags.unread = is_substantive;
            }
            SessionStatus::Running | SessionStatus::Idle => {
                rec.approval_confidence = None;
            }
            _ => {}
        }
    }

    if ev.is_session_end {
        let lifetime_ms = ev.timestamp_ms.saturating_sub(rec.created_at_ms);
        let was_transient = lifetime_ms < TRANSIENT_HEADLESS_THRESHOLD_MS
            && rec.context.tool_call_count <= 1
            && !matches!(
                rec.status,
                SessionStatus::WaitingApproval
                    | SessionStatus::WaitingInput
                    | SessionStatus::Error
            );

        if was_transient {
            rec.status = SessionStatus::Archived;
            rec.flags.archived = true;
            rec.flags.unread = false;
            store.upsert_session(&rec)?;
            return Ok(FsmApplyOutcome::FilteredTransient {
                session_id: rec.session_id,
            });
        } else if rec.status == SessionStatus::Running {
            rec.status = SessionStatus::Completed;
            rec.status_changed_at_ms = ev.timestamp_ms;
            rec.status_reason = Some("会话已结束".to_string());
        }
    }

    // Subagent children fold silently under their parent and never accumulate unread alert badges
    if let Some(ref parent_id) = rec.parent_session_id {
        rec.flags.unread = false;
        let _ = store.refresh_parent_heartbeat_from_child(parent_id, ev.timestamp_ms);
    }

    if rec.flags.archived {
        rec.status = SessionStatus::Archived;
        rec.flags.unread = false;
        clear_turn_baseline(&rec.session_id);
    }

    // Eagerly resolve native session name on initial creation or key turn milestones
    if rec.parent_session_id.is_none() && !rec.flags.archived {
        let _ = heal_cursor_workspace_from_molten(&mut rec);
        if rec.session_title.is_none()
            || matches!(
                ev.status_transition,
                Some(SessionStatus::Completed)
                    | Some(SessionStatus::WaitingApproval)
                    | Some(SessionStatus::WaitingInput)
            )
        {
            if let Some(native_title) = crate::session_title::resolve_native_session_title(&rec) {
                rec.session_title = Some(native_title);
            }
        }
    }
    if let Some(ref st) = rec.session_title {
        if !st.trim().is_empty() {
            rec.host_window.session_title_hint = Some(st.clone());
        }
    }
    if rec.host_window.workspace_ancestors.is_empty() {
        rec.host_window.workspace_ancestors =
            workspace_ancestors_from_path(rec.workspace_path.as_deref());
    }

    let status_changed = previous_status != Some(rec.status);
    store.upsert_session(&rec)?;
    // Reload to pick up recomputed disambiguation_index
    let fresh = store.get_session(&rec.session_id)?.unwrap_or(rec);

    Ok(FsmApplyOutcome::Updated {
        session: fresh,
        status_changed,
        previous_status,
    })
}

fn relativize_file(file_path: &str, workspace_path: Option<&str>) -> String {
    let norm_file = file_path.replace('\\', "/");
    if let Some(wp) = workspace_path {
        let prefix = format!("{}/", wp.trim_end_matches('/'));
        if norm_file.len() > prefix.len()
            && norm_file.is_char_boundary(prefix.len())
            && norm_file[..prefix.len()].eq_ignore_ascii_case(&prefix)
        {
            return norm_file[prefix.len()..].to_string();
        }
    }
    norm_file
}

/// Extracts up to 3 trailing non-root folder names (most specific first, e.g. `["TrackA", "my_project"]`)
/// so multi-window IDEs opened at a parent workspace still match nested sub-workspace sessions.
pub fn workspace_ancestors_from_path(workspace_path: Option<&str>) -> Vec<String> {
    let Some(raw) = workspace_path.map(str::trim).filter(|s| !s.is_empty()) else {
        return Vec::new();
    };
    let norm = raw.replace('\\', "/");
    let parts: Vec<&str> = norm
        .trim_end_matches('/')
        .split('/')
        .filter(|seg| {
            let s = seg.trim();
            !s.is_empty()
                && !s.ends_with(':')
                && !matches!(
                    s.to_ascii_lowercase().as_str(),
                    "users" | "home" | "mnt" | "var" | "tmp" | "opt"
                )
        })
        .collect();
    let mut out = Vec::with_capacity(3);
    for seg in parts.iter().rev().take(3) {
        if seg.len() >= 2 && !out.iter().any(|x: &String| x.eq_ignore_ascii_case(seg)) {
            out.push((*seg).to_string());
        }
    }
    out
}
