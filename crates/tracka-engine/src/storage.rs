use crate::telemetry::{format_local_mm_dd, local_day_start_epoch_ms, PricingCatalog};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

static BACKUP_ID_SEQ: AtomicU64 = AtomicU64::new(0);
use thiserror::Error;
use tracka_adapters::cleaner::scrub_secrets;
use tracka_protocol::{
    now_epoch_ms, AgentKind, ApprovalConfidence, CommandRiskLevel, ContextSnapshot,
    CrossSessionSynthesis, EnvContext, FileCollision, GoalSource, HostWindowRef, MemoryAnchor,
    SessionFlags, SessionRecord, SessionStatus, SessionSummaryCounts, StepItem, TokenTurnUsage,
    UsageAgentRow, UsageDailyBucket, UsageProjectRow, UsageReportPayload, UsageTotals,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScanCursorRecord {
    pub file_path: String,
    pub last_size_bytes: u64,
    pub last_mtime_ms: i64,
    pub last_offset: u64,
    #[serde(default)]
    pub cached_session_id: Option<String>,
    #[serde(default)]
    pub cached_workspace: Option<String>,
    #[serde(default)]
    pub cached_model: Option<String>,
}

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

            CREATE TABLE IF NOT EXISTS usage_ledger (
                id                      INTEGER PRIMARY KEY AUTOINCREMENT,
                session_id              TEXT NOT NULL,
                turn_uid                TEXT NOT NULL,
                agent_kind              TEXT NOT NULL,
                environment             TEXT NOT NULL,
                project_name            TEXT NOT NULL,
                workspace_path          TEXT,
                model_name              TEXT,
                uncached_input_tokens   INTEGER NOT NULL DEFAULT 0,
                cache_write_tokens      INTEGER NOT NULL DEFAULT 0,
                cache_read_tokens       INTEGER NOT NULL DEFAULT 0,
                output_tokens           INTEGER NOT NULL DEFAULT 0,
                context_window_tokens   INTEGER NOT NULL DEFAULT 0,
                is_estimated            INTEGER NOT NULL DEFAULT 0,
                updates_main_context    INTEGER NOT NULL DEFAULT 1,
                recorded_at_ms          INTEGER NOT NULL,
                UNIQUE(session_id, turn_uid)
            );

            CREATE INDEX IF NOT EXISTS idx_usage_recorded_at
                ON usage_ledger(recorded_at_ms DESC);
            CREATE INDEX IF NOT EXISTS idx_usage_project_time
                ON usage_ledger(project_name, recorded_at_ms DESC);
            CREATE INDEX IF NOT EXISTS idx_usage_session
                ON usage_ledger(session_id);

            CREATE TABLE IF NOT EXISTS telemetry_scan_cursors (
                file_path               TEXT PRIMARY KEY,
                last_size_bytes         INTEGER NOT NULL DEFAULT 0,
                last_mtime_ms           INTEGER NOT NULL DEFAULT 0,
                last_offset             INTEGER NOT NULL DEFAULT 0
            );

            CREATE TABLE IF NOT EXISTS session_ai_summaries (
                session_id              TEXT PRIMARY KEY,
                intent                  TEXT NOT NULL,
                progress                TEXT NOT NULL,
                next_action             TEXT NOT NULL,
                source_hash             TEXT NOT NULL,
                provider_label          TEXT NOT NULL,
                updated_at_ms           INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS cross_session_syntheses (
                synthesis_id            TEXT PRIMARY KEY,
                scope_kind              TEXT NOT NULL,
                scope_key               TEXT NOT NULL,
                title                   TEXT NOT NULL,
                session_ids_json        TEXT NOT NULL,
                source_hash             TEXT NOT NULL,
                overview                TEXT NOT NULL,
                completed_json          TEXT NOT NULL,
                open_risks_json         TEXT NOT NULL,
                next_steps_json         TEXT NOT NULL,
                collisions_json         TEXT NOT NULL DEFAULT '[]',
                provider_label          TEXT NOT NULL,
                generated_at_ms         INTEGER NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_syntheses_scope
                ON cross_session_syntheses(scope_kind, scope_key, generated_at_ms DESC);
            ",
        )?;
        Self::ensure_column_exists(&conn, "sessions", "session_title", "TEXT")?;
        Self::ensure_column_exists(&conn, "sessions", "risk_level", "TEXT")?;
        Self::ensure_column_exists(
            &conn,
            "sessions",
            "latest_context_tokens",
            "INTEGER NOT NULL DEFAULT 0",
        )?;
        Self::ensure_column_exists(
            &conn,
            "sessions",
            "total_session_tokens",
            "INTEGER NOT NULL DEFAULT 0",
        )?;
        Self::ensure_column_exists(
            &conn,
            "telemetry_scan_cursors",
            "cached_session_id",
            "TEXT",
        )?;
        Self::ensure_column_exists(
            &conn,
            "telemetry_scan_cursors",
            "cached_workspace",
            "TEXT",
        )?;
        Self::ensure_column_exists(
            &conn,
            "telemetry_scan_cursors",
            "cached_model",
            "TEXT",
        )?;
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

    pub fn get_ai_summary(&self, session_id: &str) -> Result<Option<MemoryAnchor>, StorageError> {
        let conn = self.conn.lock().map_err(|_| StorageError::Lock)?;
        let row = conn
            .query_row(
                "SELECT intent, progress, next_action, source_hash, provider_label, updated_at_ms
                 FROM session_ai_summaries WHERE session_id = ?1",
                params![session_id],
                |r| {
                    Ok(MemoryAnchor {
                        intent: r.get(0)?,
                        progress: r.get(1)?,
                        next_action: r.get(2)?,
                        source_hash: r.get(3)?,
                        provider_label: r.get(4)?,
                        updated_at_ms: r.get(5)?,
                    })
                },
            )
            .optional()?;
        Ok(row)
    }

    pub fn upsert_ai_summary(
        &self,
        session_id: &str,
        anchor: &MemoryAnchor,
    ) -> Result<(), StorageError> {
        let conn = self.conn.lock().map_err(|_| StorageError::Lock)?;
        conn.execute(
            "INSERT INTO session_ai_summaries (
                session_id, intent, progress, next_action, source_hash, provider_label, updated_at_ms
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(session_id) DO UPDATE SET
                intent = excluded.intent,
                progress = excluded.progress,
                next_action = excluded.next_action,
                source_hash = excluded.source_hash,
                provider_label = excluded.provider_label,
                updated_at_ms = excluded.updated_at_ms",
            params![
                session_id,
                anchor.intent,
                anchor.progress,
                anchor.next_action,
                anchor.source_hash,
                anchor.provider_label,
                anchor.updated_at_ms,
            ],
        )?;
        Ok(())
    }

    pub fn delete_ai_summary(&self, session_id: &str) -> Result<(), StorageError> {
        let conn = self.conn.lock().map_err(|_| StorageError::Lock)?;
        conn.execute(
            "DELETE FROM session_ai_summaries WHERE session_id = ?1",
            params![session_id],
        )?;
        Ok(())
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

    /// Computes exact `UsageTotals` (including `turn_count`, cache hit %, and reference cost)
    /// over a half-open epoch interval `[start_ms, end_ms)` for daily/weekly/monthly digests (BH2-06).
    pub fn query_usage_totals_in_range(
        &self,
        start_ms: i64,
        end_ms: i64,
        pricing: &PricingCatalog,
    ) -> Result<UsageTotals, StorageError> {
        let conn = self.conn.lock().map_err(|_| StorageError::Lock)?;
        let mut stmt = conn.prepare(
            "SELECT agent_kind, model_name,
                    uncached_input_tokens, cache_write_tokens, cache_read_tokens, output_tokens,
                    is_estimated
             FROM usage_ledger
             WHERE recorded_at_ms >= ?1 AND recorded_at_ms < ?2",
        )?;
        let mut rows = stmt.query(params![start_ms, end_ms])?;
        let mut totals = UsageTotals::default();
        while let Some(r) = rows.next()? {
            let agent_str: String = r.get(0)?;
            let agent = AgentKind::from_cli_str(&agent_str);
            let model_name: Option<String> = r.get(1)?;
            let uncached_in = r.get::<_, i64>(2)?.max(0) as u64;
            let cache_write = r.get::<_, i64>(3)?.max(0) as u64;
            let cache_read = r.get::<_, i64>(4)?.max(0) as u64;
            let out = r.get::<_, i64>(5)?.max(0) as u64;
            let is_est = r.get::<_, i32>(6)? != 0;

            let row_tot = uncached_in
                .saturating_add(cache_write)
                .saturating_add(cache_read)
                .saturating_add(out);
            let cost = pricing.estimate_cost_usd(
                model_name.as_deref(),
                &agent,
                uncached_in,
                cache_write,
                cache_read,
                out,
            );

            totals.uncached_input_tokens =
                totals.uncached_input_tokens.saturating_add(uncached_in);
            totals.cache_write_tokens = totals.cache_write_tokens.saturating_add(cache_write);
            totals.cache_read_tokens = totals.cache_read_tokens.saturating_add(cache_read);
            totals.output_tokens = totals.output_tokens.saturating_add(out);
            totals.total_tokens = totals.total_tokens.saturating_add(row_tot);
            totals.estimated_cost_usd += cost;
            totals.turn_count += 1;
            if is_est {
                totals.has_estimated = true;
            }
        }
        let prompt_denom = totals
            .uncached_input_tokens
            .saturating_add(totals.cache_write_tokens)
            .saturating_add(totals.cache_read_tokens);
        totals.cache_hit_pct = if prompt_denom == 0 {
            0.0
        } else {
            ((totals.cache_read_tokens as f64) / (prompt_denom as f64) * 100.0).clamp(0.0, 100.0)
        };
        Ok(totals)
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

    pub fn upsert_cross_session_synthesis(
        &self,
        syn: &CrossSessionSynthesis,
    ) -> Result<(), StorageError> {
        let session_ids_json = serde_json::to_string(&syn.session_ids)?;
        let completed_json = serde_json::to_string(&syn.completed_items)?;
        let open_risks_json = serde_json::to_string(&syn.open_risks)?;
        let next_steps_json = serde_json::to_string(&syn.next_steps)?;
        let collisions_json = serde_json::to_string(&syn.file_collisions)?;
        let conn = self.conn.lock().map_err(|_| StorageError::Lock)?;
        conn.execute(
            "INSERT INTO cross_session_syntheses (
                synthesis_id, scope_kind, scope_key, title, session_ids_json,
                source_hash, overview, completed_json, open_risks_json, next_steps_json,
                collisions_json, provider_label, generated_at_ms
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
             ON CONFLICT(synthesis_id) DO UPDATE SET
                title = excluded.title,
                session_ids_json = excluded.session_ids_json,
                source_hash = excluded.source_hash,
                overview = excluded.overview,
                completed_json = excluded.completed_json,
                open_risks_json = excluded.open_risks_json,
                next_steps_json = excluded.next_steps_json,
                collisions_json = excluded.collisions_json,
                provider_label = excluded.provider_label,
                generated_at_ms = excluded.generated_at_ms",
            params![
                syn.synthesis_id,
                syn.scope_kind,
                syn.scope_key,
                syn.title,
                session_ids_json,
                syn.source_hash,
                syn.overview,
                completed_json,
                open_risks_json,
                next_steps_json,
                collisions_json,
                syn.provider_label,
                syn.generated_at_ms,
            ],
        )?;
        Ok(())
    }

    fn map_synthesis_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<CrossSessionSynthesis> {
        let sids_raw: String = r.get(4)?;
        let comp_raw: String = r.get(7)?;
        let risks_raw: String = r.get(8)?;
        let steps_raw: String = r.get(9)?;
        let coll_raw: String = r.get(10)?;
        Ok(CrossSessionSynthesis {
            synthesis_id: r.get(0)?,
            scope_kind: r.get(1)?,
            scope_key: r.get(2)?,
            title: r.get(3)?,
            session_ids: serde_json::from_str(&sids_raw).unwrap_or_default(),
            source_hash: r.get(5)?,
            overview: r.get(6)?,
            completed_items: serde_json::from_str(&comp_raw).unwrap_or_default(),
            open_risks: serde_json::from_str(&risks_raw).unwrap_or_default(),
            next_steps: serde_json::from_str(&steps_raw).unwrap_or_default(),
            file_collisions: serde_json::from_str::<Vec<FileCollision>>(&coll_raw)
                .unwrap_or_default(),
            provider_label: r.get(11)?,
            generated_at_ms: r.get(12)?,
        })
    }

    pub fn get_latest_synthesis_for_scope(
        &self,
        scope_kind: &str,
        scope_key: &str,
    ) -> Result<Option<CrossSessionSynthesis>, StorageError> {
        let conn = self.conn.lock().map_err(|_| StorageError::Lock)?;
        let row = conn
            .query_row(
                "SELECT synthesis_id, scope_kind, scope_key, title, session_ids_json,
                        source_hash, overview, completed_json, open_risks_json, next_steps_json,
                        collisions_json, provider_label, generated_at_ms
                 FROM cross_session_syntheses
                 WHERE scope_kind = ?1 AND scope_key = ?2
                 ORDER BY generated_at_ms DESC
                 LIMIT 1",
                params![scope_kind, scope_key],
                Self::map_synthesis_row,
            )
            .optional()?;
        Ok(row)
    }

    pub fn list_recent_syntheses(
        &self,
        limit: usize,
    ) -> Result<Vec<CrossSessionSynthesis>, StorageError> {
        let cap = limit.clamp(1, 30) as i64;
        let conn = self.conn.lock().map_err(|_| StorageError::Lock)?;
        let mut stmt = conn.prepare(
            "SELECT synthesis_id, scope_kind, scope_key, title, session_ids_json,
                    source_hash, overview, completed_json, open_risks_json, next_steps_json,
                    collisions_json, provider_label, generated_at_ms
             FROM cross_session_syntheses
             ORDER BY generated_at_ms DESC
             LIMIT ?1",
        )?;
        let rows = stmt
            .query_map(params![cap], Self::map_synthesis_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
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

    pub fn get_scan_cursor(&self, file_path: &str) -> Result<Option<ScanCursorRecord>, StorageError> {
        let conn = self.conn.lock().map_err(|_| StorageError::Lock)?;
        let row = conn
            .query_row(
                "SELECT file_path, last_size_bytes, last_mtime_ms, last_offset,
                        cached_session_id, cached_workspace, cached_model
                 FROM telemetry_scan_cursors WHERE file_path = ?1",
                params![file_path],
                |r| {
                    Ok(ScanCursorRecord {
                        file_path: r.get(0)?,
                        last_size_bytes: r.get::<_, i64>(1)?.max(0) as u64,
                        last_mtime_ms: r.get(2)?,
                        last_offset: r.get::<_, i64>(3)?.max(0) as u64,
                        cached_session_id: r.get(4)?,
                        cached_workspace: r.get(5)?,
                        cached_model: r.get(6)?,
                    })
                },
            )
            .optional()?;
        Ok(row)
    }

    pub fn upsert_scan_cursor(&self, rec: &ScanCursorRecord) -> Result<(), StorageError> {
        let conn = self.conn.lock().map_err(|_| StorageError::Lock)?;
        conn.execute(
            "INSERT INTO telemetry_scan_cursors (
                file_path, last_size_bytes, last_mtime_ms, last_offset,
                cached_session_id, cached_workspace, cached_model
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(file_path) DO UPDATE SET
                last_size_bytes = excluded.last_size_bytes,
                last_mtime_ms = excluded.last_mtime_ms,
                last_offset = excluded.last_offset,
                cached_session_id = COALESCE(excluded.cached_session_id, telemetry_scan_cursors.cached_session_id),
                cached_workspace = COALESCE(excluded.cached_workspace, telemetry_scan_cursors.cached_workspace),
                cached_model = COALESCE(excluded.cached_model, telemetry_scan_cursors.cached_model)",
            params![
                rec.file_path,
                rec.last_size_bytes as i64,
                rec.last_mtime_ms,
                rec.last_offset as i64,
                rec.cached_session_id,
                rec.cached_workspace,
                rec.cached_model,
            ],
        )?;
        Ok(())
    }

    pub fn session_token_watermarks(&self, session_id: &str) -> Result<(u64, u64), StorageError> {
        let conn = self.conn.lock().map_err(|_| StorageError::Lock)?;
        Self::compute_session_watermarks_locked(&conn, session_id)
    }

    fn compute_session_watermarks_locked(
        conn: &Connection,
        session_id: &str,
    ) -> Result<(u64, u64), StorageError> {
        let total: i64 = conn
            .query_row(
                "SELECT COALESCE(SUM(uncached_input_tokens + cache_write_tokens + cache_read_tokens + output_tokens), 0)
                 FROM usage_ledger WHERE session_id = ?1",
                params![session_id],
                |r| r.get(0),
            )
            .unwrap_or(0);
        let latest_ctx: i64 = conn
            .query_row(
                "SELECT context_window_tokens FROM usage_ledger
                 WHERE session_id = ?1 AND updates_main_context = 1 AND context_window_tokens > 0
                 ORDER BY recorded_at_ms DESC, id DESC LIMIT 1",
                params![session_id],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or(0);
        Ok((latest_ctx.max(0) as u64, total.max(0) as u64))
    }

    /// Idempotently records a batch of normalized per-turn token usage entries into `usage_ledger`,
    /// taking `MAX()` across duplicate streaming blocks (e.g. Claude Code multi-block `message.id`)
    /// and updating `sessions.{latest_context_tokens, total_session_tokens}` atomically.
    pub fn record_token_turns(
        &self,
        session_id: &str,
        agent: &AgentKind,
        environment: &EnvContext,
        project_name: &str,
        workspace_path: Option<&str>,
        fallback_model: Option<&str>,
        turns: &[TokenTurnUsage],
        default_ts_ms: i64,
    ) -> Result<(u64, u64), StorageError> {
        let conn = self.conn.lock().map_err(|_| StorageError::Lock)?;
        if turns.is_empty() {
            return Self::compute_session_watermarks_locked(&conn, session_id);
        }

        let agent_s = agent.as_str();
        let env_s = environment.to_db_key();
        {
            let mut stmt = conn.prepare(
                "INSERT INTO usage_ledger (
                    session_id, turn_uid, agent_kind, environment, project_name,
                    workspace_path, model_name, uncached_input_tokens, cache_write_tokens,
                    cache_read_tokens, output_tokens, context_window_tokens,
                    is_estimated, updates_main_context, recorded_at_ms
                ) VALUES (
                    ?1, ?2, ?3, ?4, ?5,
                    ?6, ?7, ?8, ?9,
                    ?10, ?11, ?12,
                    ?13, ?14, ?15
                )
                ON CONFLICT(session_id, turn_uid) DO UPDATE SET
                    project_name = CASE WHEN usage_ledger.project_name IN ('Antigravity', 'Codex', 'GeminiCLI', 'ClaudeCode')
                                        THEN excluded.project_name ELSE usage_ledger.project_name END,
                    workspace_path = COALESCE(usage_ledger.workspace_path, excluded.workspace_path),
                    model_name = COALESCE(excluded.model_name, usage_ledger.model_name),
                    uncached_input_tokens = MAX(usage_ledger.uncached_input_tokens, excluded.uncached_input_tokens),
                    cache_write_tokens = MAX(usage_ledger.cache_write_tokens, excluded.cache_write_tokens),
                    cache_read_tokens = MAX(usage_ledger.cache_read_tokens, excluded.cache_read_tokens),
                    output_tokens = MAX(usage_ledger.output_tokens, excluded.output_tokens),
                    context_window_tokens = MAX(usage_ledger.context_window_tokens, excluded.context_window_tokens),
                    updates_main_context = MAX(usage_ledger.updates_main_context, excluded.updates_main_context)",
            )?;

            for t in turns {
                let model_eff = t.model_name.as_deref().or(fallback_model);
                let ts = t
                    .recorded_at_ms
                    .filter(|&ms| ms > 1_000_000_000_000)
                    .unwrap_or(default_ts_ms);

                let (eff_uncached, eff_cache_write, eff_cache_read, eff_out, eff_ctx) =
                    if t.is_cumulative_total {
                        // AUD-03: Idempotently compute delta against prior ledger sum for cumulative-only Codex logs
                        let already_exists: bool = conn
                            .query_row(
                                "SELECT 1 FROM usage_ledger WHERE session_id = ?1 AND turn_uid = ?2",
                                params![session_id, t.turn_uid],
                                |_| Ok(true),
                            )
                            .optional()?
                            .unwrap_or(false);
                        if already_exists {
                            continue;
                        }
                        let (prev_in, prev_cr, prev_out): (i64, i64, i64) = conn
                            .query_row(
                                "SELECT COALESCE(SUM(uncached_input_tokens), 0),
                                        COALESCE(SUM(cache_read_tokens), 0),
                                        COALESCE(SUM(output_tokens), 0)
                                 FROM usage_ledger WHERE session_id = ?1",
                                params![session_id],
                                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                            )
                            .unwrap_or((0, 0, 0));
                        let d_in = t
                            .uncached_input_tokens
                            .saturating_sub(prev_in.max(0) as u64);
                        let d_cr = t.cache_read_tokens.saturating_sub(prev_cr.max(0) as u64);
                        let d_out = t.output_tokens.saturating_sub(prev_out.max(0) as u64);
                        if d_in + d_cr + d_out == 0 {
                            continue;
                        }
                        (d_in, 0u64, d_cr, d_out, d_in.saturating_add(d_cr))
                    } else {
                        (
                            t.uncached_input_tokens,
                            t.cache_write_tokens,
                            t.cache_read_tokens,
                            t.output_tokens,
                            t.context_window_tokens,
                        )
                    };

                let eff_updates_ctx =
                    t.updates_main_context || (t.is_cumulative_total && eff_ctx > 0);
                stmt.execute(params![
                    session_id,
                    t.turn_uid,
                    agent_s,
                    env_s,
                    project_name,
                    workspace_path,
                    model_eff,
                    eff_uncached as i64,
                    eff_cache_write as i64,
                    eff_cache_read as i64,
                    eff_out as i64,
                    eff_ctx as i64,
                    t.is_estimated as i32,
                    eff_updates_ctx as i32,
                    ts,
                ])?;
            }
        }

        let (latest_ctx, total_toks) = Self::compute_session_watermarks_locked(&conn, session_id)?;
        conn.execute(
            "UPDATE sessions
             SET latest_context_tokens = ?1, total_session_tokens = ?2
             WHERE session_id = ?3",
            params![latest_ctx as i64, total_toks as i64, session_id],
        )?;
        Ok((latest_ctx, total_toks))
    }

    pub fn query_usage_report(
        &self,
        days: u32,
        now_ms: i64,
        tz_offset_ms: i64,
        pricing: &PricingCatalog,
    ) -> Result<UsageReportPayload, StorageError> {
        self.query_usage_report_with_day(days, None, now_ms, tz_offset_ms, pricing)
    }

    pub fn query_usage_report_with_day(
        &self,
        days: u32,
        selected_day_start_ms: Option<i64>,
        now_ms: i64,
        tz_offset_ms: i64,
        pricing: &PricingCatalog,
    ) -> Result<UsageReportPayload, StorageError> {
        let clamped_days = match days {
            0..=1 => 1,
            2..=7 => 7,
            _ => 30,
        };
        let today_start_ms = local_day_start_epoch_ms(now_ms, tz_offset_ms);
        let tomorrow_start_ms = today_start_ms.saturating_add(86_400_000);
        let window_start_ms = if clamped_days == 1 {
            today_start_ms
        } else {
            today_start_ms.saturating_sub(((clamped_days - 1) as i64) * 86_400_000)
        };
        // Always load at least 7 days so the daily bar chart renders a rich 7-day baseline even when viewing "Today"
        let chart_days: u32 = clamped_days.max(7);
        let query_cutoff_ms = today_start_ms.saturating_sub(((chart_days - 1) as i64) * 86_400_000);

        let normalized_selected_day = selected_day_start_ms.and_then(|raw_ms| {
            let day = local_day_start_epoch_ms(raw_ms, tz_offset_ms);
            if day >= query_cutoff_ms && day <= today_start_ms {
                Some(day)
            } else {
                None
            }
        });
        let selected_day_label =
            normalized_selected_day.map(|ds| format_local_mm_dd(ds, tz_offset_ms));

        struct RawRow {
            agent: AgentKind,
            project_name: String,
            workspace_path: Option<String>,
            model_name: Option<String>,
            uncached_in: u64,
            cache_write: u64,
            cache_read: u64,
            out: u64,
            is_est: bool,
            recorded_at_ms: i64,
        }

        let rows: Vec<RawRow> = {
            let conn = self.conn.lock().map_err(|_| StorageError::Lock)?;
            let mut stmt = conn.prepare(
                "SELECT agent_kind, project_name, workspace_path, model_name,
                        uncached_input_tokens, cache_write_tokens, cache_read_tokens,
                        output_tokens, is_estimated, recorded_at_ms
                 FROM usage_ledger
                 WHERE recorded_at_ms >= ?1 AND recorded_at_ms < ?2",
            )?;
            let mapped = stmt.query_map(params![query_cutoff_ms, tomorrow_start_ms], |r| {
                let ag_s: String = r.get(0)?;
                Ok(RawRow {
                    agent: AgentKind::from_cli_str(&ag_s),
                    project_name: r.get(1)?,
                    workspace_path: r.get(2)?,
                    model_name: r.get(3)?,
                    uncached_in: r.get::<_, i64>(4)?.max(0) as u64,
                    cache_write: r.get::<_, i64>(5)?.max(0) as u64,
                    cache_read: r.get::<_, i64>(6)?.max(0) as u64,
                    out: r.get::<_, i64>(7)?.max(0) as u64,
                    is_est: r.get::<_, i32>(8)? != 0,
                    recorded_at_ms: r.get(9)?,
                })
            })?;
            mapped.collect::<Result<Vec<_>, _>>()?
        };

        let mut totals = UsageTotals::default();
        let mut today_quick = UsageTotals::default();

        // Pre-seed daily buckets (`chart_days` contiguous calendar days ending at `today_start_ms`)
        let mut buckets: Vec<UsageDailyBucket> = (0..chart_days)
            .map(|i| {
                let back = (chart_days - 1 - i) as i64;
                let ds = today_start_ms - back * 86_400_000;
                UsageDailyBucket {
                    day_label: format_local_mm_dd(ds, tz_offset_ms),
                    day_start_ms: ds,
                    uncached_input_tokens: 0,
                    cache_write_tokens: 0,
                    cache_read_tokens: 0,
                    output_tokens: 0,
                    total_tokens: 0,
                    estimated_cost_usd: 0.0,
                    turn_count: 0,
                }
            })
            .collect();

        let mut agent_map: HashMap<AgentKind, UsageAgentRow> = HashMap::new();
        let mut proj_map: HashMap<String, (UsageProjectRow, u64, u64)> = HashMap::new();

        for row in rows {
            let row_tot = row
                .uncached_in
                .saturating_add(row.cache_write)
                .saturating_add(row.cache_read)
                .saturating_add(row.out);
            let cost = pricing.estimate_cost_usd(
                row.model_name.as_deref(),
                &row.agent,
                row.uncached_in,
                row.cache_write,
                row.cache_read,
                row.out,
            );
            let row_day_start = local_day_start_epoch_ms(row.recorded_at_ms, tz_offset_ms);

            // Populate daily chart bucket
            if row_day_start >= query_cutoff_ms {
                let idx = ((row_day_start - query_cutoff_ms) / 86_400_000) as usize;
                if let Some(b) = buckets.get_mut(idx) {
                    b.uncached_input_tokens = b
                        .uncached_input_tokens
                        .saturating_add(row.uncached_in);
                    b.cache_write_tokens = b
                        .cache_write_tokens
                        .saturating_add(row.cache_write);
                    b.cache_read_tokens = b.cache_read_tokens.saturating_add(row.cache_read);
                    b.output_tokens = b.output_tokens.saturating_add(row.out);
                    b.total_tokens = b.total_tokens.saturating_add(row_tot);
                    b.estimated_cost_usd += cost;
                    b.turn_count = b.turn_count.saturating_add(1);
                }
            }

            // Populate `today_quick` (always today's live footer metric regardless of selected tab filter!)
            if row.recorded_at_ms >= today_start_ms {
                today_quick.uncached_input_tokens = today_quick
                    .uncached_input_tokens
                    .saturating_add(row.uncached_in);
                today_quick.cache_write_tokens = today_quick
                    .cache_write_tokens
                    .saturating_add(row.cache_write);
                today_quick.cache_read_tokens = today_quick
                    .cache_read_tokens
                    .saturating_add(row.cache_read);
                today_quick.output_tokens = today_quick.output_tokens.saturating_add(row.out);
                today_quick.total_tokens = today_quick.total_tokens.saturating_add(row_tot);
                today_quick.estimated_cost_usd += cost;
                today_quick.turn_count += 1;
                if row.is_est {
                    today_quick.has_estimated = true;
                }
            }

            // Populate selected period (or clicked single-day drill-down) `totals`, `by_agent`, and `by_project`
            let in_selected_slice = match normalized_selected_day {
                Some(day_start) => row_day_start == day_start,
                None => row.recorded_at_ms >= window_start_ms,
            };
            if in_selected_slice {
                totals.uncached_input_tokens = totals
                    .uncached_input_tokens
                    .saturating_add(row.uncached_in);
                totals.cache_write_tokens = totals
                    .cache_write_tokens
                    .saturating_add(row.cache_write);
                totals.cache_read_tokens =
                    totals.cache_read_tokens.saturating_add(row.cache_read);
                totals.output_tokens = totals.output_tokens.saturating_add(row.out);
                totals.total_tokens = totals.total_tokens.saturating_add(row_tot);
                totals.estimated_cost_usd += cost;
                totals.turn_count += 1;
                if row.is_est {
                    totals.has_estimated = true;
                }

                let ag_entry = agent_map
                    .entry(row.agent.clone())
                    .or_insert_with(|| UsageAgentRow {
                        agent: row.agent.clone(),
                        uncached_input_tokens: 0,
                        cache_write_tokens: 0,
                        cache_read_tokens: 0,
                        output_tokens: 0,
                        total_tokens: 0,
                        cache_hit_pct: 0.0,
                        estimated_cost_usd: 0.0,
                        turn_count: 0,
                        is_estimated: false,
                    });
                ag_entry.uncached_input_tokens = ag_entry
                    .uncached_input_tokens
                    .saturating_add(row.uncached_in);
                ag_entry.cache_write_tokens = ag_entry
                    .cache_write_tokens
                    .saturating_add(row.cache_write);
                ag_entry.cache_read_tokens = ag_entry
                    .cache_read_tokens
                    .saturating_add(row.cache_read);
                ag_entry.output_tokens = ag_entry.output_tokens.saturating_add(row.out);
                ag_entry.total_tokens = ag_entry.total_tokens.saturating_add(row_tot);
                ag_entry.estimated_cost_usd += cost;
                ag_entry.turn_count += 1;
                ag_entry.is_estimated |= row.is_est;

                let proj_key = row
                    .workspace_path
                    .as_deref()
                    .map(|w| {
                        format!(
                            "ws:{}",
                            w.trim()
                                .replace('\\', "/")
                                .trim_end_matches('/')
                                .to_lowercase()
                        )
                    })
                    .unwrap_or_else(|| format!("name:{}", row.project_name.to_lowercase()));
                let (p_entry, prompt_sum, cache_sum) =
                    proj_map.entry(proj_key).or_insert_with(|| {
                        (
                            UsageProjectRow {
                                project_name: row.project_name.clone(),
                                workspace_path: row.workspace_path.clone(),
                                total_tokens: 0,
                                cache_hit_pct: 0.0,
                                estimated_cost_usd: 0.0,
                                turn_count: 0,
                                is_estimated: false,
                            },
                            0,
                            0,
                        )
                    });
                if p_entry.workspace_path.is_none() && row.workspace_path.is_some() {
                    p_entry.workspace_path = row.workspace_path.clone();
                }
                p_entry.total_tokens = p_entry.total_tokens.saturating_add(row_tot);
                p_entry.estimated_cost_usd += cost;
                p_entry.turn_count += 1;
                p_entry.is_estimated |= row.is_est;
                *prompt_sum = prompt_sum
                    .saturating_add(row.uncached_in)
                    .saturating_add(row.cache_write)
                    .saturating_add(row.cache_read);
                *cache_sum = cache_sum.saturating_add(row.cache_read);
            }
        }

        let compute_hit_pct = |uncached: u64, cw: u64, cr: u64| -> f64 {
            let denom = uncached.saturating_add(cw).saturating_add(cr);
            if denom == 0 {
                0.0
            } else {
                ((cr as f64) / (denom as f64) * 100.0).clamp(0.0, 100.0)
            }
        };

        totals.cache_hit_pct = compute_hit_pct(
            totals.uncached_input_tokens,
            totals.cache_write_tokens,
            totals.cache_read_tokens,
        );
        today_quick.cache_hit_pct = compute_hit_pct(
            today_quick.uncached_input_tokens,
            today_quick.cache_write_tokens,
            today_quick.cache_read_tokens,
        );

        let mut by_agent: Vec<UsageAgentRow> = agent_map
            .into_values()
            .map(|mut r| {
                r.cache_hit_pct = compute_hit_pct(
                    r.uncached_input_tokens,
                    r.cache_write_tokens,
                    r.cache_read_tokens,
                );
                r
            })
            .collect();
        by_agent.sort_by(|a, b| b.total_tokens.cmp(&a.total_tokens));

        let mut by_project: Vec<UsageProjectRow> = proj_map
            .into_values()
            .map(|(mut r, prompt_sum, cache_sum)| {
                r.cache_hit_pct = if prompt_sum == 0 {
                    0.0
                } else {
                    ((cache_sum as f64) / (prompt_sum as f64) * 100.0).clamp(0.0, 100.0)
                };
                r
            })
            .collect();
        // AUD-10: Disambiguate distinct workspaces that share the same folder basename (e.g. `work/app` vs `personal/app`)
        let mut name_counts: HashMap<String, usize> = HashMap::new();
        for p in &by_project {
            *name_counts
                .entry(p.project_name.to_lowercase())
                .or_insert(0) += 1;
        }
        for p in &mut by_project {
            if name_counts
                .get(&p.project_name.to_lowercase())
                .copied()
                .unwrap_or(0)
                > 1
            {
                if let Some(ref wp) = p.workspace_path {
                    let norm = wp.replace('\\', "/");
                    let parts: Vec<&str> = norm
                        .trim_end_matches('/')
                        .split('/')
                        .filter(|s| !s.is_empty())
                        .collect();
                    if parts.len() >= 2 {
                        p.project_name = format!("{} ({})", p.project_name, parts[parts.len() - 2]);
                    }
                }
            }
        }
        by_project.sort_by(|a, b| b.total_tokens.cmp(&a.total_tokens));

        Ok(UsageReportPayload {
            days: clamped_days,
            totals,
            today_quick,
            daily_trend: buckets,
            by_agent,
            by_project,
            selected_day_start_ms: normalized_selected_day,
            selected_day_label,
        })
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
        let latest_ctx_i64: i64 = row.get("latest_context_tokens").unwrap_or(0);
        let total_tok_i64: i64 = row.get("total_session_tokens").unwrap_or(0);
        let ai_intent: Option<String> = row.get("ai_intent").ok().flatten();
        let memory_anchor = ai_intent.map(|intent| MemoryAnchor {
            intent,
            progress: row.get::<_, Option<String>>("ai_progress").ok().flatten().unwrap_or_default(),
            next_action: row.get::<_, Option<String>>("ai_next_action").ok().flatten().unwrap_or_default(),
            source_hash: row.get::<_, Option<String>>("ai_source_hash").ok().flatten().unwrap_or_default(),
            provider_label: row.get::<_, Option<String>>("ai_provider_label").ok().flatten().unwrap_or_default(),
            updated_at_ms: row.get::<_, Option<i64>>("ai_updated_at_ms").ok().flatten().unwrap_or(0),
        });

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
            session_title: row.get::<_, Option<String>>("session_title").ok().flatten(),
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
            latest_context_tokens: latest_ctx_i64.max(0) as u64,
            total_session_tokens: total_tok_i64.max(0) as u64,
            memory_anchor,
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
