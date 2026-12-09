use tracka_adapters::cleaner::scrub_secrets;
use tracka_protocol::{EnvContext, SessionRecord, SessionStatus};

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
