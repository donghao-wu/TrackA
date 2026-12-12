use super::{ScanCursorRecord, SessionStore, StorageError};
use crate::telemetry::{format_local_mm_dd, local_day_start_epoch_ms, PricingCatalog};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::HashMap;
use tracka_protocol::{
    AgentKind, AgentQuotaWindow, EnvContext, QuotaRadarSnapshot, TokenTurnUsage, UsageAgentRow,
    UsageDailyBucket, UsageProjectRow, UsageReportPayload, UsageTotals,
};

impl SessionStore {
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

    /// Computes local 5-hour rolling quota blocks, 15-minute real-time burn rate, reset countdown,
    /// 7-day rolling totals, and 30-day p95 local baseline calibration directly from `usage_ledger` (v0.5 M2).
    pub fn query_quota_radar(
        &self,
        now_ms: i64,
        window_hours: u32,
        custom_caps: &HashMap<String, u64>,
    ) -> Result<QuotaRadarSnapshot, StorageError> {
        let clamped_hours = window_hours.clamp(1, 24);
        let window_ms = (clamped_hours as i64) * 3_600_000;
        let since_30d = now_ms - 30 * 86_400_000;

        let conn = self.conn.lock().map_err(|_| StorageError::Lock)?;
        let mut stmt = conn.prepare(
            "SELECT agent_kind, recorded_at_ms,
                    uncached_input_tokens, cache_write_tokens, cache_read_tokens, output_tokens
             FROM usage_ledger
             WHERE recorded_at_ms >= ?1 AND recorded_at_ms <= ?2
             ORDER BY recorded_at_ms ASC, id ASC",
        )?;
        let mut rows = stmt.query(params![since_30d, now_ms + 60_000])?;

        let mut all_points: Vec<QuotaTurnPoint> = Vec::new();
        let mut per_agent: HashMap<String, (AgentKind, Vec<QuotaTurnPoint>)> = HashMap::new();

        while let Some(r) = rows.next()? {
            let agent_str: String = r.get(0)?;
            let agent = AgentKind::from_cli_str(&agent_str);
            let ts = r.get::<_, i64>(1)?;
            let uncached_in = r.get::<_, i64>(2)?.max(0) as u64;
            let cache_write = r.get::<_, i64>(3)?.max(0) as u64;
            let cache_read = r.get::<_, i64>(4)?.max(0) as u64;
            let output = r.get::<_, i64>(5)?.max(0) as u64;
            let total = uncached_in
                .saturating_add(cache_write)
                .saturating_add(cache_read)
                .saturating_add(output);
            let non_cache = uncached_in.saturating_add(output);
            let pt = QuotaTurnPoint {
                recorded_at_ms: ts,
                total_tokens: total,
                non_cache_tokens: non_cache,
            };
            all_points.push(pt);
            per_agent
                .entry(agent.as_str().to_string())
                .or_insert_with(|| (agent.clone(), Vec::new()))
                .1
                .push(pt);
        }

        let overall_cap = custom_caps.get("overall").copied().filter(|&v| v > 0);
        let overall = compute_rolling_quota_window(
            AgentKind::Custom("overall".to_string()),
            &all_points,
            now_ms,
            clamped_hours,
            window_ms,
            overall_cap,
        );

        let mut by_agent: Vec<AgentQuotaWindow> = per_agent
            .into_iter()
            .map(|(key, (kind, pts))| {
                let cap = custom_caps.get(&key).copied().filter(|&v| v > 0);
                compute_rolling_quota_window(kind, &pts, now_ms, clamped_hours, window_ms, cap)
            })
            .collect();
        by_agent.sort_by(|a, b| {
            b.active
                .cmp(&a.active)
                .then_with(|| b.block_tokens.cmp(&a.block_tokens))
                .then_with(|| b.weekly_tokens.cmp(&a.weekly_tokens))
        });

        Ok(QuotaRadarSnapshot {
            generated_at_ms: now_ms,
            window_hours: clamped_hours,
            overall,
            by_agent,
            official_sync_enabled: false,
            official: Vec::new(),
        })
    }
}

#[derive(Debug, Clone, Copy)]
struct QuotaTurnPoint {
    recorded_at_ms: i64,
    total_tokens: u64,
    non_cache_tokens: u64,
}

const DEFAULT_FALLBACK_BLOCK_CAP_TOKENS: u64 = 5_000_000;
const BURN_RATE_WINDOW_MS: i64 = 15 * 60 * 1000;

fn compute_rolling_quota_window(
    agent: AgentKind,
    points: &[QuotaTurnPoint],
    now_ms: i64,
    window_hours: u32,
    window_ms: i64,
    custom_cap: Option<u64>,
) -> AgentQuotaWindow {
    let since_7d = now_ms - 7 * 86_400_000;
    let since_15m = now_ms - BURN_RATE_WINDOW_MS;

    // Partition sorted points into greedy rolling blocks of `window_ms` (matches Anthropic/Codex 5h block behavior)
    struct BlockAcc {
        start_ms: i64,
        total_tokens: u64,
        non_cache_tokens: u64,
        turn_count: u64,
    }
    let mut blocks: Vec<BlockAcc> = Vec::new();
    let mut weekly_tokens: u64 = 0;
    let mut recent_15m_tokens: u64 = 0;
    let mut recent_15m_non_cache: u64 = 0;
    let mut first_15m_ts: Option<i64> = None;

    for p in points {
        if p.recorded_at_ms >= since_7d {
            weekly_tokens = weekly_tokens.saturating_add(p.total_tokens);
        }
        if p.recorded_at_ms >= since_15m {
            recent_15m_tokens = recent_15m_tokens.saturating_add(p.total_tokens);
            recent_15m_non_cache = recent_15m_non_cache.saturating_add(p.non_cache_tokens);
            if first_15m_ts.is_none() {
                first_15m_ts = Some(p.recorded_at_ms);
            }
        }
        if let Some(last) = blocks.last_mut() {
            if p.recorded_at_ms < last.start_ms.saturating_add(window_ms) {
                last.total_tokens = last.total_tokens.saturating_add(p.total_tokens);
                last.non_cache_tokens = last.non_cache_tokens.saturating_add(p.non_cache_tokens);
                last.turn_count = last.turn_count.saturating_add(1);
                continue;
            }
        }
        blocks.push(BlockAcc {
            start_ms: p.recorded_at_ms,
            total_tokens: p.total_tokens,
            non_cache_tokens: p.non_cache_tokens,
            turn_count: 1,
        });
    }

    let mut block_totals: Vec<u64> = blocks
        .iter()
        .map(|b| b.total_tokens)
        .filter(|&v| v > 0)
        .collect();
    block_totals.sort_unstable();
    let historical_p95_block_tokens = if block_totals.is_empty() {
        0
    } else {
        let idx = ((block_totals.len() as f64) * 0.95).ceil() as usize;
        block_totals[idx.saturating_sub(1).min(block_totals.len() - 1)]
    };

    let active_block = blocks
        .last()
        .filter(|b| now_ms < b.start_ms.saturating_add(window_ms));

    let (active, block_start_ms, reset_at_ms, remaining_ms, block_tokens, block_non_cache_tokens, block_turn_count) =
        if let Some(b) = active_block {
            let reset = b.start_ms.saturating_add(window_ms);
            let rem = (reset - now_ms).max(0) as u64;
            (
                true,
                Some(b.start_ms),
                Some(reset),
                rem,
                b.total_tokens,
                b.non_cache_tokens,
                b.turn_count,
            )
        } else {
            (false, None, None, 0, 0, 0, 0)
        };

    let (burn_rate_tokens_per_min, burn_rate_non_cache_per_min) = if active && recent_15m_tokens > 0 {
        let span_ms = first_15m_ts
            .map(|first| (now_ms - first).clamp(60_000, BURN_RATE_WINDOW_MS))
            .unwrap_or(BURN_RATE_WINDOW_MS);
        let mins = (span_ms as f64) / 60_000.0;
        (
            (recent_15m_tokens as f64) / mins,
            (recent_15m_non_cache as f64) / mins,
        )
    } else {
        (0.0, 0.0)
    };

    let (reference_cap_tokens, cap_source) = if let Some(cap) = custom_cap {
        (cap, "custom".to_string())
    } else if historical_p95_block_tokens > 0 {
        (
            historical_p95_block_tokens.max(block_tokens),
            "local_p95".to_string(),
        )
    } else {
        (
            DEFAULT_FALLBACK_BLOCK_CAP_TOKENS,
            "default_baseline".to_string(),
        )
    };

    let utilization_pct = if reference_cap_tokens == 0 || !active {
        0.0
    } else {
        ((block_tokens as f64) / (reference_cap_tokens as f64) * 100.0).clamp(0.0, 999.0)
    };

    let projected_hit_ms = if active
        && burn_rate_tokens_per_min > 1.0
        && block_tokens < reference_cap_tokens
    {
        let rem_tokens = (reference_cap_tokens - block_tokens) as f64;
        let mins_left = rem_tokens / burn_rate_tokens_per_min;
        let hit = now_ms + (mins_left * 60_000.0).round() as i64;
        reset_at_ms.and_then(|reset| if hit < reset { Some(hit) } else { None })
    } else {
        None
    };

    AgentQuotaWindow {
        agent,
        active,
        window_hours,
        block_start_ms,
        reset_at_ms,
        remaining_ms,
        block_tokens,
        block_non_cache_tokens,
        block_turn_count,
        burn_rate_tokens_per_min,
        burn_rate_non_cache_per_min,
        reference_cap_tokens,
        cap_source,
        utilization_pct,
        projected_hit_ms,
        weekly_tokens,
        historical_p95_block_tokens,
    }
}

#[cfg(test)]
mod quota_radar_tests {
    use super::*;

    #[test]
    fn rolling_5h_block_splits_boundaries_calculates_burn_rate_and_caps() {
        let hour = 3_600_000i64;
        let min = 60_000i64;
        let now = 1_770_000_000_000i64;
        let pts = vec![
            // Historical block 1 (2 days ago): 400K total
            QuotaTurnPoint {
                recorded_at_ms: now - 48 * hour,
                total_tokens: 400_000,
                non_cache_tokens: 40_000,
            },
            // Historical block 2 (1 day ago): 600K total
            QuotaTurnPoint {
                recorded_at_ms: now - 24 * hour,
                total_tokens: 600_000,
                non_cache_tokens: 60_000,
            },
            // Current active block started 2h ago, with 100K 10m ago and 50K 2m ago -> 250K active
            QuotaTurnPoint {
                recorded_at_ms: now - 2 * hour,
                total_tokens: 100_000,
                non_cache_tokens: 10_000,
            },
            QuotaTurnPoint {
                recorded_at_ms: now - 10 * min,
                total_tokens: 100_000,
                non_cache_tokens: 20_000,
            },
            QuotaTurnPoint {
                recorded_at_ms: now - 2 * min,
                total_tokens: 50_000,
                non_cache_tokens: 10_000,
            },
        ];

        // Auto local_p95 calibration -> p95 of [250K, 400K, 600K] is 600K
        let auto = compute_rolling_quota_window(
            AgentKind::ClaudeCode,
            &pts,
            now,
            5,
            5 * hour,
            None,
        );
        assert!(auto.active);
        assert_eq!(auto.block_tokens, 250_000);
        assert_eq!(auto.block_non_cache_tokens, 40_000);
        assert_eq!(auto.block_turn_count, 3);
        assert_eq!(auto.remaining_ms, (3 * hour) as u64);
        assert_eq!(auto.cap_source, "local_p95");
        assert_eq!(auto.reference_cap_tokens, 600_000);
        assert!((auto.utilization_pct - 41.66).abs() < 0.2);
        // 150K in 10 min -> 15,000 tok/min -> 350K left / 15K = ~23.3m (< 3h remaining)
        assert!((auto.burn_rate_tokens_per_min - 15_000.0).abs() < 10.0);
        assert!(auto.projected_hit_ms.is_some());
        assert_eq!(auto.weekly_tokens, 1_250_000);

        // Custom cap override
        let custom = compute_rolling_quota_window(
            AgentKind::ClaudeCode,
            &pts,
            now,
            5,
            5 * hour,
            Some(1_000_000),
        );
        assert_eq!(custom.cap_source, "custom");
        assert_eq!(custom.reference_cap_tokens, 1_000_000);
        assert!((custom.utilization_pct - 25.0).abs() < 0.1);
    }
}
