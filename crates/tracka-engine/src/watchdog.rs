use crate::storage::{SessionStore, StorageError};
use std::collections::{HashMap, HashSet};
use tracka_adapters::cleaner::is_safe_local_file_path;
use tracka_adapters::{resolve_host_readable_path, AgentAdapter};
use tracka_protocol::{
    AgentKind, ApprovalConfidence, EnvContext, GoalSource, SessionRecord, SessionStatus,
    StaleNagEvent,
};

pub const STALL_THRESHOLD_MS: i64 = 5 * 60 * 1000; // 5 minutes
pub const CHILD_SUBAGENT_SILENT_COMPLETE_MS: i64 = 30 * 60 * 1000; // 30 minutes silent -> auto-complete abandoned subagent
pub const SUSPECTED_WAIT_THRESHOLD_MS: i64 = 12 * 1000; // 12s without children on non-explicit agents
pub const NAG_APPROVAL_MS: i64 = 10 * 60 * 1000; // 10 minutes
pub const NAG_INPUT_OR_ERROR_MS: i64 = 15 * 60 * 1000; // 15 minutes
pub const NAG_COMPLETED_UNREAD_MS: i64 = 20 * 60 * 1000; // 20 minutes
/// Default inactivity window (hours) before quiet/completed unpinned sessions graduate into History/Archived.
pub const DEFAULT_ACTIVE_SESSION_TTL_HOURS: u32 = 12;
const CONFIRMED_WAIT_MIN_ARCHIVE_MS: i64 = 24 * 3_600 * 1_000;

#[derive(Debug, Default)]
pub struct ReconcileOutcome {
    pub changed_count: usize,
    pub nag_events: Vec<StaleNagEvent>,
    pub status_transitions: Vec<(SessionRecord, Option<SessionStatus>)>,
    pub updated_sessions: Vec<SessionRecord>,
}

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
        // NEVER fall back to `Some(start_ppid)` when `start_ppid` already exited (e.g. dead cmd.exe wrapper)!
        (agent_pid, host_app)
    }

    /// Returns `true` when `pid` belongs to a long-lived shared IDE language-server daemon
    /// (e.g. Antigravity's `language_server_windows_x64.exe`) that serves many conversations
    /// simultaneously and permanently owns MCP/LSP helper children.
    pub fn is_shared_daemon_process(&self, pid: u32) -> bool {
        self.processes
            .get(&pid)
            .map(|(_, exe)| is_shared_daemon_exe(exe))
            .unwrap_or(false)
    }

    /// Checks whether `root_pid` currently has any active worker descendant process running
    /// (e.g. `cargo.exe`, `rustc.exe`, `pytest.exe`, `powershell.exe`, `git.exe`),
    /// while ignoring Electron/IDE multi-process helpers (same-exe renderer/GPU children,
    /// crashpad handlers, and shared `language_server*` daemon subtrees) so idle GUI IDEs
    /// never falsely keep dead sessions `RUNNING` forever.
    pub fn has_active_descendant(&self, root_pid: u32) -> bool {
        let root_exe = self
            .processes
            .get(&root_pid)
            .map(|(_, exe)| exe.as_str())
            .unwrap_or("");
        if is_shared_daemon_exe(root_exe) {
            return false;
        }
        let root_is_gui_ide = is_gui_ide_host_exe(root_exe);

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
                // Never traverse into or count shared language-server daemons (permanent MCP/LSP trees)
                if is_shared_daemon_exe(exe_lower) {
                    continue;
                }
                let is_passive_helper = matches!(
                    exe_lower.as_str(),
                    "conhost.exe"
                        | "tracka-hook.exe"
                        | "tracka-hook"
                        | "crashpad_handler.exe"
                        | "crashpad_handler"
                        | "chrome_crashpad_handler"
                ) || (root_is_gui_ide
                    && (exe_lower == root_exe
                        || exe_lower.contains("helper")
                        || exe_lower == "electron.exe"
                        || exe_lower == "electron"));
                if !is_passive_helper {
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

fn is_shared_daemon_exe(exe_lower: &str) -> bool {
    exe_lower.starts_with("language_server")
        || exe_lower.contains("language-server")
        || exe_lower.starts_with("cursor-agent-host")
}

fn is_gui_ide_host_exe(exe_lower: &str) -> bool {
    matches!(
        exe_lower,
        "cursor.exe"
            | "cursor"
            | "antigravity.exe"
            | "antigravity"
            | "code.exe"
            | "code"
            | "code - insiders.exe"
            | "code - insiders"
            | "windsurf.exe"
            | "windsurf"
            | "zed.exe"
            | "zed"
            | "electron.exe"
            | "electron"
    )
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

#[cfg(target_os = "macos")]
fn capture_os_processes() -> ProcessSnapshot {
    use std::ffi::{c_int, c_void};
    use std::mem;

    const PROC_PIDTBSDINFO: c_int = 3;

    #[repr(C)]
    struct ProcBsdInfo {
        pbi_flags: u32,
        pbi_status: u32,
        pbi_xstatus: u32,
        pbi_pid: u32,
        pbi_ppid: u32,
        pbi_uid: u32,
        pbi_gid: u32,
        pbi_ruid: u32,
        pbi_rgid: u32,
        pbi_svuid: u32,
        pbi_svgid: u32,
        rfu_1: u32,
        pbi_comm: [u8; 16],
        pbi_name: [u8; 32],
        pbi_nfiles: u32,
        pbi_pgid: u32,
        pbi_pjobc: u32,
        e_tdev: u32,
        e_tpgid: u32,
        pbi_nice: i32,
        pbi_start_tvsec: u64,
        pbi_start_tvusec: u64,
    }

    #[link(name = "proc")]
    extern "C" {
        fn proc_listallpids(buffer: *mut c_void, buffersize: c_int) -> c_int;
        fn proc_pidinfo(
            pid: c_int,
            flavor: c_int,
            arg: u64,
            buffer: *mut c_void,
            buffersize: c_int,
        ) -> c_int;
    }

    let mut snap_out = ProcessSnapshot::default();
    let est_count = unsafe { proc_listallpids(std::ptr::null_mut(), 0) };
    if est_count <= 0 {
        return snap_out;
    }
    let cap = ((est_count as usize) + 64).min(16_384);
    let mut pids = vec![0i32; cap];
    let bytes_written = unsafe {
        proc_listallpids(
            pids.as_mut_ptr() as *mut c_void,
            (pids.len() * mem::size_of::<i32>()) as c_int,
        )
    };
    if bytes_written <= 0 {
        return snap_out;
    }
    let pid_count = (bytes_written as usize) / mem::size_of::<i32>();
    snap_out.snapshot_valid = true;

    for &pid in &pids[..pid_count.min(pids.len())] {
        if pid <= 0 {
            continue;
        }
        let mut info: ProcBsdInfo = unsafe { mem::zeroed() };
        let rc = unsafe {
            proc_pidinfo(
                pid,
                PROC_PIDTBSDINFO,
                0,
                &mut info as *mut ProcBsdInfo as *mut c_void,
                mem::size_of::<ProcBsdInfo>() as c_int,
            )
        };
        if rc <= 0 {
            continue;
        }
        let raw_name: &[u8] = if info.pbi_name[0] != 0 {
            &info.pbi_name
        } else {
            &info.pbi_comm
        };
        let nul = raw_name.iter().position(|&b| b == 0).unwrap_or(raw_name.len());
        let base = String::from_utf8_lossy(&raw_name[..nul]).to_ascii_lowercase();
        if !base.is_empty() {
            snap_out.processes.insert(pid as u32, (info.pbi_ppid, base));
        }
    }
    snap_out
}

#[cfg(all(unix, not(target_os = "macos")))]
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

#[cfg(not(any(windows, unix)))]
fn capture_os_processes() -> ProcessSnapshot {
    ProcessSnapshot::default()
}

/// Automatically archives quiet, unpinned top-level sessions that have seen no activity for at least
/// `ttl_hours` hours so old conversations (e.g. 24h–48h+ ago) do not clutter the live Active radar.
/// - `ttl_hours == 0` disables automatic archiving.
/// - Pinned sessions and actively `Running` sessions are NEVER auto-archived.
/// - Confirmed `WaitingApproval` / `WaitingInput` sessions get at least 24h before graduating.
/// - Resuming an archived session later automatically unarchives it on the next hook (`fsm.rs`).
pub fn auto_archive_inactive_sessions(
    store: &SessionStore,
    ttl_hours: u32,
    now_ms: i64,
) -> Result<usize, StorageError> {
    if ttl_hours == 0 {
        return Ok(0);
    }
    let ttl_ms = (ttl_hours as i64).saturating_mul(3_600_000);
    let confirmed_wait_ttl_ms = ttl_ms.max(CONFIRMED_WAIT_MIN_ARCHIVE_MS);
    let sessions = store.list_sessions(false)?;
    let mut archived_count = 0usize;

    for rec in sessions {
        if rec.flags.archived || rec.flags.pinned {
            continue;
        }
        // If a child subagent's parent is already archived, retire the child immediately as well.
        if let Some(ref parent_id) = rec.parent_session_id {
            if store.is_ancestor_archived(parent_id).unwrap_or(false) {
                store.archive_session(&rec.session_id)?;
                archived_count += 1;
                continue;
            }
        }
        if rec.status == SessionStatus::Running {
            continue;
        }
        let last_active_ms = rec.last_heartbeat_at_ms.max(rec.status_changed_at_ms);
        let inactive_ms = now_ms.saturating_sub(last_active_ms);
        let threshold_ms = match rec.status {
            SessionStatus::Completed
            | SessionStatus::Idle
            | SessionStatus::Stalled
            | SessionStatus::Error => ttl_ms,
            SessionStatus::WaitingApproval
                if rec.approval_confidence != Some(ApprovalConfidence::Confirmed) =>
            {
                ttl_ms
            }
            SessionStatus::WaitingApproval | SessionStatus::WaitingInput => confirmed_wait_ttl_ms,
            SessionStatus::Running | SessionStatus::Archived => continue,
        };
        if inactive_ms >= threshold_ms {
            store.archive_session(&rec.session_id)?;
            archived_count += 1;
        }
    }

    Ok(archived_count)
}

/// Runs one reconciliation pass over all active sessions using the default inactivity TTL (`12h`).
pub fn reconcile_active_sessions(
    store: &SessionStore,
    adapters: &HashMap<AgentKind, Box<dyn AgentAdapter>>,
    inspector: &dyn ProcessInspector,
    now_ms: i64,
) -> Result<ReconcileOutcome, StorageError> {
    reconcile_active_sessions_with_ttl(
        store,
        adapters,
        inspector,
        now_ms,
        DEFAULT_ACTIVE_SESSION_TTL_HOURS,
    )
}

/// Runs one reconciliation pass over all active sessions:
/// 1. Pulls any newly appended JSONL transcript bytes.
/// 2. Converges zombie sessions whose host `agent_pid` has terminated.
/// 3. Cross-checks active child worker processes so long `cargo build` / `npm test` runs
///    stay `RUNNING` with zero false-positive approval alerts.
/// 4. Graduates long-inactive unpinned sessions (`>= active_ttl_hours`) cleanly into History/Archived.
pub fn reconcile_active_sessions_with_ttl(
    store: &SessionStore,
    adapters: &HashMap<AgentKind, Box<dyn AgentAdapter>>,
    inspector: &dyn ProcessInspector,
    now_ms: i64,
    active_ttl_hours: u32,
) -> Result<ReconcileOutcome, StorageError> {
    let mut sessions = store.list_sessions(false)?;
    if sessions.is_empty() {
        return Ok(ReconcileOutcome::default());
    }
    // Capture parent statuses once so abandoned child subagents can converge cleanly when parent finished
    let parent_statuses: HashMap<String, (SessionStatus, bool)> = sessions
        .iter()
        .filter(|s| s.parent_session_id.is_none())
        .map(|s| (s.session_id.clone(), (s.status, s.flags.archived)))
        .collect();
    // Reconcile child subagents BEFORE root parent sessions so active subagents refresh their
    // parent's heartbeat in the same tick and a pinned parent never gets a false 1-tick STALLED.
    sessions.sort_by_key(|s| if s.parent_session_id.is_some() { 0u8 } else { 1u8 });

    let proc_snap = inspector.capture_snapshot();
    let mut outcome = ReconcileOutcome::default();
    let mut parent_heartbeats: HashMap<String, i64> = HashMap::new();

    for mut rec in sessions {
        let prev_status = rec.status;
        let mut dirty = false;
        if let Some(&child_hb) = parent_heartbeats.get(&rec.session_id) {
            if child_hb > rec.last_heartbeat_at_ms {
                rec.last_heartbeat_at_ms = child_hb;
            }
        }

        // 1) Incremental JSONL transcript pull (resolving WSL Linux paths to \\wsl.localhost\...)
        let mut transcript_grew = false;
        if let (Some(ref tp), Some(adapter)) = (&rec.transcript_path, adapters.get(&rec.agent)) {
            let host_tp = resolve_host_readable_path(tp, &rec.environment);
            if is_safe_local_file_path(&host_tp, &rec.environment) {
                if let Ok(delta) = adapter.parse_transcript_delta(&host_tp, rec.transcript_offset) {
                    if delta.new_offset > rec.transcript_offset {
                        rec.transcript_offset = delta.new_offset;
                        rec.last_heartbeat_at_ms = now_ms;
                        transcript_grew = true;
                        dirty = true;
                    }
                    if let Some(sum) = delta.summary_title {
                        if rec.session_title.as_deref() != Some(sum.as_str()) {
                            rec.session_title = Some(sum.clone());
                            dirty = true;
                        }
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
                    if let Some(focus) = delta.current_focus {
                        if rec.context.current_focus.as_deref() != Some(focus.as_str()) {
                            rec.context.current_focus = Some(focus);
                            dirty = true;
                        }
                    }
                    if let Some(gb) = delta.git_branch {
                        if rec.git_branch.is_none() {
                            rec.git_branch = Some(gb);
                            dirty = true;
                        }
                    }
                    if let Some(conc) = delta.last_agent_conclusion {
                        if rec.context.last_agent_conclusion.as_deref() != Some(conc.as_str()) {
                            rec.context.last_agent_conclusion = Some(conc);
                            dirty = true;
                        }
                    }
                    if let Some(m) = delta.latest_model {
                        if rec.model_name.is_none() {
                            rec.model_name = Some(m);
                            dirty = true;
                        }
                    }
                    if !delta.token_turns.is_empty() {
                        if let Ok((ctx_w, tot_w)) = store.record_token_turns(
                            &rec.session_id,
                            &rec.agent,
                            &rec.environment,
                            &rec.project_name,
                            rec.workspace_path.as_deref(),
                            rec.model_name.as_deref(),
                            &delta.token_turns,
                            now_ms,
                        ) {
                            if rec.latest_context_tokens != ctx_w
                                || rec.total_session_tokens != tot_w
                            {
                                rec.latest_context_tokens = ctx_w;
                                rec.total_session_tokens = tot_w;
                                dirty = true;
                            }
                        }
                    }
                    // Detect pending `ask_question` from Antigravity transcript.jsonl while user hasn't answered yet
                    if let Some(q) = delta.pending_question {
                        if rec.status == SessionStatus::Running {
                            rec.status = SessionStatus::WaitingInput;
                            rec.approval_confidence = Some(ApprovalConfidence::Confirmed);
                            rec.status_reason = Some(q);
                            rec.status_changed_at_ms = now_ms;
                            rec.flags.unread = rec.parent_session_id.is_none();
                            rec.nag_sent = false;
                            dirty = true;
                        }
                    }
                }
            }
        }

        if transcript_grew {
            if (rec.status == SessionStatus::WaitingApproval
                && rec.approval_confidence == Some(ApprovalConfidence::Suspected))
                || rec.status == SessionStatus::Stalled
            {
                rec.status = SessionStatus::Running;
                rec.approval_confidence = None;
                rec.risk_level = None;
                rec.status_reason = None;
                rec.status_changed_at_ms = now_ms;
                dirty = true;
            }
        }

        if transcript_grew || rec.status == SessionStatus::Running {
            if let Some(ref parent_id) = rec.parent_session_id {
                let _ = store.refresh_parent_heartbeat_from_child(parent_id, now_ms);
                parent_heartbeats.insert(parent_id.clone(), now_ms);
            }
        }

        // 1b) Resolve or refresh authoritative native session name from host agent metadata store
        if rec.parent_session_id.is_none()
            && (rec.session_title.is_none() || transcript_grew || (now_ms / 5_000) % 6 == 0)
        {
            if crate::fsm::heal_cursor_workspace_from_molten(&mut rec) {
                dirty = true;
            }
            if let Some(native_title) = crate::session_title::resolve_native_session_title(&rec) {
                if rec.session_title.as_deref() != Some(native_title.as_str()) {
                    rec.session_title = Some(native_title.clone());
                    rec.host_window.session_title_hint = Some(native_title);
                    dirty = true;
                } else if rec.host_window.session_title_hint.as_deref() != Some(native_title.as_str()) {
                    rec.host_window.session_title_hint = Some(native_title);
                    dirty = true;
                }
            }
        }

        // 2) Process liveness & child-process anti-false-positive check
        // Note: `Idle` sessions (newly opened empty CLI prompt) are NEVER marked Stalled!
        // Note: WSL sessions do not share Windows host PIDs, so skip Windows PID liveness kill for WSL.
        if matches!(
            rec.status,
            SessionStatus::Running
                | SessionStatus::WaitingApproval
                | SessionStatus::WaitingInput
                | SessionStatus::Stalled
        ) {
            let is_wsl = matches!(rec.environment, EnvContext::Wsl { .. });
            if !is_wsl {
                if let Some(agent_pid) = rec.host_window.agent_pid {
                    if proc_snap.snapshot_valid && !proc_snap.is_alive(agent_pid) {
                        if crate::engine::is_genuine_empty_pid_ghost(&rec) {
                            rec.status = SessionStatus::Archived;
                            rec.flags.archived = true;
                            rec.flags.unread = false;
                        } else {
                            rec.status = SessionStatus::Completed;
                            rec.status_reason = Some("宿主进程已退出".to_string());
                        }
                        rec.approval_confidence = None;
                        rec.risk_level = None;
                        rec.active_subagent_count = 0;
                        rec.status_changed_at_ms = now_ms;
                        dirty = true;
                    } else if rec.parent_session_id.is_none()
                        && proc_snap.has_active_descendant(agent_pid)
                    {
                        rec.last_heartbeat_at_ms = now_ms;
                        if rec.status == SessionStatus::WaitingApproval
                            && rec.approval_confidence == Some(ApprovalConfidence::Suspected)
                        {
                            rec.status = SessionStatus::Running;
                            rec.approval_confidence = None;
                            rec.risk_level = None;
                            rec.status_reason = None;
                            rec.status_changed_at_ms = now_ms;
                            dirty = true;
                        } else if rec.status == SessionStatus::Stalled {
                            rec.status = SessionStatus::Running;
                            rec.status_reason = None;
                            rec.status_changed_at_ms = now_ms;
                            dirty = true;
                        }
                    } else if (rec.status == SessionStatus::Running
                        || (rec.status == SessionStatus::WaitingApproval
                            && rec.approval_confidence == Some(ApprovalConfidence::Suspected)))
                        && !transcript_grew
                    {
                        let idle_ms = now_ms.saturating_sub(rec.last_heartbeat_at_ms);
                        if idle_ms >= STALL_THRESHOLD_MS {
                            let parent_finished = rec.parent_session_id.as_deref().is_some_and(|pid| {
                                parent_statuses
                                    .get(pid)
                                    .map(|(st, arch)| {
                                        *arch
                                            || matches!(
                                                st,
                                                SessionStatus::Completed | SessionStatus::Archived
                                            )
                                    })
                                    .unwrap_or(true)
                            });
                            if rec.parent_session_id.is_some()
                                && (parent_finished || idle_ms >= CHILD_SUBAGENT_SILENT_COMPLETE_MS)
                            {
                                rec.status = SessionStatus::Completed;
                                rec.status_reason = Some("子会话已静默结束".to_string());
                            } else {
                                rec.status = SessionStatus::Stalled;
                                rec.status_reason =
                                    Some("超过 5 分钟无新事件或日志写入".to_string());
                            }
                            rec.approval_confidence = None;
                            rec.risk_level = None;
                            rec.status_changed_at_ms = now_ms;
                            dirty = true;
                        } else if rec.status == SessionStatus::Running
                            && rec.parent_session_id.is_none()
                            && matches!(rec.agent, AgentKind::Cursor | AgentKind::Antigravity)
                            && idle_ms >= SUSPECTED_WAIT_THRESHOLD_MS
                        {
                            rec.status = SessionStatus::WaitingApproval;
                            rec.approval_confidence = Some(ApprovalConfidence::Suspected);
                            rec.status_reason = Some("疑似等待确认（无活跃子进程）".to_string());
                            rec.status_changed_at_ms = now_ms;
                            dirty = true;
                        }
                    }
                } else if (rec.status == SessionStatus::Running
                    || (rec.status == SessionStatus::WaitingApproval
                        && rec.approval_confidence == Some(ApprovalConfidence::Suspected)))
                    && !transcript_grew
                {
                    // BH-05: Even when `agent_pid` could not be resolved (e.g. wrapper exited early),
                    // still enforce 5-minute STALLED detection and Cursor/Antigravity suspected wait!
                    let idle_ms = now_ms.saturating_sub(rec.last_heartbeat_at_ms);
                    if idle_ms >= STALL_THRESHOLD_MS {
                        let parent_finished = rec.parent_session_id.as_deref().is_some_and(|pid| {
                            parent_statuses
                                .get(pid)
                                .map(|(st, arch)| {
                                    *arch
                                        || matches!(
                                            st,
                                            SessionStatus::Completed | SessionStatus::Archived
                                        )
                                })
                                .unwrap_or(true)
                        });
                        if rec.parent_session_id.is_some()
                            && (parent_finished || idle_ms >= CHILD_SUBAGENT_SILENT_COMPLETE_MS)
                        {
                            rec.status = SessionStatus::Completed;
                            rec.status_reason = Some("子会话已静默结束".to_string());
                        } else {
                            rec.status = SessionStatus::Stalled;
                            rec.status_reason = Some("超过 5 分钟无新事件或日志写入".to_string());
                        }
                        rec.approval_confidence = None;
                        rec.risk_level = None;
                        rec.status_changed_at_ms = now_ms;
                        dirty = true;
                    } else if rec.status == SessionStatus::Running
                        && rec.parent_session_id.is_none()
                        && matches!(rec.agent, AgentKind::Cursor | AgentKind::Antigravity)
                        && idle_ms >= SUSPECTED_WAIT_THRESHOLD_MS
                    {
                        rec.status = SessionStatus::WaitingApproval;
                        rec.approval_confidence = Some(ApprovalConfidence::Suspected);
                        rec.status_reason = Some("疑似等待确认".to_string());
                        rec.status_changed_at_ms = now_ms;
                        dirty = true;
                    }
                }
            } else if rec.status == SessionStatus::Running && !transcript_grew {
                let idle_ms = now_ms.saturating_sub(rec.last_heartbeat_at_ms);
                if idle_ms >= STALL_THRESHOLD_MS {
                    rec.status = SessionStatus::Stalled;
                    rec.status_reason = Some("WSL 会话超过 5 分钟无新事件或日志写入".to_string());
                    rec.status_changed_at_ms = now_ms;
                    dirty = true;
                }
            }
        }

        // 3) PRD §5 Stale Nag Scheduler (fires at most once per waiting/unread state until reset)
        // Skip child subagents so parallel workers never spam nag alerts.
        if !rec.nag_sent && !rec.flags.muted && rec.parent_session_id.is_none() {
            let waited_ms = now_ms.saturating_sub(rec.status_changed_at_ms);
            let threshold_opt = match rec.status {
                SessionStatus::WaitingApproval
                    if rec.approval_confidence == Some(ApprovalConfidence::Confirmed) =>
                {
                    Some(NAG_APPROVAL_MS)
                }
                SessionStatus::WaitingInput | SessionStatus::Error => Some(NAG_INPUT_OR_ERROR_MS),
                SessionStatus::Completed if rec.flags.unread => Some(NAG_COMPLETED_UNREAD_MS),
                _ => None,
            };
            if let Some(threshold) = threshold_opt {
                if waited_ms >= threshold {
                    rec.nag_sent = true;
                    dirty = true;
                    outcome.nag_events.push(StaleNagEvent {
                        session_id: rec.session_id.clone(),
                        project_name: rec.project_name.clone(),
                        agent: rec.agent.clone(),
                        status: rec.status,
                        risk_level: rec.risk_level,
                        status_reason: rec.status_reason.clone(),
                        waited_ms,
                    });
                }
            }
        }

        if dirty {
            store.upsert_session(&rec)?;
            outcome.changed_count += 1;
            outcome.updated_sessions.push(rec.clone());
            if rec.status != prev_status {
                outcome
                    .status_transitions
                    .push((rec, Some(prev_status)));
            }
        }
    }

    let auto_archived = auto_archive_inactive_sessions(store, active_ttl_hours, now_ms)?;
    outcome.changed_count += auto_archived;

    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tracka_protocol::{ContextSnapshot, HostWindowRef, SessionFlags};

    struct StaticProcessInspector(ProcessSnapshot);

    impl ProcessInspector for StaticProcessInspector {
        fn capture_snapshot(&self) -> ProcessSnapshot {
            self.0.clone()
        }
    }

    #[test]
    fn shared_daemon_and_electron_helpers_never_falsely_keep_sessions_alive() {
        let mut snap = ProcessSnapshot {
            snapshot_valid: true,
            processes: HashMap::new(),
        };
        // Antigravity shared language_server daemon with permanent MCP child
        snap.processes
            .insert(34268, (1000, "language_server_windows_x64.exe".to_string()));
        snap.processes.insert(34299, (34268, "node.exe".to_string()));
        assert!(snap.is_shared_daemon_process(34268));
        assert!(
            !snap.has_active_descendant(34268),
            "Shared language_server daemon MUST NOT keep idle sessions alive!"
        );

        // Cursor GUI process with only passive Electron helpers -> false
        snap.processes.insert(4000, (1000, "cursor.exe".to_string()));
        snap.processes.insert(4001, (4000, "cursor.exe".to_string()));
        snap.processes
            .insert(4002, (4000, "crashpad_handler.exe".to_string()));
        snap.processes
            .insert(4003, (4000, "language_server.exe".to_string()));
        snap.processes.insert(4004, (4003, "node.exe".to_string()));
        assert!(
            !snap.has_active_descendant(4000),
            "Idle Cursor with only Electron/crashpad/LSP helpers must NOT report active worker!"
        );

        // Cursor GUI process spawning a genuine cargo build worker -> true
        snap.processes.insert(4010, (4000, "cargo.exe".to_string()));
        assert!(
            snap.has_active_descendant(4000),
            "Real cargo.exe worker under Cursor MUST still prevent false stalls!"
        );
    }

    #[test]
    fn abandoned_child_subagent_converges_and_auto_archives_with_ttl() {
        let dir = std::env::temp_dir().join(format!("tracka_wd_subagent_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let store = SessionStore::open(&dir.join("tracka.db")).unwrap();

        let t0 = 1_797_000_000_000i64;
        let parent = SessionRecord {
            session_id: "antigravity:parent-yws".to_string(),
            parent_session_id: None,
            active_subagent_count: 1,
            agent: AgentKind::Antigravity,
            environment: EnvContext::WindowsNative,
            project_name: "yowo".to_string(),
            session_title: Some("YWS".to_string()),
            disambiguation_index: 0,
            workspace_path: None,
            git_branch: None,
            model_name: None,
            status: SessionStatus::Completed,
            approval_confidence: None,
            risk_level: None,
            status_reason: None,
            host_window: HostWindowRef {
                agent_pid: Some(34268),
                ..HostWindowRef::default()
            },
            transcript_path: None,
            transcript_offset: 0,
            latest_context_tokens: 0,
            total_session_tokens: 0,
            memory_anchor: None,
            context: ContextSnapshot::default(),
            flags: SessionFlags::default(),
            nag_sent: false,
            created_at_ms: t0,
            turn_started_at_ms: Some(t0),
            status_changed_at_ms: t0 + 10_000,
            last_heartbeat_at_ms: t0 + 10_000,
        };
        let mut child = parent.clone();
        child.session_id = "antigravity:child-zombie".to_string();
        child.parent_session_id = Some(parent.session_id.clone());
        child.active_subagent_count = 0;
        child.status = SessionStatus::Running;
        child.session_title = None;
        store.upsert_session(&parent).unwrap();
        store.upsert_session(&child).unwrap();

        let mut snap = ProcessSnapshot {
            snapshot_valid: true,
            processes: HashMap::new(),
        };
        snap.processes
            .insert(34268, (1000, "language_server_windows_x64.exe".to_string()));
        snap.processes.insert(34299, (34268, "node.exe".to_string()));
        let inspector = StaticProcessInspector(snap);
        let adapters = HashMap::new();

        // 10 minutes later: zombie child whose parent is Completed MUST converge to Completed
        reconcile_active_sessions_with_ttl(&store, &adapters, &inspector, t0 + 600_000, 12).unwrap();
        let c1 = store.get_session(&child.session_id).unwrap().unwrap();
        assert_eq!(c1.status, SessionStatus::Completed);
        assert!(!c1.flags.archived);

        // 13 hours later (past 12h TTL): both completed child and completed parent graduate to Archived
        let archived = auto_archive_inactive_sessions(&store, 12, t0 + 13 * 3_600_000).unwrap();
        assert_eq!(archived, 2);
        assert!(store.get_session(&child.session_id).unwrap().unwrap().flags.archived);

        let _ = fs::remove_dir_all(&dir);
    }
}
