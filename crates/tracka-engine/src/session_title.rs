use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use serde_json::Value;
use std::env;
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tracka_adapters::cleaner::{
    is_safe_local_file_path, normalize_workspace_path, scrub_secrets, truncate_chars,
};
use tracka_adapters::resolve_home_for_env;
use tracka_protocol::{AgentKind, EnvContext, SessionRecord};

const MAX_TITLE_CHARS: usize = 72;
const MAX_CODEX_INDEX_TAIL_BYTES: u64 = 256 * 1024;
const MAX_CLAUDE_INDEX_BYTES: u64 = 512 * 1024;

fn clean_title(raw: &str) -> Option<String> {
    let single_line = raw
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())?
        .trim();
    if single_line.is_empty() {
        return None;
    }
    let cleaned = scrub_secrets(&truncate_chars(single_line, MAX_TITLE_CHARS));
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn open_readonly_sqlite(db_path: &Path) -> Option<Connection> {
    if !db_path.is_file() {
        return None;
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(db_path, flags).ok()?;
    let _ = conn.busy_timeout(Duration::from_millis(120));
    Some(conn)
}

fn strip_agent_prefix<'a>(session_id: &'a str, prefix: &str) -> Option<&'a str> {
    let raw = session_id.strip_prefix(prefix)?.trim();
    if raw.is_empty() || raw.starts_with("pid-") {
        None
    } else {
        Some(raw)
    }
}

/// Infers `<antigravity_root>` (`.../.gemini/antigravity`) from `transcript_path` when available
/// (e.g. `<root>/brain/<conv-id>/.system_generated/logs/transcript.jsonl`), falling back to `<home>/.gemini/antigravity`.
fn resolve_antigravity_summaries_db(rec: &SessionRecord) -> Option<PathBuf> {
    if let Some(ref tp) = rec.transcript_path {
        let host_tp = tracka_adapters::resolve_host_readable_path(tp, &rec.environment);
        if is_safe_local_file_path(&host_tp, &rec.environment) {
            for ancestor in host_tp.ancestors() {
                if ancestor
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.eq_ignore_ascii_case("antigravity"))
                {
                    let candidate = ancestor.join("conversation_summaries.db");
                    if is_safe_local_file_path(&candidate, &rec.environment) && candidate.is_file() {
                        return Some(candidate);
                    }
                }
            }
        }
    }
    let home = resolve_home_for_env(&rec.environment)
        .or_else(|| env::var_os("USERPROFILE").or_else(|| env::var_os("HOME")).map(PathBuf::from))?;
    let candidate = home
        .join(".gemini")
        .join("antigravity")
        .join("conversation_summaries.db");
    (is_safe_local_file_path(&candidate, &rec.environment) && candidate.is_file())
        .then_some(candidate)
}

/// Queries an Antigravity `conversation_summaries.db` SQLite database for a conversation's title,
/// checking `conversation_summaries.title` first and falling back to `conversations_fts (chunk_index = -1)`.
pub fn lookup_antigravity_title_in_db(db_path: &Path, conv_id: &str) -> Option<String> {
    let conn = open_readonly_sqlite(db_path)?;

    if let Ok(Some(title)) = conn
        .query_row(
            "SELECT title FROM conversation_summaries WHERE conversation_id = ?1 LIMIT 1",
            params![conv_id],
            |r| r.get::<_, Option<String>>(0),
        )
        .optional()
        .map(Option::flatten)
    {
        if let Some(clean) = clean_title(&title) {
            return Some(clean);
        }
    }

    if let Ok(Some(fts_title)) = conn
        .query_row(
            "SELECT title FROM conversations_fts WHERE conversation_id = ?1 AND chunk_index = -1 LIMIT 1",
            params![conv_id],
            |r| r.get::<_, Option<String>>(0),
        )
        .optional()
        .map(Option::flatten)
    {
        if let Some(clean) = clean_title(&fts_title) {
            return Some(clean);
        }
    }

    None
}

fn lookup_antigravity_title(rec: &SessionRecord) -> Option<String> {
    let conv_id = strip_agent_prefix(&rec.session_id, "antigravity:")?;
    let db_path = resolve_antigravity_summaries_db(rec)?;
    lookup_antigravity_title_in_db(&db_path, conv_id)
}

fn is_placeholder_session_title(title: &str) -> bool {
    let lower = title.trim().to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "" | "new chat"
            | "new agent"
            | "new conversation"
            | "untitled"
            | "untitled chat"
            | "untitled session"
            | ".cursor"
    )
}

fn clean_cursor_title(raw: &str) -> Option<String> {
    let cleaned = clean_title(raw)?;
    if is_placeholder_session_title(&cleaned) {
        None
    } else {
        Some(cleaned)
    }
}

pub(crate) fn candidate_cursor_data_roots(env_ctx: &EnvContext) -> Vec<PathBuf> {
    let mut out = Vec::with_capacity(4);
    let mut push_unique = |p: PathBuf| {
        if !out.iter().any(|existing: &PathBuf| existing == &p) {
            out.push(p);
        }
    };
    if let Some(appdata) = env::var_os("APPDATA") {
        push_unique(PathBuf::from(appdata).join("Cursor"));
    }
    if let Some(home) = resolve_home_for_env(env_ctx)
        .or_else(|| env::var_os("USERPROFILE").or_else(|| env::var_os("HOME")).map(PathBuf::from))
    {
        push_unique(home.join("AppData").join("Roaming").join("Cursor"));
        push_unique(home.join("Library").join("Application Support").join("Cursor"));
        push_unique(home.join(".config").join("Cursor"));
    }
    out
}

/// Authoritative session metadata from Cursor 3.34+ Agents App (`molten/molten-search-index.sqlite`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CursorMoltenMetadata {
    pub title: Option<String>,
    pub workspace: Option<String>,
    pub branch: Option<String>,
}

/// Queries Cursor 3.34+ Molten Agents App `molten-search-index.sqlite` (`sessions` table)
/// for a session's authoritative title, local workspace path, and git branch.
pub fn lookup_cursor_molten_in_db(db_path: &Path, session_id: &str) -> Option<CursorMoltenMetadata> {
    let conn = open_readonly_sqlite(db_path)?;
    let row: Option<(Option<String>, Option<String>, Option<String>, Option<String>)> = conn
        .query_row(
            "SELECT title, host, workspace, branches FROM sessions WHERE session_id = ?1 LIMIT 1",
            params![session_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()
        .ok()
        .flatten();

    let (raw_title, raw_host, raw_ws, raw_branches) = row?;
    let title = raw_title.as_deref().and_then(clean_cursor_title);
    let is_local = raw_host
        .as_deref()
        .map(|h| h.trim().eq_ignore_ascii_case("local"))
        .unwrap_or(false);
    let workspace = if is_local {
        raw_ws
            .as_deref()
            .map(normalize_workspace_path)
            .filter(|w| {
                !w.is_empty()
                    && !w
                        .trim_end_matches('/')
                        .rsplit('/')
                        .next()
                        .is_some_and(|seg| seg.eq_ignore_ascii_case(".cursor"))
            })
    } else {
        None
    };
    let branch = raw_branches
        .as_deref()
        .and_then(|b| b.split([',', '\n', ' ']).map(str::trim).find(|s| !s.is_empty()))
        .map(|s| truncate_chars(&scrub_secrets(s), 128));

    if title.is_none() && workspace.is_none() && branch.is_none() {
        return None;
    }
    Some(CursorMoltenMetadata {
        title,
        workspace,
        branch,
    })
}

pub(crate) fn extract_cursor_session_id(rec: &SessionRecord) -> Option<String> {
    if let Some(raw) = strip_agent_prefix(&rec.session_id, "cursor:") {
        if !raw.contains('/') && !raw.contains('\\') {
            return Some(raw.to_string());
        }
    }
    // Fallback: extract `<uuid>` from `.../agent-transcripts/<uuid>/<uuid>.jsonl`
    let tp = rec.transcript_path.as_deref()?;
    let norm = tp.replace('\\', "/");
    let file_name = norm.rsplit('/').next()?;
    let stem = file_name
        .strip_suffix(".jsonl")
        .or_else(|| file_name.strip_suffix(".json"))?
        .trim();
    if stem.len() >= 16
        && stem
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        Some(stem.to_string())
    } else {
        None
    }
}

/// Queries Cursor 3.34+ Molten metadata across candidate OS data roots for a Cursor session.
pub fn lookup_cursor_molten_metadata(rec: &SessionRecord) -> Option<CursorMoltenMetadata> {
    if rec.agent != AgentKind::Cursor {
        return None;
    }
    let sid = extract_cursor_session_id(rec)?;
    for root in candidate_cursor_data_roots(&rec.environment) {
        let molten_db = root.join("molten").join("molten-search-index.sqlite");
        if let Some(meta) = lookup_cursor_molten_in_db(&molten_db, &sid) {
            return Some(meta);
        }
    }
    None
}

/// Queries a Cursor `state.vscdb` SQLite database across:
/// 1) Cursor 3.0+ `composerHeaders` (`composerId` -> `value.name` / `value.title`),
/// 2) Classic/Hybrid `cursorDiskKV` (`composerData:<id>` -> `name` / `title`),
/// 3) Background/Cloud Agent `ItemTable` (`cloudAgentRepository.agents.%`) for `bc-*` IDs.
pub fn lookup_cursor_title_in_db(db_path: &Path, composer_id: &str) -> Option<String> {
    let conn = open_readonly_sqlite(db_path)?;

    // 1) Cursor 3.0+ `composerHeaders` table (migrated header index)
    if let Ok(Some(raw_json)) = conn
        .query_row(
            "SELECT value FROM composerHeaders WHERE composerId = ?1 LIMIT 1",
            params![composer_id],
            |r| r.get::<_, Option<String>>(0),
        )
        .optional()
        .map(Option::flatten)
    {
        if let Ok(v) = serde_json::from_str::<Value>(&raw_json) {
            if let Some(name) = v
                .get("name")
                .or_else(|| v.get("title"))
                .and_then(Value::as_str)
            {
                if let Some(clean) = clean_cursor_title(name) {
                    return Some(clean);
                }
            }
        }
    }

    // 2) `cursorDiskKV` `composerData:<id>`
    let kv_key = format!("composerData:{composer_id}");
    if let Ok(Some(raw_json)) = conn
        .query_row(
            "SELECT value FROM cursorDiskKV WHERE key = ?1 LIMIT 1",
            params![kv_key],
            |r| r.get::<_, Option<String>>(0),
        )
        .optional()
        .map(Option::flatten)
    {
        if let Ok(v) = serde_json::from_str::<Value>(&raw_json) {
            if let Some(name) = v
                .get("name")
                .or_else(|| v.get("title"))
                .and_then(Value::as_str)
            {
                if let Some(clean) = clean_cursor_title(name) {
                    return Some(clean);
                }
            }
        }
    }

    // 3) Cloud / background agent (`bc-...`) entries in `ItemTable`
    if composer_id.starts_with("bc-") {
        if let Ok(mut stmt) = conn.prepare(
            "SELECT value FROM ItemTable WHERE key LIKE 'cloudAgentRepository.agents.%' LIMIT 4",
        ) {
            if let Ok(rows) = stmt.query_map([], |r| r.get::<_, Option<String>>(0)) {
                for raw_json in rows.flatten().flatten() {
                    if let Ok(Value::Array(items)) = serde_json::from_str::<Value>(&raw_json) {
                        for item in items {
                            let id_match = item
                                .get("id")
                                .or_else(|| item.get("bcId"))
                                .or_else(|| item.get("agentId"))
                                .and_then(Value::as_str)
                                == Some(composer_id);
                            if id_match {
                                if let Some(name) = item
                                    .get("name")
                                    .or_else(|| item.get("title"))
                                    .and_then(Value::as_str)
                                {
                                    if let Some(clean) = clean_cursor_title(name) {
                                        return Some(clean);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    None
}

fn lookup_cursor_title(rec: &SessionRecord) -> Option<String> {
    let composer_id = extract_cursor_session_id(rec)?;
    let roots = candidate_cursor_data_roots(&rec.environment);

    // Tier 1: Cursor 3.34+ Molten Agents App (`molten/molten-search-index.sqlite`)
    for root in &roots {
        let molten_db = root.join("molten").join("molten-search-index.sqlite");
        if let Some(meta) = lookup_cursor_molten_in_db(&molten_db, &composer_id) {
            if let Some(title) = meta.title {
                return Some(title);
            }
        }
    }

    // Tier 2/3: Cursor `User/globalStorage/state.vscdb` (`composerHeaders` -> `cursorDiskKV` -> cloud agents)
    for root in &roots {
        let vscdb = root
            .join("User")
            .join("globalStorage")
            .join("state.vscdb");
        if let Some(title) = lookup_cursor_title_in_db(&vscdb, &composer_id) {
            return Some(title);
        }
    }

    None
}

/// Scans `<codex_home>/session_index.jsonl` (bounded tail read) for `{"id":"<thread_id>","thread_name":"..."}`.
pub fn lookup_codex_title_in_index(index_path: &Path, thread_id: &str) -> Option<String> {
    if !index_path.is_file() {
        return None;
    }
    let mut file = File::open(index_path).ok()?;
    let len = file.metadata().ok()?.len();
    let sought_mid_file = len > MAX_CODEX_INDEX_TAIL_BYTES;
    if sought_mid_file {
        let _ = file.seek(SeekFrom::Start(len - MAX_CODEX_INDEX_TAIL_BYTES));
    }
    let mut reader = BufReader::new(file.take(MAX_CODEX_INDEX_TAIL_BYTES));
    let mut raw_buf: Vec<u8> = Vec::with_capacity(512);
    if sought_mid_file {
        // Discard partial first line (which may start mid-UTF-8 multibyte sequence) without failing UTF-8 decoding
        let _ = reader.read_until(b'\n', &mut raw_buf);
        raw_buf.clear();
    }
    let mut latest: Option<String> = None;
    loop {
        raw_buf.clear();
        match reader.read_until(b'\n', &mut raw_buf) {
            Ok(0) => break,
            Ok(_) => {
                let line = String::from_utf8_lossy(&raw_buf);
                if !line.contains(thread_id) {
                    continue;
                }
                let Ok(v) = serde_json::from_str::<Value>(line.trim()) else {
                    continue;
                };
                if v.get("id").and_then(Value::as_str) == Some(thread_id) {
                    if let Some(name) = v
                        .get("thread_name")
                        .or_else(|| v.get("title"))
                        .and_then(Value::as_str)
                    {
                        if let Some(clean) = clean_title(name) {
                            latest = Some(clean);
                        }
                    }
                }
            }
            Err(_) => break,
        }
    }
    latest
}

fn lookup_codex_title(rec: &SessionRecord) -> Option<String> {
    let thread_id = strip_agent_prefix(&rec.session_id, "codex:")?;
    // If transcript_path lives under `<home>/.codex/sessions/...`, infer `<home>/.codex/session_index.jsonl` first
    if let Some(ref tp) = rec.transcript_path {
        let host_tp = tracka_adapters::resolve_host_readable_path(tp, &rec.environment);
        if is_safe_local_file_path(&host_tp, &rec.environment) {
            for ancestor in host_tp.ancestors() {
                if ancestor
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.eq_ignore_ascii_case(".codex"))
                {
                    let idx = ancestor.join("session_index.jsonl");
                    if is_safe_local_file_path(&idx, &rec.environment) {
                        if let Some(t) = lookup_codex_title_in_index(&idx, thread_id) {
                            return Some(t);
                        }
                    }
                }
            }
        }
    }
    let home = resolve_home_for_env(&rec.environment)?;
    let idx = home.join(".codex").join("session_index.jsonl");
    if !is_safe_local_file_path(&idx, &rec.environment) {
        return None;
    }
    lookup_codex_title_in_index(&idx, thread_id)
}

fn lookup_claude_index_title(rec: &SessionRecord) -> Option<String> {
    // Claude JSONL `custom-title` / `agent-name` deltas are fresher than `sessions-index.json`,
    // so only consult the index file when `session_title` hasn't been populated yet.
    if rec.session_title.as_deref().is_some_and(|s| !s.trim().is_empty()) {
        return None;
    }
    let sid = strip_agent_prefix(&rec.session_id, "claude:")?;
    let tp = rec.transcript_path.as_deref()?;
    let host_tp = tracka_adapters::resolve_host_readable_path(tp, &rec.environment);
    if !is_safe_local_file_path(&host_tp, &rec.environment) {
        return None;
    }
    let idx_path = host_tp.parent()?.join("sessions-index.json");
    if !is_safe_local_file_path(&idx_path, &rec.environment) || !idx_path.is_file() {
        return None;
    }
    let file = File::open(&idx_path).ok()?;
    if file.metadata().ok()?.len() > MAX_CLAUDE_INDEX_BYTES {
        return None;
    }
    let mut raw = String::new();
    BufReader::new(file.take(MAX_CLAUDE_INDEX_BYTES))
        .read_to_string(&mut raw)
        .ok()?;
    let v: Value = serde_json::from_str(&raw).ok()?;
    let entries = v.get("entries")?.as_array()?;
    for entry in entries {
        if entry.get("sessionId").and_then(Value::as_str) == Some(sid) {
            if let Some(t) = entry
                .get("customTitle")
                .or_else(|| entry.get("summary"))
                .and_then(Value::as_str)
            {
                if let Some(clean) = clean_title(t) {
                    return Some(clean);
                }
            }
        }
    }
    None
}

/// Resolves the authoritative human-readable Session / Conversation Name from the agent's
/// local metadata store (read-only, non-blocking, secret-scrubbed):
/// - **Antigravity**: `~/.gemini/antigravity/conversation_summaries.db` (`conversation_summaries.title` / `conversations_fts.title`)
/// - **Cursor**: `Cursor/molten/molten-search-index.sqlite` (`sessions.title`) with fallback to `Cursor/User/globalStorage/state.vscdb` (`composerHeaders` / `cursorDiskKV`)
/// - **Codex**: `~/.codex/session_index.jsonl` (`thread_name`)
/// - **Claude Code**: sibling `sessions-index.json` (`customTitle` / `summary`) + JSONL delta `custom-title`
pub fn resolve_native_session_title(rec: &SessionRecord) -> Option<String> {
    if rec.parent_session_id.is_some() {
        return None;
    }
    match rec.agent {
        AgentKind::Antigravity => lookup_antigravity_title(rec),
        AgentKind::Cursor => lookup_cursor_title(rec),
        AgentKind::CodexCli => lookup_codex_title(rec),
        AgentKind::ClaudeCode => lookup_claude_index_title(rec),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

    fn make_temp_dir(tag: &str) -> PathBuf {
        let n = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = env::temp_dir().join(format!(
            "tracka_session_title_{}_{}_{}",
            tag,
            std::process::id(),
            n
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn antigravity_cursor_and_codex_native_session_titles_resolve_accurately() {
        let root = make_temp_dir("multi_agent");

        // 1) Antigravity `conversation_summaries.db`: both `conversation_summaries` and `conversations_fts` (-1)
        let agy_db = root.join("conversation_summaries.db");
        {
            let conn = Connection::open(&agy_db).unwrap();
            conn.execute_batch(
                "CREATE TABLE conversation_summaries (conversation_id TEXT PRIMARY KEY, title TEXT);
                 CREATE TABLE conversations_fts (conversation_id TEXT, chunk_index INTEGER, title TEXT);",
            )
            .unwrap();
            conn.execute(
                "INSERT INTO conversation_summaries (conversation_id, title) VALUES (?1, ?2)",
                params!["conv-direct", "即梦短剧工作室功能解析"],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO conversation_summaries (conversation_id, title) VALUES (?1, ?2)",
                params!["conv-fts-only", ""],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO conversations_fts (conversation_id, chunk_index, title) VALUES (?1, -1, ?2)",
                params!["conv-fts-only", "Dongbao"],
            )
            .unwrap();
        }
        assert_eq!(
            lookup_antigravity_title_in_db(&agy_db, "conv-direct").as_deref(),
            Some("即梦短剧工作室功能解析")
        );
        assert_eq!(
            lookup_antigravity_title_in_db(&agy_db, "conv-fts-only").as_deref(),
            Some("Dongbao")
        );

        // 2) Cursor `state.vscdb` (`cursorDiskKV` -> `composerData:<id>.name`)
        let cursor_db = root.join("state.vscdb");
        {
            let conn = Connection::open(&cursor_db).unwrap();
            conn.execute_batch("CREATE TABLE cursorDiskKV (key TEXT PRIMARY KEY, value TEXT);")
                .unwrap();
            conn.execute(
                "INSERT INTO cursorDiskKV (key, value) VALUES (?1, ?2)",
                params![
                    "composerData:eaef56a6-e9bf-4259-9ed4-f093d558c913",
                    r#"{"composerId":"eaef56a6-e9bf-4259-9ed4-f093d558c913","name":"GitHub README writing skills"}"#
                ],
            )
            .unwrap();
        }
        assert_eq!(
            lookup_cursor_title_in_db(&cursor_db, "eaef56a6-e9bf-4259-9ed4-f093d558c913").as_deref(),
            Some("GitHub README writing skills")
        );

        // 3) Codex `session_index.jsonl` (`thread_name`, latest entry wins on rename)
        let codex_idx = root.join("session_index.jsonl");
        fs::write(
            &codex_idx,
            concat!(
                r#"{"id":"019d38b3-c326-7ad1-b153-7bbb2ae88bc2","thread_name":"初版草稿"}"#,
                "\n",
                r#"{"id":"019d38b3-c326-7ad1-b153-7bbb2ae88bc2","thread_name":"设计极简语音预算记账与消费追踪App"}"#,
                "\n"
            ),
        )
        .unwrap();
        assert_eq!(
            lookup_codex_title_in_index(&codex_idx, "019d38b3-c326-7ad1-b153-7bbb2ae88bc2").as_deref(),
            Some("设计极简语音预算记账与消费追踪App")
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn cursor_molten_composer_headers_cloud_and_placeholder_filtering() {
        let root = make_temp_dir("cursor_molten_v053");

        // 1) Cursor 3.34+ Molten `molten-search-index.sqlite` (local + cloud + placeholder)
        let molten_db = root.join("molten-search-index.sqlite");
        {
            let conn = Connection::open(&molten_db).unwrap();
            conn.execute_batch(
                "CREATE TABLE sessions (
                    id INTEGER PRIMARY KEY,
                    session_id TEXT NOT NULL UNIQUE,
                    host TEXT NOT NULL,
                    root TEXT NOT NULL,
                    title TEXT NOT NULL,
                    updated_at INTEGER NOT NULL,
                    workspace TEXT NOT NULL,
                    project INTEGER NOT NULL,
                    pr_url TEXT NOT NULL,
                    side_chat INTEGER NOT NULL,
                    branches TEXT NOT NULL
                );",
            )
            .unwrap();
            conn.execute(
                "INSERT INTO sessions (session_id, host, root, title, updated_at, workspace, project, pr_url, side_chat, branches)
                 VALUES (?1, 'local', '', ?2, 1797089700000, ?3, 0, '', 0, 'main')",
                params![
                    "7e77841c-500c-4fb1-acc4-98aec9cc2b11",
                    "Christmas girlfriend surprise",
                    r"D:\Coding\my_project"
                ],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO sessions (session_id, host, root, title, updated_at, workspace, project, pr_url, side_chat, branches)
                 VALUES (?1, 'cloud', '', ?2, 1795528668000, ?3, 1, '', 0, '')",
                params![
                    "bc-e2fcc8b7-41e9-42b7-a8e1-f73599e644f3",
                    "yunyv",
                    "donghao-wu/abm_m1"
                ],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO sessions (session_id, host, root, title, updated_at, workspace, project, pr_url, side_chat, branches)
                 VALUES (?1, 'local', '', 'New Chat', 1797089800000, ?2, 0, '', 0, '')",
                params!["00000000-0000-0000-0000-000000000001", r"C:\Users\u\.cursor"],
            )
            .unwrap();
        }

        let local_meta =
            lookup_cursor_molten_in_db(&molten_db, "7e77841c-500c-4fb1-acc4-98aec9cc2b11")
                .expect("molten local session must resolve");
        assert_eq!(local_meta.title.as_deref(), Some("Christmas girlfriend surprise"));
        assert_eq!(local_meta.workspace.as_deref(), Some("D:/Coding/my_project"));
        assert_eq!(local_meta.branch.as_deref(), Some("main"));

        let cloud_meta =
            lookup_cursor_molten_in_db(&molten_db, "bc-e2fcc8b7-41e9-42b7-a8e1-f73599e644f3")
                .expect("molten cloud session must resolve");
        assert_eq!(cloud_meta.title.as_deref(), Some("yunyv"));
        assert_eq!(
            cloud_meta.workspace, None,
            "cloud repo slugs must NOT masquerade as local filesystem workspaces"
        );

        assert_eq!(
            lookup_cursor_molten_in_db(&molten_db, "00000000-0000-0000-0000-000000000001"),
            None,
            "placeholder 'New Chat' + '.cursor' hooks dir must be ignored"
        );

        // 2) Cursor `state.vscdb`: `composerHeaders` + `cursorDiskKV` + `ItemTable` cloud agents
        let vscdb = root.join("state.vscdb");
        {
            let conn = Connection::open(&vscdb).unwrap();
            conn.execute_batch(
                "CREATE TABLE composerHeaders (composerId TEXT PRIMARY KEY, value TEXT);
                 CREATE TABLE cursorDiskKV (key TEXT PRIMARY KEY, value TEXT);
                 CREATE TABLE ItemTable (key TEXT PRIMARY KEY, value TEXT);",
            )
            .unwrap();
            conn.execute(
                "INSERT INTO composerHeaders (composerId, value) VALUES (?1, ?2)",
                params![
                    "header-only-id",
                    r#"{"composerId":"header-only-id","name":"Migrated Composer Header Title"}"#
                ],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO composerHeaders (composerId, value) VALUES (?1, ?2)",
                params![
                    "placeholder-then-real",
                    r#"{"composerId":"placeholder-then-real","name":"New Agent"}"#
                ],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO cursorDiskKV (key, value) VALUES (?1, ?2)",
                params![
                    "composerData:placeholder-then-real",
                    r#"{"composerId":"placeholder-then-real","name":"Real DiskKV Title"}"#
                ],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO ItemTable (key, value) VALUES (?1, ?2)",
                params![
                    "cloudAgentRepository.agents.user_1",
                    r#"[{"id":"bc-abc12345","name":"Cloud Background Refactor"}]"#
                ],
            )
            .unwrap();
        }

        assert_eq!(
            lookup_cursor_title_in_db(&vscdb, "header-only-id").as_deref(),
            Some("Migrated Composer Header Title")
        );
        assert_eq!(
            lookup_cursor_title_in_db(&vscdb, "placeholder-then-real").as_deref(),
            Some("Real DiskKV Title")
        );
        assert_eq!(
            lookup_cursor_title_in_db(&vscdb, "bc-abc12345").as_deref(),
            Some("Cloud Background Refactor")
        );

        let _ = fs::remove_dir_all(&root);
    }
}
