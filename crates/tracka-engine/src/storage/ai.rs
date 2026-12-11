use super::{HookBackupRecord, SessionStore, StorageError};
use rusqlite::{params, OptionalExtension};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use tracka_protocol::{
    now_epoch_ms, AgentKind, CrossSessionSynthesis, EnvContext, FileCollision, MemoryAnchor,
};

static BACKUP_ID_SEQ: AtomicU64 = AtomicU64::new(0);

impl SessionStore {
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

}
