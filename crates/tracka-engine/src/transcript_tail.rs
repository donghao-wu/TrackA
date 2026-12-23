use crate::llm::strip_think_blocks;
use rusqlite::{params, Connection, OpenFlags};
use serde_json::Value;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::time::Duration;
use tracka_adapters::cleaner::{is_safe_local_file_path, parse_iso8601_to_epoch_ms, scrub_secrets};
use tracka_protocol::{
    now_epoch_ms, AgentKind, SessionRecord, SessionStatus, TranscriptTailSnapshot, TranscriptTurn,
};

/// Maximum bytes read from the tail of a transcript file (64 KiB keeps reads < 1ms even on 50MB logs).
const MAX_TAIL_READ_BYTES: u64 = 64 * 1024;
const MAX_TURN_CHARS: usize = 900;
const MAX_DEFAULT_TURNS: usize = 4;

fn truncate_clean_text(raw: &str, max_chars: usize) -> (String, bool) {
    let stripped = strip_think_blocks(raw);
    let scrubbed = scrub_secrets(&stripped);
    let normalized = scrubbed
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .trim()
        .to_string();
    if normalized.is_empty() {
        return (String::new(), false);
    }
    let chars: Vec<char> = normalized.chars().collect();
    if chars.len() <= max_chars {
        (normalized, false)
    } else {
        let mut s: String = chars[..max_chars.saturating_sub(1)].iter().collect();
        s.push('…');
        (s, true)
    }
}

fn parse_timestamp_field(v: &Value) -> Option<i64> {
    let field = v
        .get("timestamp")
        .or_else(|| v.get("created_at"))
        .or_else(|| v.get("ts"))
        .or_else(|| v.get("time"))?;
    if let Some(n) = field.as_i64() {
        return Some(if n < 10_000_000_000 { n * 1000 } else { n });
    }
    field.as_str().and_then(parse_iso8601_to_epoch_ms)
}

fn extract_text_from_content_value(content: &Value) -> (String, Option<String>) {
    if let Some(s) = content.as_str() {
        return (s.trim().to_string(), None);
    }
    let Some(arr) = content.as_array() else {
        return (String::new(), None);
    };
    let mut texts: Vec<String> = Vec::new();
    let mut tool_summary: Option<String> = None;
    for blk in arr {
        let btype = blk.get("type").and_then(|t| t.as_str()).unwrap_or("");
        match btype {
            "text" | "output_text" | "input_text" => {
                if let Some(t) = blk.get("text").and_then(|v| v.as_str()) {
                    let trimmed = t.trim();
                    if !trimmed.is_empty() {
                        texts.push(trimmed.to_string());
                    }
                }
            }
            "tool_use" | "function_call" => {
                let name = blk
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Tool")
                    .trim();
                let arg_hint = blk
                    .get("input")
                    .and_then(|inp| {
                        inp.get("command")
                            .or_else(|| inp.get("file_path"))
                            .or_else(|| inp.get("path"))
                            .or_else(|| inp.get("pattern"))
                            .or_else(|| inp.get("query"))
                            .and_then(|x| x.as_str())
                    })
                    .map(|s| {
                        let c: String = s.trim().chars().take(90).collect();
                        format!("{name}({c})")
                    })
                    .unwrap_or_else(|| name.to_string());
                tool_summary = Some(arg_hint);
            }
            _ => {
                if btype != "thinking"
                    && btype != "tool_result"
                    && btype != "redacted_thinking"
                {
                    if let Some(t) = blk.get("text").and_then(|v| v.as_str()) {
                        let trimmed = t.trim();
                        if !trimmed.is_empty() {
                            texts.push(trimmed.to_string());
                        }
                    }
                }
            }
        }
    }
    (texts.join("\n"), tool_summary)
}

fn is_noise_user_prompt(text: &str) -> bool {
    let t = text.trim();
    t.is_empty()
        || t.starts_with("<local-command-caveat>")
        || t.starts_with("<command-name>")
        || t.starts_with("<system-reminder>")
        || t.starts_with("[Request interrupted")
}

fn parse_jsonl_line_turn(line: &str) -> Option<TranscriptTurn> {
    let trimmed = line.trim();
    if !trimmed.starts_with('{') {
        return None;
    }
    let val: Value = serde_json::from_str(trimmed).ok()?;
    if val
        .get("isMeta")
        .and_then(|b| b.as_bool())
        .unwrap_or(false)
        || val
            .get("isSidechain")
            .and_then(|b| b.as_bool())
            .unwrap_or(false)
    {
        return None;
    }
    let ts = parse_timestamp_field(&val);

    // Format 1: Claude Code JSONL (`type: "user" | "assistant"`, `message.content`)
    if let Some(t) = val.get("type").and_then(|v| v.as_str()) {
        if t == "user" || t == "assistant" {
            let content = val
                .get("message")
                .and_then(|m| m.get("content"))
                .or_else(|| val.get("content"))?;
            let (raw_text, tool_hint) = extract_text_from_content_value(content);
            if t == "user" && is_noise_user_prompt(&raw_text) {
                return None;
            }
            let (clean, _) = truncate_clean_text(&raw_text, MAX_TURN_CHARS);
            if !clean.is_empty() {
                return Some(TranscriptTurn {
                    role: t.to_string(),
                    text: clean,
                    timestamp_ms: ts,
                });
            }
            if t == "assistant" {
                if let Some(tool) = tool_hint {
                    let (clean_tool, _) = truncate_clean_text(&tool, 240);
                    if !clean_tool.is_empty() {
                        return Some(TranscriptTurn {
                            role: "tool".to_string(),
                            text: clean_tool,
                            timestamp_ms: ts,
                        });
                    }
                }
            }
            return None;
        }

        // Format 2: Codex CLI JSONL (`response_item` / `event_msg`)
        if t == "response_item" {
            let payload = val.get("payload")?;
            let ptype = payload.get("type").and_then(|x| x.as_str()).unwrap_or("");
            if ptype == "message" {
                let role = payload.get("role").and_then(|x| x.as_str()).unwrap_or("");
                if role == "user" || role == "assistant" {
                    let content = payload.get("content")?;
                    let (raw_text, _) = extract_text_from_content_value(content);
                    if role == "user" && is_noise_user_prompt(&raw_text) {
                        return None;
                    }
                    let (clean, _) = truncate_clean_text(&raw_text, MAX_TURN_CHARS);
                    if !clean.is_empty() {
                        return Some(TranscriptTurn {
                            role: role.to_string(),
                            text: clean,
                            timestamp_ms: ts,
                        });
                    }
                }
            } else if ptype == "function_call" {
                let name = payload.get("name").and_then(|x| x.as_str()).unwrap_or("tool");
                let args = payload
                    .get("arguments")
                    .and_then(|x| x.as_str())
                    .unwrap_or("");
                let summary = if args.is_empty() {
                    name.to_string()
                } else {
                    let snippet: String = args.chars().take(120).collect();
                    format!("{name}({snippet})")
                };
                let (clean, _) = truncate_clean_text(&summary, 240);
                if !clean.is_empty() {
                    return Some(TranscriptTurn {
                        role: "tool".to_string(),
                        text: clean,
                        timestamp_ms: ts,
                    });
                }
            }
            return None;
        }

        if t == "event_msg" {
            let payload = val.get("payload")?;
            let ptype = payload.get("type").and_then(|x| x.as_str()).unwrap_or("");
            if ptype == "agent_message" || ptype == "user_message" {
                let role = if ptype == "user_message" {
                    "user"
                } else {
                    "assistant"
                };
                if let Some(msg) = payload.get("message").and_then(|x| x.as_str()) {
                    let (clean, _) = truncate_clean_text(msg, MAX_TURN_CHARS);
                    if !clean.is_empty() {
                        return Some(TranscriptTurn {
                            role: role.to_string(),
                            text: clean,
                            timestamp_ms: ts,
                        });
                    }
                }
            }
            return None;
        }
    }

    // Format 3: Generic chat JSONL (`role: "user" | "assistant"`, `content`)
    if let Some(role) = val.get("role").and_then(|v| v.as_str()) {
        if role == "user" || role == "assistant" {
            let content = val.get("content")?;
            let (raw_text, _) = extract_text_from_content_value(content);
            if role == "user" && is_noise_user_prompt(&raw_text) {
                return None;
            }
            let (clean, _) = truncate_clean_text(&raw_text, MAX_TURN_CHARS);
            if !clean.is_empty() {
                return Some(TranscriptTurn {
                    role: role.to_string(),
                    text: clean,
                    timestamp_ms: ts,
                });
            }
        }
    }

    None
}

fn read_tail_utf8_bytes(path: &Path) -> Option<(String, bool)> {
    let mut f = File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    if len == 0 {
        return None;
    }
    let truncated = len > MAX_TAIL_READ_BYTES;
    if truncated {
        f.seek(SeekFrom::End(-(MAX_TAIL_READ_BYTES as i64))).ok()?;
    }
    let mut buf = Vec::with_capacity(len.min(MAX_TAIL_READ_BYTES) as usize);
    f.take(MAX_TAIL_READ_BYTES).read_to_end(&mut buf).ok()?;
    let text = String::from_utf8_lossy(&buf).into_owned();
    Some((text, truncated))
}

fn parse_gemini_json_tail(path: &Path, max_turns: usize) -> Option<(Vec<TranscriptTurn>, bool)> {
    let meta = fs::metadata(path).ok()?;
    // Guard against huge non-JSONL JSON files (cap at 4 MiB)
    if meta.len() == 0 || meta.len() > 4 * 1024 * 1024 {
        return None;
    }
    let raw = fs::read_to_string(path).ok()?;
    let val: Value = serde_json::from_str(&raw).ok()?;
    let arr = val
        .get("messages")
        .or_else(|| val.get("contents"))
        .or_else(|| val.get("history"))
        .and_then(|v| v.as_array())?;

    let mut turns: Vec<TranscriptTurn> = Vec::new();
    for item in arr.iter().rev() {
        let role_raw = item
            .get("type")
            .or_else(|| item.get("role"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let role = match role_raw {
            "user" | "human" => "user",
            "gemini" | "model" | "assistant" => "assistant",
            _ => continue,
        };
        let content_val = item
            .get("content")
            .or_else(|| item.get("parts"))
            .or_else(|| item.get("text"));
        let Some(cv) = content_val else {
            continue;
        };
        let (raw_text, _) = extract_text_from_content_value(cv);
        let (clean, _) = truncate_clean_text(&raw_text, MAX_TURN_CHARS);
        if clean.is_empty() {
            continue;
        }
        turns.push(TranscriptTurn {
            role: role.to_string(),
            text: clean,
            timestamp_ms: parse_timestamp_field(item),
        });
        if turns.len() >= max_turns {
            break;
        }
    }
    turns.reverse();
    let truncated = arr.len() > turns.len();
    Some((turns, truncated))
}

fn build_session_context_fallback_turns(session: &SessionRecord) -> Vec<TranscriptTurn> {
    let mut turns: Vec<TranscriptTurn> = Vec::new();
    if let Some(ref goal) = session.context.goal {
        let (clean, _) = truncate_clean_text(goal, 320);
        if !clean.is_empty() {
            turns.push(TranscriptTurn {
                role: "user".to_string(),
                text: clean,
                timestamp_ms: Some(session.created_at_ms),
            });
        }
    }
    if let Some(ref lt) = session.context.last_tool_call {
        let (clean, _) = truncate_clean_text(lt, 240);
        if !clean.is_empty() {
            turns.push(TranscriptTurn {
                role: "tool".to_string(),
                text: clean,
                timestamp_ms: Some(session.last_heartbeat_at_ms),
            });
        }
    }
    if let Some(ref conclusion) = session.context.last_agent_conclusion {
        let (clean, _) = truncate_clean_text(conclusion, MAX_TURN_CHARS);
        if !clean.is_empty() {
            turns.push(TranscriptTurn {
                role: "assistant".to_string(),
                text: clean,
                timestamp_ms: Some(session.status_changed_at_ms),
            });
        }
    } else if let Some(ref focus) = session.context.current_focus {
        let (clean, _) = truncate_clean_text(focus, MAX_TURN_CHARS);
        if !clean.is_empty() {
            turns.push(TranscriptTurn {
                role: "assistant".to_string(),
                text: clean,
                timestamp_ms: Some(session.status_changed_at_ms),
            });
        }
    }
    if let Some(ref reason) = session.status_reason {
        let (clean, _) = truncate_clean_text(reason, 400);
        if !clean.is_empty()
            && !turns.iter().any(|t| t.text == clean)
        {
            let role = if session.status == SessionStatus::Error {
                "error"
            } else {
                "assistant"
            };
            turns.push(TranscriptTurn {
                role: role.to_string(),
                text: clean,
                timestamp_ms: Some(session.status_changed_at_ms),
            });
        }
    }
    turns
}

/// Extracts the most recent secret-scrubbed conversation turns for 3-second context recovery (v0.5 M1).
/// Never panics, never follows unsafe symlinks/UNC paths, and gracefully falls back to `SessionRecord.context`.
/// Reads the most recent user/assistant message turns for a Cursor 3.34+ Molten session
/// directly from `molten/molten-search-index.sqlite` (read-only, secret-scrubbed).
pub fn extract_cursor_molten_tail_in_db(
    db_path: &Path,
    session_id: &str,
    max_turns: usize,
) -> Option<(Vec<TranscriptTurn>, bool)> {
    if !db_path.is_file() {
        return None;
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(db_path, flags).ok()?;
    let _ = conn.busy_timeout(Duration::from_millis(120));

    let fetch_limit = (max_turns.saturating_mul(3).max(8)).min(48) as i64;
    let mut stmt = conn
        .prepare(
            "SELECT m.idx, b.c0, s.updated_at
             FROM sessions s
             JOIN messages m ON m.session = s.id
             JOIN bodies_content b ON b.id = m.id
             WHERE s.session_id = ?1
             ORDER BY m.turn DESC, m.idx DESC
             LIMIT ?2",
        )
        .ok()?;

    let rows = stmt
        .query_map(params![session_id, fetch_limit], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, Option<i64>>(2)?,
            ))
        })
        .ok()?;

    let mut picked: Vec<TranscriptTurn> = Vec::with_capacity(max_turns);
    let mut saw_extra = false;
    for row in rows.flatten() {
        let (idx, body_opt, updated_at) = row;
        let Some(raw) = body_opt else {
            continue;
        };
        let role = if idx == 0 { "user" } else { "assistant" };
        if role == "user" && is_noise_user_prompt(&raw) {
            continue;
        }
        let (clean, _) = truncate_clean_text(&raw, MAX_TURN_CHARS);
        if clean.is_empty() {
            continue;
        }
        if picked.len() >= max_turns {
            saw_extra = true;
            break;
        }
        picked.push(TranscriptTurn {
            role: role.to_string(),
            text: clean,
            timestamp_ms: updated_at,
        });
    }
    if picked.is_empty() {
        return None;
    }
    picked.reverse();
    Some((picked, saw_extra))
}

fn extract_cursor_molten_tail(
    session: &SessionRecord,
    limit: usize,
) -> Option<(Vec<TranscriptTurn>, bool)> {
    if session.agent != AgentKind::Cursor {
        return None;
    }
    let sid = crate::session_title::extract_cursor_session_id(session)?;
    for root in crate::session_title::candidate_cursor_data_roots(&session.environment) {
        let molten_db = root.join("molten").join("molten-search-index.sqlite");
        if let Some(res) = extract_cursor_molten_tail_in_db(&molten_db, &sid, limit) {
            return Some(res);
        }
    }
    None
}

pub fn extract_session_transcript_tail(
    session: &SessionRecord,
    max_turns: usize,
) -> TranscriptTailSnapshot {
    let limit = max_turns.clamp(1, 12);
    let now = now_epoch_ms();

    if let Some(ref tp) = session.transcript_path {
        let path = Path::new(tp);
        if is_safe_local_file_path(path, &session.environment) && path.is_file() {
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if ext == "json" {
                if let Some((turns, truncated)) = parse_gemini_json_tail(path, limit) {
                    if !turns.is_empty() {
                        return TranscriptTailSnapshot {
                            session_id: session.session_id.clone(),
                            turns,
                            truncated,
                            source: "transcript_json".to_string(),
                            captured_at_ms: now,
                        };
                    }
                }
            } else if let Some((tail_str, file_truncated)) = read_tail_utf8_bytes(path) {
                let mut lines: Vec<&str> = tail_str.lines().collect();
                if file_truncated && !lines.is_empty() {
                    // First line after mid-file seek is likely partial JSON — discard it cleanly
                    lines.remove(0);
                }
                let mut picked: Vec<TranscriptTurn> = Vec::new();
                for line in lines.into_iter().rev() {
                    if let Some(turn) = parse_jsonl_line_turn(line) {
                        // Avoid stacking consecutive identical tool lines if we already have text
                        if turn.role == "tool"
                            && picked.iter().filter(|p| p.role == "tool").count() >= 1
                        {
                            continue;
                        }
                        picked.push(turn);
                        if picked.len() >= limit {
                            break;
                        }
                    }
                }
                picked.reverse();
                if !picked.is_empty() {
                    return TranscriptTailSnapshot {
                        session_id: session.session_id.clone(),
                        turns: picked,
                        truncated: file_truncated,
                        source: "transcript_jsonl".to_string(),
                        captured_at_ms: now,
                    };
                }
            }
        }
    }

    if let Some((turns, truncated)) = extract_cursor_molten_tail(session, limit) {
        return TranscriptTailSnapshot {
            session_id: session.session_id.clone(),
            turns,
            truncated,
            source: "cursor_molten_sqlite".to_string(),
            captured_at_ms: now,
        };
    }

    let fallback = build_session_context_fallback_turns(session);
    let count = fallback.len();
    let trimmed = if count > limit {
        fallback[count - limit..].to_vec()
    } else {
        fallback
    };
    TranscriptTailSnapshot {
        session_id: session.session_id.clone(),
        turns: trimmed,
        truncated: false,
        source: "session_context".to_string(),
        captured_at_ms: now,
    }
}

/// Returns a compact, secret-scrubbed single snippet (`<= max_chars`) of the latest assistant/error turn,
/// suitable for mobile push cards and decision summaries.
pub fn extract_latest_decision_snippet(session: &SessionRecord, max_chars: usize) -> Option<String> {
    let tail = extract_session_transcript_tail(session, MAX_DEFAULT_TURNS);
    let candidate = tail
        .turns
        .iter()
        .rev()
        .find(|t| t.role == "error" || t.role == "assistant")
        .or_else(|| tail.turns.last())?;
    let (clean, _) = truncate_clean_text(&candidate.text, max_chars);
    if clean.is_empty() {
        None
    } else {
        Some(clean)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use tracka_protocol::{AgentKind, ContextSnapshot, EnvContext, HostWindowRef, SessionFlags};

    fn dummy_session(path: Option<String>) -> SessionRecord {
        SessionRecord {
            session_id: "sess-tail-1".to_string(),
            parent_session_id: None,
            active_subagent_count: 0,
            agent: AgentKind::ClaudeCode,
            environment: EnvContext::current_native(),
            project_name: "TrackA".to_string(),
            session_title: Some("Refactor auth".to_string()),
            disambiguation_index: 0,
            workspace_path: None,
            git_branch: Some("main".to_string()),
            model_name: None,
            status: SessionStatus::WaitingInput,
            approval_confidence: None,
            risk_level: None,
            status_reason: Some("等待确认是否迁移旧表".to_string()),
            host_window: HostWindowRef::default(),
            transcript_path: path,
            transcript_offset: 0,
            latest_context_tokens: 0,
            total_session_tokens: 0,
            memory_anchor: None,
            context: ContextSnapshot {
                goal: Some("修复鉴权刷新逻辑".to_string()),
                ..ContextSnapshot::default()
            },
            flags: SessionFlags::default(),
            nag_sent: false,
            created_at_ms: 1_000,
            turn_started_at_ms: Some(1_500),
            status_changed_at_ms: 2_000,
            last_heartbeat_at_ms: 2_000,
        }
    }

    #[test]
    fn extracts_claude_jsonl_tail_strips_think_and_scrubs_secrets() {
        let dir = std::env::temp_dir().join(format!("tracka_tail_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("claude.jsonl");
        let mut f = File::create(&file).unwrap();
        writeln!(
            f,
            r#"{{"type":"user","timestamp":"2026-12-12T01:00:00Z","message":{{"role":"user","content":"帮我修 OAuth 刷新，key 是 sk-proj-1234567890abcdefghijklmnop"}}}}"#
        )
        .unwrap();
        writeln!(
            f,
            r#"{{"type":"assistant","timestamp":"2026-12-12T01:00:12Z","message":{{"role":"assistant","content":[{{"type":"thinking","text":"secret internal chain"}},{{"type":"text","text":"<think>hidden</think>已定位到 token 过期未重试。需要同时兼容旧版 cookie 吗？"}}]}}}}"#
        )
        .unwrap();

        let sess = dummy_session(Some(file.to_string_lossy().to_string()));
        let snap = extract_session_transcript_tail(&sess, 4);
        assert_eq!(snap.source, "transcript_jsonl");
        assert_eq!(snap.turns.len(), 2);
        assert_eq!(snap.turns[0].role, "user");
        assert!(!snap.turns[0].text.contains("sk-proj-1234567890"));
        assert_eq!(snap.turns[1].role, "assistant");
        assert!(!snap.turns[1].text.contains("hidden"));
        assert!(snap.turns[1].text.contains("需要同时兼容旧版 cookie 吗"));

        let snippet = extract_latest_decision_snippet(&sess, 200).unwrap();
        assert!(snippet.contains("需要同时兼容旧版 cookie 吗"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn extracts_codex_and_gemini_and_falls_back_cleanly() {
        let dir = std::env::temp_dir().join(format!("tracka_tail_multi_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let codex = dir.join("codex.jsonl");
        fs::write(
            &codex,
            concat!(
                r#"{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"Run cargo test"}]}}"#,
                "\n",
                r#"{"type":"event_msg","payload":{"type":"agent_message","message":"All 108 tests passed. Ready to commit?"}}"#,
                "\n"
            ),
        )
        .unwrap();
        let snap = extract_session_transcript_tail(
            &dummy_session(Some(codex.to_string_lossy().to_string())),
            4,
        );
        assert_eq!(snap.turns.len(), 2);
        assert!(snap.turns[1].text.contains("Ready to commit?"));

        let gemini = dir.join("gemini.json");
        fs::write(
            &gemini,
            r#"{"messages":[{"type":"user","content":"Check migration"},{"type":"gemini","content":"Found 2 pending SQL indexes."}]}"#,
        )
        .unwrap();
        let gsnap = extract_session_transcript_tail(
            &dummy_session(Some(gemini.to_string_lossy().to_string())),
            4,
        );
        assert_eq!(gsnap.source, "transcript_json");
        assert_eq!(gsnap.turns.len(), 2);
        assert!(gsnap.turns[1].text.contains("Found 2 pending SQL indexes."));

        // Missing transcript gracefully falls back to SessionRecord.context
        let fsnap = extract_session_transcript_tail(&dummy_session(None), 4);
        assert_eq!(fsnap.source, "session_context");
        assert!(fsnap.turns.iter().any(|t| t.text.contains("等待确认是否迁移旧表")));

        // Cursor 3.34+ Molten SQLite transcript tail extracts chronological turns and scrubs secrets
        let molten_db = dir.join("molten-search-index.sqlite");
        {
            let conn = Connection::open(&molten_db).unwrap();
            conn.execute_batch(
                "CREATE TABLE sessions (id INTEGER PRIMARY KEY, session_id TEXT UNIQUE, updated_at INTEGER);
                 CREATE TABLE messages (id INTEGER PRIMARY KEY, session INTEGER, turn INTEGER, idx INTEGER);
                 CREATE TABLE bodies_content (id INTEGER PRIMARY KEY, c0 TEXT);",
            )
            .unwrap();
            conn.execute(
                "INSERT INTO sessions (id, session_id, updated_at) VALUES (14, '7e77841c-500c-4fb1-acc4-98aec9cc2b11', 1797174159000)",
                [],
            )
            .unwrap();
            conn.execute("INSERT INTO messages (id, session, turn, idx) VALUES (1, 14, 1, 0)", []).unwrap();
            conn.execute("INSERT INTO messages (id, session, turn, idx) VALUES (2, 14, 1, 3)", []).unwrap();
            conn.execute(
                "INSERT INTO bodies_content (id, c0) VALUES (1, '帮我核对 key sk-proj-9876543210abcdefghijklmnop')",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO bodies_content (id, c0) VALUES (2, '已定位问题，接下来直接修。')",
                [],
            )
            .unwrap();
        }
        let (mturns, mtrunc) = extract_cursor_molten_tail_in_db(
            &molten_db,
            "7e77841c-500c-4fb1-acc4-98aec9cc2b11",
            4,
        )
        .expect("molten tail");
        assert!(!mtrunc);
        assert_eq!(mturns.len(), 2);
        assert_eq!(mturns[0].role, "user");
        assert!(!mturns[0].text.contains("sk-proj-9876543210"));
        assert_eq!(mturns[1].role, "assistant");
        assert!(mturns[1].text.contains("已定位问题"));

        let _ = fs::remove_dir_all(&dir);
    }
}
