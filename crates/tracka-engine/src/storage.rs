use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

static BACKUP_ID_SEQ: AtomicU64 = AtomicU64::new(0);
use thiserror::Error;
use tracka_adapters::cleaner::scrub_secrets;
use tracka_protocol::{
    now_epoch_ms, AgentKind, ApprovalConfidence, CommandRiskLevel, ContextSnapshot, EnvContext,
    GoalSource, HostWindowRef, SessionFlags, SessionRecord, SessionStatus, SessionSummaryCounts,
    StepItem,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HookBackupRecord {
    pub backup_id: String,
    pub agent: AgentKind,
    pub environment: EnvContext,
    pub target_path: String,
    pub backup_path: String,
    pub installed_at_ms: i64,
}

#[derive(Debug, Error)]
pub enum StorageError {
    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("Serialization error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("Mutex poisoned")]
    Lock,
}

pub struct SessionStore {
    conn: Mutex<Connection>,
}

impl SessionStore {
    pub fn open(db_path: &Path) -> Result<Self, StorageError> {
        if let Some(parent) = db_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let conn = Connection::open(db_path)?;
        Self::init_conn(conn)
    }

    pub fn open_in_memory() -> Result<Self, StorageError> {
        let conn = Connection::open_in_memory()?;
        Self::init_conn(conn)
    }

    fn init_conn(conn: Connection) -> Result<Self, StorageError> {
        conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = NORMAL;
            PRAGMA busy_timeout = 3000;

            CREATE TABLE IF NOT EXISTS sessions (
                session_id              TEXT PRIMARY KEY,
                parent_session_id       TEXT,
                agent_kind              TEXT NOT NULL,
                environment             TEXT NOT NULL,
                project_name            TEXT NOT NULL,
                disambiguation_idx      INTEGER NOT NULL DEFAULT 0,
                workspace_path          TEXT,
                git_branch              TEXT,
                model_name              TEXT,
                status                  TEXT NOT NULL,
                approval_confidence     TEXT,
                status_reason           TEXT,
                goal                    TEXT,
                goal_source             TEXT NOT NULL DEFAULT 'fallback_workspace',
                current_focus           TEXT,
                steps_json              TEXT NOT NULL DEFAULT '[]',
                modified_files_json     TEXT NOT NULL DEFAULT '[]',
                tool_call_count         INTEGER NOT NULL DEFAULT 0,
                last_tool_call          TEXT,
                last_agent_conclusion   TEXT,
                user_note               TEXT,
                host_window_json        TEXT NOT NULL DEFAULT '{}',
                transcript_path         TEXT,
                transcript_offset       INTEGER NOT NULL DEFAULT 0,
                active_subagent_count   INTEGER NOT NULL DEFAULT 0,
                pinned                  INTEGER NOT NULL DEFAULT 0,
                unread                  INTEGER NOT NULL DEFAULT 0,
                muted                   INTEGER NOT NULL DEFAULT 0,
                archived                INTEGER NOT NULL DEFAULT 0,
                nag_sent                INTEGER NOT NULL DEFAULT 0,
                created_at_ms           INTEGER NOT NULL,
                turn_started_at_ms      INTEGER,
                status_changed_at_ms    INTEGER NOT NULL,
                last_heartbeat_at_ms    INTEGER NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_sessions_active
                ON sessions(archived, status, status_changed_at_ms DESC);
            CREATE INDEX IF NOT EXISTS idx_sessions_workspace
                ON sessions(workspace_path, archived);

            CREATE TABLE IF NOT EXISTS hook_backups (
                backup_id       TEXT PRIMARY KEY,
                agent_kind      TEXT NOT NULL,
                environment     TEXT NOT NULL,
                target_path     TEXT NOT NULL,
                backup_path     TEXT NOT NULL,
                installed_at_ms INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS settings (
                key   TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );
            ",
        )?;
        Self::ensure_column_exists(&conn, "sessions", "risk_level", "TEXT")?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn ensure_column_exists(
        conn: &Connection,
        table: &str,
        column: &str,
        col_def: &str,
    ) -> Result<(), StorageError> {
        let pragma = format!("PRAGMA table_info({})", table);
        let mut stmt = conn.prepare(&pragma)?;
        let exists = stmt
            .query_map([], |row| row.get::<_, String>(1))?
            .filter_map(Result::ok)
            .any(|name| name.eq_ignore_ascii_case(column));
        drop(stmt);
        if !exists {
            let alter = format!("ALTER TABLE {} ADD COLUMN {} {}", table, column, col_def);
            conn.execute(&alter, [])?;
        }
        Ok(())
    }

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
                disambiguation_idx, workspace_path, git_branch, model_name, status,
                approval_confidence, risk_level, status_reason, goal, goal_source, current_focus,
                steps_json, modified_files_json, tool_call_count, last_tool_call,
                last_agent_conclusion, user_note, host_window_json, transcript_path,
                transcript_offset, active_subagent_count, pinned, unread, muted,
                archived, nag_sent, created_at_ms, turn_started_at_ms,
                status_changed_at_ms, last_heartbeat_at_ms
            ) VALUES (
                ?1, ?2, ?3, ?4, ?5,
                ?6, ?7, ?8, ?9, ?10,
                ?11, ?12, ?13, ?14, ?15, ?16,
                ?17, ?18, ?19, ?20,
                ?21, ?22, ?23, ?24,
                ?25, ?26, ?27, ?28, ?29,
                ?30, ?31, ?32, ?33,
                ?34, ?35
            )
            ON CONFLICT(session_id) DO UPDATE SET
                parent_session_id = excluded.parent_session_id,
                agent_kind = excluded.agent_kind,
                environment = excluded.environment,
                project_name = excluded.project_name,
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
             WHERE workspace_path = ?1 AND archived = 0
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

    pub fn get_session(&self, session_id: &str) -> Result<Option<SessionRecord>, StorageError> {
        let conn = self.conn.lock().map_err(|_| StorageError::Lock)?;
        let mut stmt = conn.prepare("SELECT * FROM sessions WHERE session_id = ?1")?;
        let rec = stmt
            .query_row(params![session_id], Self::map_row)
            .optional()?;
        Ok(rec)
    }

    pub fn list_sessions(&self, include_archived: bool) -> Result<Vec<SessionRecord>, StorageError> {
        let conn = self.conn.lock().map_err(|_| StorageError::Lock)?;
        let sql = if include_archived {
            "SELECT * FROM sessions"
        } else {
            "SELECT * FROM sessions WHERE archived = 0"
        };
        let mut stmt = conn.prepare(sql)?;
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

    pub fn record_hook_backup(
        &self,
        agent: &AgentKind,
        environment: &EnvContext,
        target_path: &Path,
        backup_path: &Path,
    ) -> Result<HookBackupRecord, StorageError> {
        let now = now_epoch_ms();
        let seq = BACKUP_ID_SEQ.fetch_add(1, Ordering::Relaxed);
        let backup_id = format!("{}_{}_{}", agent.as_str(), now, seq);
        let rec = HookBackupRecord {
            backup_id: backup_id.clone(),
            agent: agent.clone(),
            environment: environment.clone(),
            target_path: target_path.to_string_lossy().replace('\\', "/"),
            backup_path: backup_path.to_string_lossy().replace('\\', "/"),
            installed_at_ms: now,
        };
        let conn = self.conn.lock().map_err(|_| StorageError::Lock)?;
        conn.execute(
            "INSERT OR REPLACE INTO hook_backups
             (backup_id, agent_kind, environment, target_path, backup_path, installed_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                rec.backup_id,
                rec.agent.as_str(),
                rec.environment.to_db_key(),
                rec.target_path,
                rec.backup_path,
                rec.installed_at_ms,
            ],
        )?;
        Ok(rec)
    }

    pub fn list_hook_backups(&self) -> Result<Vec<HookBackupRecord>, StorageError> {
        let conn = self.conn.lock().map_err(|_| StorageError::Lock)?;
        let mut stmt = conn.prepare(
            "SELECT backup_id, agent_kind, environment, target_path, backup_path, installed_at_ms
             FROM hook_backups ORDER BY installed_at_ms DESC",
        )?;
        let rows = stmt
            .query_map([], |row| {
                let agent_s: String = row.get(1)?;
                let env_s: String = row.get(2)?;
                Ok(HookBackupRecord {
                    backup_id: row.get(0)?,
                    agent: AgentKind::from_cli_str(&agent_s),
                    environment: EnvContext::from_db_key(&env_s),
                    target_path: row.get(3)?,
                    backup_path: row.get(4)?,
                    installed_at_ms: row.get(5)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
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

    pub fn get_setting(&self, key: &str) -> Result<Option<String>, StorageError> {
        let conn = self.conn.lock().map_err(|_| StorageError::Lock)?;
        let val = conn
            .query_row(
                "SELECT value FROM settings WHERE key = ?1",
                params![key],
                |r| r.get(0),
            )
            .optional()?;
        Ok(val)
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<(), StorageError> {
        let conn = self.conn.lock().map_err(|_| StorageError::Lock)?;
        conn.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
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

    pub fn archive_session(&self, session_id: &str) -> Result<(), StorageError> {
        let wp: Option<String> = {
            let conn = self.conn.lock().map_err(|_| StorageError::Lock)?;
            let wp: Option<String> = conn
                .query_row(
                    "SELECT workspace_path FROM sessions WHERE session_id = ?1",
                    params![session_id],
                    |r| r.get(0),
                )
                .optional()?
                .flatten();
            conn.execute(
                "UPDATE sessions SET archived = 1, status = 'ARCHIVED', unread = 0 WHERE session_id = ?1",
                params![session_id],
            )?;
            if let Some(ref w) = wp {
                Self::recompute_disambiguation_locked(&conn, w)?;
            }
            wp
        };
        let _ = wp;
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
        conn.execute(
            "DELETE FROM sessions WHERE session_id = ?1",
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
        let mut stmt = conn.prepare(
            "SELECT * FROM sessions
             WHERE status_changed_at_ms >= ?1
             ORDER BY status_changed_at_ms DESC",
        )?;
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
        Ok(deleted)
    }

    pub fn summary_counts(&self) -> Result<SessionSummaryCounts, StorageError> {
        let active = self.list_sessions(false)?;
        let mut counts = SessionSummaryCounts::default();
        counts.total_active = active.len() as u32;
        for s in active {
            match s.status {
                SessionStatus::WaitingApproval
                    if s.approval_confidence == Some(ApprovalConfidence::Confirmed) =>
                {
                    counts.waiting_action += 1;
                }
                SessionStatus::WaitingInput => {
                    counts.waiting_action += 1;
                }
                SessionStatus::Error => {
                    counts.error += 1;
                }
                SessionStatus::Running
                | SessionStatus::WaitingApproval
                | SessionStatus::Stalled => {
                    counts.running += 1;
                }
                SessionStatus::Completed if s.flags.unread => {
                    counts.completed_unread += 1;
                }
                _ => {}
            }
        }
        Ok(counts)
    }

    fn map_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<SessionRecord> {
        let agent_str: String = row.get("agent_kind")?;
        let env_str: String = row.get("environment")?;
        let status_str: String = row.get("status")?;
        let conf_opt: Option<String> = row.get("approval_confidence")?;
        let risk_opt: Option<String> = row.get("risk_level").ok().flatten();
        let goal_src_str: String = row.get("goal_source")?;
        let steps_raw: String = row.get("steps_json")?;
        let files_raw: String = row.get("modified_files_json")?;
        let host_raw: String = row.get("host_window_json")?;
        let offset_i64: i64 = row.get("transcript_offset")?;

        let steps: Vec<StepItem> = serde_json::from_str(&steps_raw).unwrap_or_default();
        let modified_files: Vec<String> = serde_json::from_str(&files_raw).unwrap_or_default();
        let host_window: HostWindowRef = serde_json::from_str(&host_raw).unwrap_or_default();

        Ok(SessionRecord {
            session_id: row.get("session_id")?,
            parent_session_id: row.get("parent_session_id")?,
            active_subagent_count: row.get("active_subagent_count")?,
            agent: AgentKind::from_cli_str(&agent_str),
            environment: EnvContext::from_db_key(&env_str),
            project_name: row.get("project_name")?,
            disambiguation_index: row.get("disambiguation_idx")?,
            workspace_path: row.get("workspace_path")?,
            git_branch: row.get("git_branch")?,
            model_name: row.get("model_name")?,
            status: SessionStatus::from_db_str(&status_str),
            approval_confidence: conf_opt.as_deref().and_then(ApprovalConfidence::from_db_str),
            risk_level: risk_opt.as_deref().and_then(CommandRiskLevel::from_db_str),
            status_reason: row.get("status_reason")?,
            host_window,
            transcript_path: row.get("transcript_path")?,
            transcript_offset: offset_i64.max(0) as u64,
            context: ContextSnapshot {
                goal: row.get("goal")?,
                goal_source: GoalSource::from_db_str(&goal_src_str),
                current_focus: row.get("current_focus")?,
                steps,
                tool_call_count: row.get("tool_call_count")?,
                modified_files,
                last_tool_call: row.get("last_tool_call")?,
                last_agent_conclusion: row.get("last_agent_conclusion")?,
                user_note: row.get("user_note")?,
            },
            flags: SessionFlags {
                pinned: row.get::<_, i32>("pinned")? != 0,
                unread: row.get::<_, i32>("unread")? != 0,
                muted: row.get::<_, i32>("muted")? != 0,
                archived: row.get::<_, i32>("archived")? != 0,
            },
            nag_sent: row.get::<_, i32>("nag_sent")? != 0,
            created_at_ms: row.get("created_at_ms")?,
            turn_started_at_ms: row.get("turn_started_at_ms")?,
            status_changed_at_ms: row.get("status_changed_at_ms")?,
            last_heartbeat_at_ms: row.get("last_heartbeat_at_ms")?,
        })
    }
}

fn urgency_rank(s: &SessionRecord) -> u8 {
    match s.status {
        SessionStatus::WaitingApproval
            if s.approval_confidence == Some(ApprovalConfidence::Confirmed) =>
        {
            0
        }
        SessionStatus::WaitingInput => 1,
        SessionStatus::Error => 2,
        SessionStatus::WaitingApproval => 3, // Suspected gentle visual state
        SessionStatus::Running => 4,
        SessionStatus::Stalled => 5,
        SessionStatus::Completed if s.flags.unread => 6,
        SessionStatus::Completed => 7,
        SessionStatus::Idle => 8,
        SessionStatus::Archived => 9,
    }
}
