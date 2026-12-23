use std::env;
use std::fs;
use std::io::{self, IsTerminal, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Shutdown, SocketAddr, TcpStream};
use std::panic;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;
use tracka_protocol::{
    enqueue_spool_envelope_in, hook_stdout_contract, is_safe_desktop_executable_path,
    is_valid_identifier, now_epoch_ms, read_launcher_config_from, read_runtime, read_runtime_from,
    tracka_data_dir, try_acquire_wake_slot_in, AgentKind, ApprovalGateDecision,
    ApprovalGateResponse, EnvContext, RawHookEnvelope, APPROVAL_GATE_PATH, INGEST_EVENTS_PATH,
};

const MAX_STDIN_BYTES: usize = 256 * 1024;
/// Cursor 3.34+ on Windows runs hooks via `Get-Content ... | & { $input | & "tracka-hook.exe" ... }`
/// inside PowerShell, which starts `tracka-hook.exe` before piping JSON bytes (~40-150ms).
/// A 400ms bounded guard wakes immediately on EOF while still preventing hangs on unclosed pipes.
const STDIN_READ_TIMEOUT_MS: u64 = 400;
/// Loopback `ECONNREFUSED` returns in <1ms when offline; generous read/write timeouts prevent
/// false offline detection (and spurious macOS auto-wake launches) during App Nap or CPU spikes.
const CONNECT_TIMEOUT_MS: u64 = 25;
const WRITE_TIMEOUT_MS: u64 = 50;
const READ_TIMEOUT_MS: u64 = 120;
const APPROVAL_GATE_READ_TIMEOUT_SECS: u64 = 58;
const AUTO_WAKE_LOCK_WINDOW_MS: i64 = 4_000;

struct CliArgs {
    agent: AgentKind,
    event: String,
    env_ctx: EnvContext,
    parent_pid: Option<u32>,
    payload_arg: Option<String>,
    chain_file: Option<PathBuf>,
    stdout_empty_json: bool,
}

#[derive(Default)]
struct AncestorInfo {
    parent_pid: Option<u32>,
    agent_pid: Option<u32>,
    host_app: Option<String>,
}

fn is_transient_wrapper(exe_lower: &str) -> bool {
    matches!(
        exe_lower,
        "tracka-hook.exe"
            | "tracka-hook"
            | "cmd.exe"
            | "conhost.exe"
            | "sh.exe"
            | "bash.exe"
            | "sh"
            | "bash"
            | "dash"
            | "zsh"
            | "fish"
            | "tcsh"
            | "ksh"
            | "login"
            | "env"
            | "wslhost.exe"
            | "wslrelay.exe"
            | "wsl.exe"
    )
}

fn is_known_gui_host(exe_lower: &str) -> bool {
    matches!(
        exe_lower,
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
            | "cursor"
            | "antigravity"
            | "windsurf"
            | "zed"
            | "code"
            | "visual studio code"
            | "visual studio code - insiders"
            | "iterm2"
            | "iterm"
            | "terminal"
            | "wezterm-gui"
            | "wezterm"
            | "alacritty"
            | "warp"
            | "ghostty"
            | "kitty"
            | "hyper"
            | "tabby"
            | "rio"
            | "cmux"
    )
}

/// Walks ONLY 4–6 direct parent hops via `OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION)` +
/// `NtQueryInformationProcess` + `QueryFullProcessImageNameW` (~0.1ms total, NO 9ms full process snapshot!).
/// Runs synchronously while `cmd.exe` / `bash.exe` wrapper is still 100% alive, eliminating BUG-2 race.
#[cfg(windows)]
fn resolve_ancestors_fast() -> AncestorInfo {
    use std::mem;

    type Handle = *mut core::ffi::c_void;
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;

    #[repr(C)]
    struct ProcessBasicInformation {
        exit_status: isize,
        peb_base_address: usize,
        affinity_mask: usize,
        base_priority: isize,
        unique_process_id: usize,
        inherited_from_unique_process_id: usize,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcess() -> Handle;
        fn OpenProcess(desired_access: u32, inherit_handle: i32, process_id: u32) -> Handle;
        fn CloseHandle(h_object: Handle) -> i32;
        fn QueryFullProcessImageNameW(
            h_process: Handle,
            dw_flags: u32,
            lp_exe_name: *mut u16,
            lpdw_size: *mut u32,
        ) -> i32;
    }

    #[link(name = "ntdll")]
    extern "system" {
        fn NtQueryInformationProcess(
            process_handle: Handle,
            process_information_class: u32,
            process_information: *mut core::ffi::c_void,
            process_information_length: u32,
            return_length: *mut u32,
        ) -> i32;
    }

    unsafe fn query_ppid(h: Handle) -> Option<u32> {
        let mut pbi: ProcessBasicInformation = mem::zeroed();
        let mut ret_len: u32 = 0;
        let status = NtQueryInformationProcess(
            h,
            0,
            &mut pbi as *mut _ as *mut core::ffi::c_void,
            mem::size_of::<ProcessBasicInformation>() as u32,
            &mut ret_len,
        );
        if status == 0 && pbi.inherited_from_unique_process_id > 0 {
            Some(pbi.inherited_from_unique_process_id as u32)
        } else {
            None
        }
    }

    unsafe fn query_exe_basename(h: Handle) -> Option<String> {
        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        if QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut len) == 0 || len == 0 {
            return None;
        }
        let full = String::from_utf16_lossy(&buf[..len as usize]);
        let base = full.rsplit(['\\', '/']).next().unwrap_or(&full);
        Some(base.to_string())
    }

    let mut info = AncestorInfo::default();
    unsafe {
        let Some(first_ppid) = query_ppid(GetCurrentProcess()) else {
            return info;
        };
        info.parent_pid = Some(first_ppid);

        let mut cur_pid = first_ppid;
        for _ in 0..8 {
            if cur_pid == 0 {
                break;
            }
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, cur_pid);
            if h.is_null() {
                break;
            }
            let exe_opt = query_exe_basename(h);
            let next_ppid = query_ppid(h);
            let _ = CloseHandle(h);

            if let Some(exe_name) = exe_opt {
                let lower = exe_name.to_ascii_lowercase();
                if info.agent_pid.is_none() && !is_transient_wrapper(&lower) {
                    info.agent_pid = Some(cur_pid);
                }
                if is_known_gui_host(&lower)
                    && (info.host_app.is_none()
                        || (!lower.starts_with("powershell") && !lower.starts_with("pwsh")))
                {
                    info.host_app = Some(exe_name);
                }
            }

            match next_ppid {
                Some(np) if np != 0 && np != cur_pid => cur_pid = np,
                _ => break,
            }
        }
    }
    info
}

#[cfg(target_os = "macos")]
fn extract_macos_app_name_from_exe_path(exe_path: &str) -> Option<String> {
    // Extracts `<AppName>` from `/Applications/<AppName>.app/Contents/MacOS/...`
    // (critical for VS Code whose binary is `Electron`, and Warp whose binary is `stable`!)
    let marker = ".app/Contents/";
    let idx = exe_path.find(marker)?;
    let before = &exe_path[..idx];
    let app_name = before.rsplit('/').next()?.trim();
    if app_name.is_empty() {
        None
    } else {
        Some(app_name.to_string())
    }
}

/// Walks ONLY 8–10 direct parent hops via macOS `libproc` (`proc_pidinfo` + `proc_pidpath`, ~0.05ms,
/// ZERO `/bin/ps` subprocess overhead!) so `tracka-hook` stays well inside the `< 5ms` budget.
#[cfg(target_os = "macos")]
fn resolve_ancestors_fast() -> AncestorInfo {
    use std::ffi::{c_int, c_void};
    use std::mem;

    const PROC_PIDTBSDINFO: c_int = 3;
    const PROC_PIDPATHINFO_MAXSIZE: usize = 4096;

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
        fn proc_pidinfo(
            pid: c_int,
            flavor: c_int,
            arg: u64,
            buffer: *mut c_void,
            buffersize: c_int,
        ) -> c_int;
        fn proc_pidpath(pid: c_int, buffer: *mut c_void, buffersize: u32) -> c_int;
    }

    let mut info = AncestorInfo::default();
    let ppid = std::os::unix::process::parent_id();
    if ppid > 0 {
        info.parent_pid = Some(ppid);
    }

    let mut cur = ppid;
    let mut path_buf = [0u8; PROC_PIDPATHINFO_MAXSIZE];
    for _ in 0..10 {
        if cur <= 1 {
            break;
        }
        let mut bsd: ProcBsdInfo = unsafe { mem::zeroed() };
        let rc = unsafe {
            proc_pidinfo(
                cur as c_int,
                PROC_PIDTBSDINFO,
                0,
                &mut bsd as *mut ProcBsdInfo as *mut c_void,
                mem::size_of::<ProcBsdInfo>() as c_int,
            )
        };
        if rc <= 0 {
            break;
        }

        let path_len = unsafe {
            proc_pidpath(
                cur as c_int,
                path_buf.as_mut_ptr() as *mut c_void,
                path_buf.len() as u32,
            )
        };
        let full_path = if path_len > 0 {
            String::from_utf8_lossy(&path_buf[..path_len as usize]).into_owned()
        } else {
            let name_bytes: &[u8] = if bsd.pbi_name[0] != 0 {
                &bsd.pbi_name
            } else {
                &bsd.pbi_comm
            };
            let nul = name_bytes.iter().position(|&b| b == 0).unwrap_or(name_bytes.len());
            String::from_utf8_lossy(&name_bytes[..nul]).into_owned()
        };

        let exe_base = full_path.rsplit('/').next().unwrap_or(&full_path);
        let exe_lower = exe_base.to_ascii_lowercase();
        if info.agent_pid.is_none() && !exe_lower.is_empty() && !is_transient_wrapper(&exe_lower) {
            info.agent_pid = Some(cur);
        }

        if info.host_app.is_none() {
            if let Some(bundle_app) = extract_macos_app_name_from_exe_path(&full_path) {
                let bundle_lower = bundle_app.to_ascii_lowercase();
                if is_known_gui_host(&bundle_lower) {
                    info.host_app = Some(bundle_app);
                }
            } else if is_known_gui_host(&exe_lower) {
                info.host_app = Some(exe_base.to_string());
            }
        }

        if bsd.pbi_ppid <= 1 || bsd.pbi_ppid == cur {
            break;
        }
        cur = bsd.pbi_ppid;
    }
    info
}

#[cfg(all(unix, not(target_os = "macos")))]
fn resolve_ancestors_fast() -> AncestorInfo {
    let mut info = AncestorInfo::default();
    let mut cur = std::process::id();
    for depth in 0..8 {
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{}/stat", cur)) else {
            break;
        };
        let (Some(lp), Some(rp)) = (stat.find('('), stat.rfind(')')) else {
            break;
        };
        let comm = stat[lp + 1..rp].to_ascii_lowercase();
        let mut fields = stat[rp + 1..].split_whitespace();
        let _state = fields.next();
        let Some(ppid) = fields.next().and_then(|s| s.parse::<u32>().ok()) else {
            break;
        };
        if depth == 0 {
            info.parent_pid = Some(ppid);
        } else if info.agent_pid.is_none() && !is_transient_wrapper(&comm) {
            info.agent_pid = Some(cur);
        }
        if ppid <= 1 || ppid == cur {
            break;
        }
        cur = ppid;
    }
    info
}

#[cfg(not(any(windows, unix)))]
fn resolve_ancestors_fast() -> AncestorInfo {
    AncestorInfo::default()
}

/// Checks whether a Windows pipe has readable bytes or EOF immediately, or waits at most `STDIN_READ_TIMEOUT_MS`
/// so an unclosed inherited stdin pipe can NEVER hang the hook process!
#[cfg(windows)]
fn stdin_has_unclosed_empty_pipe() -> bool {
    type Handle = *mut core::ffi::c_void;
    const STD_INPUT_HANDLE: u32 = (-10i32) as u32;
    const FILE_TYPE_PIPE: u32 = 0x0003;

    #[link(name = "kernel32")]
    extern "system" {
        fn GetStdHandle(n_std_handle: u32) -> Handle;
        fn GetFileType(h_file: Handle) -> u32;
        fn PeekNamedPipe(
            h_named_pipe: Handle,
            lp_buffer: *mut core::ffi::c_void,
            n_buffer_size: u32,
            lp_bytes_read: *mut u32,
            lp_total_bytes_avail: *mut u32,
            lp_bytes_left_this_message: *mut u32,
        ) -> i32;
    }

    unsafe {
        let h = GetStdHandle(STD_INPUT_HANDLE);
        if h.is_null() || GetFileType(h) != FILE_TYPE_PIPE {
            return false;
        }
        let mut avail: u32 = 0;
        let ok = PeekNamedPipe(
            h,
            core::ptr::null_mut(),
            0,
            core::ptr::null_mut(),
            &mut avail,
            core::ptr::null_mut(),
        );
        // ok != 0 && avail == 0 means pipe is open with 0 bytes currently buffered (might arrive shortly or stay open).
        ok != 0 && avail == 0
    }
}

/// Checks via POSIX `poll(fd=0, POLLIN, 0)` whether an inherited Unix stdin pipe is currently empty
/// (returns `true` -> bounded 15ms reader prevents hanging forever on unclosed pipes).
#[cfg(unix)]
fn stdin_has_unclosed_empty_pipe() -> bool {
    const POLLIN: i16 = 0x0001;

    #[repr(C)]
    struct PollFd {
        fd: i32,
        events: i16,
        revents: i16,
    }

    extern "C" {
        fn poll(fds: *mut PollFd, nfds: u32, timeout: i32) -> i32;
    }

    let mut pfd = PollFd {
        fd: 0,
        events: POLLIN,
        revents: 0,
    };
    let rc = unsafe { poll(&mut pfd, 1, 0) };
    // rc == 0 means fd 0 is open with 0 bytes readable and no EOF/HUP yet
    rc == 0
}

#[cfg(not(any(windows, unix)))]
fn stdin_has_unclosed_empty_pipe() -> bool {
    false
}

fn read_stdin_payload() -> (serde_json::Value, bool) {
    let stdin = io::stdin();
    if stdin.is_terminal() {
        return (serde_json::Value::Null, false);
    }

    let read_blocking = || -> Option<Vec<u8>> {
        let mut buf = Vec::with_capacity(4096);
        let limit = (MAX_STDIN_BYTES + 1) as u64;
        if io::stdin().lock().take(limit).read_to_end(&mut buf).is_err() || buf.is_empty() {
            return None;
        }
        Some(buf)
    };

    let raw_opt = if stdin_has_unclosed_empty_pipe() {
        // Bounded read guard: wait up to 15ms for agent to write & close pipe; never hang forever.
        let (tx, rx) = mpsc::channel();
        let _ = thread::spawn(move || {
            let _ = tx.send(read_blocking());
        });
        rx.recv_timeout(Duration::from_millis(STDIN_READ_TIMEOUT_MS))
            .ok()
            .flatten()
    } else {
        read_blocking()
    };

    let Some(mut buf) = raw_opt else {
        return (serde_json::Value::Null, false);
    };

    let truncated = buf.len() > MAX_STDIN_BYTES;
    if truncated {
        buf.truncate(MAX_STDIN_BYTES);
    }

    // Strip optional UTF-8 BOM (PowerShell 5.1 occasionally prepends EF BB BF)
    let json_slice: &[u8] = buf.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&buf);

    if json_slice.iter().all(|b| b.is_ascii_whitespace()) {
        return (serde_json::Value::Null, false);
    }

    match serde_json::from_slice::<serde_json::Value>(json_slice) {
        Ok(val) => (val, truncated),
        Err(_) => {
            let fallback = String::from_utf8_lossy(json_slice).into_owned();
            (serde_json::Value::String(fallback), truncated)
        }
    }
}

fn parse_args() -> Option<CliArgs> {
    let mut args = env::args().skip(1);
    let subcmd = args.next()?;
    if subcmd != "emit" {
        return None;
    }

    let mut agent: Option<AgentKind> = None;
    let mut event: Option<String> = None;
    let mut env_raw: Option<String> = None;
    let mut parent_pid: Option<u32> = None;
    let mut payload_arg: Option<String> = None;
    let mut chain_file: Option<PathBuf> = None;
    let mut stdout_empty_json = false;

    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--agent" | "-a" => {
                if let Some(val) = args.next() {
                    agent = Some(AgentKind::from_cli_str(&val));
                }
            }
            "--event" | "-e" => {
                if let Some(val) = args.next() {
                    event = Some(val);
                }
            }
            "--env" => {
                env_raw = args.next();
            }
            "--ppid" => {
                if let Some(val) = args.next() {
                    parent_pid = val.parse::<u32>().ok();
                }
            }
            "--chain" => {
                if let Some(val) = args.next() {
                    if !val.trim().is_empty() {
                        chain_file = Some(PathBuf::from(val));
                    }
                }
            }
            "--payload" => {
                payload_arg = args.next();
            }
            "--stdout-empty-json" => {
                stdout_empty_json = true;
            }
            other => {
                // Codex CLI `notify` passes a single JSON string as the trailing positional argument.
                if other.trim_start().starts_with('{') {
                    payload_arg = Some(other.to_string());
                }
            }
        }
    }

    if env_raw.is_none() {
        if let Ok(distro) = env::var("WSL_DISTRO_NAME") {
            if !distro.trim().is_empty() {
                env_raw = Some(format!("wsl:{}", distro.trim()));
            }
        }
    }

    Some(CliArgs {
        agent: agent.unwrap_or(AgentKind::Custom("unknown".to_string())),
        event: event.unwrap_or_else(|| "unknown".to_string()),
        env_ctx: EnvContext::from_cli_opt(env_raw.as_deref()),
        parent_pid,
        payload_arg,
        chain_file,
        stdout_empty_json,
    })
}

/// Fire-and-forget forwarder for pre-existing chained notify hooks (e.g. Codex Desktop `codex-computer-use.exe`
/// or Linux notify scripts inside WSL2). Never waits for child exit and never writes to stdout/stderr.
fn spawn_chained_command(
    chain_file: &PathBuf,
    env_ctx: &EnvContext,
    trailing_payload: Option<&str>,
) {
    let Ok(raw) = fs::read_to_string(chain_file) else {
        return;
    };
    let Ok(argv) = serde_json::from_str::<Vec<String>>(&raw) else {
        return;
    };
    let Some((exe, rest)) = argv.split_first() else {
        return;
    };
    if exe.trim().is_empty() {
        return;
    }

    let mut cmd = match env_ctx {
        EnvContext::Wsl { distro } if !exe.to_ascii_lowercase().ends_with(".exe") => {
            if !is_valid_identifier(distro) {
                return;
            }
            let mut wsl_cmd = Command::new("wsl.exe");
            wsl_cmd.args(["-d", distro, "--", exe]);
            wsl_cmd.args(rest);
            wsl_cmd
        }
        _ => {
            let mut native_cmd = Command::new(exe);
            native_cmd.args(rest);
            native_cmd
        }
    };

    if let Some(payload) = trailing_payload {
        cmd.arg(payload);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        cmd.creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        extern "C" {
            fn setsid() -> i32;
        }
        unsafe {
            cmd.pre_exec(|| {
                let _ = setsid();
                Ok(())
            });
        }
    }
    let _ = cmd.spawn();
}

fn best_effort_send(envelope: &RawHookEnvelope) -> bool {
    let Ok(runtime) = read_runtime() else {
        return false;
    };
    let Ok(body) = serde_json::to_vec(envelope) else {
        return false;
    };

    let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), runtime.port);
    let Ok(mut stream) =
        TcpStream::connect_timeout(&addr, Duration::from_millis(CONNECT_TIMEOUT_MS))
    else {
        return false;
    };

    let _ = stream.set_nodelay(true);
    let _ = stream.set_write_timeout(Some(Duration::from_millis(WRITE_TIMEOUT_MS)));
    let _ = stream.set_read_timeout(Some(Duration::from_millis(READ_TIMEOUT_MS)));

    let header = format!(
        "POST {} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        INGEST_EVENTS_PATH,
        runtime.port,
        runtime.token,
        body.len()
    );

    let mut packet = Vec::with_capacity(header.len() + body.len());
    packet.extend_from_slice(header.as_bytes());
    packet.extend_from_slice(&body);

    if stream.write_all(&packet).is_ok() {
        let _ = stream.flush();
        let _ = stream.shutdown(Shutdown::Write);
        let mut ack = [0u8; 64];
        if let Ok(n) = stream.read(&mut ack) {
            if n > 0 {
                let head = String::from_utf8_lossy(&ack[..n]);
                return head.contains(" 200 ") || head.contains(" 202 ");
            }
        }
    }
    false
}

fn detect_terminal_pane_tag() -> Option<String> {
    if let Ok(p) = env::var("WEZTERM_PANE") {
        let trimmed = p.trim();
        if !trimmed.is_empty()
            && trimmed.len() <= 12
            && trimmed.bytes().all(|b| b.is_ascii_digit())
        {
            return Some(format!("wezterm:{trimmed}"));
        }
    }
    if let Ok(p) = env::var("TMUX_PANE") {
        let trimmed = p.trim();
        if let Some(num) = trimmed.strip_prefix('%') {
            if !num.is_empty() && num.len() <= 12 && num.bytes().all(|b| b.is_ascii_digit()) {
                return Some(format!("tmux:{trimmed}"));
            }
        }
    }
    None
}

/// Sends a Claude Code `PermissionRequest` envelope to `POST /v1/approval-gate`.
/// Returns `None` only when TrackA Desktop is offline/unreachable (so caller can spool/auto-wake).
/// When TrackA has remote approval disabled or classifies the command as High risk, returns
/// `Some(ApprovalGateDecision::Fallback)` in <5ms so Claude Code shows its standard terminal prompt.
fn best_effort_approval_gate(envelope: &RawHookEnvelope) -> Option<ApprovalGateResponse> {
    let runtime = read_runtime().ok()?;
    let body = serde_json::to_vec(envelope).ok()?;
    let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), runtime.port);
    let mut stream =
        TcpStream::connect_timeout(&addr, Duration::from_millis(CONNECT_TIMEOUT_MS)).ok()?;

    let _ = stream.set_nodelay(true);
    let _ = stream.set_write_timeout(Some(Duration::from_millis(25)));
    let _ = stream.set_read_timeout(Some(Duration::from_secs(APPROVAL_GATE_READ_TIMEOUT_SECS)));

    let header = format!(
        "POST {} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        APPROVAL_GATE_PATH,
        runtime.port,
        runtime.token,
        body.len()
    );

    let mut packet = Vec::with_capacity(header.len() + body.len());
    packet.extend_from_slice(header.as_bytes());
    packet.extend_from_slice(&body);

    stream.write_all(&packet).ok()?;
    let _ = stream.flush();
    let _ = stream.shutdown(Shutdown::Write);

    let mut resp_buf = Vec::with_capacity(512);
    let mut tmp = [0u8; 512];
    while resp_buf.len() < 4096 {
        match stream.read(&mut tmp) {
            Ok(0) => break,
            Ok(n) => resp_buf.extend_from_slice(&tmp[..n]),
            Err(_) => break,
        }
    }
    if resp_buf.is_empty() {
        return Some(ApprovalGateResponse {
            decision: ApprovalGateDecision::Fallback,
            message: None,
        });
    }
    let body_pos = resp_buf
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|p| p + 4)?;
    let parsed = serde_json::from_slice::<ApprovalGateResponse>(&resp_buf[body_pos..]).unwrap_or(
        ApprovalGateResponse {
            decision: ApprovalGateDecision::Fallback,
            message: None,
        },
    );
    Some(parsed)
}

fn format_claude_permission_output(resp: &ApprovalGateResponse) -> Option<Vec<u8>> {
    match resp.decision {
        ApprovalGateDecision::Allow => {
            let v = serde_json::json!({
                "hookSpecificOutput": {
                    "hookEventName": "PermissionRequest",
                    "decision": {
                        "behavior": "allow"
                    }
                }
            });
            serde_json::to_vec(&v).ok()
        }
        ApprovalGateDecision::Deny => {
            let msg = resp
                .message
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("已在 TrackA 拒绝此次操作");
            let v = serde_json::json!({
                "hookSpecificOutput": {
                    "hookEventName": "PermissionRequest",
                    "decision": {
                        "behavior": "deny",
                        "message": msg
                    }
                }
            });
            serde_json::to_vec(&v).ok()
        }
        ApprovalGateDecision::Fallback => None,
    }
}

#[cfg(target_os = "macos")]
fn extract_macos_app_bundle_root(exe_path: &Path) -> Option<PathBuf> {
    // Matches `.../TrackA.app/Contents/MacOS/TrackA` -> returns `.../TrackA.app`
    let macos_dir = exe_path.parent()?;
    if macos_dir.file_name()?.to_str()? != "MacOS" {
        return None;
    }
    let contents_dir = macos_dir.parent()?;
    if contents_dir.file_name()?.to_str()? != "Contents" {
        return None;
    }
    let app_bundle = contents_dir.parent()?;
    let ext = app_bundle.extension()?.to_str()?;
    if ext.eq_ignore_ascii_case("app") && app_bundle.is_dir() {
        Some(app_bundle.to_path_buf())
    } else {
        None
    }
}

fn is_tracka_desktop_exe_path(exe_path: &str) -> bool {
    let base = exe_path.rsplit(['/', '\\']).next().unwrap_or(exe_path);
    let stem = base
        .strip_suffix(".exe")
        .or_else(|| base.strip_suffix(".EXE"))
        .unwrap_or(base);
    matches!(
        stem.to_ascii_lowercase().as_str(),
        "tracka" | "tracka-desktop"
    )
}

#[cfg(target_os = "macos")]
fn is_pid_tracka_desktop(pid: u32) -> bool {
    use std::ffi::{c_int, c_void};
    const PROC_PIDPATHINFO_MAXSIZE: usize = 4096;
    #[link(name = "proc")]
    extern "C" {
        fn proc_pidpath(pid: c_int, buffer: *mut c_void, buffersize: u32) -> c_int;
    }
    if pid <= 1 {
        return false;
    }
    let mut path_buf = [0u8; PROC_PIDPATHINFO_MAXSIZE];
    let path_len = unsafe {
        proc_pidpath(
            pid as c_int,
            path_buf.as_mut_ptr() as *mut c_void,
            path_buf.len() as u32,
        )
    };
    if path_len <= 0 {
        return false;
    }
    let full = String::from_utf8_lossy(&path_buf[..path_len as usize]);
    is_tracka_desktop_exe_path(&full)
}

#[cfg(all(unix, not(target_os = "macos")))]
fn is_pid_tracka_desktop(pid: u32) -> bool {
    if pid <= 1 {
        return false;
    }
    extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    if unsafe { kill(pid as i32, 0) } != 0 {
        return false;
    }
    if let Ok(exe) = fs::read_link(format!("/proc/{pid}/exe")) {
        return is_tracka_desktop_exe_path(&exe.to_string_lossy());
    }
    true
}

#[cfg(windows)]
fn is_pid_tracka_desktop(pid: u32) -> bool {
    type Handle = *mut core::ffi::c_void;
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const STILL_ACTIVE: u32 = 259;

    #[link(name = "kernel32")]
    extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> Handle;
        fn CloseHandle(handle: Handle) -> i32;
        fn GetExitCodeProcess(handle: Handle, exit_code: *mut u32) -> i32;
        fn QueryFullProcessImageNameW(
            process: Handle,
            flags: u32,
            exe_name: *mut u16,
            size: *mut u32,
        ) -> i32;
    }

    if pid == 0 {
        return false;
    }
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return false;
        }
        let mut exit_code: u32 = 0;
        let alive = GetExitCodeProcess(h, &mut exit_code) != 0 && exit_code == STILL_ACTIVE;
        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        let matched = alive
            && QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut len) != 0
            && len > 0
            && is_tracka_desktop_exe_path(&String::from_utf16_lossy(&buf[..len as usize]));
        let _ = CloseHandle(h);
        matched
    }
}

/// Checks whether the TrackA Desktop daemon recorded in `runtime.json` is still alive.
fn is_desktop_daemon_alive_in(data_dir: &Path) -> bool {
    let Ok(rt) = read_runtime_from(data_dir) else {
        return false;
    };
    is_pid_tracka_desktop(rt.daemon_pid)
}

/// When TrackA Desktop is not running, buffers the envelope into `~/.tracka/spool/` and
/// spawns `TrackA` detached in the background (if auto-wake is enabled
/// and outside any manual-quit cooldown), with stampede protection via `wake.lock`.
fn try_spool_and_auto_wake(envelope: &RawHookEnvelope) {
    let Some(data_dir) = tracka_data_dir() else {
        return;
    };
    let Ok(cfg) = read_launcher_config_from(&data_dir) else {
        return;
    };
    let now_ms = now_epoch_ms();
    if !cfg.auto_wake || now_ms < cfg.quit_cooldown_until_ms {
        return;
    }

    let exe_path = Path::new(&cfg.desktop_exe);
    if !is_safe_desktop_executable_path(exe_path) {
        return;
    }

    // Always spool the envelope before waking so even a transient timeout never drops events
    let _ = enqueue_spool_envelope_in(&data_dir, envelope);

    // If the recorded desktop daemon is STILL alive (e.g. brief CPU/App-Nap latency jitter
    // timed out the HTTP ack), never launch a duplicate wake — the running daemon's watchdog
    // will drain `~/.tracka/spool/` cleanly with zero UI disruption!
    if is_desktop_daemon_alive_in(&data_dir) {
        return;
    }

    if !try_acquire_wake_slot_in(&data_dir, now_ms, AUTO_WAKE_LOCK_WINDOW_MS) {
        return;
    }

    #[cfg(target_os = "macos")]
    if let Some(app_bundle) = extract_macos_app_bundle_root(exe_path) {
        // LaunchServices `-g -n` wakes TrackA.app strictly in the background AND passes
        // `--args --woken-by-hook` to a new process instead of delivering `kAEReopenApplication`
        // (`RunEvent::Reopen`) to an already-running instance (which would pop open the Drawer!).
        let _ = Command::new("/usr/bin/open")
            .arg("-g")
            .arg("-n")
            .arg("-a")
            .arg(app_bundle)
            .args(["--args", "--woken-by-hook"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        return;
    }

    let mut cmd = Command::new(exe_path);
    cmd.arg("--woken-by-hook")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        cmd.creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        extern "C" {
            fn setsid() -> i32;
        }
        unsafe {
            cmd.pre_exec(|| {
                let _ = setsid();
                Ok(())
            });
        }
    }
    let _ = cmd.spawn();
}

fn emit_contract_stdout(contract: &[u8]) {
    if !contract.is_empty() {
        let mut out = io::stdout().lock();
        let _ = out.write_all(contract);
        let _ = out.flush();
    }
}

fn emit_contract_from_raw_args() {
    let raw_args: Vec<String> = env::args().collect();
    let mut agent = AgentKind::Custom("unknown".to_string());
    let mut event = String::new();
    let stdout_empty_json = raw_args.iter().any(|a| a == "--stdout-empty-json");
    for pair in raw_args.windows(2) {
        if pair[0] == "--agent" || pair[0] == "-a" {
            agent = AgentKind::from_cli_str(&pair[1]);
        } else if pair[0] == "--event" || pair[0] == "-e" {
            event = pair[1].clone();
        }
    }
    if stdout_empty_json {
        emit_contract_stdout(b"{}");
    } else {
        emit_contract_stdout(hook_stdout_contract(&agent, &event));
    }
}

fn main() -> ExitCode {
    panic::set_hook(Box::new(|_| {}));

    // Recursion guard (PRD v0.2 M1 / Phase 10):
    // When TrackA invokes local CLI (`claude` / `gemini`) with `TRACKA_INTERNAL=1`,
    // emit ONLY the zero-side-effect stdout contract and exit immediately — no stdin read,
    // no HTTP ingest, no spool write, and no desktop auto-wake!
    if env::var_os("TRACKA_INTERNAL").is_some() {
        let _ = panic::catch_unwind(emit_contract_from_raw_args);
        return ExitCode::SUCCESS;
    }

    let outcome = panic::catch_unwind(|| {
        let Some(cli) = parse_args() else {
            return;
        };

        let self_pid = std::process::id();
        let ancestors = resolve_ancestors_fast();
        let contract: &[u8] = if cli.stdout_empty_json {
            b"{}"
        } else {
            hook_stdout_contract(&cli.agent, &cli.event)
        };
        let (mut stdin_json, stdin_truncated) = if let Some(ref raw_arg) = cli.payload_arg {
            let truncated = raw_arg.len() > MAX_STDIN_BYTES;
            let slice = if truncated {
                &raw_arg.as_bytes()[..MAX_STDIN_BYTES]
            } else {
                raw_arg.as_bytes()
            };
            match serde_json::from_slice::<serde_json::Value>(slice) {
                Ok(val) => (val, truncated),
                // Strictly bound fallback string to `slice` (`MAX_STDIN_BYTES`), never cloning oversized `raw_arg`!
                Err(_) => (
                    serde_json::Value::String(String::from_utf8_lossy(slice).into_owned()),
                    truncated,
                ),
            }
        } else {
            read_stdin_payload()
        };
        if let Some(pane_tag) = detect_terminal_pane_tag() {
            if let Some(obj) = stdin_json.as_object_mut() {
                obj.insert(
                    "__tracka_terminal_pane".to_string(),
                    serde_json::Value::String(pane_tag),
                );
            }
        }
        let cwd = env::current_dir()
            .ok()
            .map(|p| p.to_string_lossy().into_owned());

        let is_wsl = matches!(cli.env_ctx, EnvContext::Wsl { .. });
        let is_claude_permission_req = cli.agent == AgentKind::ClaudeCode
            && cli.event.eq_ignore_ascii_case("PermissionRequest");
        let envelope = RawHookEnvelope {
            agent: cli.agent,
            raw_event_name: cli.event,
            environment: cli.env_ctx,
            cwd,
            client_pid: self_pid,
            parent_pid: cli.parent_pid.or(ancestors.parent_pid),
            // For WSL interop invocations, avoid attributing transient Windows interop host PIDs as agent_pid.
            agent_pid: if is_wsl { None } else { ancestors.agent_pid },
            host_app: ancestors.host_app,
            captured_at_ms: now_epoch_ms(),
            stdin_truncated,
            stdin_json,
        };

        let mut custom_stdout: Option<Vec<u8>> = None;
        if is_claude_permission_req {
            match best_effort_approval_gate(&envelope) {
                Some(resp) => {
                    custom_stdout = format_claude_permission_output(&resp);
                }
                None => {
                    try_spool_and_auto_wake(&envelope);
                }
            }
        } else if !best_effort_send(&envelope) {
            try_spool_and_auto_wake(&envelope);
        }
        if let Some(ref chain) = cli.chain_file {
            spawn_chained_command(chain, &envelope.environment, cli.payload_arg.as_deref());
        }
        if let Some(bytes) = custom_stdout {
            emit_contract_stdout(&bytes);
        } else {
            emit_contract_stdout(contract);
        }
    });

    if outcome.is_err() {
        let raw_args: Vec<String> = env::args().collect();
        let mut agent = AgentKind::Custom("unknown".to_string());
        let mut event = String::new();
        let stdout_empty_json = raw_args.iter().any(|a| a == "--stdout-empty-json");
        for pair in raw_args.windows(2) {
            if pair[0] == "--agent" || pair[0] == "-a" {
                agent = AgentKind::from_cli_str(&pair[1]);
            } else if pair[0] == "--event" || pair[0] == "-e" {
                event = pair[1].clone();
            }
        }
        if stdout_empty_json {
            emit_contract_stdout(b"{}");
        } else {
            emit_contract_stdout(hook_stdout_contract(&agent, &event));
        }
    }

    ExitCode::SUCCESS
}

#[cfg(all(test, target_os = "macos"))]
mod macos_tests {
    use super::*;

    #[test]
    fn extracts_app_name_from_macos_bundle_executable_paths() {
        assert_eq!(
            extract_macos_app_name_from_exe_path(
                "/Applications/Visual Studio Code.app/Contents/MacOS/Electron"
            )
            .as_deref(),
            Some("Visual Studio Code")
        );
        assert_eq!(
            extract_macos_app_name_from_exe_path("/Applications/Warp.app/Contents/MacOS/stable")
                .as_deref(),
            Some("Warp")
        );
        assert_eq!(
            extract_macos_app_name_from_exe_path("/usr/bin/zsh"),
            None
        );
    }

    #[test]
    fn resolves_self_ancestors_via_libproc_without_subprocess() {
        let info = resolve_ancestors_fast();
        assert!(info.parent_pid.is_some());
    }

    #[test]
    fn desktop_exe_matcher_and_pid_liveness_guard_work_strictly() {
        assert!(is_tracka_desktop_exe_path(
            "/Applications/TrackA.app/Contents/MacOS/tracka-desktop"
        ));
        assert!(is_tracka_desktop_exe_path(
            "/Applications/TrackA.app/Contents/MacOS/TrackA"
        ));
        assert!(is_tracka_desktop_exe_path(
            r"C:\Program Files\TrackA\TrackA.exe"
        ));
        assert!(!is_tracka_desktop_exe_path("/usr/bin/zsh"));
        assert!(!is_tracka_desktop_exe_path("/Users/wdy/.tracka/bin/tracka-hook"));
        // Test runner binary is never `tracka-desktop`, and PID 0/dead PIDs are never alive.
        assert!(!is_pid_tracka_desktop(0));
        assert!(!is_pid_tracka_desktop(std::process::id()));
    }
}
