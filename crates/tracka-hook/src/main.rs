use std::env;
use std::io::{self, IsTerminal, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Shutdown, SocketAddr, TcpStream};
use std::panic;
use std::process::ExitCode;
use std::time::Duration;
use tracka_protocol::{
    hook_stdout_contract, now_epoch_ms, read_runtime, AgentKind, EnvContext, RawHookEnvelope,
    INGEST_EVENTS_PATH,
};

const MAX_STDIN_BYTES: usize = 256 * 1024;
const CONNECT_TIMEOUT_MS: u64 = 8;
const WRITE_TIMEOUT_MS: u64 = 8;
const READ_TIMEOUT_MS: u64 = 8;

struct CliArgs {
    agent: AgentKind,
    event: String,
    env_ctx: EnvContext,
    parent_pid: Option<u32>,
}

/// Ultra-fast (~2 microseconds) parent PID lookup without enumerating system processes.
/// Full ancestor tree (`agent_pid`, `host_app`) is resolved asynchronously in `tracka-engine`
/// AFTER `202 Accepted` so synchronous hook execution stays under ~10ms.
#[cfg(windows)]
fn fast_parent_pid() -> Option<u32> {
    use std::mem;

    type Handle = *mut core::ffi::c_void;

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

    unsafe {
        let mut pbi: ProcessBasicInformation = mem::zeroed();
        let mut ret_len: u32 = 0;
        let status = NtQueryInformationProcess(
            GetCurrentProcess(),
            0, // ProcessBasicInformation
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
}

#[cfg(not(windows))]
fn fast_parent_pid() -> Option<u32> {
    let stat = std::fs::read_to_string("/proc/self/stat").ok()?;
    let rparen = stat.rfind(')')?;
    let mut fields = stat[rparen + 1..].split_whitespace();
    let _state = fields.next()?;
    fields.next()?.parse::<u32>().ok()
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
            _ => {}
        }
    }

    Some(CliArgs {
        agent: agent.unwrap_or(AgentKind::Custom("unknown".to_string())),
        event: event.unwrap_or_else(|| "unknown".to_string()),
        env_ctx: EnvContext::from_cli_opt(env_raw.as_deref()),
        parent_pid,
    })
}

fn read_stdin_payload() -> (serde_json::Value, bool) {
    let stdin = io::stdin();
    if stdin.is_terminal() {
        return (serde_json::Value::Null, false);
    }

    let mut buf = Vec::with_capacity(4096);
    let limit = (MAX_STDIN_BYTES + 1) as u64;
    if stdin.lock().take(limit).read_to_end(&mut buf).is_err() || buf.is_empty() {
        return (serde_json::Value::Null, false);
    }

    let truncated = buf.len() > MAX_STDIN_BYTES;
    if truncated {
        buf.truncate(MAX_STDIN_BYTES);
    }

    if buf.iter().all(|b| b.is_ascii_whitespace()) {
        return (serde_json::Value::Null, false);
    }

    match serde_json::from_slice::<serde_json::Value>(&buf) {
        Ok(val) => (val, truncated),
        Err(_) => {
            let fallback = String::from_utf8_lossy(&buf).into_owned();
            (serde_json::Value::String(fallback), truncated)
        }
    }
}

fn best_effort_send(envelope: &RawHookEnvelope) {
    let Ok(runtime) = read_runtime() else {
        return;
    };
    let Ok(body) = serde_json::to_vec(envelope) else {
        return;
    };

    let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), runtime.port);
    let Ok(mut stream) =
        TcpStream::connect_timeout(&addr, Duration::from_millis(CONNECT_TIMEOUT_MS))
    else {
        return;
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
        let mut ack = [0u8; 32];
        let _ = stream.read(&mut ack);
    }
}

fn emit_contract_stdout(contract: &[u8]) {
    if !contract.is_empty() {
        let mut out = io::stdout().lock();
        let _ = out.write_all(contract);
        let _ = out.flush();
    }
}

fn main() -> ExitCode {
    panic::set_hook(Box::new(|_| {}));

    let outcome = panic::catch_unwind(|| {
        let Some(cli) = parse_args() else {
            return;
        };

        let self_pid = std::process::id();
        let ppid = cli.parent_pid.or_else(fast_parent_pid);
        let contract = hook_stdout_contract(&cli.agent, &cli.event);
        let (stdin_json, stdin_truncated) = read_stdin_payload();
        let cwd = env::current_dir()
            .ok()
            .map(|p| p.to_string_lossy().into_owned());

        let envelope = RawHookEnvelope {
            agent: cli.agent,
            raw_event_name: cli.event,
            environment: cli.env_ctx,
            cwd,
            client_pid: self_pid,
            parent_pid: ppid,
            agent_pid: None,
            host_app: None,
            captured_at_ms: now_epoch_ms(),
            stdin_truncated,
            stdin_json,
        };

        best_effort_send(&envelope);
        emit_contract_stdout(contract);
    });

    if outcome.is_err() {
        let raw_args: Vec<String> = env::args().collect();
        let mut agent = AgentKind::Custom("unknown".to_string());
        let mut event = String::new();
        for pair in raw_args.windows(2) {
            if pair[0] == "--agent" || pair[0] == "-a" {
                agent = AgentKind::from_cli_str(&pair[1]);
            } else if pair[0] == "--event" || pair[0] == "-e" {
                event = pair[1].clone();
            }
        }
        emit_contract_stdout(hook_stdout_contract(&agent, &event));
    }

    ExitCode::SUCCESS
}
