use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::fs;
use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use tracka_protocol::{
    now_epoch_ms, read_runtime_from, runtime_file_path_in, tracka_data_dir,
    write_runtime_atomic_in, ApprovalGateDecision, ApprovalGateResponse, RawHookEnvelope,
    RuntimeDiscovery, APPROVAL_GATE_PATH, DEFAULT_PORT_END, DEFAULT_PORT_START, HEALTH_PATH,
    INGEST_EVENTS_PATH,
};

const MAX_HEADER_BYTES: usize = 8 * 1024;
const MAX_BODY_BYTES: usize = 512 * 1024;
const MAX_CONCURRENT_CONNS: usize = 16;
const MAX_CONCURRENT_APPROVAL_GATES: usize = 8;
const MAX_CONN_DURATION_MS: u64 = 250;

pub type EventSubscriber = Arc<dyn Fn(&RawHookEnvelope) + Send + Sync + 'static>;
pub type ApprovalGateHandler =
    Arc<dyn Fn(&RawHookEnvelope) -> ApprovalGateResponse + Send + Sync + 'static>;

#[derive(Debug, Clone)]
pub struct IngestConfig {
    pub data_dir: PathBuf,
    pub port_start: u16,
    pub port_end: u16,
    pub ring_capacity: usize,
}

impl Default for IngestConfig {
    fn default() -> Self {
        let data_dir = tracka_data_dir().unwrap_or_else(|| PathBuf::from(".tracka"));
        Self {
            data_dir,
            port_start: DEFAULT_PORT_START,
            port_end: DEFAULT_PORT_END,
            ring_capacity: 200,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IngestStatsSnapshot {
    pub host: String,
    pub port: u16,
    pub daemon_pid: u32,
    pub started_at_ms: i64,
    pub events_accepted: u64,
    pub auth_failures: u64,
    pub malformed_requests: u64,
}

struct SharedState {
    discovery: RuntimeDiscovery,
    ring_capacity: usize,
    recent_events: Mutex<VecDeque<RawHookEnvelope>>,
    subscribers: Mutex<Vec<EventSubscriber>>,
    approval_gate_handler: Mutex<Option<ApprovalGateHandler>>,
    events_accepted: AtomicU64,
    auth_failures: AtomicU64,
    malformed_requests: AtomicU64,
    active_conns: AtomicUsize,
    active_gate_conns: AtomicUsize,
    shutdown: AtomicBool,
}

pub struct IngestServer {
    config: IngestConfig,
    shared: Arc<SharedState>,
    dispatch_tx: Option<Sender<RawHookEnvelope>>,
    accept_thread: Option<JoinHandle<()>>,
    worker_thread: Option<JoinHandle<()>>,
}

impl IngestServer {
    pub fn start(config: IngestConfig) -> io::Result<Self> {
        let listener = bind_in_range(config.port_start, config.port_end)?;
        let bound_port = listener.local_addr()?.port();
        let token = generate_hex_token()?;
        let discovery = RuntimeDiscovery {
            host: "127.0.0.1".to_string(),
            port: bound_port,
            token,
            daemon_pid: std::process::id(),
            started_at_ms: now_epoch_ms(),
        };

        write_runtime_atomic_in(&config.data_dir, &discovery)?;

        let shared = Arc::new(SharedState {
            discovery,
            ring_capacity: config.ring_capacity.max(16),
            recent_events: Mutex::new(VecDeque::with_capacity(config.ring_capacity.max(16))),
            subscribers: Mutex::new(Vec::new()),
            approval_gate_handler: Mutex::new(None),
            events_accepted: AtomicU64::new(0),
            auth_failures: AtomicU64::new(0),
            malformed_requests: AtomicU64::new(0),
            active_conns: AtomicUsize::new(0),
            active_gate_conns: AtomicUsize::new(0),
            shutdown: AtomicBool::new(false),
        });

        let (tx, rx) = mpsc::channel::<RawHookEnvelope>();

        let worker_state = Arc::clone(&shared);
        let worker_thread = thread::Builder::new()
            .name("tracka-ingest-worker".to_string())
            .spawn(move || {
                while let Ok(envelope) = rx.recv() {
                    if let Ok(mut queue) = worker_state.recent_events.lock() {
                        if queue.len() >= worker_state.ring_capacity {
                            queue.pop_front();
                        }
                        queue.push_back(envelope.clone());
                    }
                    let callbacks: Vec<EventSubscriber> = worker_state
                        .subscribers
                        .lock()
                        .map(|subs| subs.clone())
                        .unwrap_or_default();
                    for cb in callbacks {
                        let _ = catch_unwind(AssertUnwindSafe(|| cb(&envelope)));
                    }
                }
            })?;

        let loop_state = Arc::clone(&shared);
        let loop_tx = tx.clone();
        let accept_thread = thread::Builder::new()
            .name("tracka-ingest-listener".to_string())
            .spawn(move || run_accept_loop(listener, loop_state, loop_tx))?;

        Ok(Self {
            config,
            shared,
            dispatch_tx: Some(tx),
            accept_thread: Some(accept_thread),
            worker_thread: Some(worker_thread),
        })
    }

    pub fn discovery(&self) -> &RuntimeDiscovery {
        &self.shared.discovery
    }

    pub fn subscribe(&self, callback: EventSubscriber) {
        if let Ok(mut subs) = self.shared.subscribers.lock() {
            subs.push(callback);
        }
    }

    pub fn set_approval_gate_handler(&self, handler: ApprovalGateHandler) {
        if let Ok(mut slot) = self.shared.approval_gate_handler.lock() {
            *slot = Some(handler);
        }
    }

    pub fn recent_events(&self) -> Vec<RawHookEnvelope> {
        self.shared
            .recent_events
            .lock()
            .map(|q| q.iter().cloned().collect())
            .unwrap_or_default()
    }

    pub fn stats(&self) -> IngestStatsSnapshot {
        IngestStatsSnapshot {
            host: self.shared.discovery.host.clone(),
            port: self.shared.discovery.port,
            daemon_pid: self.shared.discovery.daemon_pid,
            started_at_ms: self.shared.discovery.started_at_ms,
            events_accepted: self.shared.events_accepted.load(Ordering::Relaxed),
            auth_failures: self.shared.auth_failures.load(Ordering::Relaxed),
            malformed_requests: self.shared.malformed_requests.load(Ordering::Relaxed),
        }
    }

    pub fn shutdown(&mut self) {
        if !self.shared.shutdown.swap(true, Ordering::SeqCst) {
            let addr = SocketAddr::new(
                IpAddr::V4(Ipv4Addr::LOCALHOST),
                self.shared.discovery.port,
            );
            let _ = TcpStream::connect_timeout(&addr, Duration::from_millis(250));
        }

        if let Some(handle) = self.accept_thread.take() {
            let _ = handle.join();
        }
        // Drop sender so worker thread drains remaining events and exits cleanly.
        self.dispatch_tx.take();
        if let Some(handle) = self.worker_thread.take() {
            let _ = handle.join();
        }

        if let Ok(existing) = read_runtime_from(&self.config.data_dir) {
            if existing.daemon_pid == self.shared.discovery.daemon_pid
                && existing.port == self.shared.discovery.port
            {
                let _ = fs::remove_file(runtime_file_path_in(&self.config.data_dir));
            }
        }
    }
}

impl Drop for IngestServer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn bind_in_range(start: u16, end: u16) -> io::Result<TcpListener> {
    if start == 0 {
        return TcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0));
    }
    let upper = end.max(start);
    let mut last_err = None;
    for port in start..=upper {
        match TcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port)) {
            Ok(listener) => return Ok(listener),
            Err(err) => last_err = Some(err),
        }
    }
    Err(last_err.unwrap_or_else(|| {
        io::Error::new(io::ErrorKind::AddrInUse, "no free port in TrackA range")
    }))
}

fn generate_hex_token() -> io::Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::getrandom(&mut bytes)
        .map_err(|e| io::Error::new(io::ErrorKind::Other, e.to_string()))?;
    let mut out = String::with_capacity(32);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut out, "{:02x}", b);
    }
    Ok(out)
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn is_allowed_loopback_host(host_val: &str) -> bool {
    let trimmed = host_val.trim();
    if trimmed.is_empty() {
        return true;
    }
    let host_only = if let Some(rest) = trimmed.strip_prefix('[') {
        rest.split(']').next().unwrap_or("")
    } else {
        trimmed.split(':').next().unwrap_or(trimmed)
    };
    host_only.eq_ignore_ascii_case("127.0.0.1")
        || host_only.eq_ignore_ascii_case("localhost")
        || host_only == "::1"
}

fn run_accept_loop(
    listener: TcpListener,
    state: Arc<SharedState>,
    tx: Sender<RawHookEnvelope>,
) {
    for incoming in listener.incoming() {
        if state.shutdown.load(Ordering::SeqCst) {
            break;
        }
        if let Ok(mut stream) = incoming {
            let prev = state.active_conns.fetch_add(1, Ordering::AcqRel);
            if prev >= MAX_CONCURRENT_CONNS {
                state.active_conns.fetch_sub(1, Ordering::AcqRel);
                let _ = stream.set_write_timeout(Some(Duration::from_millis(50)));
                let _ = write_http_response(&mut stream, "503 Service Unavailable", b"{\"ok\":false}");
                continue;
            }
            let st = Arc::clone(&state);
            let tx_c = tx.clone();
            let spawned = thread::Builder::new()
                .name("tracka-ingest-conn".to_string())
                .spawn(move || {
                    let mut conn_slot_held = true;
                    let _ = catch_unwind(AssertUnwindSafe(|| {
                        handle_connection(stream, &st, &tx_c, &mut conn_slot_held);
                    }));
                    if conn_slot_held {
                        st.active_conns.fetch_sub(1, Ordering::AcqRel);
                    }
                });
            if spawned.is_err() {
                state.active_conns.fetch_sub(1, Ordering::AcqRel);
            }
        }
    }
}

fn handle_connection(
    mut stream: TcpStream,
    state: &Arc<SharedState>,
    tx: &Sender<RawHookEnvelope>,
    conn_slot_held: &mut bool,
) {
    let deadline = Instant::now() + Duration::from_millis(MAX_CONN_DURATION_MS);
    let _ = stream.set_nodelay(true);
    let _ = stream.set_write_timeout(Some(Duration::from_millis(120)));

    let mut buf = Vec::with_capacity(2048);
    let mut chunk = [0u8; 2048];
    let header_end = loop {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            state.malformed_requests.fetch_add(1, Ordering::Relaxed);
            let _ = write_http_response(&mut stream, "408 Request Timeout", b"{\"ok\":false}");
            return;
        };
        let _ = stream.set_read_timeout(Some(remaining.min(Duration::from_millis(120))));
        match stream.read(&mut chunk) {
            Ok(0) => return,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if let Some(pos) = find_header_end(&buf) {
                    break pos;
                }
                if buf.len() > MAX_HEADER_BYTES {
                    state.malformed_requests.fetch_add(1, Ordering::Relaxed);
                    let _ = write_http_response(&mut stream, "431 Request Header Fields Too Large", b"{\"ok\":false}");
                    return;
                }
            }
            Err(_) => return,
        }
    };

    let header_bytes = &buf[..header_end];
    let Ok(header_str) = std::str::from_utf8(header_bytes) else {
        state.malformed_requests.fetch_add(1, Ordering::Relaxed);
        let _ = write_http_response(&mut stream, "400 Bad Request", b"{\"ok\":false}");
        return;
    };

    let mut lines = header_str.split("\r\n");
    let Some(request_line) = lines.next() else {
        return;
    };
    let mut req_parts = request_line.split_whitespace();
    let method = req_parts.next().unwrap_or("");
    let path = req_parts.next().unwrap_or("");

    let mut content_len: usize = 0;
    let mut bearer_token: Option<&str> = None;
    let mut host_header: Option<&str> = None;
    let mut has_origin_header = false;
    for line in lines {
        if let Some((name, val)) = line.split_once(':') {
            let val = val.trim();
            if name.eq_ignore_ascii_case("content-length") {
                content_len = val.parse::<usize>().unwrap_or(0);
            } else if name.eq_ignore_ascii_case("authorization") {
                bearer_token = val
                    .strip_prefix("Bearer ")
                    .or_else(|| val.strip_prefix("bearer "))
                    .map(str::trim);
            } else if name.eq_ignore_ascii_case("host") {
                host_header = Some(val);
            } else if name.eq_ignore_ascii_case("origin") {
                has_origin_header = true;
            }
        }
    }

    // Anti-DNS-Rebinding & Anti-Browser-Probing gate (BH-04):
    // Reject cross-origin browser requests (`Origin:` present) and non-loopback `Host:` headers.
    if has_origin_header
        || host_header
            .map(|h| !is_allowed_loopback_host(h))
            .unwrap_or(false)
    {
        state.auth_failures.fetch_add(1, Ordering::Relaxed);
        let _ = write_http_response(&mut stream, "403 Forbidden", b"{\"ok\":false}");
        return;
    }

    if method == "GET" && path == HEALTH_PATH {
        let body = format!(
            "{{\"ok\":true,\"port\":{},\"events\":{}}}",
            state.discovery.port,
            state.events_accepted.load(Ordering::Relaxed)
        );
        let _ = write_http_response(&mut stream, "200 OK", body.as_bytes());
        return;
    }

    let is_approval_gate = method == "POST" && path == APPROVAL_GATE_PATH;
    if !(method == "POST" && path == INGEST_EVENTS_PATH) && !is_approval_gate {
        let _ = write_http_response(&mut stream, "404 Not Found", b"{\"ok\":false}");
        return;
    }

    let expected_token = state.discovery.token.as_bytes();
    let authorized = bearer_token
        .map(|t| constant_time_eq(t.as_bytes(), expected_token))
        .unwrap_or(false);
    if !authorized {
        state.auth_failures.fetch_add(1, Ordering::Relaxed);
        let _ = write_http_response(&mut stream, "401 Unauthorized", b"{\"ok\":false}");
        return;
    }

    if content_len > MAX_BODY_BYTES {
        state.malformed_requests.fetch_add(1, Ordering::Relaxed);
        let _ = write_http_response(&mut stream, "413 Payload Too Large", b"{\"ok\":false}");
        return;
    }

    let body_start = header_end + 4;
    while buf.len() < body_start + content_len {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            state.malformed_requests.fetch_add(1, Ordering::Relaxed);
            let _ = write_http_response(&mut stream, "408 Request Timeout", b"{\"ok\":false}");
            return;
        };
        let _ = stream.set_read_timeout(Some(remaining.min(Duration::from_millis(120))));
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(_) => break,
        }
    }

    if buf.len() < body_start + content_len {
        state.malformed_requests.fetch_add(1, Ordering::Relaxed);
        let _ = write_http_response(&mut stream, "400 Bad Request", b"{\"ok\":false}");
        return;
    }

    let body_slice = &buf[body_start..body_start + content_len];
    match serde_json::from_slice::<RawHookEnvelope>(body_slice) {
        Ok(envelope) => {
            if is_approval_gate {
                // Immediately release normal `/v1/events` slot and switch to isolated approval-gate pool
                // so up to 8 concurrent long-polled approvals can NEVER starve regular hook ingestion!
                if *conn_slot_held {
                    state.active_conns.fetch_sub(1, Ordering::AcqRel);
                    *conn_slot_held = false;
                }
                let prev_gate = state.active_gate_conns.fetch_add(1, Ordering::AcqRel);
                if prev_gate >= MAX_CONCURRENT_APPROVAL_GATES {
                    state.active_gate_conns.fetch_sub(1, Ordering::AcqRel);
                    let fb = serde_json::to_vec(&ApprovalGateResponse {
                        decision: ApprovalGateDecision::Fallback,
                        message: None,
                    })
                    .unwrap_or_else(|_| b"{\"decision\":\"fallback\"}".to_vec());
                    let _ = write_http_response(&mut stream, "200 OK", &fb);
                    return;
                }

                struct GateSlotGuard<'a>(&'a AtomicUsize);
                impl Drop for GateSlotGuard<'_> {
                    fn drop(&mut self) {
                        self.0.fetch_sub(1, Ordering::AcqRel);
                    }
                }
                let _gate_guard = GateSlotGuard(&state.active_gate_conns);

                // Always emit the event into the FSM first so the HUD shows `WaitingApproval` immediately
                state.events_accepted.fetch_add(1, Ordering::Relaxed);
                let _ = tx.send(envelope.clone());

                let handler_opt = state
                    .approval_gate_handler
                    .lock()
                    .ok()
                    .and_then(|g| g.clone());
                let resp = match handler_opt {
                    Some(handler) => handler(&envelope),
                    None => ApprovalGateResponse {
                        decision: ApprovalGateDecision::Fallback,
                        message: None,
                    },
                };
                let body = serde_json::to_vec(&resp)
                    .unwrap_or_else(|_| b"{\"decision\":\"fallback\"}".to_vec());
                let _ = stream.set_write_timeout(Some(Duration::from_millis(250)));
                let _ = write_http_response(&mut stream, "200 OK", &body);
            } else {
                // Reply immediately and hand off to async worker thread so accept() never blocks!
                let _ = write_http_response(&mut stream, "202 Accepted", b"{\"ok\":true}");
                drop(stream);

                state.events_accepted.fetch_add(1, Ordering::Relaxed);
                let _ = tx.send(envelope);
            }
        }
        Err(_) => {
            state.malformed_requests.fetch_add(1, Ordering::Relaxed);
            let _ = write_http_response(&mut stream, "400 Bad Request", b"{\"ok\":false}");
        }
    }
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

fn write_http_response(stream: &mut TcpStream, status: &str, body: &[u8]) -> io::Result<()> {
    let header = format!(
        "HTTP/1.1 {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        status,
        body.len()
    );
    stream.write_all(header.as_bytes())?;
    stream.write_all(body)?;
    stream.flush()?;
    let _ = stream.shutdown(std::net::Shutdown::Write);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tracka_protocol::{AgentKind, EnvContext};

    fn unique_temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "tracka-test-{}-{}-{}",
            tag,
            std::process::id(),
            now_epoch_ms()
        ));
        let _ = fs::create_dir_all(&dir);
        dir
    }

    #[test]
    fn ingest_accepts_authenticated_envelope_and_rejects_bad_token() {
        let data_dir = unique_temp_dir("ingest");
        let mut server = IngestServer::start(IngestConfig {
            data_dir: data_dir.clone(),
            port_start: 0,
            port_end: 0,
            ring_capacity: 32,
        })
        .expect("server starts");

        let disc = server.discovery().clone();
        let env = RawHookEnvelope {
            agent: AgentKind::ClaudeCode,
            raw_event_name: "PermissionRequest".to_string(),
            environment: EnvContext::WindowsNative,
            cwd: Some("D:/Coding/TrackA".to_string()),
            client_pid: 42,
            parent_pid: None,
            agent_pid: Some(4200),
            host_app: Some("WindowsTerminal.exe".to_string()),
            captured_at_ms: now_epoch_ms(),
            stdin_truncated: false,
            stdin_json: serde_json::json!({"tool_name": "Bash"}),
        };
        let body = serde_json::to_vec(&env).unwrap();

        // 1) Unauthorized token -> 401
        {
            let mut s = TcpStream::connect(("127.0.0.1", disc.port)).unwrap();
            let req = format!(
                "POST {} HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer wrong\r\nContent-Length: {}\r\n\r\n",
                INGEST_EVENTS_PATH,
                body.len()
            );
            s.write_all(req.as_bytes()).unwrap();
            s.write_all(&body).unwrap();
            let mut resp = String::new();
            let _ = s.read_to_string(&mut resp);
            assert!(resp.starts_with("HTTP/1.1 401"), "got resp: {resp:?}");
        }

        // 2) Valid token -> 202 Accepted
        {
            let mut s = TcpStream::connect(("127.0.0.1", disc.port)).unwrap();
            let req = format!(
                "POST {} HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {}\r\nContent-Length: {}\r\n\r\n",
                INGEST_EVENTS_PATH,
                disc.token,
                body.len()
            );
            s.write_all(req.as_bytes()).unwrap();
            s.write_all(&body).unwrap();
            let mut resp = String::new();
            s.read_to_string(&mut resp).unwrap();
            assert!(resp.starts_with("HTTP/1.1 202"));
        }

        // Brief yield for ring buffer push after 202 response
        thread::sleep(Duration::from_millis(15));
        let events = server.recent_events();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].raw_event_name, "PermissionRequest");
        assert_eq!(server.stats().auth_failures, 1);

        server.shutdown();
        assert!(!runtime_file_path_in(&data_dir).exists());
        let _ = fs::remove_dir_all(&data_dir);
    }
}
