use crate::storage::{SessionStore, StorageError};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use tracka_adapters::AgentAdapter;
use tracka_protocol::{AgentKind, ApprovalConfidence, GoalSource, SessionStatus};

pub const STALL_THRESHOLD_MS: i64 = 5 * 60 * 1000; // 5 minutes
pub const SUSPECTED_WAIT_THRESHOLD_MS: i64 = 12 * 1000; // 12s without children on non-explicit agents

#[derive(Debug, Default, Clone)]
pub struct ProcessSnapshot {
    pub snapshot_valid: bool,
    /// Map of `pid -> (ppid, lowercase_exe_name)`
    pub processes: HashMap<u32, (u32, String)>,
}

impl ProcessSnapshot {
    pub fn is_alive(&self, pid: u32) -> bool {
        self.processes.contains_key(&pid)
    }

    /// Resolves persistent `agent_pid` (skipping transient `cmd.exe`/`sh` wrappers) and GUI `host_app`
    /// asynchronously on the daemon side from `parent_pid`.
    pub fn resolve_ancestors_from_ppid(&self, start_ppid: u32) -> (Option<u32>, Option<String>) {
        let mut agent_pid = None;
        let mut host_app = None;
        let mut cur = start_ppid;

        for _ in 0..10 {
            if cur == 0 {
                break;
            }
            let Some((next_ppid, exe_lower)) = self.processes.get(&cur) else {
                // If start_ppid is not in snapshot, fall back to start_ppid if non-zero
                break;
            };
            let is_wrapper = matches!(
                exe_lower.as_str(),
                "tracka-hook.exe" | "cmd.exe" | "conhost.exe" | "sh.exe" | "bash.exe" | "sh" | "bash"
            );
            if agent_pid.is_none() && !is_wrapper {
                agent_pid = Some(cur);
            }
            let is_gui_host = matches!(
                exe_lower.as_str(),
                "windowsterminal.exe"
                    | "cursor.exe"
                    | "antigravity.exe"
                    | "code.exe"
                    | "wezterm-gui.exe"
                    | "alacritty.exe"
                    | "mintty.exe"
                    | "warp.exe"
                    | "powershell.exe"
                    | "pwsh.exe"
            );
            if is_gui_host
                && (host_app.is_none()
                    || (!exe_lower.starts_with("powershell") && !exe_lower.starts_with("pwsh")))
            {
                host_app = Some(exe_lower.clone());
            }
            if *next_ppid == 0 || *next_ppid == cur {
                break;
            }
            cur = *next_ppid;
        }
        (agent_pid.or(Some(start_ppid)), host_app)
    }

    /// Checks whether `root_pid` currently has any descendant worker process running
    /// (e.g. `cargo.exe`, `rustc.exe`, `node.exe`, `pytest.exe`, `powershell.exe`, `git.exe`).
    pub fn has_active_descendant(&self, root_pid: u32) -> bool {
        let mut children_map: HashMap<u32, Vec<u32>> = HashMap::new();
        for (&pid, &(ppid, _)) in &self.processes {
            if pid != ppid && ppid != 0 {
                children_map.entry(ppid).or_default().push(pid);
            }
        }

        let mut visited = HashSet::new();
        let mut stack = Vec::new();
        if let Some(direct) = children_map.get(&root_pid) {
            stack.extend(direct.iter().copied());
        }

        while let Some(cid) = stack.pop() {
            if !visited.insert(cid) {
                continue;
            }
            if let Some((_, exe_lower)) = self.processes.get(&cid) {
                // Ignore idle console host wrappers; count actual shell/build/tool processes
                if exe_lower != "conhost.exe" && exe_lower != "tracka-hook.exe" {
                    return true;
                }
            }
            if let Some(grandchildren) = children_map.get(&cid) {
                stack.extend(grandchildren.iter().copied());
            }
        }
        false
    }
}

pub trait ProcessInspector: Send + Sync {
    fn capture_snapshot(&self) -> ProcessSnapshot;
}

#[derive(Debug, Default)]
pub struct OsProcessInspector;

impl ProcessInspector for OsProcessInspector {
    fn capture_snapshot(&self) -> ProcessSnapshot {
        capture_os_processes()
    }
}

#[cfg(windows)]
fn capture_os_processes() -> ProcessSnapshot {
    use std::mem;

    type Handle = *mut core::ffi::c_void;
    const INVALID_HANDLE_VALUE: Handle = -1isize as Handle;
    const TH32CS_SNAPPROCESS: u32 = 0x00000002;
    const MAX_PATH: usize = 260;

    #[repr(C)]
    struct ProcessEntry32W {
        dw_size: u32,
        cnt_usage: u32,
        th32_process_id: u32,
        th32_default_heap_id: usize,
        th32_module_id: u32,
        cnt_threads: u32,
        th32_parent_process_id: u32,
        pc_pri_class_base: i32,
        dw_flags: u32,
        sz_exe_file: [u16; MAX_PATH],
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateToolhelp32Snapshot(dw_flags: u32, th32_process_id: u32) -> Handle;
        fn Process32FirstW(h_snapshot: Handle, lppe: *mut ProcessEntry32W) -> i32;
        fn Process32NextW(h_snapshot: Handle, lppe: *mut ProcessEntry32W) -> i32;
        fn CloseHandle(h_object: Handle) -> i32;
    }

    let mut snap_out = ProcessSnapshot::default();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE || snap.is_null() {
            return snap_out;
        }

        let mut entry: ProcessEntry32W = mem::zeroed();
        entry.dw_size = mem::size_of::<ProcessEntry32W>() as u32;

        if Process32FirstW(snap, &mut entry) != 0 {
            snap_out.snapshot_valid = true;
            loop {
                let nul_pos = entry
                    .sz_exe_file
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(MAX_PATH);
                let exe = String::from_utf16_lossy(&entry.sz_exe_file[..nul_pos]).to_ascii_lowercase();
                snap_out.processes.insert(
                    entry.th32_process_id,
                    (entry.th32_parent_process_id, exe),
                );
                if Process32NextW(snap, &mut entry) == 0 {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
    }
    snap_out
}

#[cfg(not(windows))]
fn capture_os_processes() -> ProcessSnapshot {
    let mut snap_out = ProcessSnapshot::default();
    if let Ok(entries) = std::fs::read_dir("/proc") {
        snap_out.snapshot_valid = true;
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(pid) = name.to_str().and_then(|s| s.parse::<u32>().ok()) else {
                continue;
            };
            if let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) {
                if let (Some(lp), Some(rp)) = (stat.find('('), stat.rfind(')')) {
                    let comm = stat[lp + 1..rp].to_ascii_lowercase();
                    let mut fields = stat[rp + 1..].split_whitespace();
                    let _state = fields.next();
                    if let Some(ppid) = fields.next().and_then(|s| s.parse::<u32>().ok()) {
                        snap_out.processes.insert(pid, (ppid, comm));
                    }
                }
            }
        }
    }
    snap_out
}

/// Runs one reconciliation pass over all active sessions:
/// 1. Pulls any newly appended JSONL transcript bytes.
/// 2. Converges zombie sessions whose host `agent_pid` has terminated.
/// 3. Cross-checks active child worker processes so long `cargo build` / `npm test` runs
///    stay `RUNNING` with zero false-positive approval alerts.
pub fn reconcile_active_sessions(
    store: &SessionStore,
    adapters: &HashMap<AgentKind, Box<dyn AgentAdapter>>,
    inspector: &dyn ProcessInspector,
    now_ms: i64,
) -> Result<usize, StorageError> {
    let sessions = store.list_sessions(false)?;
    if sessions.is_empty() {
        return Ok(0);
    }

    let proc_snap = inspector.capture_snapshot();
    let mut changed_count = 0usize;

    for mut rec in sessions {
        let mut dirty = false;

        // 1) Incremental JSONL transcript pull
        let mut transcript_grew = false;
        if let (Some(ref tp), Some(adapter)) = (&rec.transcript_path, adapters.get(&rec.agent)) {
            if let Ok(delta) = adapter.parse_transcript_delta(Path::new(tp), rec.transcript_offset) {
                if delta.new_offset > rec.transcript_offset {
                    rec.transcript_offset = delta.new_offset;
                    rec.last_heartbeat_at_ms = now_ms;
                    transcript_grew = true;
                    dirty = true;
                }
                if let Some(sum) = delta.summary_title {
                    if rec.context.goal_source != GoalSource::UserNote
                        && rec.context.goal.as_deref() != Some(sum.as_str())
                    {
                        rec.context.goal = Some(sum);
                        rec.context.goal_source = GoalSource::AgentSummary;
                        dirty = true;
                    }
                }
                if let Some(steps) = delta.latest_steps {
                    if rec.context.steps != steps {
                        rec.context.steps = steps;
                        dirty = true;
                    }
                }
                if let Some(conc) = delta.last_agent_conclusion {
                    if rec.context.last_agent_conclusion.as_deref() != Some(conc.as_str()) {
                        rec.context.last_agent_conclusion = Some(conc);
                        dirty = true;
                    }
                }
            }
        }

        // 2) Process liveness & child-process anti-false-positive check
        if matches!(
            rec.status,
            SessionStatus::Running
                | SessionStatus::WaitingApproval
                | SessionStatus::WaitingInput
                | SessionStatus::Stalled
        ) {
            if let Some(agent_pid) = rec.host_window.agent_pid {
                if proc_snap.snapshot_valid && !proc_snap.is_alive(agent_pid) {
                    // Host agent process terminated (e.g. Ctrl+C or closed terminal) -> eliminate zombie state!
                    rec.status = SessionStatus::Completed;
                    rec.approval_confidence = None;
                    rec.active_subagent_count = 0;
                    rec.status_reason = Some("宿主进程已退出".to_string());
                    rec.status_changed_at_ms = now_ms;
                    dirty = true;
                } else if proc_snap.has_active_descendant(agent_pid) {
                    // Active child worker (e.g. cargo build, npm test) is running!
                    rec.last_heartbeat_at_ms = now_ms;
                    if rec.status == SessionStatus::WaitingApproval
                        && rec.approval_confidence == Some(ApprovalConfidence::Suspected)
                    {
                        rec.status = SessionStatus::Running;
                        rec.approval_confidence = None;
                        rec.status_reason = None;
                        rec.status_changed_at_ms = now_ms;
                        dirty = true;
                    } else if rec.status == SessionStatus::Stalled {
                        rec.status = SessionStatus::Running;
                        rec.status_reason = None;
                        rec.status_changed_at_ms = now_ms;
                        dirty = true;
                    }
                } else if rec.status == SessionStatus::Running && !transcript_grew {
                    let idle_ms = now_ms.saturating_sub(rec.last_heartbeat_at_ms);
                    if idle_ms >= STALL_THRESHOLD_MS {
                        rec.status = SessionStatus::Stalled;
                        rec.status_reason = Some("超过 5 分钟无新事件或日志写入".to_string());
                        rec.status_changed_at_ms = now_ms;
                        dirty = true;
                    } else if rec.agent == AgentKind::Cursor
                        && idle_ms >= SUSPECTED_WAIT_THRESHOLD_MS
                    {
                        // Gentle visual-only suspected badge for agents lacking explicit PermissionRequest
                        rec.status = SessionStatus::WaitingApproval;
                        rec.approval_confidence = Some(ApprovalConfidence::Suspected);
                        rec.status_reason = Some("疑似等待确认（无活跃子进程）".to_string());
                        rec.status_changed_at_ms = now_ms;
                        dirty = true;
                    }
                }
            }
        }

        if dirty {
            store.upsert_session(&rec)?;
            changed_count += 1;
        }
    }

    Ok(changed_count)
}
