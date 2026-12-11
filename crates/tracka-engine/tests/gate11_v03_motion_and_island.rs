use serde_json::json;
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use tracka_adapters::sniff_antigravity_parent_and_role;
use tracka_engine::{
    clear_custom_pill_avatar_in, default_adapters, load_custom_pill_avatar_data_url_in,
    sanitize_avatar_filename, save_custom_pill_avatar_in, AppSettings, EngineConfig, IngestConfig,
    ProcessInspector, ProcessSnapshot, SessionStore, TrackaEngine, MAX_CUSTOM_AVATAR_BYTES,
};
use tracka_platform::{
    compute_edge_dock_rect, compute_island_stage_rect, compute_notch_island_rect, DockSide,
    IslandAnchorX, IslandAnchorY, MonitorRect,
};
use tracka_protocol::{
    AgentKind, ContextSnapshot, EnvContext, GoalSource, HostWindowRef, RawHookEnvelope,
    SessionFlags, SessionRecord, SessionStatus,
};

static SEQ: AtomicU64 = AtomicU64::new(0);

fn temp_dir(label: &str) -> PathBuf {
    let id = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "tracka_gate11_{}_{}_{}",
        label,
        std::process::id(),
        id
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

struct EmptyInspector;
impl ProcessInspector for EmptyInspector {
    fn capture_snapshot(&self) -> ProcessSnapshot {
        ProcessSnapshot {
            snapshot_valid: true,
            processes: HashMap::new(),
        }
    }
}

fn b64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0];
        let b1 = *chunk.get(1).unwrap_or(&0);
        let b2 = *chunk.get(2).unwrap_or(&0);
        out.push(TABLE[(b0 >> 2) as usize] as char);
        out.push(TABLE[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[(((b1 & 0x0f) << 2) | (b2 >> 6)) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(b2 & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

#[test]
fn gate11_single_day_usage_drill_down_preserves_trend_and_slices_breakdown() {
    let root = temp_dir("usage_drilldown");
    let data_dir = root.join("data");
    let fake_home = root.join("home");
    fs::create_dir_all(&data_dir).unwrap();
    fs::create_dir_all(&fake_home).unwrap();

    // Anchor: 2026-12-09T14:30:00Z (2026-12-09 22:30 +08:00)
    let now_ms: i64 = 1_796_826_600_000;
    let tz_cst_ms: i64 = 8 * 3_600_000;

    // Seed Claude Code transcripts across 3 distinct days:
    // - 2026-12-07 (Day-2): TrackA project, 10_000 uncached + 2_000 cache_write + 50_000 cache_read + 500 output = 62_500
    // - 2026-12-08 (Day-1): Analytics project, 4_000 uncached + 1_000 cache_write + 20_000 cache_read + 300 output = 25_300
    // - 2026-12-09 (Today): TrackA project, 6_000 uncached + 0 cache_write + 30_000 cache_read + 400 output = 36_400
    let claude_tracka_dir = fake_home
        .join(".claude")
        .join("projects")
        .join("d--Coding-TrackA");
    let claude_analytics_dir = fake_home
        .join(".claude")
        .join("projects")
        .join("d--Coding-Analytics");
    fs::create_dir_all(&claude_tracka_dir).unwrap();
    fs::create_dir_all(&claude_analytics_dir).unwrap();

    let tracka_lines = [
        json!({
            "type": "assistant",
            "cwd": "D:/Coding/TrackA",
            "timestamp": "2026-12-07T06:00:00Z",
            "message": {
                "id": "msg_day2",
                "model": "claude-sonnet-4-5",
                "content": [{"type": "text", "text": "Day 2 work"}],
                "usage": {
                    "input_tokens": 10000,
                    "cache_creation_input_tokens": 2000,
                    "cache_read_input_tokens": 50000,
                    "output_tokens": 500
                }
            }
        })
        .to_string(),
        json!({
            "type": "assistant",
            "cwd": "D:/Coding/TrackA",
            "timestamp": "2026-12-09T06:00:00Z",
            "message": {
                "id": "msg_today",
                "model": "claude-sonnet-4-5",
                "content": [{"type": "text", "text": "Today work"}],
                "usage": {
                    "input_tokens": 6000,
                    "cache_creation_input_tokens": 0,
                    "cache_read_input_tokens": 30000,
                    "output_tokens": 400
                }
            }
        })
        .to_string(),
    ];
    fs::write(
        claude_tracka_dir.join("sess-tracka.jsonl"),
        format!("{}\n", tracka_lines.join("\n")),
    )
    .unwrap();

    let analytics_line = json!({
        "type": "assistant",
        "cwd": "D:/Coding/Analytics",
        "timestamp": "2026-12-08T08:00:00Z",
        "message": {
            "id": "msg_day1",
            "model": "claude-sonnet-4-5",
            "content": [{"type": "text", "text": "Day 1 analytics"}],
            "usage": {
                "input_tokens": 4000,
                "cache_creation_input_tokens": 1000,
                "cache_read_input_tokens": 20000,
                "output_tokens": 300
            }
        }
    })
    .to_string();
    fs::write(
        claude_analytics_dir.join("sess-analytics.jsonl"),
        format!("{analytics_line}\n"),
    )
    .unwrap();

    let engine = TrackaEngine::start_with_custom(
        EngineConfig {
            ingest: IngestConfig {
                data_dir: data_dir.clone(),
                port_start: 0,
                port_end: 0,
                ..IngestConfig::default()
            },
            db_path: Some(data_dir.join("tracka.db")),
            watchdog_interval_ms: 0,
        },
        default_adapters(),
        Box::new(EmptyInspector),
    )
    .expect("start engine");

    let roots = vec![(EnvContext::current_native(), fake_home.clone())];
    let scanned = engine.rescan_usage_logs_in_roots(&roots, now_ms);
    assert_eq!(scanned, 3, "should scan 3 distinct turns across 3 days");

    // 1. Multi-day 7d baseline
    let full = engine.get_usage_report_for_day_at(7, None, now_ms, tz_cst_ms);
    assert_eq!(full.selected_day_start_ms, None);
    assert_eq!(full.selected_day_label, None);
    assert_eq!(full.daily_trend.len(), 7);
    assert_eq!(full.totals.total_tokens, 62_500 + 25_300 + 36_400);
    assert_eq!(full.today_quick.total_tokens, 36_400);
    assert_eq!(full.by_project.len(), 2);

    // Check enriched daily bucket metadata (cache_write_tokens + turn_count)
    let day1_bucket = full
        .daily_trend
        .iter()
        .find(|b| b.day_label == "12-08")
        .expect("12-08 bucket present");
    assert_eq!(day1_bucket.uncached_input_tokens, 4_000);
    assert_eq!(day1_bucket.cache_write_tokens, 1_000);
    assert_eq!(day1_bucket.cache_read_tokens, 20_000);
    assert_eq!(day1_bucket.output_tokens, 300);
    assert_eq!(day1_bucket.total_tokens, 25_300);
    assert_eq!(day1_bucket.turn_count, 1);

    // 2. Drill down into 12-08 (Day-1)
    let drilled = engine.get_usage_report_for_day_at(
        7,
        Some(day1_bucket.day_start_ms),
        now_ms,
        tz_cst_ms,
    );
    assert_eq!(drilled.selected_day_start_ms, Some(day1_bucket.day_start_ms));
    assert_eq!(drilled.selected_day_label.as_deref(), Some("12-08"));
    // Breakdown strictly reflects Day-1 only
    assert_eq!(drilled.totals.total_tokens, 25_300);
    assert_eq!(drilled.totals.turn_count, 1);
    assert_eq!(drilled.by_project.len(), 1);
    assert_eq!(drilled.by_project[0].project_name, "Analytics");
    assert_eq!(drilled.by_project[0].total_tokens, 25_300);
    // Full 7-day trend & real today_quick MUST remain untouched
    assert_eq!(drilled.daily_trend.len(), 7);
    assert_eq!(drilled.today_quick.total_tokens, 36_400);

    // 3. Out-of-range day falls back cleanly to multi-day aggregate
    let out_of_range = engine.get_usage_report_for_day_at(
        7,
        Some(day1_bucket.day_start_ms - 60 * 86_400_000),
        now_ms,
        tz_cst_ms,
    );
    assert_eq!(out_of_range.selected_day_start_ms, None);
    assert_eq!(out_of_range.totals.total_tokens, 62_500 + 25_300 + 36_400);
}

#[test]
fn gate11_v03_settings_backward_compat_and_sanitization() {
    // Legacy v0.2 JSON missing every v0.3 key must deserialize cleanly to safe defaults
    let legacy_json = json!({
        "dnd": false,
        "notify_on_completed": true,
        "hide_pill_in_fullscreen": true,
        "theme": "mono",
        "font_preset": "editorial"
    });
    let parsed: AppSettings =
        serde_json::from_value(legacy_json).expect("deserialize legacy settings");
    assert_eq!(parsed.notification_style, "island");
    assert_eq!(parsed.island_auto_dismiss_secs, 6);
    assert!(parsed.island_hover_peek);
    assert_eq!(parsed.pill_style, "capsule");
    assert_eq!(parsed.pill_avatar, "radar");
    assert_eq!(parsed.pill_custom_avatar_file, None);
    assert_eq!(parsed.pill_idle_opacity, 55);
    assert_eq!(parsed.pill_density, "standard");
    assert!(parsed.pill_border_glow);
    assert_eq!(parsed.motion_level, "full");
    assert!(!parsed.sound_cues);

    // Invalid / adversarial values must be strictly sanitized & clamped
    let mut dirty = AppSettings {
        notification_style: "popup_hack".to_string(),
        island_auto_dismiss_secs: 999,
        pill_style: "mega_banner".to_string(),
        pill_avatar: "svg_script".to_string(),
        pill_custom_avatar_file: Some("../../etc/passwd".to_string()),
        pill_idle_opacity: 5,
        pill_density: "ultra_wide".to_string(),
        motion_level: "ludicrous".to_string(),
        ..AppSettings::default()
    };
    dirty.sanitize_appearance();
    assert_eq!(dirty.notification_style, "island");
    assert_eq!(dirty.island_auto_dismiss_secs, 30);
    assert_eq!(dirty.pill_style, "capsule");
    assert_eq!(dirty.pill_avatar, "radar");
    assert_eq!(dirty.pill_custom_avatar_file, None);
    assert_eq!(dirty.pill_idle_opacity, 35);
    assert_eq!(dirty.pill_density, "standard");
    assert_eq!(dirty.motion_level, "full");

    // Path traversal filenames are rejected by sanitize_avatar_filename
    assert_eq!(sanitize_avatar_filename("../custom.png"), None);
    assert_eq!(sanitize_avatar_filename("custom.svg"), None);
    assert_eq!(
        sanitize_avatar_filename("custom.webp").as_deref(),
        Some("custom.webp")
    );
}

#[test]
fn gate11_custom_pill_avatar_magic_bytes_security_and_roundtrip() {
    let data_dir = temp_dir("avatar_security");

    // 1. SVG payload MUST be rejected (prevents script injection in WKWebView/WebView2)
    let svg = b"<svg xmlns=\"http://www.w3.org/2000/svg\"><script>alert(1)</script></svg>";
    let svg_b64 = format!("data:image/svg+xml;base64,{}", b64_encode(svg));
    assert!(
        save_custom_pill_avatar_in(&data_dir, &svg_b64).is_err(),
        "SVG must be strictly rejected"
    );

    // 2. Arbitrary text / malformed base64 rejected
    assert!(save_custom_pill_avatar_in(&data_dir, "not-valid-base64!!!").is_err());
    assert!(save_custom_pill_avatar_in(&data_dir, &b64_encode(b"hello world plain text")).is_err());

    // 3. Oversized payload (> 2 MiB) rejected
    let mut oversized = vec![0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];
    oversized.resize(MAX_CUSTOM_AVATAR_BYTES + 32, 0xAA);
    assert!(
        save_custom_pill_avatar_in(&data_dir, &b64_encode(&oversized)).is_err(),
        "Payload > 2 MiB must be rejected"
    );

    // 4. Valid PNG accepted & roundtrips via data URL
    let png_bytes: Vec<u8> = vec![
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52,
    ];
    let png_data_url = format!("data:image/png;base64,{}", b64_encode(&png_bytes));
    let saved_png =
        save_custom_pill_avatar_in(&data_dir, &png_data_url).expect("PNG should save cleanly");
    assert_eq!(saved_png, "custom.png");
    let loaded_png = load_custom_pill_avatar_data_url_in(&data_dir, Some(&saved_png))
        .expect("PNG should load back as data URL");
    assert!(loaded_png.starts_with("data:image/png;base64,"));

    // 5. Replacing with WebP removes stale custom.png and writes custom.webp
    let webp_bytes: Vec<u8> = b"RIFF\x24\x00\x00\x00WEBPVP8 ".to_vec();
    let saved_webp = save_custom_pill_avatar_in(&data_dir, &b64_encode(&webp_bytes))
        .expect("WebP should save cleanly");
    assert_eq!(saved_webp, "custom.webp");
    assert!(
        !data_dir.join("avatars").join("custom.png").exists(),
        "Old custom.png must be cleaned up when replaced"
    );
    let loaded_webp = load_custom_pill_avatar_data_url_in(&data_dir, Some(&saved_webp))
        .expect("WebP should load back");
    assert!(loaded_webp.starts_with("data:image/webp;base64,"));

    // 6. Clear removes file and returns None on reload
    clear_custom_pill_avatar_in(&data_dir);
    assert_eq!(
        load_custom_pill_avatar_data_url_in(&data_dir, Some("custom.webp")),
        None
    );
}

#[test]
fn gate11_island_stage_and_dock_geometry_invariants() {
    let primary = MonitorRect {
        left: 0,
        top: 25,
        right: 1728,
        bottom: 1080,
        is_primary: true,
    };
    let left_secondary = MonitorRect {
        left: -1920,
        top: 0,
        right: 0,
        bottom: 1080,
        is_primary: false,
    };
    let monitors = vec![primary, left_secondary];

    // Top-right capsule expands leftward & downward without leaving primary bounds
    let tr = compute_island_stage_rect(&monitors, 1550, 40, 140, 38, 356, 158, false, false);
    assert_eq!(tr.anchor_x, IslandAnchorX::Right);
    assert_eq!(tr.anchor_y, IslandAnchorY::Top);
    assert!(tr.x >= primary.left && tr.x + tr.w as i32 <= primary.right);
    assert!(tr.y >= primary.top && tr.y + tr.h as i32 <= primary.bottom);

    // Bottom-left capsule on negative-X secondary monitor expands rightward & upward
    let bl = compute_island_stage_rect(&monitors, -1890, 1000, 120, 38, 356, 158, false, false);
    assert_eq!(bl.anchor_x, IslandAnchorX::Left);
    assert_eq!(bl.anchor_y, IslandAnchorY::Bottom);
    assert!(bl.x >= left_secondary.left && bl.x + bl.w as i32 <= left_secondary.right);
    assert!(bl.y >= left_secondary.top && bl.y + bl.h as i32 <= left_secondary.bottom);

    // Notch island pins top-center flush to visibleFrame top (menu bar bottom = 25)
    let (nx, ny) = compute_notch_island_rect(&monitors, 150, 32);
    assert_eq!(ny, primary.top);
    assert_eq!(nx, primary.left + (1728 - 150) / 2);
    let notch_stage =
        compute_island_stage_rect(&monitors, nx, ny, 150, 32, 356, 158, true, true);
    assert_eq!(notch_stage.anchor_x, IslandAnchorX::Center);
    assert_eq!(notch_stage.anchor_y, IslandAnchorY::Top);
    assert_eq!(notch_stage.y, primary.top);

    // Edge dock snaps flush to nearest left or right monitor bezel
    let (rx, _ry, rside) = compute_edge_dock_rect(&monitors, 1600, 400, 12, 64, None);
    assert_eq!(rside, DockSide::Right);
    assert_eq!(rx, primary.right - 12);

    let (lx, _ly, lside) = compute_edge_dock_rect(&monitors, 120, 400, 12, 64, None);
    assert_eq!(lside, DockSide::Left);
    assert_eq!(lx, primary.left);
}

#[test]
fn gate11_antigravity_subagents_fold_under_parent_and_exclude_from_counts() {
    let root = temp_dir("subagent_fold");
    let data_dir = root.join("data");
    let brain_dir = root.join(".gemini").join("antigravity").join("brain");
    fs::create_dir_all(&data_dir).unwrap();

    let parent_uuid = "960048bf-d37b-47a3-900a-42561f3dfd4f";
    let child_live_uuid = "3da85747-1242-4e6e-b902-5cb66a055fe8";
    let child_legacy_uuid = "24487c36-33e3-425b-84ce-52473c0f597b";
    let timer_uuid = "11111111-2222-3333-4444-555555555555";

    let parent_logs = brain_dir
        .join(parent_uuid)
        .join(".system_generated")
        .join("logs");
    let child_live_logs = brain_dir
        .join(child_live_uuid)
        .join(".system_generated")
        .join("logs");
    let child_legacy_logs = brain_dir
        .join(child_legacy_uuid)
        .join(".system_generated")
        .join("logs");
    let timer_logs = brain_dir
        .join(timer_uuid)
        .join(".system_generated")
        .join("logs");
    for d in [&parent_logs, &child_live_logs, &child_legacy_logs, &timer_logs] {
        fs::create_dir_all(d).unwrap();
    }

    let parent_transcript = parent_logs.join("transcript_full.jsonl");
    fs::write(
        &parent_transcript,
        format!(
            "{}\n",
            json!({
                "step_index": 0,
                "source": "USER",
                "type": "USER_INPUT",
                "content": "审查整个项目"
            })
        ),
    )
    .unwrap();

    let child_live_full = child_live_logs.join("transcript_full.jsonl");
    let child_live_compact = child_live_logs.join("transcript.jsonl");
    fs::write(
        &child_live_compact,
        format!(
            "{}\n",
            json!({
                "step_index": 0,
                "source": "SYSTEM",
                "type": "SYSTEM_MESSAGE",
                "content": format!(
                    "[Message] timestamp=2026-12-10T07:00:00Z sender={} priority=MESSAGE_PRIORITY_HIGH content=You are **Engineer C (Backend Auth Specialist)** auditing the repo.",
                    parent_uuid
                )
            })
        ),
    )
    .unwrap();
    fs::write(&child_live_full, "{}\n").unwrap();

    let child_legacy_full = child_legacy_logs.join("transcript_full.jsonl");
    fs::write(
        &child_legacy_full,
        format!(
            "{}\n",
            json!({
                "step_index": 0,
                "source": "SYSTEM",
                "type": "SYSTEM_MESSAGE",
                "content": format!(
                    "[Message] timestamp=2026-12-10T07:01:00Z sender={} priority=MESSAGE_PRIORITY_HIGH content=Investigate frontend auth edge cases",
                    parent_uuid
                )
            })
        ),
    )
    .unwrap();

    let timer_transcript = timer_logs.join("transcript.jsonl");
    fs::write(
        &timer_transcript,
        format!(
            "{}\n",
            json!({
                "step_index": 0,
                "source": "SYSTEM",
                "type": "SYSTEM_MESSAGE",
                "content": "[Message] timestamp=2026-12-10T07:02:00Z sender=/task-12345 priority=HIGH content=Timer fired"
            })
        ),
    )
    .unwrap();

    // 1. Transcript sniffer detects subagents, prefers compact sibling, rejects USER_INPUT & timer senders
    assert_eq!(sniff_antigravity_parent_and_role(&parent_transcript), None);
    assert_eq!(sniff_antigravity_parent_and_role(&timer_transcript), None);
    let sniffed = sniff_antigravity_parent_and_role(&child_live_full).expect("must detect subagent");
    assert_eq!(sniffed.0, format!("antigravity:{parent_uuid}"));
    assert_eq!(
        sniffed.1.as_deref(),
        Some("Engineer C (Backend Auth Specialist)")
    );

    // 2. Pre-seed legacy unlinked subagent + empty completed pid-* ghost before engine startup
    let db_path = data_dir.join("tracka.db");
    {
        let store = SessionStore::open(&db_path).expect("open store");
        let now = tracka_protocol::now_epoch_ms() - 60_000;
        let workspace = root.join("project-yunyu").to_string_lossy().to_string();
        let make_rec = |sid: &str, project: &str, wp: Option<String>, tp: Option<String>| SessionRecord {
            session_id: sid.to_string(),
            parent_session_id: None,
            active_subagent_count: 0,
            agent: AgentKind::Antigravity,
            environment: EnvContext::current_native(),
            project_name: project.to_string(),
            session_title: None,
            disambiguation_index: 2,
            workspace_path: wp,
            git_branch: None,
            model_name: None,
            status: SessionStatus::Completed,
            approval_confidence: None,
            risk_level: None,
            status_reason: None,
            context: ContextSnapshot {
                goal: Some(format!("{project} 会话进行中")),
                goal_source: GoalSource::FallbackWorkspace,
                tool_call_count: 0,
                ..ContextSnapshot::default()
            },
            host_window: HostWindowRef::default(),
            transcript_path: tp,
            transcript_offset: 0,
            latest_context_tokens: 0,
            total_session_tokens: 0,
            memory_anchor: None,
            flags: SessionFlags {
                unread: true,
                ..SessionFlags::default()
            },
            nag_sent: false,
            created_at_ms: now,
            turn_started_at_ms: None,
            status_changed_at_ms: now,
            last_heartbeat_at_ms: now,
        };

        let mut parent_rec = make_rec(
            &format!("antigravity:{parent_uuid}"),
            "project-yunyu",
            Some(workspace.clone()),
            Some(parent_transcript.to_string_lossy().to_string()),
        );
        parent_rec.context.goal = Some("审查整个项目".to_string());
        parent_rec.context.goal_source = GoalSource::CleanedPrompt;
        parent_rec.disambiguation_index = 1;
        store.upsert_session(&parent_rec).unwrap();

        let legacy_sub = make_rec(
            &format!("antigravity:{child_legacy_uuid}"),
            "project-yunyu",
            Some(workspace),
            Some(child_legacy_full.to_string_lossy().to_string()),
        );
        store.upsert_session(&legacy_sub).unwrap();

        let ghost = make_rec(
            "antigravity:pid-99999",
            "config",
            Some("/tmp/config".to_string()),
            None,
        );
        store.upsert_session(&ghost).unwrap();
    }

    // 3. Start engine -> startup reconciler backfills legacy subagent & archives empty pid ghost
    let engine = TrackaEngine::start_with_custom(
        EngineConfig {
            ingest: IngestConfig {
                data_dir: data_dir.clone(),
                port_start: 0,
                port_end: 0,
                ..IngestConfig::default()
            },
            db_path: Some(db_path),
            watchdog_interval_ms: 0,
        },
        default_adapters(),
        Box::new(EmptyInspector),
    )
    .expect("start engine");

    let ghost_after = engine
        .get_session("antigravity:pid-99999")
        .expect("ghost row preserved as archived");
    assert!(ghost_after.flags.archived, "empty pid ghost must be archived");

    let legacy_sub_after = engine
        .get_session(&format!("antigravity:{child_legacy_uuid}"))
        .expect("legacy subagent exists");
    assert_eq!(
        legacy_sub_after.parent_session_id.as_deref(),
        Some(format!("antigravity:{parent_uuid}").as_str())
    );
    assert!(!legacy_sub_after.flags.unread);
    assert_eq!(
        legacy_sub_after.context.goal.as_deref(),
        Some("Investigate frontend auth edge cases")
    );

    let parent_after = engine
        .get_session(&format!("antigravity:{parent_uuid}"))
        .expect("parent exists");
    assert_eq!(
        parent_after.disambiguation_index, 0,
        "parent must not get #1 badge solely because of child subagents"
    );

    // Only the single root parent counts in summary_counts!
    let counts = engine.summary_counts();
    assert_eq!(counts.total_active, 1);
    assert_eq!(counts.completed_unread, 1);

    // 4. Live subagent hook must link under parent, never fire notifications, and never inflate counts
    let notified = Arc::new(AtomicUsize::new(0));
    let notified_cb = Arc::clone(&notified);
    engine.on_status_transition(Arc::new(move |_| {
        notified_cb.fetch_add(1, Ordering::SeqCst);
    }));

    let workspace = root.join("project-yunyu").to_string_lossy().to_string();
    let live_env = RawHookEnvelope {
        agent: AgentKind::Antigravity,
        raw_event_name: "post_agent_response".to_string(),
        environment: EnvContext::current_native(),
        cwd: Some(workspace),
        client_pid: 4242,
        parent_pid: None,
        agent_pid: None,
        host_app: None,
        captured_at_ms: tracka_protocol::now_epoch_ms(),
        stdin_truncated: false,
        stdin_json: json!({
            "conversationId": child_live_uuid,
            "transcriptPath": child_live_full.to_string_lossy().to_string(),
            "response": "Completed backend auth audit."
        }),
    };
    engine.ingest_envelope(&live_env);

    let live_sub = engine
        .get_session(&format!("antigravity:{child_live_uuid}"))
        .expect("live subagent persisted for collapsible UI");
    assert_eq!(
        live_sub.parent_session_id.as_deref(),
        Some(format!("antigravity:{parent_uuid}").as_str())
    );
    assert!(!live_sub.flags.unread);
    assert_eq!(
        live_sub.context.goal.as_deref(),
        Some("Engineer C (Backend Auth Specialist)")
    );
    assert_eq!(
        notified.load(Ordering::SeqCst),
        0,
        "child subagent transitions must not trigger island/OS alerts"
    );
    assert_eq!(
        engine.summary_counts().total_active,
        1,
        "summary_counts must still count only the 1 parent session"
    );

    // 5. Archiving parent cascades to children; deleting parent cascades to children
    engine
        .archive_session(&format!("antigravity:{parent_uuid}"))
        .expect("archive parent");
    assert!(
        engine.list_sessions(false).is_empty(),
        "archiving parent must cascade-archive folded subagents"
    );

    engine
        .delete_session(&format!("antigravity:{parent_uuid}"))
        .expect("delete parent");
    assert!(
        engine
            .get_session(&format!("antigravity:{child_live_uuid}"))
            .is_none(),
        "deleting parent must cascade-delete child subagents"
    );
}
