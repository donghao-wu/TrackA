use super::{urgency_rank, SessionStore, StorageError};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::HashMap;
use tracka_adapters::cleaner::scrub_secrets;
use tracka_protocol::{
    ApprovalConfidence, HostWindowRef, SessionRecord, SessionStatus, SessionSummaryCounts,
};

impl SessionStore {
    pub fn upsert_session(&self, rec: &SessionRecord) -> Result<(), StorageError> {
        let steps_json = serde_json::to_string(&rec.context.steps)?;
        let files_json = serde_json::to_string(&rec.context.modified_files)?;
        let host_json = serde_json::to_string(&rec.host_window)?;
        let conf_str = rec.approval_confidence.map(|c| c.as_str().to_string());
        let risk_str = rec.risk_level.map(|r| r.as_str().to_string());

        let conn = self.conn.lock().map_err(|_| StorageError::Lock)?;
        conn.execute(
            "
            INSERT INTO sessions (
                session_id, parent_session_id, agent_kind, environment, project_name,
                session_title, disambiguation_idx, workspace_path, git_branch, model_name, status,
                approval_confidence, risk_level, status_reason, goal, goal_source, current_focus,
                steps_json, modified_files_json, tool_call_count, last_tool_call,
                last_agent_conclusion, user_note, host_window_json, transcript_path,
                transcript_offset, latest_context_tokens, total_session_tokens,
                active_subagent_count, pinned, unread, muted,
                archived, nag_sent, created_at_ms, turn_started_at_ms,
                status_changed_at_ms, last_heartbeat_at_ms
            ) VALUES (
                ?1, ?2, ?3, ?4, ?5,
                ?6, ?7, ?8, ?9, ?10, ?11,
                ?12, ?13, ?14, ?15, ?16, ?17,
                ?18, ?19, ?20, ?21,
                ?22, ?23, ?24, ?25,
                ?26, ?27, ?28,
                ?29, ?30, ?31, ?32,
                ?33, ?34, ?35, ?36,
                ?37, ?38
            )
            ON CONFLICT(session_id) DO UPDATE SET
                parent_session_id = excluded.parent_session_id,
                agent_kind = excluded.agent_kind,
                environment = excluded.environment,
                project_name = excluded.project_name,
                session_title = COALESCE(excluded.session_title, sessions.session_title),
                disambiguation_idx = excluded.disambiguation_idx,
                workspace_path = excluded.workspace_path,
                git_branch = excluded.git_branch,
                model_name = excluded.model_name,
                status = excluded.status,
                approval_confidence = excluded.approval_confidence,
                risk_level = excluded.risk_level,
                status_reason = excluded.status_reason,
                goal = excluded.goal,
                goal_source = excluded.goal_source,
                current_focus = excluded.current_focus,
                steps_json = excluded.steps_json,
                modified_files_json = excluded.modified_files_json,
                tool_call_count = excluded.tool_call_count,
                last_tool_call = excluded.last_tool_call,
                last_agent_conclusion = excluded.last_agent_conclusion,
                user_note = excluded.user_note,
                host_window_json = excluded.host_window_json,
                transcript_path = excluded.transcript_path,
                transcript_offset = excluded.transcript_offset,
                latest_context_tokens = CASE WHEN excluded.latest_context_tokens > 0
                                             THEN excluded.latest_context_tokens
                                             ELSE sessions.latest_context_tokens END,
                total_session_tokens = MAX(sessions.total_session_tokens, excluded.total_session_tokens),
                active_subagent_count = excluded.active_subagent_count,
                pinned = excluded.pinned,
                unread = excluded.unread,
                muted = excluded.muted,
                archived = excluded.archived,
                nag_sent = excluded.nag_sent,
                turn_started_at_ms = excluded.turn_started_at_ms,
                status_changed_at_ms = excluded.status_changed_at_ms,
                last_heartbeat_at_ms = excluded.last_heartbeat_at_ms
            ",
            params![
                rec.session_id,
                rec.parent_session_id,
                rec.agent.as_str(),
                rec.environment.to_db_key(),
                rec.project_name,
                rec.session_title,
                rec.disambiguation_index,
                rec.workspace_path,
                rec.git_branch,
                rec.model_name,
                rec.status.as_str(),
                conf_str,
                risk_str,
                rec.status_reason,
                rec.context.goal,
                rec.context.goal_source.as_str(),
                rec.context.current_focus,
                steps_json,
                files_json,
                rec.context.tool_call_count,
                rec.context.last_tool_call,
                rec.context.last_agent_conclusion,
                rec.context.user_note,
                host_json,
                rec.transcript_path,
                rec.transcript_offset as i64,
                rec.latest_context_tokens as i64,
                rec.total_session_tokens as i64,
                rec.active_subagent_count,
                rec.flags.pinned as i32,
                rec.flags.unread as i32,
                rec.flags.muted as i32,
                rec.flags.archived as i32,
                rec.nag_sent as i32,
                rec.created_at_ms,
                rec.turn_started_at_ms,
                rec.status_changed_at_ms,
                rec.last_heartbeat_at_ms,
            ],
        )?;

        if let Some(ref wp) = rec.workspace_path {
            Self::recompute_disambiguation_locked(&conn, wp)?;
        }
        Ok(())
    }

    fn recompute_disambiguation_locked(
        conn: &Connection,
        workspace_path: &str,
    ) -> Result<(), StorageError> {
        let mut stmt = conn.prepare(
            "SELECT session_id FROM sessions
             WHERE workspace_path = ?1 AND archived = 0 AND parent_session_id IS NULL
             ORDER BY created_at_ms ASC, session_id ASC",
        )?;
        let ids: Vec<String> = stmt
            .query_map(params![workspace_path], |row| row.get(0))?
            .collect::<Result<Vec<_>, _>>()?;

        if ids.len() <= 1 {
            if let Some(only_id) = ids.first() {
                conn.execute(
                    "UPDATE sessions SET disambiguation_idx = 0 WHERE session_id = ?1",
                    params![only_id],
                )?;
            }
        } else {
            for (i, sid) in ids.iter().enumerate() {
                conn.execute(
                    "UPDATE sessions SET disambiguation_idx = ?1 WHERE session_id = ?2",
                    params![(i + 1) as u32, sid],
                )?;
            }
        }
        Ok(())
    }

    const SESSION_WITH_ANCHOR_SELECT: &'static str =
        "SELECT s.*,
                a.intent AS ai_intent,
                a.progress AS ai_progress,
                a.next_action AS ai_next_action,
                a.source_hash AS ai_source_hash,
                a.provider_label AS ai_provider_label,
                a.updated_at_ms AS ai_updated_at_ms
         FROM sessions s
         LEFT JOIN session_ai_summaries a ON s.session_id = a.session_id";

    pub fn get_session(&self, session_id: &str) -> Result<Option<SessionRecord>, StorageError> {
        let conn = self.conn.lock().map_err(|_| StorageError::Lock)?;
        let sql = format!("{} WHERE s.session_id = ?1", Self::SESSION_WITH_ANCHOR_SELECT);
        let mut stmt = conn.prepare(&sql)?;
        let rec = stmt
            .query_row(params![session_id], Self::map_row)
            .optional()?;
        Ok(rec)
    }

    pub fn list_sessions(&self, include_archived: bool) -> Result<Vec<SessionRecord>, StorageError> {
        let conn = self.conn.lock().map_err(|_| StorageError::Lock)?;
        let sql = if include_archived {
            Self::SESSION_WITH_ANCHOR_SELECT.to_string()
        } else {
            format!("{} WHERE s.archived = 0", Self::SESSION_WITH_ANCHOR_SELECT)
        };
        let mut stmt = conn.prepare(&sql)?;
        let mut list: Vec<SessionRecord> = stmt
            .query_map([], Self::map_row)?
            .collect::<Result<Vec<_>, _>>()?;

        list.sort_by(|a, b| {
            urgency_rank(a)
                .cmp(&urgency_rank(b))
                .then_with(|| b.risk_level.cmp(&a.risk_level))
                .then_with(|| b.flags.pinned.cmp(&a.flags.pinned))
                .then_with(|| b.status_changed_at_ms.cmp(&a.status_changed_at_ms))
        });
        Ok(list)
    }

    /// Queries all sessions (active + archived) whose activity or `usage_ledger` turns overlapped `[start_ms, end_ms)`.
    pub fn list_sessions_in_time_range(
        &self,
        start_ms: i64,
        end_ms: i64,
    ) -> Result<Vec<SessionRecord>, StorageError> {
        let conn = self.conn.lock().map_err(|_| StorageError::Lock)?;
        let sql = format!(
            "{} WHERE (s.status_changed_at_ms >= ?1 AND s.status_changed_at_ms < ?2)
                  OR (s.last_heartbeat_at_ms >= ?1 AND s.last_heartbeat_at_ms < ?2)
                  OR (s.created_at_ms >= ?1 AND s.created_at_ms < ?2)
                  OR s.session_id IN (
                        SELECT DISTINCT session_id FROM usage_ledger
                        WHERE recorded_at_ms >= ?1 AND recorded_at_ms < ?2
                  )
             ORDER BY s.status_changed_at_ms DESC",
            Self::SESSION_WITH_ANCHOR_SELECT
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt
            .query_map(params![start_ms, end_ms], Self::map_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn update_user_note(
        &self,
        session_id: &str,
        note: Option<String>,
    ) -> Result<(), StorageError> {
        let conn = self.conn.lock().map_err(|_| StorageError::Lock)?;
        let clean = note
            .map(|n| scrub_secrets(n.trim()))
            .filter(|n| !n.is_empty());
        conn.execute(
            "UPDATE sessions SET user_note = ?1 WHERE session_id = ?2",
            params![clean, session_id],
        )?;
        Ok(())
    }

    pub fn set_pinned(&self, session_id: &str, pinned: bool) -> Result<(), StorageError> {
        let conn = self.conn.lock().map_err(|_| StorageError::Lock)?;
        conn.execute(
            "UPDATE sessions SET pinned = ?1 WHERE session_id = ?2",
            params![pinned as i32, session_id],
        )?;
        Ok(())
    }

    pub fn set_muted(&self, session_id: &str, muted: bool) -> Result<(), StorageError> {
        let conn = self.conn.lock().map_err(|_| StorageError::Lock)?;
        conn.execute(
            "UPDATE sessions SET muted = ?1 WHERE session_id = ?2",
            params![muted as i32, session_id],
        )?;
        Ok(())
    }

    pub fn mark_read(&self, session_id: &str) -> Result<(), StorageError> {
        let conn = self.conn.lock().map_err(|_| StorageError::Lock)?;
        // Set `nag_sent = 1` so acknowledging an active waiting session does NOT re-trigger
        // a duplicate stale nag 5s later; genuine new turns/transitions reset `nag_sent = 0` in FSM.
        conn.execute(
            "UPDATE sessions SET unread = 0, nag_sent = 1 WHERE session_id = ?1",
            params![session_id],
        )?;
        Ok(())
    }

    /// Returns `true` if setting `child_id.parent_session_id = candidate_parent_id` would introduce
    /// a self-link or multi-hop cycle (`A -> B -> ... -> A`).
    pub fn would_create_parent_cycle(
        &self,
        child_id: &str,
        candidate_parent_id: &str,
    ) -> Result<bool, StorageError> {
        if child_id == candidate_parent_id {
            return Ok(true);
        }
        let conn = self.conn.lock().map_err(|_| StorageError::Lock)?;
        let mut cur = candidate_parent_id.to_string();
        let mut seen = std::collections::HashSet::with_capacity(8);
        seen.insert(child_id.to_string());
        for _ in 0..32 {
            if !seen.insert(cur.clone()) {
                return Ok(true);
            }
            let next_opt: Option<Option<String>> = conn
                .query_row(
                    "SELECT parent_session_id FROM sessions WHERE session_id = ?1",
                    params![cur],
                    |r| r.get(0),
                )
                .optional()?;
            match next_opt.flatten() {
                Some(next_parent) => {
                    if next_parent == child_id {
                        return Ok(true);
                    }
                    cur = next_parent;
                }
                None => return Ok(false),
            }
        }
        Ok(true)
    }

    /// Returns `true` if any existing ancestor in `parent_id`'s chain is currently archived.
    pub fn is_ancestor_archived(&self, parent_id: &str) -> Result<bool, StorageError> {
        let conn = self.conn.lock().map_err(|_| StorageError::Lock)?;
        let mut cur = parent_id.to_string();
        let mut seen = std::collections::HashSet::with_capacity(8);
        for _ in 0..32 {
            if !seen.insert(cur.clone()) {
                break;
            }
            let row_opt: Option<(Option<String>, i32)> = conn
                .query_row(
                    "SELECT parent_session_id, archived FROM sessions WHERE session_id = ?1",
                    params![cur],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            let Some((next_parent, archived)) = row_opt else {
                return Ok(false);
            };
            if archived != 0 {
                return Ok(true);
            }
            match next_parent {
                Some(p) => cur = p,
                None => return Ok(false),
            }
        }
        Ok(false)
    }

    /// Propagates live child subagent activity up to non-archived ancestors so a parent waiting
    /// on long-running subagents never falsely triggers the 5-minute `STALLED` watchdog.
    pub fn refresh_parent_heartbeat_from_child(
        &self,
        parent_id: &str,
        now_ms: i64,
    ) -> Result<(), StorageError> {
        let conn = self.conn.lock().map_err(|_| StorageError::Lock)?;
        let mut cur = parent_id.to_string();
        let mut seen = std::collections::HashSet::with_capacity(8);
        for _ in 0..16 {
            if !seen.insert(cur.clone()) {
                break;
            }
            let row_opt: Option<(Option<String>, i32, String)> = conn
                .query_row(
                    "SELECT parent_session_id, archived, status FROM sessions WHERE session_id = ?1",
                    params![cur],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()?;
            let Some((next_parent, archived, status)) = row_opt else {
                break;
            };
            if archived == 0 {
                if status == "STALLED" {
                    conn.execute(
                        "UPDATE sessions
                         SET last_heartbeat_at_ms = MAX(last_heartbeat_at_ms, ?2),
                             status = 'RUNNING',
                             status_reason = NULL,
                             status_changed_at_ms = ?2
                         WHERE session_id = ?1",
                        params![cur, now_ms],
                    )?;
                } else {
                    conn.execute(
                        "UPDATE sessions
                         SET last_heartbeat_at_ms = MAX(last_heartbeat_at_ms, ?2)
                         WHERE session_id = ?1",
                        params![cur, now_ms],
                    )?;
                }
            }
            match next_parent {
                Some(p) => cur = p,
                None => break,
            }
        }
        Ok(())
    }

    pub fn archive_session(&self, session_id: &str) -> Result<(), StorageError> {
        let now_ms = tracka_protocol::now_epoch_ms();
        let conn = self.conn.lock().map_err(|_| StorageError::Lock)?;
        let wp: Option<String> = conn
            .query_row(
                "SELECT workspace_path FROM sessions WHERE session_id = ?1",
                params![session_id],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        // Cycle-safe recursive CTE (`UNION` deduplicates visited IDs) archives all nested subagent levels together
        conn.execute(
            "WITH RECURSIVE tree(id) AS (
                 SELECT ?1
                 UNION
                 SELECT s.session_id FROM sessions s JOIN tree t ON s.parent_session_id = t.id
             )
             UPDATE sessions
             SET archived = 1,
                 status = 'ARCHIVED',
                 unread = 0,
                 status_changed_at_ms = ?2
             WHERE session_id IN (SELECT id FROM tree)",
            params![session_id, now_ms],
        )?;
        if let Some(ref w) = wp {
            Self::recompute_disambiguation_locked(&conn, w)?;
        }
        Ok(())
    }

    pub fn delete_session(&self, session_id: &str) -> Result<(), StorageError> {
        let conn = self.conn.lock().map_err(|_| StorageError::Lock)?;
        let wp: Option<String> = conn
            .query_row(
                "SELECT workspace_path FROM sessions WHERE session_id = ?1",
                params![session_id],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        let _ = conn.execute(
            "WITH RECURSIVE tree(id) AS (
                 SELECT ?1
                 UNION
                 SELECT s.session_id FROM sessions s JOIN tree t ON s.parent_session_id = t.id
             )
             DELETE FROM session_ai_summaries
             WHERE session_id IN (SELECT id FROM tree)",
            params![session_id],
        );
        conn.execute(
            "WITH RECURSIVE tree(id) AS (
                 SELECT ?1
                 UNION
                 SELECT s.session_id FROM sessions s JOIN tree t ON s.parent_session_id = t.id
             )
             DELETE FROM sessions
             WHERE session_id IN (SELECT id FROM tree)",
            params![session_id],
        )?;
        if let Some(ref w) = wp {
            Self::recompute_disambiguation_locked(&conn, w)?;
        }
        Ok(())
    }

    /// Queries the 30-day (or custom `days`) session timeline (including archived history),
    /// supporting full-text search across project, branch, goal, modified files, conclusion, and personal note.
    pub fn search_history_sessions(
        &self,
        days: u32,
        query: Option<&str>,
        project_filter: Option<&str>,
        now_ms: i64,
    ) -> Result<Vec<SessionRecord>, StorageError> {
        let window_ms = (days.max(1) as i64) * 86_400_000;
        let cutoff = now_ms.saturating_sub(window_ms);

        let conn = self.conn.lock().map_err(|_| StorageError::Lock)?;
        let sql = format!(
            "{} WHERE s.status_changed_at_ms >= ?1 ORDER BY s.status_changed_at_ms DESC",
            Self::SESSION_WITH_ANCHOR_SELECT
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows: Vec<SessionRecord> = stmt
            .query_map(params![cutoff], Self::map_row)?
            .collect::<Result<Vec<_>, _>>()?;

        let q_lower = query
            .map(|q| q.trim().to_lowercase())
            .filter(|q| !q.is_empty());
        let proj_lower = project_filter
            .map(|p| p.trim().to_lowercase())
            .filter(|p| !p.is_empty());

        let filtered = rows
            .into_iter()
            .filter(|s| {
                if let Some(ref pf) = proj_lower {
                    if s.project_name.to_lowercase() != *pf {
                        return false;
                    }
                }
                if let Some(ref q) = q_lower {
                    let hay = [
                        s.project_name.as_str(),
                        s.session_title.as_deref().unwrap_or(""),
                        s.workspace_path.as_deref().unwrap_or(""),
                        s.git_branch.as_deref().unwrap_or(""),
                        s.agent.display_name(),
                        s.context.goal.as_deref().unwrap_or(""),
                        s.context.last_agent_conclusion.as_deref().unwrap_or(""),
                        s.context.user_note.as_deref().unwrap_or(""),
                        s.status_reason.as_deref().unwrap_or(""),
                    ]
                    .join(" ")
                    .to_lowercase();
                    let files_match = s
                        .context
                        .modified_files
                        .iter()
                        .any(|f| f.to_lowercase().contains(q));
                    if !hay.contains(q) && !files_match {
                        return false;
                    }
                }
                true
            })
            .collect();

        Ok(filtered)
    }

    /// Prunes archived sessions older than `retention_days` (default 30 days) so SQLite stays tiny forever.
    pub fn prune_expired_history(
        &self,
        retention_days: u32,
        now_ms: i64,
    ) -> Result<usize, StorageError> {
        let cutoff = now_ms.saturating_sub((retention_days.max(1) as i64) * 86_400_000);
        let conn = self.conn.lock().map_err(|_| StorageError::Lock)?;
        let deleted = conn.execute(
            "DELETE FROM sessions WHERE archived = 1 AND status_changed_at_ms < ?1",
            params![cutoff],
        )?;
        // Clean up archived orphans whose parent expired, and promote any active orphan whose parent vanished
        let _ = conn.execute(
            "DELETE FROM sessions
             WHERE archived = 1
               AND parent_session_id IS NOT NULL
               AND parent_session_id NOT IN (SELECT session_id FROM sessions)",
            [],
        );
        let _ = conn.execute(
            "UPDATE sessions
             SET parent_session_id = NULL
             WHERE archived = 0
               AND parent_session_id IS NOT NULL
               AND parent_session_id NOT IN (SELECT session_id FROM sessions)",
            [],
        );
        let _ = conn.execute(
            "DELETE FROM session_ai_summaries WHERE session_id NOT IN (SELECT session_id FROM sessions)",
            [],
        );
        // Keep usage_ledger pruned to a generous 45-day rolling window so DB size stays tiny
        let ledger_cutoff = now_ms.saturating_sub(45 * 86_400_000);
        let _ = conn.execute(
            "DELETE FROM usage_ledger WHERE recorded_at_ms < ?1",
            params![ledger_cutoff],
        );
        // Prune cross-session syntheses older than retention_days and cap table at newest 30 rows
        let _ = conn.execute(
            "DELETE FROM cross_session_syntheses WHERE generated_at_ms < ?1",
            params![cutoff],
        );
        let _ = conn.execute(
            "DELETE FROM cross_session_syntheses
             WHERE synthesis_id NOT IN (
                 SELECT synthesis_id FROM cross_session_syntheses
                 ORDER BY generated_at_ms DESC
                 LIMIT 30
             )",
            [],
        );
        Ok(deleted)
    }

    /// Updates the captured native window handle (`HWND` / `CGWindowID`) on a session's `host_window_json`
    /// so Jump-to-Session can deterministically return to the exact OS window.
    pub fn update_session_window_hwnd(
        &self,
        session_id: &str,
        hwnd: usize,
    ) -> Result<bool, StorageError> {
        if hwnd == 0 {
            return Ok(false);
        }
        let conn = self.conn.lock().map_err(|_| StorageError::Lock)?;
        let host_raw: Option<String> = conn
            .query_row(
                "SELECT host_window_json FROM sessions WHERE session_id = ?1",
                params![session_id],
                |r| r.get(0),
            )
            .optional()?;
        let Some(raw) = host_raw else {
            return Ok(false);
        };
        let mut hw: HostWindowRef = serde_json::from_str(&raw).unwrap_or_default();
        if hw.last_window_hwnd == Some(hwnd) {
            return Ok(false);
        }
        hw.last_window_hwnd = Some(hwnd);
        let updated_json = serde_json::to_string(&hw)?;
        conn.execute(
            "UPDATE sessions SET host_window_json = ?2 WHERE session_id = ?1",
            params![session_id, updated_json],
        )?;
        Ok(true)
    }

    pub fn update_session_terminal_pane(
        &self,
        session_id: &str,
        pane_id: &str,
    ) -> Result<bool, StorageError> {
        let trimmed = pane_id.trim();
        if trimmed.is_empty() {
            return Ok(false);
        }
        let conn = self.conn.lock().map_err(|_| StorageError::Lock)?;
        let host_raw: Option<String> = conn
            .query_row(
                "SELECT host_window_json FROM sessions WHERE session_id = ?1",
                params![session_id],
                |r| r.get(0),
            )
            .optional()?;
        let Some(raw) = host_raw else {
            return Ok(false);
        };
        let mut hw: HostWindowRef = serde_json::from_str(&raw).unwrap_or_default();
        if hw.terminal_pane_id.as_deref() == Some(trimmed) {
            return Ok(false);
        }
        hw.terminal_pane_id = Some(trimmed.to_string());
        let updated_json = serde_json::to_string(&hw)?;
        conn.execute(
            "UPDATE sessions SET host_window_json = ?2 WHERE session_id = ?1",
            params![session_id, updated_json],
        )?;
        Ok(true)
    }

    pub fn summary_counts(&self) -> Result<SessionSummaryCounts, StorageError> {
        #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
        enum EffectiveBucket {
            Idle = 0,
            CompletedUnread = 1,
            Running = 2,
            WaitingAction = 3,
            Error = 4,
        }

        fn classify_session(s: &SessionRecord, is_child: bool) -> EffectiveBucket {
            match s.status {
                SessionStatus::Error => EffectiveBucket::Error,
                SessionStatus::WaitingApproval
                    if s.approval_confidence == Some(ApprovalConfidence::Confirmed) =>
                {
                    EffectiveBucket::WaitingAction
                }
                SessionStatus::WaitingInput => EffectiveBucket::WaitingAction,
                SessionStatus::Running
                | SessionStatus::WaitingApproval
                | SessionStatus::Stalled => EffectiveBucket::Running,
                SessionStatus::Completed if !is_child && s.flags.unread => {
                    EffectiveBucket::CompletedUnread
                }
                _ => EffectiveBucket::Idle,
            }
        }

        let active = self.list_sessions(false)?;
        let by_id: HashMap<&str, &SessionRecord> =
            active.iter().map(|s| (s.session_id.as_str(), s)).collect();

        // Map each active root (plus any orphan whose parent is absent/archived) to its rolled-up bucket:
        // child subagents NEVER inflate `total_active`, yet active/blocked children under a waiting parent
        // keep `running` / `waiting_action` / `error` accurate instead of reporting a false Idle state.
        let mut root_buckets: HashMap<&str, EffectiveBucket> = HashMap::new();
        for s in &active {
            let mut root_id = s.session_id.as_str();
            let mut folded_into_parent = false;
            if let Some(mut cur_parent) = s.parent_session_id.as_deref() {
                let mut seen = std::collections::HashSet::with_capacity(4);
                seen.insert(s.session_id.as_str());
                while let Some(parent_rec) = by_id.get(cur_parent) {
                    if !seen.insert(parent_rec.session_id.as_str()) {
                        break;
                    }
                    root_id = parent_rec.session_id.as_str();
                    folded_into_parent = true;
                    match parent_rec.parent_session_id.as_deref() {
                        Some(next_p) => cur_parent = next_p,
                        None => break,
                    }
                }
            }

            let bucket = classify_session(s, folded_into_parent);
            root_buckets
                .entry(root_id)
                .and_modify(|existing| {
                    if bucket > *existing {
                        *existing = bucket;
                    }
                })
                .or_insert(bucket);
        }

        let mut counts = SessionSummaryCounts {
            total_active: root_buckets.len() as u32,
            ..SessionSummaryCounts::default()
        };
        for bucket in root_buckets.into_values() {
            match bucket {
                EffectiveBucket::WaitingAction => counts.waiting_action += 1,
                EffectiveBucket::Error => counts.error += 1,
                EffectiveBucket::Running => counts.running += 1,
                EffectiveBucket::CompletedUnread => counts.completed_unread += 1,
                EffectiveBucket::Idle => {}
            }
        }
        Ok(counts)
    }

}
