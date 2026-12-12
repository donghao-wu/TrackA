//! Official Real-Time Quota Sync Coordinator (v0.5.1).
//!
//! Coordinates Codex CLI, Claude Code (statusLine + OAuth), Cursor, and Gemini CLI
//! official quota snapshots with 3-minute TTL caching, parallel refresh, SQLite persistence,
//! and strict zero-outbound behavior when `official_quota_sync_enabled == false`.

pub mod claude;
pub mod codex;
pub mod cursor;
pub mod gemini;
pub mod http;

use crate::settings::AppSettings;
use crate::storage::SessionStore;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::thread;
use tracka_platform::CredentialVault;
use tracka_protocol::{now_epoch_ms, AgentKind, OfficialProviderQuota};

const OFFICIAL_QUOTA_CACHE_SETTING_KEY: &str = "official_quota_cache_v1";
const OFFICIAL_QUOTA_TTL_MS: i64 = 180_000; // 3 minutes
const OFFICIAL_QUOTA_STALE_MS: i64 = 15 * 60 * 1000; // 15 minutes

const ORDERED_PROVIDERS: [&str; 4] = ["codex_cli", "claude_code", "cursor", "gemini_cli"];

pub struct OfficialQuotaManager {
    cache: Mutex<HashMap<String, OfficialProviderQuota>>,
}

impl Default for OfficialQuotaManager {
    fn default() -> Self {
        Self::new()
    }
}

impl OfficialQuotaManager {
    pub fn new() -> Self {
        Self {
            cache: Mutex::new(HashMap::new()),
        }
    }

    pub fn load_from_store(&self, store: &SessionStore) {
        let Ok(Some(raw)) = store.get_setting(OFFICIAL_QUOTA_CACHE_SETTING_KEY) else {
            return;
        };
        let Ok(items) = serde_json::from_str::<Vec<OfficialProviderQuota>>(&raw) else {
            return;
        };
        if let Ok(mut guard) = self.cache.lock() {
            for item in items {
                guard.insert(item.agent.as_str().to_string(), item);
            }
        }
    }

    fn persist_to_store(&self, store: &SessionStore) {
        let items: Vec<OfficialProviderQuota> = self
            .cache
            .lock()
            .ok()
            .map(|g| g.values().cloned().collect())
            .unwrap_or_default();
        if let Ok(raw) = serde_json::to_string(&items) {
            let _ = store.set_setting(OFFICIAL_QUOTA_CACHE_SETTING_KEY, &raw);
        }
    }

    /// Records a zero-network passive official quota snapshot (e.g. Claude Code `statusLine` or Codex rollout log).
    pub fn record_passive_quota(&self, store: &SessionStore, quota: OfficialProviderQuota) {
        if let Ok(mut guard) = self.cache.lock() {
            guard.insert(quota.agent.as_str().to_string(), quota);
        }
        self.persist_to_store(store);
    }

    /// Returns cached (and passive zero-network) official quota snapshots without blocking on HTTP.
    pub fn snapshot_cached(
        &self,
        settings: &AppSettings,
        now_ms: i64,
    ) -> Vec<OfficialProviderQuota> {
        let mut out: Vec<OfficialProviderQuota> = Vec::new();
        let map = self.cache.lock().ok().map(|g| g.clone()).unwrap_or_default();

        for key in ORDERED_PROVIDERS {
            let enabled = settings.official_quota_sync_enabled
                && settings.official_quota_providers.iter().any(|p| p == key);
            if let Some(mut item) = map.get(key).cloned() {
                // Always surface fresh passive official data (statusLine / rollout log) even when sync is off!
                let is_passive = matches!(
                    item.source.as_str(),
                    "official_statusline" | "official_rollout_log"
                );
                if !enabled && !is_passive {
                    continue;
                }
                if now_ms.saturating_sub(item.fetched_at_ms) > OFFICIAL_QUOTA_STALE_MS {
                    item.stale = true;
                }
                refresh_bucket_remaining(&mut item, now_ms);
                out.push(item);
            }
        }
        out
    }

    /// Refreshes enabled official quota providers in parallel (honoring 3-minute TTL unless `force == true`).
    /// Performs ZERO network I/O when `settings.official_quota_sync_enabled == false`.
    pub fn refresh_enabled(
        &self,
        store: &SessionStore,
        vault: &Arc<dyn CredentialVault>,
        settings: &AppSettings,
        force: bool,
    ) -> Vec<OfficialProviderQuota> {
        let now_ms = now_epoch_ms();
        if !settings.official_quota_sync_enabled {
            return self.snapshot_cached(settings, now_ms);
        }

        let existing = self.cache.lock().ok().map(|g| g.clone()).unwrap_or_default();
        let mut to_fetch: Vec<String> = Vec::new();
        for key in ORDERED_PROVIDERS {
            if !settings.official_quota_providers.iter().any(|p| p == key) {
                continue;
            }
            let fresh = !force
                && existing
                    .get(key)
                    .map(|q| {
                        q.source != "unavailable"
                            && now_ms.saturating_sub(q.fetched_at_ms) < OFFICIAL_QUOTA_TTL_MS
                    })
                    .unwrap_or(false);
            if !fresh {
                to_fetch.push(key.to_string());
            }
        }

        if !to_fetch.is_empty() {
            let handles: Vec<_> = to_fetch
                .into_iter()
                .map(|provider| {
                    let vault_ref = Arc::clone(vault);
                    thread::spawn(move || {
                        let ts = now_epoch_ms();
                        let res = match provider.as_str() {
                            "codex_cli" => codex::fetch_codex_official_quota(ts),
                            "claude_code" => claude::fetch_claude_official_quota(ts),
                            "cursor" => cursor::fetch_cursor_official_quota(vault_ref.as_ref(), ts),
                            "gemini_cli" => gemini::fetch_gemini_official_quota(ts),
                            other => OfficialProviderQuota {
                                agent: AgentKind::from_cli_str(other),
                                source: "unavailable".to_string(),
                                plan_label: None,
                                primary: None,
                                secondary: None,
                                extra_label: None,
                                fetched_at_ms: ts,
                                stale: false,
                                error: Some(format!("不支持的额度平台: {other}")),
                            },
                        };
                        (provider, res)
                    })
                })
                .collect();

            if let Ok(mut guard) = self.cache.lock() {
                for h in handles {
                    if let Ok((key, next)) = h.join() {
                        // Preserve fresh passive Claude statusLine snapshot if OAuth creds are absent
                        if key == "claude_code" && next.source == "unavailable" {
                            if let Some(prev) = guard.get(&key) {
                                if prev.source == "official_statusline"
                                    && now_ms.saturating_sub(prev.fetched_at_ms) < 2 * 3_600_000
                                {
                                    continue;
                                }
                            }
                        }
                        // Preserve last known real snapshot (marked stale + error hint) on transient network errors
                        if next.source == "unavailable" {
                            if let Some(prev) = guard.get(&key) {
                                if prev.source == "official_api" && prev.primary.is_some() {
                                    let mut kept = prev.clone();
                                    kept.stale = true;
                                    kept.error = next.error;
                                    guard.insert(key, kept);
                                    continue;
                                }
                            }
                        }
                        guard.insert(key, next);
                    }
                }
            }
            self.persist_to_store(store);
        }

        self.snapshot_cached(settings, now_epoch_ms())
    }
}

fn refresh_bucket_remaining(item: &mut OfficialProviderQuota, now_ms: i64) {
    if let Some(ref mut p) = item.primary {
        if let Some(reset) = p.reset_at_ms {
            p.remaining_ms = Some((reset - now_ms).max(0) as u64);
        }
    }
    if let Some(ref mut s) = item.secondary {
        if let Some(reset) = s.reset_at_ms {
            s.remaining_ms = Some((reset - now_ms).max(0) as u64);
        }
    }
}
