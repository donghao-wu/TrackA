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

    // Trim whitespace-only payloads safely.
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
        // Drain first status bytes so Windows loopback never drops unread data with TCP RST.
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
    // Hard panic barrier: suppress default panic hook stderr noise to guarantee zero stderr pollution.
    panic::set_hook(Box::new(|_| {}));

    let outcome = panic::catch_unwind(|| {
        let Some(cli) = parse_args() else {
            return;
        };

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
            client_pid: std::process::id(),
            parent_pid: cli.parent_pid,
            captured_at_ms: now_epoch_ms(),
            stdin_truncated,
            stdin_json,
        };

        best_effort_send(&envelope);
        emit_contract_stdout(contract);
    });

    if outcome.is_err() {
        // Even on an impossible panic, attempt safe fallback stdout based on raw argv if present.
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
