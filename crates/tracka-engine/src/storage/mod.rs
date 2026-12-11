mod ai;
mod sessions;
mod usage;

use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::Mutex;
use thiserror::Error;
use tracka_protocol::{
    AgentKind, ApprovalConfidence, CommandRiskLevel, ContextSnapshot, EnvContext, GoalSource,
    HostWindowRef, MemoryAnchor, SessionFlags, SessionRecord, SessionStatus, StepItem,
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
    pub(in crate::storage) conn: Mutex<Connection>,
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

    pub(in crate::storage) fn map_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<SessionRecord> {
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

pub(in crate::storage) fn urgency_rank(s: &SessionRecord) -> u8 {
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
