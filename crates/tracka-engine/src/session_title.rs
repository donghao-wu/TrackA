use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use serde_json::Value;
use std::env;
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tracka_adapters::cleaner::{is_safe_local_file_path, scrub_secrets, truncate_chars};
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

fn candidate_cursor_global_dbs(env_ctx: &EnvContext) -> Vec<PathBuf> {
    let mut out = Vec::with_capacity(3);
    if let Some(appdata) = env::var_os("APPDATA") {
        out.push(
            PathBuf::from(appdata)
                .join("Cursor")
                .join("User")
                .join("globalStorage")
                .join("state.vscdb"),
        );
    }
    if let Some(home) = resolve_home_for_env(env_ctx)
        .or_else(|| env::var_os("USERPROFILE").or_else(|| env::var_os("HOME")).map(PathBuf::from))
    {
        out.push(
            home.join("AppData")
                .join("Roaming")
                .join("Cursor")
                .join("User")
                .join("globalStorage")
                .join("state.vscdb"),
        );
        out.push(
            home.join("Library")
                .join("Application Support")
                .join("Cursor")
                .join("User")
                .join("globalStorage")
                .join("state.vscdb"),
        );
        out.push(
            home.join(".config")
                .join("Cursor")
                .join("User")
                .join("globalStorage")
                .join("state.vscdb"),
        );
    }
    out
}

/// Queries a Cursor `state.vscdb` SQLite database (`cursorDiskKV` `composerData:<id>`) for the chat's `name`.
pub fn lookup_cursor_title_in_db(db_path: &Path, composer_id: &str) -> Option<String> {
    let conn = open_readonly_sqlite(db_path)?;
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
            if let Some(name) = v.get("name").and_then(Value::as_str) {
                if let Some(clean) = clean_title(name) {
                    return Some(clean);
                }
            }
        }
    }
    None
}

fn lookup_cursor_title(rec: &SessionRecord) -> Option<String> {
    let composer_id = strip_agent_prefix(&rec.session_id, "cursor:")?;
    for db in candidate_cursor_global_dbs(&rec.environment) {
        if let Some(title) = lookup_cursor_title_in_db(&db, composer_id) {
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
/// - **Cursor**: `Cursor/User/globalStorage/state.vscdb` (`cursorDiskKV` -> `composerData:<id>.name`)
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
}
