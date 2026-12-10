use std::collections::{BTreeSet, HashSet};
use tracka_adapters::cleaner::scrub_secrets;
use tracka_protocol::{
    EnvContext, FileCollision, GitDiffSnapshot, SessionRecord, SessionStatus,
};

/// Generates a clean, secret-scrubbed Markdown Handoff Card for cross-agent task continuation (PRD §4.3 / Phase 4).
pub fn export_session_handoff_markdown(s: &SessionRecord) -> String {
    let mut md = String::with_capacity(1024);

    let branch_suffix = s
        .git_branch
        .as_deref()
        .map(|b| format!(" (`{}`)", b))
        .unwrap_or_default();
    md.push_str(&format!(
        "# TrackA 会话接力卡片 — {}{}\n\n",
        s.project_name, branch_suffix
    ));

    let env_label = match &s.environment {
        EnvContext::Wsl { distro } => format!("WSL:{}", distro),
        EnvContext::WindowsNative => "Windows Native".to_string(),
        EnvContext::MacosNative => "macOS Native".to_string(),
        EnvContext::LinuxNative => "Linux Native".to_string(),
    };
    md.push_str(&format!(
        "- **原执行 Agent**: {} ({})\n",
        s.agent.display_name(),
        env_label
    ));
    if let Some(ref wp) = s.workspace_path {
        md.push_str(&format!("- **工作区路径**: `{}`\n", wp));
    }
    if let Some(ref model) = s.model_name {
        md.push_str(&format!("- **模型**: `{}`\n", model));
    }
    if s.latest_context_tokens > 0 || s.total_session_tokens > 0 {
        md.push_str(&format!(
            "- **上下文水位**: 当前窗口 `{} tok` · 会话累计 `{} tok`\n",
            s.latest_context_tokens, s.total_session_tokens
        ));
    }

    let status_cn = match s.status {
        SessionStatus::WaitingApproval => "待审批",
        SessionStatus::WaitingInput => "待回复",
        SessionStatus::Running => "运行中",
        SessionStatus::Completed => "已完成",
        SessionStatus::Error => "执行异常",
        SessionStatus::Stalled => "疑似卡死",
        SessionStatus::Idle => "待命",
        SessionStatus::Archived => "已归档",
    };
    match s.status_reason.as_deref() {
        Some(reason) if !reason.trim().is_empty() => {
            md.push_str(&format!(
                "- **交接时状态**: {} — {}\n\n",
                status_cn,
                scrub_secrets(reason)
            ));
        }
        _ => {
            md.push_str(&format!("- **交接时状态**: {}\n\n", status_cn));
        }
    }

    md.push_str("## 1. 任务目标\n\n");
    if let Some(ref anchor) = s.memory_anchor {
        md.push_str(&format!("- **意图**: {}\n", scrub_secrets(&anchor.intent)));
        md.push_str(&format!("- **进展**: {}\n", scrub_secrets(&anchor.progress)));
        md.push_str(&format!("- **下一步**: {}\n\n", scrub_secrets(&anchor.next_action)));
    } else {
        md.push_str(&scrub_secrets(
            s.context
                .goal
                .as_deref()
                .unwrap_or("（未记录显式目标）"),
        ));
        md.push_str("\n\n");
    }

    if let Some(ref note) = s.context.user_note {
        if !note.trim().is_empty() {
            md.push_str("## 2. 开发者个人备忘\n\n");
            md.push_str(&scrub_secrets(note));
            md.push_str("\n\n");
        }
    }

    md.push_str("## 3. 执行进度与步骤\n\n");
    if let Some(ref focus) = s.context.current_focus {
        md.push_str(&format!("- **当前焦点**: {}\n", scrub_secrets(focus)));
    }
    md.push_str(&format!(
        "- **累计工具调用**: {} 次{}\n",
        s.context.tool_call_count,
        s.context
            .last_tool_call
            .as_deref()
            .map(|lt| format!("（最近一次: `{}`）", scrub_secrets(lt)))
            .unwrap_or_default()
    ));
    if !s.context.steps.is_empty() {
        md.push('\n');
        for step in &s.context.steps {
            let mark = match step.status.as_str() {
                "done" | "completed" => "[x]",
                "in_progress" => "[-]",
                _ => "[ ]",
            };
            md.push_str(&format!("- {} {}\n", mark, scrub_secrets(&step.title)));
        }
    }
    md.push('\n');

    if !s.context.modified_files.is_empty() {
        md.push_str(&format!(
            "## 4. 已改动文件 ({})\n\n",
            s.context.modified_files.len()
        ));
        for f in &s.context.modified_files {
            md.push_str(&format!("- `{}`\n", f));
        }
        md.push('\n');
    }

    if let Some(ref conc) = s.context.last_agent_conclusion {
        if !conc.trim().is_empty() {
            md.push_str("## 5. 上一 Agent 最新结论\n\n");
            md.push_str(&format!("> {}\n\n", scrub_secrets(conc)));
        }
    }

    md.push_str("---\n");
    md.push_str("请基于以上上下文与改动文件直接接力推进，无需重复已勾选完成的步骤。\n");
    md
}

/// Generates a unified, secret-scrubbed, zero-emoji Multi-Session Handoff Card combining
/// multiple sessions across agents/workspaces, including file collision advisories and live Git status (v0.4 M1).
pub fn export_multi_session_handoff_markdown(
    sessions: &[SessionRecord],
    collisions: &[FileCollision],
    git_diffs: &[(String, GitDiffSnapshot)],
) -> String {
    let mut md = String::with_capacity(2048);

    let mut projects: BTreeSet<&str> = BTreeSet::new();
    let mut agents: BTreeSet<&str> = BTreeSet::new();
    let mut branches: BTreeSet<&str> = BTreeSet::new();
    for s in sessions {
        projects.insert(s.project_name.as_str());
        agents.insert(s.agent.display_name());
        if let Some(ref b) = s.git_branch {
            if !b.trim().is_empty() {
                branches.insert(b.trim());
            }
        }
    }

    let proj_list = projects.into_iter().collect::<Vec<_>>().join(" / ");
    md.push_str(&format!(
        "# TrackA 跨会话合并接力卡片 — {}\n\n",
        if proj_list.is_empty() {
            "多会话综合"
        } else {
            &proj_list
        }
    ));
    md.push_str(&format!(
        "- **合并会话数**: {} 个（来源 Agent: {}）\n",
        sessions.len(),
        agents.into_iter().collect::<Vec<_>>().join(" + ")
    ));
    if !branches.is_empty() {
        md.push_str(&format!(
            "- **涉及分支**: `{}`\n",
            branches.into_iter().collect::<Vec<_>>().join("`, `")
        ));
    }
    if !git_diffs.is_empty() {
        for (proj, gd) in git_diffs {
            md.push_str(&format!(
                "- **工作区实时 Git ({})**: {} 个变更文件 (`+{}` / `-{}`)\n",
                proj,
                gd.files.len(),
                gd.total_insertions,
                gd.total_deletions
            ));
        }
    }
    md.push('\n');

    if !collisions.is_empty() {
        md.push_str("## 1. 跨会话文件碰撞预警\n\n");
        for c in collisions {
            let owners: Vec<String> = c
                .sessions
                .iter()
                .map(|r| format!("{} ({})", scrub_secrets(&r.title), r.agent.display_name()))
                .collect();
            md.push_str(&format!(
                "- `{}` — 同时被 {} 修改，接手前请核对冲突\n",
                c.rel_path,
                owners.join(" / ")
            ));
        }
        md.push('\n');
    }

    md.push_str("## 2. 各会话进展与结论\n\n");
    let mut merged_files: Vec<String> = Vec::new();
    let mut seen_files: HashSet<String> = HashSet::new();

    for (idx, s) in sessions.iter().enumerate() {
        let title = s
            .session_title
            .as_deref()
            .filter(|t| !t.trim().is_empty())
            .or(s.context.goal.as_deref())
            .unwrap_or(&s.project_name);
        let status_cn = match s.status {
            SessionStatus::WaitingApproval => "待审批",
            SessionStatus::WaitingInput => "待回复",
            SessionStatus::Running => "进行中",
            SessionStatus::Completed => "已完成",
            SessionStatus::Error => "执行异常",
            SessionStatus::Stalled => "疑似卡死",
            SessionStatus::Idle => "待命",
            SessionStatus::Archived => "已归档",
        };
        md.push_str(&format!(
            "### {}. [{} · {}] {}\n\n",
            idx + 1,
            s.agent.display_name(),
            status_cn,
            scrub_secrets(title.trim())
        ));
        if let Some(ref anchor) = s.memory_anchor {
            md.push_str(&format!("- **意图**: {}\n", scrub_secrets(&anchor.intent)));
            md.push_str(&format!("- **进展**: {}\n", scrub_secrets(&anchor.progress)));
            md.push_str(&format!(
                "- **下一步**: {}\n",
                scrub_secrets(&anchor.next_action)
            ));
        } else {
            if let Some(ref g) = s.context.goal {
                if !g.trim().is_empty() {
                    md.push_str(&format!("- **目标**: {}\n", scrub_secrets(g.trim())));
                }
            }
            if let Some(ref conc) = s.context.last_agent_conclusion {
                if !conc.trim().is_empty() {
                    md.push_str(&format!("- **最新结论**: {}\n", scrub_secrets(conc.trim())));
                }
            }
        }
        if let Some(ref reason) = s.status_reason {
            if !reason.trim().is_empty() {
                md.push_str(&format!("- **当前卡点**: {}\n", scrub_secrets(reason.trim())));
            }
        }
        if let Some(ref note) = s.context.user_note {
            if !note.trim().is_empty() {
                md.push_str(&format!("- **开发者备忘**: {}\n", scrub_secrets(note.trim())));
            }
        }
        if !s.context.steps.is_empty() {
            for st in s.context.steps.iter().take(6) {
                let mark = match st.status.as_str() {
                    "done" | "completed" => "[x]",
                    "in_progress" => "[-]",
                    _ => "[ ]",
                };
                md.push_str(&format!("  - {} {}\n", mark, scrub_secrets(&st.title)));
            }
        }
        md.push('\n');

        for f in &s.context.modified_files {
            let norm = f.trim().replace('\\', "/");
            let key = norm.to_lowercase();
            if !norm.is_empty() && seen_files.insert(key) {
                merged_files.push(norm);
            }
        }
    }

    if !merged_files.is_empty() {
        md.push_str(&format!("## 3. 去重改动文件汇总 ({})\n\n", merged_files.len()));
        for f in merged_files.iter().take(32) {
            md.push_str(&format!("- `{}`\n", f));
        }
        if merged_files.len() > 32 {
            md.push_str(&format!("- ...其余 {} 个文件已省略\n", merged_files.len() - 32));
        }
        md.push('\n');
    }

    md.push_str("---\n");
    md.push_str("请基于以上多会话合并态势与改动文件直接接力推进，先核对碰撞文件，无需重复已完成步骤。\n");
    md
}
