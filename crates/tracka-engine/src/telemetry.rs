use crate::storage::{ScanCursorRecord, SessionStore};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;
use tracka_adapters::cleaner::{is_safe_local_file_path, project_name_from_workspace};
use tracka_adapters::{discover_wsl_distros, AgentAdapter};
#[cfg(windows)]
use tracka_protocol::now_epoch_ms;
use tracka_protocol::{AgentKind, EnvContext};

const THIRTY_DAYS_MS: i64 = 30 * 86_400_000;
const MAX_BACKFILL_FILES_PER_PASS: usize = 450;

/// Price in USD per 1,000,000 tokens for reference equivalent API cost estimation (PRD v0.2 M2.2).
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct ModelPricePerMillion {
    pub input: f64,
    #[serde(default)]
    pub cache_write: f64,
    #[serde(default)]
    pub cache_read: f64,
    pub output: f64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct CustomPricingFile {
    #[serde(default)]
    models: HashMap<String, ModelPricePerMillion>,
}

#[derive(Debug, Clone)]
pub struct PricingCatalog {
    /// Ordered `(lowercase_pattern, pricing)` rules; custom user overrides from `pricing.json` come first.
    rules: Vec<(String, ModelPricePerMillion)>,
    fallback: ModelPricePerMillion,
}

impl Default for PricingCatalog {
    fn default() -> Self {
        Self {
            rules: builtin_pricing_rules(),
            fallback: ModelPricePerMillion {
                input: 2.00,
                cache_write: 2.50,
                cache_read: 0.25,
                output: 8.00,
            },
        }
    }
}

fn builtin_pricing_rules() -> Vec<(String, ModelPricePerMillion)> {
    vec![
        // Anthropic Claude
        (
            "opus-4-6".to_string(),
            ModelPricePerMillion {
                input: 5.00,
                cache_write: 6.25,
                cache_read: 0.50,
                output: 25.00,
            },
        ),
        (
            "opus-4-5".to_string(),
            ModelPricePerMillion {
                input: 5.00,
                cache_write: 6.25,
                cache_read: 0.50,
                output: 25.00,
            },
        ),
        (
            "opus".to_string(),
            ModelPricePerMillion {
                input: 15.00,
                cache_write: 18.75,
                cache_read: 1.50,
                output: 75.00,
            },
        ),
        (
            "sonnet".to_string(),
            ModelPricePerMillion {
                input: 3.00,
                cache_write: 3.75,
                cache_read: 0.30,
                output: 15.00,
            },
        ),
        (
            "haiku".to_string(),
            ModelPricePerMillion {
                input: 0.80,
                cache_write: 1.00,
                cache_read: 0.08,
                output: 4.00,
            },
        ),
        // OpenAI / Codex CLI
        (
            "gpt-5-mini".to_string(),
            ModelPricePerMillion {
                input: 0.40,
                cache_write: 0.40,
                cache_read: 0.10,
                output: 1.60,
            },
        ),
        (
            "gpt-4.1-mini".to_string(),
            ModelPricePerMillion {
                input: 0.40,
                cache_write: 0.40,
                cache_read: 0.10,
                output: 1.60,
            },
        ),
        (
            "gpt-4o-mini".to_string(),
            ModelPricePerMillion {
                input: 0.15,
                cache_write: 0.15,
                cache_read: 0.075,
                output: 0.60,
            },
        ),
        (
            "codex-mini".to_string(),
            ModelPricePerMillion {
                input: 1.50,
                cache_write: 1.50,
                cache_read: 0.375,
                output: 6.00,
            },
        ),
        (
            "o4-mini".to_string(),
            ModelPricePerMillion {
                input: 1.10,
                cache_write: 1.10,
                cache_read: 0.275,
                output: 4.40,
            },
        ),
        (
            "o3-mini".to_string(),
            ModelPricePerMillion {
                input: 1.10,
                cache_write: 1.10,
                cache_read: 0.55,
                output: 4.40,
            },
        ),
        (
            "gpt-5".to_string(),
            ModelPricePerMillion {
                input: 2.00,
                cache_write: 2.00,
                cache_read: 0.50,
                output: 8.00,
            },
        ),
        (
            "gpt-4.1".to_string(),
            ModelPricePerMillion {
                input: 2.00,
                cache_write: 2.00,
                cache_read: 0.50,
                output: 8.00,
            },
        ),
        (
            "gpt-4o".to_string(),
            ModelPricePerMillion {
                input: 2.50,
                cache_write: 2.50,
                cache_read: 1.25,
                output: 10.00,
            },
        ),
        (
            "o3".to_string(),
            ModelPricePerMillion {
                input: 2.00,
                cache_write: 2.00,
                cache_read: 0.50,
                output: 8.00,
            },
        ),
        (
            "codex".to_string(),
            ModelPricePerMillion {
                input: 2.00,
                cache_write: 2.00,
                cache_read: 0.50,
                output: 8.00,
            },
        ),
        // Google Gemini & Antigravity
        (
            "flash-lite".to_string(),
            ModelPricePerMillion {
                input: 0.10,
                cache_write: 0.10,
                cache_read: 0.025,
                output: 0.40,
            },
        ),
        (
            "flash".to_string(),
            ModelPricePerMillion {
                input: 0.30,
                cache_write: 0.30,
                cache_read: 0.075,
                output: 2.50,
            },
        ),
        (
            "gemini".to_string(),
            ModelPricePerMillion {
                input: 1.25,
                cache_write: 1.25,
                cache_read: 0.31,
                output: 10.00,
            },
        ),
        // DeepSeek
        (
            "deepseek-reasoner".to_string(),
            ModelPricePerMillion {
                input: 0.55,
                cache_write: 0.55,
                cache_read: 0.14,
                output: 2.19,
            },
        ),
        (
            "deepseek".to_string(),
            ModelPricePerMillion {
                input: 0.27,
                cache_write: 0.27,
                cache_read: 0.07,
                output: 1.10,
            },
        ),
    ]
}

impl PricingCatalog {
    /// Loads built-in public API reference rates and prepends any user custom overrides from `<data_dir>/pricing.json`.
    pub fn load_from_data_dir(data_dir: &Path) -> Self {
        let mut catalog = Self::default();
        let override_path = data_dir.join("pricing.json");
        if override_path.is_file() {
            if let Ok(raw) = fs::read_to_string(&override_path) {
                if let Ok(parsed) = serde_json::from_str::<CustomPricingFile>(&raw) {
                    let mut custom_rules: Vec<(String, ModelPricePerMillion)> = parsed
                        .models
                        .into_iter()
                        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v))
                        .filter(|(k, _)| !k.is_empty())
                        .collect();
                    // Longer / more specific model names match before shorter substrings
                    custom_rules.sort_by(|a, b| b.0.len().cmp(&a.0.len()).then_with(|| a.0.cmp(&b.0)));
                    custom_rules.extend(catalog.rules);
                    catalog.rules = custom_rules;
                }
            }
        }
        catalog
    }

    pub fn lookup(&self, model: Option<&str>, agent: &AgentKind) -> ModelPricePerMillion {
        if let Some(m) = model {
            let lower = m.trim().to_ascii_lowercase();
            if !lower.is_empty() {
                for (pat, price) in &self.rules {
                    if lower.contains(pat) {
                        return *price;
                    }
                }
            }
        }
        // Agent-informed default when model string is absent
        match agent {
            AgentKind::ClaudeCode => ModelPricePerMillion {
                input: 3.00,
                cache_write: 3.75,
                cache_read: 0.30,
                output: 15.00,
            },
            AgentKind::Antigravity | AgentKind::GeminiCli => ModelPricePerMillion {
                input: 1.25,
                cache_write: 1.25,
                cache_read: 0.31,
                output: 10.00,
            },
            AgentKind::CodexCli => ModelPricePerMillion {
                input: 2.00,
                cache_write: 2.00,
                cache_read: 0.50,
                output: 8.00,
            },
            _ => self.fallback,
        }
    }

    pub fn estimate_cost_usd(
        &self,
        model: Option<&str>,
        agent: &AgentKind,
        uncached_in: u64,
        cache_write: u64,
        cache_read: u64,
        output: u64,
    ) -> f64 {
        let p = self.lookup(model, agent);
        ((uncached_in as f64) * p.input
            + (cache_write as f64) * p.cache_write
            + (cache_read as f64) * p.cache_read
            + (output as f64) * p.output)
            / 1_000_000.0
    }
}

/// Computes the OS local timezone offset from UTC in milliseconds (including active DST) using pure `std` + Win32/libc.
pub fn current_local_tz_offset_ms() -> i64 {
    #[cfg(windows)]
    {
        #[repr(C)]
        #[derive(Default)]
        struct SystemTimeWin {
            year: u16,
            month: u16,
            day_of_week: u16,
            day: u16,
            hour: u16,
            minute: u16,
            second: u16,
            milliseconds: u16,
        }

        #[link(name = "kernel32")]
        extern "system" {
            fn GetLocalTime(lp_system_time: *mut SystemTimeWin);
        }

        unsafe {
            let utc_now = now_epoch_ms();
            let mut st = SystemTimeWin::default();
            GetLocalTime(&mut st);
            let days = civil_to_days(st.year as i32, st.month as u32, st.day as u32);
            let local_as_utc_ms = (days * 86_400
                + (st.hour as i64) * 3600
                + (st.minute as i64) * 60
                + (st.second as i64))
                * 1000
                + (st.milliseconds as i64);
            let raw_diff = local_as_utc_ms - utc_now;
            // Snap to nearest minute (`60_000 ms`) to eliminate micro-jitter between the two calls
            let minute_ms = 60_000i64;
            ((raw_diff + if raw_diff >= 0 { minute_ms / 2 } else { -(minute_ms / 2) }) / minute_ms)
                * minute_ms
        }
    }
    #[cfg(unix)]
    {
        use std::ffi::{c_char, c_int, c_long};

        // Standard POSIX `struct tm` layout on macOS and Linux (glibc/musl) with `tm_gmtoff`
        #[repr(C)]
        struct PosixTm {
            tm_sec: c_int,
            tm_min: c_int,
            tm_hour: c_int,
            tm_mday: c_int,
            tm_mon: c_int,
            tm_year: c_int,
            tm_wday: c_int,
            tm_yday: c_int,
            tm_isdst: c_int,
            tm_gmtoff: c_long,
            tm_zone: *const c_char,
        }

        extern "C" {
            fn time(t: *mut i64) -> i64;
            fn localtime_r(timep: *const i64, result: *mut PosixTm) -> *mut PosixTm;
        }

        unsafe {
            let now_s = time(std::ptr::null_mut());
            let mut tm: PosixTm = std::mem::zeroed();
            if !localtime_r(&now_s, &mut tm).is_null() {
                return (tm.tm_gmtoff as i64) * 1000;
            }
        }
        0
    }
    #[cfg(not(any(windows, unix)))]
    {
        0
    }
}

pub fn civil_to_days(year: i32, month: u32, day: u32) -> i64 {
    let y = year - if month <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u32;
    let m_adj = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * m_adj + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    (era as i64) * 146_097 + (doe as i64) - 719_468
}

pub fn days_to_civil(days_since_epoch: i64) -> (i32, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u32;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = (y as i32) + if m <= 2 { 1 } else { 0 };
    (year, m, d)
}

pub fn local_day_start_epoch_ms(epoch_ms: i64, tz_offset_ms: i64) -> i64 {
    let local_ms = epoch_ms.saturating_add(tz_offset_ms);
    let day_ms = 86_400_000i64;
    let local_days = local_ms.div_euclid(day_ms);
    local_days
        .saturating_mul(day_ms)
        .saturating_sub(tz_offset_ms)
}

pub fn format_local_mm_dd(day_start_epoch_ms: i64, tz_offset_ms: i64) -> String {
    let local_days = day_start_epoch_ms
        .saturating_add(tz_offset_ms)
        .div_euclid(86_400_000);
    let (_y, m, d) = days_to_civil(local_days);
    format!("{:02}-{:02}", m, d)
}

/// Discovers native home directory plus any installed WSL2 distro user home directories for telemetry backfill.
pub fn default_telemetry_roots() -> Vec<(EnvContext, PathBuf)> {
    let mut roots = Vec::new();
    let home_opt = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from);
    if let Some(h) = home_opt {
        if h.is_dir() {
            roots.push((EnvContext::current_native(), h));
        }
    }
    for wsl in discover_wsl_distros() {
        let host_home = wsl.home_unc_path;
        if host_home.is_dir() {
            roots.push((
                EnvContext::Wsl {
                    distro: wsl.distro,
                },
                host_home,
            ));
        }
    }
    roots
}

struct DiscoveredTranscript {
    agent: AgentKind,
    env: EnvContext,
    session_id: String,
    fallback_project: String,
    path: PathBuf,
    size_bytes: u64,
    mtime_ms: i64,
    append_only: bool,
}

fn file_meta_if_recent(path: &Path, cutoff_ms: i64) -> Option<(u64, i64)> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let len = meta.len();
    if len == 0 {
        return None;
    }
    let mtime_ms = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    if mtime_ms > 0 && mtime_ms < cutoff_ms {
        return None;
    }
    Some((len, mtime_ms))
}

fn collect_files_bounded(
    dir: &Path,
    max_depth: usize,
    cutoff_ms: i64,
    out: &mut Vec<(PathBuf, u64, i64)>,
    limit: usize,
) {
    if max_depth == 0 || out.len() >= limit || !dir.is_dir() {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if out.len() >= limit {
            break;
        }
        let path = entry.path();
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        if ft.is_dir() {
            collect_files_bounded(&path, max_depth - 1, cutoff_ms, out, limit);
        } else if ft.is_file() {
            if let Some((len, mtime_ms)) = file_meta_if_recent(&path, cutoff_ms) {
                out.push((path, len, mtime_ms));
            }
        }
    }
}

fn extract_codex_session_id_from_stem(stem: &str) -> String {
    // Codex filenames look like `rollout-2026-12-08T14-22-10-019b1234-5678-7abc-def0-123456789abc`
    // Extract trailing 36-char UUID if present, else full stem
    if stem.len() >= 36 {
        let tail = &stem[stem.len() - 36..];
        let hyphen_positions_ok = tail.as_bytes().get(8) == Some(&b'-')
            && tail.as_bytes().get(13) == Some(&b'-')
            && tail.as_bytes().get(18) == Some(&b'-')
            && tail.as_bytes().get(23) == Some(&b'-');
        if hyphen_positions_ok {
            return tail.to_string();
        }
    }
    stem.to_string()
}

fn claude_project_hint_from_dir_slug(slug: &str) -> String {
    // Claude Code names project folders like `d--Coding-my-project-TrackA` or `-home-user-work-api`
    let last = slug
        .rsplit(['-', '_', '/', '\\'])
        .find(|seg| !seg.is_empty())
        .unwrap_or("ClaudeProject");
    last.to_string()
}

fn discover_recent_transcripts(
    roots: &[(EnvContext, PathBuf)],
    cutoff_ms: i64,
) -> Vec<DiscoveredTranscript> {
    // Per-agent-per-root fair quota so a heavy Claude Code history can NEVER starve
    // Antigravity, Codex, Gemini CLI, or WSL2 transcript backfill!
    let per_root_budget = (MAX_BACKFILL_FILES_PER_PASS / roots.len().max(1)).max(80);
    let per_agent_quota = (per_root_budget / 4).max(40);
    let mut found = Vec::new();

    for (env, home) in roots {
        // 1) Claude Code: `<home>/.claude/projects/*/*.jsonl`
        let claude_proj_root = home.join(".claude").join("projects");
        if claude_proj_root.is_dir() {
            let mut raw = Vec::new();
            collect_files_bounded(&claude_proj_root, 3, cutoff_ms, &mut raw, per_agent_quota * 2);
            raw.sort_by(|a, b| b.2.cmp(&a.2));
            let mut added = 0usize;
            for (p, len, mtime) in raw {
                if added >= per_agent_quota {
                    break;
                }
                if p.extension().and_then(|e| e.to_str()) != Some("jsonl") {
                    continue;
                }
                let stem = p
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("unknown");
                let parent_slug = p
                    .parent()
                    .and_then(|d| d.file_name())
                    .and_then(|n| n.to_str())
                    .unwrap_or("ClaudeCode");
                found.push(DiscoveredTranscript {
                    agent: AgentKind::ClaudeCode,
                    env: env.clone(),
                    session_id: format!("claude:{}", stem),
                    fallback_project: claude_project_hint_from_dir_slug(parent_slug),
                    path: p,
                    size_bytes: len,
                    mtime_ms: mtime,
                    append_only: true,
                });
                added += 1;
            }
        }

        // 2) Antigravity (native desktop only): `<home>/.gemini/antigravity/brain/<conv_id>/.system_generated/logs/transcript.jsonl`
        if !matches!(env, EnvContext::Wsl { .. }) {
            let brain_root = home.join(".gemini").join("antigravity").join("brain");
            if let Ok(entries) = fs::read_dir(&brain_root) {
                let mut agy_items: Vec<(String, PathBuf, u64, i64)> = Vec::new();
                for entry in entries.flatten() {
                    let conv_dir = entry.path();
                    if !conv_dir.is_dir() {
                        continue;
                    }
                    let Some(conv_id) = conv_dir.file_name().and_then(|n| n.to_str()) else {
                        continue;
                    };
                    let tp = conv_dir
                        .join(".system_generated")
                        .join("logs")
                        .join("transcript.jsonl");
                    if let Some((len, mtime)) = file_meta_if_recent(&tp, cutoff_ms) {
                        agy_items.push((conv_id.to_string(), tp, len, mtime));
                    }
                }
                agy_items.sort_by(|a, b| b.3.cmp(&a.3));
                for (conv_id, tp, len, mtime) in agy_items.into_iter().take(per_agent_quota) {
                    found.push(DiscoveredTranscript {
                        agent: AgentKind::Antigravity,
                        env: env.clone(),
                        session_id: format!("antigravity:{}", conv_id),
                        fallback_project: "Antigravity".to_string(),
                        path: tp,
                        size_bytes: len,
                        mtime_ms: mtime,
                        append_only: true,
                    });
                }
            }
        }

        // 3) Codex CLI: `<home>/.codex/sessions/YYYY/MM/DD/rollout-*.jsonl`
        {
            let codex_root = home.join(".codex").join("sessions");
            if codex_root.is_dir() {
                let mut raw = Vec::new();
                collect_files_bounded(&codex_root, 4, cutoff_ms, &mut raw, per_agent_quota * 2);
                raw.sort_by(|a, b| b.2.cmp(&a.2));
                let mut added = 0usize;
                for (p, len, mtime) in raw {
                    if added >= per_agent_quota {
                        break;
                    }
                    let Some(fname) = p.file_name().and_then(|n| n.to_str()) else {
                        continue;
                    };
                    if !fname.ends_with(".jsonl") {
                        continue;
                    }
                    let stem = fname.trim_end_matches(".jsonl");
                    let sid = extract_codex_session_id_from_stem(stem);
                    found.push(DiscoveredTranscript {
                        agent: AgentKind::CodexCli,
                        env: env.clone(),
                        session_id: format!("codex:{}", sid),
                        fallback_project: "Codex".to_string(),
                        path: p,
                        size_bytes: len,
                        mtime_ms: mtime,
                        append_only: true,
                    });
                    added += 1;
                }
            }
        }

        // 4) Gemini CLI: `<home>/.gemini/tmp/*/chats/session-*.json` or `.jsonl`
        {
            let gemini_tmp = home.join(".gemini").join("tmp");
            if gemini_tmp.is_dir() {
                let mut raw = Vec::new();
                collect_files_bounded(&gemini_tmp, 4, cutoff_ms, &mut raw, per_agent_quota * 2);
                raw.sort_by(|a, b| b.2.cmp(&a.2));
                let mut added = 0usize;
                for (p, len, mtime) in raw {
                    if added >= per_agent_quota {
                        break;
                    }
                    let ext = p
                        .extension()
                        .and_then(|e| e.to_str())
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    if ext != "json" && ext != "jsonl" {
                        continue;
                    }
                    // AUD-02: Only scan real Gemini CLI chat files (`.../chats/session-*.json` or `.../chats/*.jsonl`),
                    // skipping stray checkpoint/config JSON files under `~/.gemini/tmp/`.
                    let in_chats_dir = p
                        .parent()
                        .and_then(|d| d.file_name())
                        .and_then(|n| n.to_str())
                        .map(|n| n.eq_ignore_ascii_case("chats"))
                        .unwrap_or(false);
                    if !in_chats_dir {
                        continue;
                    }
                    let stem = p
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or("gemini");
                    if ext == "json" && !stem.starts_with("session-") {
                        continue;
                    }
                    found.push(DiscoveredTranscript {
                        agent: AgentKind::GeminiCli,
                        env: env.clone(),
                        session_id: format!("gemini:{}", stem),
                        fallback_project: "GeminiCLI".to_string(),
                        path: p,
                        size_bytes: len,
                        mtime_ms: mtime,
                        append_only: ext == "jsonl",
                    });
                    added += 1;
                }
            }
        }
    }

    if found.len() > MAX_BACKFILL_FILES_PER_PASS {
        found.sort_by(|a, b| b.mtime_ms.cmp(&a.mtime_ms));
        found.truncate(MAX_BACKFILL_FILES_PER_PASS);
    }
    found
}

/// Incrementally scans recent (last 30 days) local & WSL2 agent transcripts into `usage_ledger`,
/// skipping unchanged files via `telemetry_scan_cursors` and deduplicating turns via `(session_id, turn_uid)`.
/// Returns the number of token turns ingested/updated in this pass.
pub fn scan_recent_local_transcripts(
    store: &SessionStore,
    adapters: &HashMap<AgentKind, Box<dyn AgentAdapter>>,
    roots: &[(EnvContext, PathBuf)],
    now_ms: i64,
) -> usize {
    let cutoff_ms = now_ms.saturating_sub(THIRTY_DAYS_MS);
    let items = discover_recent_transcripts(roots, cutoff_ms);
    let mut ingested_turns = 0usize;

    for item in items {
        if !is_safe_local_file_path(&item.path, &item.env) {
            continue;
        }
        let Some(adapter) = adapters.get(&item.agent) else {
            continue;
        };
        let file_key = item.path.to_string_lossy().replace('\\', "/");
        if file_key.to_ascii_lowercase().contains("llm_sandbox") {
            continue;
        }

        let cursor_opt = store.get_scan_cursor(&file_key).ok().flatten();
        if let Some(ref cur) = cursor_opt {
            if cur.last_size_bytes == item.size_bytes && cur.last_mtime_ms == item.mtime_ms {
                continue;
            }
        }

        let mut cur_offset = match (&cursor_opt, item.append_only) {
            (Some(c), true) if c.last_offset <= item.size_bytes && c.last_size_bytes <= item.size_bytes => {
                c.last_offset
            }
            _ => 0,
        };

        // Read in bounded 2MB chunks up to 8 chunks (16MB) per pass so even long sessions backfill cleanly.
        // Restore cached session_id / workspace / model from prior cursor so resuming at `offset > 0`
        // preserves `session_meta` / `cwd` / `model` discovered on earlier passes (AUD-02 & AUD-03)!
        let mut detected_sid: Option<String> = cursor_opt
            .as_ref()
            .and_then(|c| c.cached_session_id.clone());
        let mut detected_wp: Option<String> = cursor_opt
            .as_ref()
            .and_then(|c| c.cached_workspace.clone());
        let mut detected_model: Option<String> = cursor_opt
            .as_ref()
            .and_then(|c| c.cached_model.clone());
        for _ in 0..8 {
            let Ok(delta) = adapter.parse_transcript_delta(&item.path, cur_offset) else {
                break;
            };
            if delta.detected_session_id.is_some() {
                detected_sid = delta.detected_session_id.clone();
            }
            if delta.detected_workspace.is_some() {
                detected_wp = delta.detected_workspace.clone();
            }
            if delta.latest_model.is_some() {
                detected_model = delta.latest_model.clone();
            }
            let effective_session_id = detected_sid
                .as_deref()
                .unwrap_or(item.session_id.as_str());
            if !delta.token_turns.is_empty() {
                // Prefer known session metadata from `sessions` table if this session is tracked there
                let known_session = store.get_session(effective_session_id).ok().flatten();
                let workspace_path = known_session
                    .as_ref()
                    .and_then(|s| s.workspace_path.clone())
                    .or_else(|| detected_wp.clone());
                if workspace_path
                    .as_deref()
                    .map(|w| w.to_ascii_lowercase().contains("llm_sandbox"))
                    .unwrap_or(false)
                {
                    cur_offset = delta.new_offset;
                    if !item.append_only || delta.new_offset >= item.size_bytes {
                        cur_offset = item.size_bytes;
                        break;
                    }
                    continue;
                }
                let project_name = known_session
                    .as_ref()
                    .map(|s| s.project_name.clone())
                    .or_else(|| {
                        workspace_path
                            .as_deref()
                            .map(|wp| project_name_from_workspace(Some(wp)))
                    })
                    .unwrap_or_else(|| item.fallback_project.clone());
                let fallback_model = known_session
                    .as_ref()
                    .and_then(|s| s.model_name.clone())
                    .or_else(|| detected_model.clone());
                let default_ts = if item.mtime_ms > 0 {
                    item.mtime_ms
                } else {
                    now_ms
                };

                if store
                    .record_token_turns(
                        effective_session_id,
                        &item.agent,
                        &item.env,
                        &project_name,
                        workspace_path.as_deref(),
                        fallback_model.as_deref(),
                        &delta.token_turns,
                        default_ts,
                    )
                    .is_ok()
                {
                    ingested_turns += delta.token_turns.len();
                }
            }

            if delta.new_offset <= cur_offset || delta.new_offset >= item.size_bytes {
                cur_offset = delta.new_offset.max(cur_offset);
                break;
            }
            cur_offset = delta.new_offset;
        }

        // AUD-08: Only mark file complete (`last_size_bytes == item.size_bytes` and `mtime`) once EOF is actually reached;
        // if a >16MB file hit the per-pass budget mid-way, save `cur_offset` so the next pass resumes smoothly!
        let reached_eof = !item.append_only || cur_offset >= item.size_bytes;
        let _ = store.upsert_scan_cursor(&ScanCursorRecord {
            file_path: file_key,
            last_size_bytes: if reached_eof {
                item.size_bytes
            } else {
                cur_offset
            },
            last_mtime_ms: if reached_eof { item.mtime_ms } else { 0 },
            last_offset: cur_offset,
            cached_session_id: detected_sid,
            cached_workspace: detected_wp,
            cached_model: detected_model,
        });
    }

    ingested_turns
}
