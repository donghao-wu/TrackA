use crate::engine::AppSettings;
use crate::handoff::export_session_handoff_markdown;
use serde_json::{json, Value};
use std::env;
use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::{Duration, Instant};
use tracka_adapters::cleaner::{is_safe_local_file_path, scrub_secrets};
use tracka_platform::{CredentialVault, LLM_API_KEY_SLOT};
use tracka_protocol::{
    now_epoch_ms, EnvContext, GitDiffSnapshot, LlmTestResult, MemoryAnchor, SessionRecord,
    SessionStatus,
};

pub const MAX_SAMPLING_CONTEXT_BYTES: usize = 3500;
pub const MAX_ANCHOR_LINE_CHARS: usize = 42;
const HTTP_CONNECT_TIMEOUT_SECS: u64 = 6;
const HTTP_TOTAL_TIMEOUT_SECS: u64 = 20;
const LOCAL_CLI_TIMEOUT_MS: u64 = 12_000;
const MAX_HTTP_RESPONSE_BYTES: u64 = 64 * 1024;
const MAX_CLI_STDOUT_BYTES: usize = 32 * 1024;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndpointMode {
    CloudHttps,
    LocalLoopback,
}

#[derive(Debug, Clone)]
pub struct ParsedHttpUrl {
    pub scheme: String,
    pub host: String,
    pub port: u16,
    pub normalized_url: String,
}

/// Parses an HTTP/HTTPS URL strictly without pulling an external URL crate,
/// rejecting embedded credentials (`user:pass@`), backslashes (`\`), fragments, whitespace, and control chars.
pub fn parse_http_url(raw: &str) -> Result<ParsedHttpUrl, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 1024
        || trimmed
            .bytes()
            .any(|b| b <= 0x20 || b == 0x7f || b == b'#' || b == b'\\')
    {
        return Err("无效的接口 URL（包含非法字符、反斜杠或为空）".to_string());
    }

    let (scheme, rest) = if let Some(r) = trimmed.strip_prefix("https://") {
        ("https".to_string(), r)
    } else if let Some(r) = trimmed.strip_prefix("http://") {
        ("http".to_string(), r)
    } else {
        return Err("仅支持 https:// 或本地 http:// 接口地址".to_string());
    };

    let authority_end = rest.find(['/', '?']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.is_empty() || authority.contains('@') || authority.contains('%') {
        return Err("接口 URL 主机部分不得包含认证凭据、百分号编码或空主机名".to_string());
    }

    let (host, port_opt) = if let Some(bracketed) = authority.strip_prefix('[') {
        let close = bracketed
            .find(']')
            .ok_or_else(|| "无效的 IPv6 主机地址".to_string())?;
        let h = &bracketed[..close];
        let after = &bracketed[close + 1..];
        let p = if after.is_empty() {
            None
        } else if let Some(ps) = after.strip_prefix(':') {
            Some(
                ps.parse::<u16>()
                    .map_err(|_| "无效的端口号".to_string())?,
            )
        } else {
            return Err("无效的 IPv6 端口语法".to_string());
        };
        (h.to_string(), p)
    } else if let Some(colon) = authority.rfind(':') {
        let h = &authority[..colon];
        let ps = &authority[colon + 1..];
        let p = ps
            .parse::<u16>()
            .map_err(|_| "无效的端口号".to_string())?;
        (h.to_string(), Some(p))
    } else {
        (authority.to_string(), None)
    };

    if host.is_empty() || host.contains(':') && !authority.starts_with('[') {
        return Err("无效的主机名".to_string());
    }
    let default_port = if scheme == "https" { 443 } else { 80 };
    let port = port_opt.unwrap_or(default_port);

    Ok(ParsedHttpUrl {
        scheme,
        host,
        port,
        normalized_url: trimmed.to_string(),
    })
}

/// Returns `true` if an IP address is loopback, private RFC1918, link-local / cloud IMDS
/// (`169.254.169.254`), CGNAT (`100.64.0.0/10`), multicast, or unspecified.
pub fn is_forbidden_cloud_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_forbidden_ipv4(v4),
        IpAddr::V6(v6) => is_forbidden_ipv6(v6),
    }
}

fn is_forbidden_ipv4(v4: Ipv4Addr) -> bool {
    let o = v4.octets();
    v4.is_loopback()
        || v4.is_private()
        || v4.is_link_local()
        || v4.is_unspecified()
        || v4.is_broadcast()
        || v4.is_multicast()
        || v4.is_documentation()
        // 0.0.0.0/8 ("this network")
        || o[0] == 0
        // 100.64.0.0/10 (Carrier-Grade NAT / cloud internal)
        || (o[0] == 100 && (o[1] & 0b1100_0000) == 64)
        // 198.18.0.0/15 (benchmarking)
        || (o[0] == 198 && (o[1] == 18 || o[1] == 19))
        // 240.0.0.0/4 (reserved)
        || o[0] >= 240
}

fn extract_embedded_ipv4(segs: &[u16; 8]) -> Option<Ipv4Addr> {
    let from_words = |hi: u16, lo: u16| -> Ipv4Addr {
        Ipv4Addr::new((hi >> 8) as u8, hi as u8, (lo >> 8) as u8, lo as u8)
    };
    // IPv4-mapped `::ffff:a.b.c.d`, SIIT `::ffff:0:a.b.c.d`, or IPv4-compatible `::a.b.c.d`
    if segs[0..4] == [0, 0, 0, 0]
        && ((segs[4] == 0 && segs[5] == 0xffff)
            || (segs[4] == 0xffff && segs[5] == 0)
            || (segs[4] == 0 && segs[5] == 0 && (segs[6] != 0 || segs[7] > 1)))
    {
        return Some(from_words(segs[6], segs[7]));
    }
    // NAT64 well-known `64:ff9b::/96` and local-use `64:ff9b:1::/48`
    if segs[0] == 0x0064
        && segs[1] == 0xff9b
        && ((segs[2..6] == [0, 0, 0, 0]) || segs[2] == 0x0001)
    {
        return Some(from_words(segs[6], segs[7]));
    }
    // 6to4 `2002::/16` embeds IPv4 in `segs[1..3]`
    if segs[0] == 0x2002 {
        return Some(from_words(segs[1], segs[2]));
    }
    None
}

fn is_forbidden_ipv6(v6: Ipv6Addr) -> bool {
    if let Some(mapped) = v6.to_ipv4_mapped() {
        return is_forbidden_ipv4(mapped);
    }
    let segs = v6.segments();
    if let Some(embedded_v4) = extract_embedded_ipv4(&segs) {
        return is_forbidden_ipv4(embedded_v4);
    }
    v6.is_loopback()
        || v6.is_unspecified()
        || v6.is_multicast()
        // Unique Local Addresses fc00::/7
        || (segs[0] & 0xfe00) == 0xfc00
        // Link-local fe80::/10
        || (segs[0] & 0xffc0) == 0xfe80
        // Site-local deprecated fec0::/10
        || (segs[0] & 0xffc0) == 0xfec0
        // Documentation 2001:db8::/32 & Teredo 2001:0000::/32
        || (segs[0] == 0x2001 && (segs[1] == 0x0db8 || segs[1] == 0x0000))
}

/// Validates URL scheme + DNS resolution against SSRF & DNS Rebinding attacks,
/// returning pinned `SocketAddr`s to inject directly into `ureq::Resolver`.
pub fn resolve_and_validate_endpoint(
    raw_url: &str,
    mode: EndpointMode,
) -> Result<(ParsedHttpUrl, Vec<SocketAddr>), String> {
    let parsed = parse_http_url(raw_url)?;
    match mode {
        EndpointMode::CloudHttps => {
            if parsed.scheme != "https" {
                return Err("云端 API 模式强制要求 https:// 协议以保护 API Key 安全".to_string());
            }
            let host_lower = parsed.host.to_ascii_lowercase();
            if host_lower == "localhost"
                || host_lower.ends_with(".localhost")
                || host_lower.ends_with(".local")
                || host_lower.ends_with(".internal")
            {
                return Err("云端 API 模式禁止访问本地或内网域名".to_string());
            }
            let addrs: Vec<SocketAddr> = (parsed.host.as_str(), parsed.port)
                .to_socket_addrs()
                .map_err(|e| format!("无法解析目标域名 {}: {}", parsed.host, e))?
                .collect();
            if addrs.is_empty() {
                return Err(format!("域名 {} 未返回任何有效 IP", parsed.host));
            }
            if addrs.iter().any(|a| is_forbidden_cloud_ip(a.ip())) {
                return Err("已拦截私有地址、回环地址或云元数据 SSRF 目标".to_string());
            }
            Ok((parsed, addrs))
        }
        EndpointMode::LocalLoopback => {
            let host_lower = parsed.host.to_ascii_lowercase();
            if host_lower != "127.0.0.1" && host_lower != "localhost" && host_lower != "::1" {
                return Err(
                    "本地 Ollama / LM Studio 模式仅允许连接 127.0.0.1 / localhost / [::1] 回环地址"
                        .to_string(),
                );
            }
            let addrs: Vec<SocketAddr> = (parsed.host.as_str(), parsed.port)
                .to_socket_addrs()
                .map_err(|e| format!("无法解析本地回环地址: {e}"))?
                .filter(|a| a.ip().is_loopback())
                .collect();
            if addrs.is_empty() {
                return Err("本地地址解析结果不含有效回环 IP（疑似 DNS Rebinding）".to_string());
            }
            Ok((parsed, addrs))
        }
    }
}

struct PinnedResolver {
    addrs: Vec<SocketAddr>,
}

impl ureq::Resolver for PinnedResolver {
    fn resolve(&self, _netloc: &str) -> io::Result<Vec<SocketAddr>> {
        Ok(self.addrs.clone())
    }
}

pub(crate) fn shared_native_tls_connector() -> Result<Arc<ureq::native_tls::TlsConnector>, String> {
    static TLS_CONNECTOR: OnceLock<Result<Arc<ureq::native_tls::TlsConnector>, String>> =
        OnceLock::new();
    TLS_CONNECTOR
        .get_or_init(|| {
            ureq::native_tls::TlsConnector::new()
                .map(Arc::new)
                .map_err(|e| format!("初始化系统原生 TLS 失败: {e}"))
        })
        .clone()
}

/// Builds an SSRF-pinned `ureq::Agent` wired with the OS native TLS stack (`SChannel` / `Security.framework`).
/// Note: in `ureq 2.x` with `default-features = false, features = ["native-tls"]`, `.tls_connector(...)`
/// MUST be registered explicitly, otherwise `https://` fails with `ErrorKind::UnknownScheme`!
pub fn build_pinned_http_agent(addrs: Vec<SocketAddr>) -> Result<ureq::Agent, String> {
    let tls = shared_native_tls_connector()?;
    Ok(ureq::AgentBuilder::new()
        .tls_connector(tls)
        .timeout_connect(Duration::from_secs(HTTP_CONNECT_TIMEOUT_SECS))
        .timeout(Duration::from_secs(HTTP_TOTAL_TIMEOUT_SECS))
        .redirects(0)
        .resolver(PinnedResolver { addrs })
        .build())
}

fn post_json_pinned(
    url: &str,
    mode: EndpointMode,
    headers: &[(&str, &str)],
    body: &Value,
) -> Result<Value, String> {
    let (_parsed, addrs) = resolve_and_validate_endpoint(url, mode)?;
    let agent = build_pinned_http_agent(addrs)?;

    let mut req = agent
        .post(url)
        .set("Content-Type", "application/json")
        .set("User-Agent", "TrackA/0.2");
    for (k, v) in headers {
        req = req.set(k, v);
    }

    let resp = match req.send_json(body.clone()) {
        Ok(r) => r,
        Err(ureq::Error::Status(code, r)) => {
            if (300..400).contains(&code) {
                return Err(format!(
                    "已拦截 HTTP {} 重定向以防凭据泄露",
                    code
                ));
            }
            let mut snippet = String::new();
            let _ = r.into_reader().take(512).read_to_string(&mut snippet);
            let safe_err = scrub_secrets(&snippet);
            return Err(format!("模型接口返回 HTTP {}: {}", code, safe_err.trim()));
        }
        Err(ureq::Error::Transport(t)) => {
            let detail = t
                .message()
                .map(|m| format!("{} ({})", t.kind(), scrub_secrets(m)))
                .unwrap_or_else(|| t.kind().to_string());
            return Err(format!("网络请求失败: {detail}"));
        }
    };

    if (300..400).contains(&resp.status()) {
        return Err(format!(
            "已拦截 HTTP {} 重定向以防凭据泄露",
            resp.status()
        ));
    }

    let mut raw_body = String::new();
    resp.into_reader()
        .take(MAX_HTTP_RESPONSE_BYTES)
        .read_to_string(&mut raw_body)
        .map_err(|e| format!("读取模型响应失败: {e}"))?;

    serde_json::from_str::<Value>(&raw_body)
        .map_err(|e| format!("模型响应 JSON 解析失败: {e}"))
}

fn default_base_url_for(mode: &str, format: &str) -> &'static str {
    if mode == "local_ollama" {
        return "http://127.0.0.1:11434/v1";
    }
    match format {
        "anthropic" => "https://api.anthropic.com/v1",
        "gemini" => "https://generativelanguage.googleapis.com/v1beta",
        _ => "https://api.openai.com/v1",
    }
}

fn default_model_for(mode: &str, format: &str) -> &'static str {
    if mode == "local_ollama" {
        return "qwen2.5:7b";
    }
    match format {
        "anthropic" => "claude-haiku-4-5",
        "gemini" => "gemini-2.5-flash",
        _ => "gpt-4.1-mini",
    }
}

fn resolve_cli_executable(tool: &str) -> Result<PathBuf, String> {
    let tool_norm = tool.trim().to_ascii_lowercase();
    if tool_norm != "claude" && tool_norm != "gemini" {
        return Err(format!("本地 CLI 仅支持 claude 或 gemini，收到: {tool}"));
    }

    let mut candidates: Vec<PathBuf> = Vec::new();
    let names: Vec<String> = if cfg!(windows) {
        vec![
            format!("{tool_norm}.exe"),
            format!("{tool_norm}.cmd"),
            tool_norm.clone(),
        ]
    } else {
        vec![tool_norm.clone()]
    };

    let cwd_canon = env::current_dir()
        .ok()
        .and_then(|p| std::fs::canonicalize(p).ok());

    if let Some(path_var) = env::var_os("PATH") {
        for dir in env::split_paths(&path_var) {
            if dir.as_os_str().is_empty() || !dir.is_absolute() {
                continue;
            }
            if cfg!(windows) {
                if let (Some(ref cwd_c), Ok(dir_c)) = (&cwd_canon, std::fs::canonicalize(&dir)) {
                    if cwd_c == &dir_c {
                        continue;
                    }
                }
            }
            for name in &names {
                candidates.push(dir.join(name));
            }
        }
    }

    if let Some(home) = env::var_os("USERPROFILE").or_else(|| env::var_os("HOME")) {
        let h = PathBuf::from(home);
        for extra_dir in [
            h.join(".local").join("bin"),
            h.join("AppData").join("Roaming").join("npm"),
            h.join(".npm-global").join("bin"),
            h.join(".volta").join("bin"),
            h.join(".asdf").join("shims"),
            h.join(".local").join("share").join("mise").join("shims"),
            h.join("bin"),
            PathBuf::from("/opt/homebrew/bin"),
            PathBuf::from("/usr/local/bin"),
            PathBuf::from("/opt/local/bin"),
        ] {
            for name in &names {
                candidates.push(extra_dir.join(name));
            }
        }
        let nvm_nodes = h.join(".nvm").join("versions").join("node");
        if let Ok(entries) = std::fs::read_dir(&nvm_nodes) {
            let mut vers: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
            vers.sort();
            vers.reverse();
            for ver_dir in vers {
                for name in &names {
                    candidates.push(ver_dir.join("bin").join(name));
                }
            }
        }
    }

    let native_env = EnvContext::current_native();
    for cand in candidates {
        if !cand.is_file() || !is_safe_local_file_path(&cand, &native_env) {
            continue;
        }
        if let Ok(canon) = std::fs::canonicalize(&cand) {
            let clean = strip_windows_verbatim(&canon);
            if is_safe_local_file_path(&clean, &native_env) {
                return Ok(clean);
            }
        }
    }

    Err(format!("未在本机 PATH 中找到可用的 `{tool_norm}` CLI"))
}

fn strip_windows_verbatim(path: &Path) -> PathBuf {
    let s = path.to_string_lossy();
    if let Some(stripped) = s.strip_prefix(r"\\?\") {
        if !stripped.to_ascii_lowercase().starts_with("unc\\") {
            return PathBuf::from(stripped);
        }
    }
    path.to_path_buf()
}

fn ensure_llm_sandbox_dir() -> PathBuf {
    let base = tracka_protocol::tracka_data_dir()
        .unwrap_or_else(env::temp_dir)
        .join("llm_sandbox");
    let _ = std::fs::create_dir_all(&base);
    base
}

fn invoke_local_cli(tool: &str, full_prompt: &str) -> Result<String, String> {
    let exe = resolve_cli_executable(tool)?;
    let tool_norm = tool.trim().to_ascii_lowercase();
    let sandbox_dir = ensure_llm_sandbox_dir();

    let mut cmd = if cfg!(windows)
        && exe
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"))
            .unwrap_or(false)
    {
        let sys_root = env::var_os("SystemRoot")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        let cmd_exe = sys_root.join("System32").join("cmd.exe");
        let mut c = Command::new(cmd_exe);
        c.arg("/C").arg(&exe);
        if tool_norm == "claude" {
            c.args(["-p", "--output-format", "text"]);
        } else {
            c.args(["-p", ""]);
        }
        c
    } else {
        let mut c = Command::new(&exe);
        if tool_norm == "claude" {
            c.args(["-p", "--output-format", "text"]);
        } else {
            c.args(["-p", ""]);
        }
        c
    };

    // Critical recursion & sandbox isolation (BH2-03):
    // - `current_dir(&sandbox_dir)`: isolated empty folder so CLI never loads untrusted repo `.claude/` or `.mcp.json`
    // - `TRACKA_INTERNAL=1`: child hooks short-circuit with zero side effects!
    cmd.current_dir(&sandbox_dir)
        .env("TRACKA_INTERNAL", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("启动本机 CLI `{tool_norm}` 失败: {e}"))?;

    // Pipe prompt over stdin (never argv) so zero shell escaping issues or 8KB Windows cmd limit!
    if let Some(mut stdin) = child.stdin.take() {
        let prompt_bytes = full_prompt.as_bytes().to_vec();
        thread::spawn(move || {
            let _ = stdin.write_all(&prompt_bytes);
        });
    }

    let stdout_pipe = child.stdout.take();
    let reader = thread::spawn(move || {
        let mut out = Vec::new();
        if let Some(mut pipe) = stdout_pipe {
            let mut buf = [0u8; 4096];
            while out.len() < MAX_CLI_STDOUT_BYTES {
                let cap = (MAX_CLI_STDOUT_BYTES - out.len()).min(buf.len());
                match pipe.read(&mut buf[..cap]) {
                    Ok(0) => break,
                    Ok(n) => out.extend_from_slice(&buf[..n]),
                    Err(_) => break,
                }
            }
        }
        out
    });

    let deadline = Instant::now() + Duration::from_millis(LOCAL_CLI_TIMEOUT_MS);
    let kill_child_tree = |c: &mut std::process::Child| {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            let pid = c.id().to_string();
            let mut tk = Command::new("taskkill");
            tk.args(["/T", "/F", "/PID", &pid])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .creation_flags(CREATE_NO_WINDOW);
            let _ = tk.status();
        }
        let _ = c.kill();
        let _ = c.wait();
    };
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) => {
                if Instant::now() >= deadline {
                    kill_child_tree(&mut child);
                    break None;
                }
                thread::sleep(Duration::from_millis(20));
            }
            Err(_) => {
                kill_child_tree(&mut child);
                break None;
            }
        }
    };

    let Some(st) = status else {
        // Detach reader thread on timeout so an orphaned grandchild holding stdout can NEVER
        // permanently deadlock the single-threaded `tracka-llm-worker`!
        drop(reader);
        return Err(format!("本机 CLI `{tool_norm}` 超时 ({}s)", LOCAL_CLI_TIMEOUT_MS / 1000));
    };
    let bytes = reader.join().unwrap_or_default();
    if !st.success() {
        return Err(format!("本机 CLI `{tool_norm}` 执行退出码异常"));
    }
    let text = String::from_utf8_lossy(&bytes).trim().to_string();
    if text.is_empty() {
        return Err(format!("本机 CLI `{tool_norm}` 返回为空"));
    }
    Ok(text)
}

/// Core 3-source text completion dispatcher (Cloud BYOK / Local Ollama / Local CLI).
pub fn invoke_llm_completion(
    settings: &AppSettings,
    vault: &dyn CredentialVault,
    system_prompt: &str,
    user_prompt: &str,
    max_tokens: u32,
) -> Result<(String, String), String> {
    let mode = settings.llm_mode.trim().to_ascii_lowercase();
    if mode.is_empty() || mode == "off" {
        return Err("智能摘要引擎当前处于关闭状态".to_string());
    }

    // Defense-in-depth: ALWAYS scrub user payload right at the outbound boundary!
    let safe_user_prompt = scrub_secrets(user_prompt);

    if mode == "local_cli" {
        let tool = if settings.llm_cli_tool.eq_ignore_ascii_case("gemini") {
            "gemini"
        } else {
            "claude"
        };
        let combined = format!("{system_prompt}\n\n{safe_user_prompt}");
        let text = invoke_local_cli(tool, &combined)?;
        return Ok((text, format!("CLI:{tool}")));
    }

    let endpoint_mode = if mode == "local_ollama" {
        EndpointMode::LocalLoopback
    } else if mode == "cloud_api" {
        EndpointMode::CloudHttps
    } else {
        return Err(format!("未知的 LLM 运行模式: {mode}"));
    };

    let format = if mode == "local_ollama" {
        "openai"
    } else {
        match settings.llm_provider_format.trim().to_ascii_lowercase().as_str() {
            "anthropic" => "anthropic",
            "gemini" => "gemini",
            _ => "openai",
        }
    };

    let raw_base = settings.llm_base_url.trim();
    let base_url = if raw_base.is_empty() {
        default_base_url_for(&mode, format)
    } else {
        raw_base
    }
    .trim_end_matches('/');

    let model = if settings.llm_model.trim().is_empty() {
        default_model_for(&mode, format).to_string()
    } else {
        settings.llm_model.trim().to_string()
    };

    // Strictly isolate OS Credential Vault reads to CloudHttps ONLY (BH2-01):
    // NEVER read or attach cloud API keys over plaintext HTTP `local_ollama`!
    let api_key = if endpoint_mode == EndpointMode::CloudHttps {
        let key = vault
            .get_api_key(LLM_API_KEY_SLOT)
            .map_err(|e| e.to_string())?;
        if key.as_deref().unwrap_or("").trim().is_empty() {
            return Err("云端 API 模式尚未配置 API Key（请先存入系统凭据库）".to_string());
        }
        key
    } else {
        None
    };

    let label = if mode == "local_ollama" {
        format!("Ollama:{model}")
    } else {
        format!("{format}:{model}")
    };

    match format {
        "anthropic" => {
            let url = if base_url.ends_with("/messages") {
                base_url.to_string()
            } else {
                format!("{base_url}/messages")
            };
            let key_str = api_key.unwrap_or_default();
            let headers = [
                ("x-api-key", key_str.as_str()),
                ("anthropic-version", "2023-06-01"),
            ];
            let body = json!({
                "model": model,
                "max_tokens": max_tokens,
                "system": system_prompt,
                "messages": [{ "role": "user", "content": safe_user_prompt }]
            });
            let resp = post_json_pinned(&url, endpoint_mode, &headers, &body)?;
            let text = resp
                .get("content")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|item| item.get("text").and_then(|t| t.as_str()))
                        .collect::<Vec<_>>()
                        .join("\n")
                })
                .unwrap_or_default();
            if text.trim().is_empty() {
                return Err("Anthropic 接口未返回文本内容".to_string());
            }
            Ok((text, label))
        }
        "gemini" => {
            if model.contains('/') || model.contains("..") || model.contains('?') {
                return Err("无效的 Gemini 模型名称".to_string());
            }
            let url = if base_url.contains(":generateContent") {
                base_url.to_string()
            } else {
                format!("{base_url}/models/{model}:generateContent")
            };
            let key_str = api_key.unwrap_or_default();
            let headers = [("x-goog-api-key", key_str.as_str())];
            let body = json!({
                "system_instruction": { "parts": [{ "text": system_prompt }] },
                "contents": [{ "role": "user", "parts": [{ "text": safe_user_prompt }] }],
                "generationConfig": {
                    "temperature": 0.2,
                    "maxOutputTokens": max_tokens
                }
            });
            let resp = post_json_pinned(&url, endpoint_mode, &headers, &body)?;
            let text = resp
                .get("candidates")
                .and_then(|v| v.as_array())
                .and_then(|arr| arr.first())
                .and_then(|c| c.get("content"))
                .and_then(|c| c.get("parts"))
                .and_then(|p| p.as_array())
                .map(|parts| {
                    parts
                        .iter()
                        .filter_map(|p| p.get("text").and_then(|t| t.as_str()))
                        .collect::<Vec<_>>()
                        .join("\n")
                })
                .unwrap_or_default();
            if text.trim().is_empty() {
                return Err("Gemini 接口未返回文本内容".to_string());
            }
            Ok((text, label))
        }
        _ => {
            // OpenAI-compatible (`/v1/chat/completions`) — also covers Ollama / LM Studio / DeepSeek
            let url = if base_url.ends_with("/chat/completions") {
                base_url.to_string()
            } else {
                format!("{base_url}/chat/completions")
            };
            let auth_header = api_key
                .as_deref()
                .filter(|k| !k.is_empty())
                .map(|k| format!("Bearer {k}"));
            let mut headers: Vec<(&str, &str)> = Vec::new();
            if let Some(ref auth) = auth_header {
                headers.push(("Authorization", auth.as_str()));
            }
            let body = json!({
                "model": model,
                "temperature": 0.2,
                "max_tokens": max_tokens,
                "messages": [
                    { "role": "system", "content": system_prompt },
                    { "role": "user", "content": safe_user_prompt }
                ]
            });
            let resp = post_json_pinned(&url, endpoint_mode, &headers, &body)?;
            let msg_opt = resp
                .get("choices")
                .and_then(|v| v.as_array())
                .and_then(|arr| arr.first())
                .and_then(|c| c.get("message"));
            let content_text = msg_opt
                .and_then(|m| m.get("content"))
                .map(|c| {
                    if let Some(s) = c.as_str() {
                        s.to_string()
                    } else if let Some(arr) = c.as_array() {
                        arr.iter()
                            .filter_map(|blk| blk.get("text").and_then(|t| t.as_str()))
                            .collect::<Vec<_>>()
                            .join("\n")
                    } else {
                        String::new()
                    }
                })
                .unwrap_or_default();
            let cleaned = strip_think_blocks(&content_text);
            let final_text = if !cleaned.trim().is_empty() {
                cleaned
            } else {
                // Fallback for thinking/reasoning models (e.g. deepseek-v4-flash / deepseek-reasoner)
                // when `content` is empty during short connectivity pings
                msg_opt
                    .and_then(|m| {
                        m.get("reasoning_content")
                            .or_else(|| m.get("reasoning"))
                            .and_then(|r| r.as_str())
                    })
                    .map(strip_think_blocks)
                    .unwrap_or_default()
            };
            if final_text.trim().is_empty() {
                return Err("OpenAI 兼容接口未返回文本内容".to_string());
            }
            Ok((final_text, label))
        }
    }
}

fn fnv1a_64_hex(input: &str) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &b in input.as_bytes() {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{:016x}", hash)
}

fn truncate_utf8_bytes(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_string()
}

/// Builds a secret-scrubbed, <=3.5KB sampling snapshot and deterministic `source_hash` for a session.
pub fn build_session_sampling_context(s: &SessionRecord) -> (String, String) {
    let mut raw = String::with_capacity(1024);
    raw.push_str(&format!("项目: {}\n", s.project_name));
    if let Some(ref b) = s.git_branch {
        raw.push_str(&format!("分支: {b}\n"));
    }
    raw.push_str(&format!("Agent: {}\n", s.agent.display_name()));
    raw.push_str(&format!("状态: {}\n", s.status.as_str()));
    if let Some(ref r) = s.status_reason {
        if !r.trim().is_empty() {
            raw.push_str(&format!("卡点/原因: {}\n", r.trim()));
        }
    }
    if let Some(ref g) = s.context.goal {
        if !g.trim().is_empty() {
            raw.push_str(&format!("目标: {}\n", g.trim()));
        }
    }
    if let Some(ref n) = s.context.user_note {
        if !n.trim().is_empty() {
            raw.push_str(&format!("个人备忘: {}\n", n.trim()));
        }
    }
    if let Some(ref f) = s.context.current_focus {
        if !f.trim().is_empty() {
            raw.push_str(&format!("当前焦点: {}\n", f.trim()));
        }
    }
    if !s.context.steps.is_empty() {
        raw.push_str("步骤:\n");
        for st in s.context.steps.iter().take(10) {
            raw.push_str(&format!("- [{}] {}\n", st.status, st.title));
        }
    }
    if !s.context.modified_files.is_empty() {
        raw.push_str("改动文件: ");
        let sample: Vec<&str> = s
            .context
            .modified_files
            .iter()
            .rev()
            .take(12)
            .map(String::as_str)
            .collect();
        raw.push_str(&sample.join(", "));
        raw.push('\n');
    }
    if let Some(ref lt) = s.context.last_tool_call {
        if !lt.trim().is_empty() {
            raw.push_str(&format!("最近工具: {}\n", lt.trim()));
        }
    }
    if let Some(ref c) = s.context.last_agent_conclusion {
        if !c.trim().is_empty() {
            raw.push_str(&format!("最新结论: {}\n", c.trim()));
        }
    }

    // Scrub secrets BEFORE truncating to 3.5 KB so nothing straddling the cut leaks
    let scrubbed = scrub_secrets(&raw);
    let bounded = truncate_utf8_bytes(&scrubbed, MAX_SAMPLING_CONTEXT_BYTES);
    let hash = fnv1a_64_hex(&bounded);
    (bounded, hash)
}

fn sanitize_anchor_line(raw: &str, fallback: &str) -> String {
    let scrubbed = scrub_secrets(raw);
    let single_line: String = scrubbed
        .replace(['\r', '\n', '\t'], " ")
        .trim()
        .trim_matches(|c: char| c == '"' || c == '\'' || c == '`' || c == '-' || c == '*')
        .trim()
        .to_string();
    let cleaned = if single_line.is_empty() {
        fallback.to_string()
    } else {
        single_line
    };
    let chars: Vec<char> = cleaned.chars().collect();
    if chars.len() > MAX_ANCHOR_LINE_CHARS {
        let mut s: String = chars[..MAX_ANCHOR_LINE_CHARS.saturating_sub(1)]
            .iter()
            .collect();
        s.push('…');
        s
    } else {
        cleaned
    }
}

/// Strips `<think>...</think>` blocks emitted inline by DeepSeek / Qwen / reasoning gateways.
pub fn strip_think_blocks(raw: &str) -> String {
    let mut current = raw.to_string();
    while let Some(start) = current.find("<think>") {
        if let Some(rel_end) = current[start + 7..].find("</think>") {
            let end = start + 7 + rel_end + 8;
            current.replace_range(start..end, "");
        } else {
            // Unclosed `<think>`: keep anything before `<think>` if non-empty
            let before = current[..start].trim();
            if !before.is_empty() {
                current.truncate(start);
            }
            break;
        }
    }
    current.trim().to_string()
}

fn extract_json_object(raw: &str) -> Option<Value> {
    let stripped = strip_think_blocks(raw);
    let trimmed = stripped.trim();
    if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
        if v.is_object() {
            return Some(v);
        }
    }
    // Strip markdown code fence or locate outer `{ ... }`
    let start = trimmed.find('{')?;
    let end = trimmed.rfind('}')?;
    if end > start {
        serde_json::from_str::<Value>(&trimmed[start..=end])
            .ok()
            .filter(|v| v.is_object())
    } else {
        None
    }
}

fn fallback_next_action(s: &SessionRecord) -> &'static str {
    match s.status {
        SessionStatus::WaitingApproval => "检查命令风险后批准或拒绝",
        SessionStatus::WaitingInput => "回到终端回复 Agent 提问",
        SessionStatus::Error => "排查报错堆栈并修复后重试",
        SessionStatus::Completed => "复核改动并运行测试确认",
        _ => "按当前步骤继续推进",
    }
}

/// Generates a structured 3-line Memory Anchor (`意图 / 进展 / 下一步`, each `<= 42` chars, scrubbed).
pub fn generate_memory_anchor(
    settings: &AppSettings,
    vault: &dyn CredentialVault,
    session: &SessionRecord,
) -> Result<MemoryAnchor, String> {
    let (sampled_ctx, source_hash) = build_session_sampling_context(session);

    let system_prompt = "你是研发任务上下文提炼器。请严格输出一个合法 JSON 对象，且不包含任何 Markdown 或解释文字，字段固定为：{\"intent\":\"...\",\"progress\":\"...\",\"next_action\":\"...\"}。要求：简体中文，0 emoji，每项不超过 38 字，直击工程事实。";
    let user_prompt = format!("请提炼以下 AI 编码会话的三行记忆锚点：\n\n{sampled_ctx}");

    let (raw_reply, provider_label) =
        invoke_llm_completion(settings, vault, system_prompt, &user_prompt, 1024)?;

    let fallback_intent = session
        .context
        .goal
        .as_deref()
        .unwrap_or(&session.project_name);
    let fallback_progress = session
        .context
        .last_agent_conclusion
        .as_deref()
        .or(session.context.current_focus.as_deref())
        .unwrap_or("已同步当前工作区进度");
    let fallback_next = fallback_next_action(session);

    let (intent_raw, progress_raw, next_raw) = if let Some(obj) = extract_json_object(&raw_reply) {
        (
            obj.get("intent")
                .and_then(|v| v.as_str())
                .unwrap_or(fallback_intent)
                .to_string(),
            obj.get("progress")
                .and_then(|v| v.as_str())
                .unwrap_or(fallback_progress)
                .to_string(),
            obj.get("next_action")
                .and_then(|v| v.as_str())
                .unwrap_or(fallback_next)
                .to_string(),
        )
    } else {
        let lines: Vec<&str> = raw_reply
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect();
        (
            lines.first().copied().unwrap_or(fallback_intent).to_string(),
            lines
                .get(1)
                .copied()
                .unwrap_or(fallback_progress)
                .to_string(),
            lines.get(2).copied().unwrap_or(fallback_next).to_string(),
        )
    };

    Ok(MemoryAnchor {
        intent: sanitize_anchor_line(&intent_raw, fallback_intent),
        progress: sanitize_anchor_line(&progress_raw, fallback_progress),
        next_action: sanitize_anchor_line(&next_raw, fallback_next),
        source_hash,
        provider_label,
        updated_at_ms: now_epoch_ms(),
    })
}

/// Generates a compact context handoff prompt for opening a fresh AI session (PRD v0.2 M1/M2).
/// Falls back seamlessly to enhanced local Markdown when LLM is off or temporarily unavailable.
pub fn generate_smart_handoff_prompt(
    settings: &AppSettings,
    vault: &dyn CredentialVault,
    session: &SessionRecord,
    git_diff: Option<&GitDiffSnapshot>,
) -> String {
    let mut base_md = export_session_handoff_markdown(session);
    if let Some(diff) = git_diff {
        if diff.is_git_repo && !diff.files.is_empty() {
            base_md.push_str(&format!(
                "\n## 实时工作区 Git Diff 统计 ({} files · +{} -{})\n\n",
                diff.files.len(),
                diff.total_insertions,
                diff.total_deletions
            ));
            for f in diff.files.iter().take(12) {
                base_md.push_str(&format!(
                    "- `{}` (+{} -{})\n",
                    f.rel_path, f.insertions, f.deletions
                ));
            }
        }
    }

    if settings.llm_mode.trim().eq_ignore_ascii_case("off") || settings.llm_mode.trim().is_empty() {
        return base_md;
    }

    let system_prompt = "你是资深架构师，请将下面即将超限的 AI 编码会话压缩为一份高密度、可直接粘贴到新会话开头的交接 Prompt（Markdown，0 emoji，不超过 500 字），必须包含：1) 明确目标；2) 已完成与涉及文件；3) 待解决卡点与立即执行的下一步。";
    let bounded_input = truncate_utf8_bytes(&scrub_secrets(&base_md), MAX_SAMPLING_CONTEXT_BYTES);

    match invoke_llm_completion(settings, vault, system_prompt, &bounded_input, 1600) {
        Ok((compressed, _)) if !compressed.trim().is_empty() => {
            scrub_secrets(strip_think_blocks(&compressed).trim())
        }
        _ => base_md,
    }
}

/// Tests connectivity and measures round-trip latency against the currently configured LLM engine.
pub fn test_llm_connection(
    settings: &AppSettings,
    vault: &dyn CredentialVault,
) -> LlmTestResult {
    let start = Instant::now();
    let mode = settings.llm_mode.trim().to_ascii_lowercase();
    if mode.is_empty() || mode == "off" {
        return LlmTestResult {
            ok: false,
            latency_ms: 0,
            message: "请先选择一种摘要引擎模式（云端 API / 本地 Ollama / 本地 CLI）".to_string(),
            model: None,
        };
    }

    match invoke_llm_completion(
        settings,
        vault,
        "Reply with OK only.",
        "Ping",
        128,
    ) {
        Ok((_reply, label)) => LlmTestResult {
            ok: true,
            latency_ms: start.elapsed().as_millis() as u64,
            message: format!("连接成功 ({label})"),
            model: Some(label),
        },
        Err(err) => LlmTestResult {
            ok: false,
            latency_ms: start.elapsed().as_millis() as u64,
            message: scrub_secrets(&err),
            model: None,
        },
    }
}

/// Returns whether a session status transition warrants automatic background LLM summarization.
pub fn should_auto_summarize_status(status: SessionStatus) -> bool {
    matches!(
        status,
        SessionStatus::WaitingApproval
            | SessionStatus::WaitingInput
            | SessionStatus::Completed
            | SessionStatus::Error
    )
}
