//! Minimal, zero-extra-dependency RFC 6455 `wss://` WebSocket client over `ureq::native_tls`.
//! Designed for outbound persistent long connections (Feishu/Lark `pbbp2` binary frames).

use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::time::Duration;

const WS_MAGIC_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
const MAX_WS_FRAME_BYTES: usize = 2 * 1024 * 1024;
const MAX_HANDSHAKE_HEADER_BYTES: usize = 16 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WsMessage {
    Text(String),
    Binary(Vec<u8>),
    Ping(Vec<u8>),
    Pong(Vec<u8>),
    Close(Option<u16>, String),
}

pub struct WssClient {
    stream: ureq::native_tls::TlsStream<TcpStream>,
    read_buf: Vec<u8>,
    read_pos: usize,
}

impl WssClient {
    /// Connects to a `wss://` endpoint whose host passes the caller-supplied allowlist predicate.
    pub fn connect(
        raw_url: &str,
        connect_timeout: Duration,
        read_timeout: Duration,
        is_allowed_host: impl Fn(&str) -> bool,
    ) -> Result<Self, String> {
        let parsed = parse_wss_url(raw_url)?;
        if !is_allowed_host(&parsed.host) {
            return Err(format!("拒绝连接非官方白名单 WebSocket 域名: {}", parsed.host));
        }

        let addrs: Vec<SocketAddr> = (parsed.host.as_str(), parsed.port)
            .to_socket_addrs()
            .map_err(|e| format!("无法解析 WebSocket 域名 {}: {e}", parsed.host))?
            .collect();
        if addrs.is_empty() {
            return Err(format!("WebSocket 域名 {} 未返回任何 IP", parsed.host));
        }

        let mut last_err = None;
        let mut tcp_opt = None;
        for addr in addrs {
            match TcpStream::connect_timeout(&addr, connect_timeout) {
                Ok(s) => {
                    tcp_opt = Some(s);
                    break;
                }
                Err(e) => last_err = Some(e),
            }
        }
        let tcp = tcp_opt.ok_or_else(|| {
            format!(
                "连接 {} 失败: {}",
                parsed.host,
                last_err
                    .map(|e| e.to_string())
                    .unwrap_or_else(|| "timeout".to_string())
            )
        })?;
        let _ = tcp.set_nodelay(true);
        let _ = tcp.set_read_timeout(Some(connect_timeout));
        let _ = tcp.set_write_timeout(Some(Duration::from_secs(10)));

        let connector = ureq::native_tls::TlsConnector::new()
            .map_err(|e| format!("初始化原生 TLS 失败: {e}"))?;
        let mut tls = connector
            .connect(&parsed.host, tcp)
            .map_err(|e| format!("TLS 握手失败 ({}): {e}", parsed.host))?;

        // Generate 16-byte random Sec-WebSocket-Key
        let mut key_bytes = [0u8; 16];
        getrandom::getrandom(&mut key_bytes)
            .map_err(|e| format!("生成 WebSocket 握手随机数失败: {e}"))?;
        let ws_key = base64_encode(&key_bytes);
        let expected_accept = compute_ws_accept(&ws_key);

        let host_hdr = if parsed.port == 443 {
            parsed.host.clone()
        } else {
            format!("{}:{}", parsed.host, parsed.port)
        };
        let req = format!(
            "GET {} HTTP/1.1\r\nHost: {}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {}\r\nSec-WebSocket-Version: 13\r\nUser-Agent: TrackA/0.5\r\n\r\n",
            parsed.path_and_query, host_hdr, ws_key
        );
        tls.write_all(req.as_bytes())
            .and_then(|()| tls.flush())
            .map_err(|e| format!("发送 WebSocket 升级请求失败: {e}"))?;

        // Read HTTP 101 response headers (preserving any pipelined WebSocket bytes after `\r\n\r\n`)
        let mut raw = Vec::with_capacity(1024);
        let mut tmp = [0u8; 1024];
        let header_end = loop {
            let n = tls
                .read(&mut tmp)
                .map_err(|e| format!("读取 WebSocket 握手响应失败: {e}"))?;
            if n == 0 {
                return Err("WebSocket 握手阶段对端关闭连接".to_string());
            }
            raw.extend_from_slice(&tmp[..n]);
            if let Some(pos) = find_crlf_crlf(&raw) {
                break pos;
            }
            if raw.len() > MAX_HANDSHAKE_HEADER_BYTES {
                return Err("WebSocket 握手响应头超出安全上限".to_string());
            }
        };

        let header_text = String::from_utf8_lossy(&raw[..header_end]);
        let mut lines = header_text.split("\r\n");
        let status_line = lines.next().unwrap_or("");
        if !status_line.contains(" 101 ") {
            return Err(format!("WebSocket 握手被拒绝: {status_line}"));
        }
        let mut accept_ok = false;
        for line in lines {
            if let Some((k, v)) = line.split_once(':') {
                if k.trim().eq_ignore_ascii_case("sec-websocket-accept")
                    && v.trim() == expected_accept
                {
                    accept_ok = true;
                }
            }
        }
        if !accept_ok {
            return Err("WebSocket Sec-WebSocket-Accept 校验失败".to_string());
        }

        let _ = tls.get_ref().set_read_timeout(Some(read_timeout));
        let leftover = raw[header_end + 4..].to_vec();
        Ok(Self {
            stream: tls,
            read_buf: leftover,
            read_pos: 0,
        })
    }

    pub fn send_binary(&mut self, payload: &[u8]) -> Result<(), String> {
        self.send_frame(0x2, payload)
    }

    pub fn send_text(&mut self, text: &str) -> Result<(), String> {
        self.send_frame(0x1, text.as_bytes())
    }

    pub fn send_ping(&mut self, payload: &[u8]) -> Result<(), String> {
        self.send_frame(0x9, payload)
    }

    pub fn send_pong(&mut self, payload: &[u8]) -> Result<(), String> {
        self.send_frame(0xA, payload)
    }

    pub fn send_close(&mut self) -> Result<(), String> {
        self.send_frame(0x8, &[])
    }

    fn send_frame(&mut self, opcode: u8, payload: &[u8]) -> Result<(), String> {
        let mut mask = [0u8; 4];
        getrandom::getrandom(&mut mask).map_err(|e| format!("mask rng failed: {e}"))?;
        let frame = encode_client_frame(opcode, payload, mask);
        self.stream
            .write_all(&frame)
            .and_then(|()| self.stream.flush())
            .map_err(|e| format!("发送 WebSocket 帧失败: {e}"))
    }

    /// Reads the next complete WebSocket message (automatically reassembling fragmented frames).
    /// Returns `Ok(None)` when a read timeout occurs (allowing callers to send heartbeats or stop).
    pub fn read_message(&mut self) -> Result<Option<WsMessage>, String> {
        let mut frag_opcode: Option<u8> = None;
        let mut frag_buf: Vec<u8> = Vec::new();

        loop {
            let (fin, opcode, payload) = match self.read_raw_frame()? {
                Some(f) => f,
                None => {
                    if frag_opcode.is_some() {
                        // Continue waiting briefly for remaining fragment bytes
                        continue;
                    }
                    return Ok(None);
                }
            };

            match opcode {
                // Control frames (may arrive interleaved between fragments)
                0x8 => {
                    let (code, reason) = if payload.len() >= 2 {
                        let c = u16::from_be_bytes([payload[0], payload[1]]);
                        let r = String::from_utf8_lossy(&payload[2..]).into_owned();
                        (Some(c), r)
                    } else {
                        (None, String::new())
                    };
                    return Ok(Some(WsMessage::Close(code, reason)));
                }
                0x9 => return Ok(Some(WsMessage::Ping(payload))),
                0xA => return Ok(Some(WsMessage::Pong(payload))),
                0x1 | 0x2 => {
                    if fin {
                        if opcode == 0x1 {
                            return Ok(Some(WsMessage::Text(
                                String::from_utf8_lossy(&payload).into_owned(),
                            )));
                        }
                        return Ok(Some(WsMessage::Binary(payload)));
                    }
                    frag_opcode = Some(opcode);
                    frag_buf.clear();
                    frag_buf.extend_from_slice(&payload);
                }
                0x0 => {
                    if frag_opcode.is_none() {
                        return Err("收到无效的 WebSocket 续传帧".to_string());
                    }
                    if frag_buf.len().saturating_add(payload.len()) > MAX_WS_FRAME_BYTES {
                        return Err("WebSocket 分片消息超出安全体积上限".to_string());
                    }
                    frag_buf.extend_from_slice(&payload);
                    if fin {
                        let op = frag_opcode.take().unwrap_or(0x2);
                        let full = std::mem::take(&mut frag_buf);
                        if op == 0x1 {
                            return Ok(Some(WsMessage::Text(
                                String::from_utf8_lossy(&full).into_owned(),
                            )));
                        }
                        return Ok(Some(WsMessage::Binary(full)));
                    }
                }
                other => {
                    return Err(format!("不支持的 WebSocket 操作码: 0x{other:x}"));
                }
            }
        }
    }

    fn read_raw_frame(&mut self) -> Result<Option<(bool, u8, Vec<u8>)>, String> {
        let mut head = [0u8; 2];
        if !self.read_exact_or_timeout(&mut head, true)? {
            return Ok(None);
        }
        let fin = (head[0] & 0x80) != 0;
        let opcode = head[0] & 0x0F;
        let masked = (head[1] & 0x80) != 0;
        let mut len = (head[1] & 0x7F) as usize;

        if len == 126 {
            let mut ext = [0u8; 2];
            self.read_exact_or_timeout(&mut ext, false)?;
            len = u16::from_be_bytes(ext) as usize;
        } else if len == 127 {
            let mut ext = [0u8; 8];
            self.read_exact_or_timeout(&mut ext, false)?;
            let raw_len = u64::from_be_bytes(ext);
            if raw_len > MAX_WS_FRAME_BYTES as u64 {
                return Err("WebSocket 帧超出 2 MiB 安全上限".to_string());
            }
            len = raw_len as usize;
        }
        if len > MAX_WS_FRAME_BYTES {
            return Err("WebSocket 帧超出 2 MiB 安全上限".to_string());
        }

        let mask = if masked {
            let mut m = [0u8; 4];
            self.read_exact_or_timeout(&mut m, false)?;
            Some(m)
        } else {
            None
        };

        let mut payload = vec![0u8; len];
        if len > 0 {
            self.read_exact_or_timeout(&mut payload, false)?;
        }
        if let Some(m) = mask {
            for (i, b) in payload.iter_mut().enumerate() {
                *b ^= m[i % 4];
            }
        }
        Ok(Some((fin, opcode, payload)))
    }

    /// Reads exactly `out.len()` bytes. When `allow_initial_timeout` is true and 0 bytes have been read
    /// from the socket on a timeout, returns `Ok(false)` cleanly.
    fn read_exact_or_timeout(
        &mut self,
        out: &mut [u8],
        allow_initial_timeout: bool,
    ) -> Result<bool, String> {
        let mut filled = 0usize;
        while filled < out.len() {
            if self.read_pos < self.read_buf.len() {
                let avail = self.read_buf.len() - self.read_pos;
                let take = avail.min(out.len() - filled);
                out[filled..filled + take]
                    .copy_from_slice(&self.read_buf[self.read_pos..self.read_pos + take]);
                self.read_pos += take;
                filled += take;
                if self.read_pos >= self.read_buf.len() {
                    self.read_buf.clear();
                    self.read_pos = 0;
                }
                continue;
            }

            let mut tmp = [0u8; 4096];
            match self.stream.read(&mut tmp) {
                Ok(0) => return Err("WebSocket 连接已由远端关闭".to_string()),
                Ok(n) => {
                    self.read_buf.extend_from_slice(&tmp[..n]);
                    self.read_pos = 0;
                }
                Err(e)
                    if e.kind() == io::ErrorKind::WouldBlock
                        || e.kind() == io::ErrorKind::TimedOut =>
                {
                    if allow_initial_timeout && filled == 0 {
                        return Ok(false);
                    }
                    // Continue draining an in-flight frame
                    continue;
                }
                Err(e) => return Err(format!("读取 WebSocket 数据流失败: {e}")),
            }
        }
        Ok(true)
    }
}

pub struct ParsedWssUrl {
    pub host: String,
    pub port: u16,
    pub path_and_query: String,
}

pub fn parse_wss_url(raw: &str) -> Result<ParsedWssUrl, String> {
    let trimmed = raw.trim();
    let rest = trimmed
        .strip_prefix("wss://")
        .ok_or_else(|| "长连接强制要求 wss:// 加密协议".to_string())?;
    if rest.is_empty()
        || rest
            .bytes()
            .any(|b| b <= 0x20 || b == 0x7f || b == b'\\' || b == b'#')
    {
        return Err("无效的 WebSocket URL".to_string());
    }
    let split = rest.find(['/', '?']).unwrap_or(rest.len());
    let authority = &rest[..split];
    if authority.is_empty() || authority.contains('@') {
        return Err("无效的 WebSocket 主机地址".to_string());
    }
    let (host, port) = if let Some((h, p)) = authority.rsplit_once(':') {
        let port_num = p
            .parse::<u16>()
            .map_err(|_| "无效的 WebSocket 端口号".to_string())?;
        (h.to_string(), port_num)
    } else {
        (authority.to_string(), 443)
    };
    let path_and_query = if split < rest.len() {
        let tail = &rest[split..];
        if tail.starts_with('?') {
            format!("/{tail}")
        } else {
            tail.to_string()
        }
    } else {
        "/".to_string()
    };
    Ok(ParsedWssUrl {
        host,
        port,
        path_and_query,
    })
}

pub fn encode_client_frame(opcode: u8, payload: &[u8], mask: [u8; 4]) -> Vec<u8> {
    let mut out = Vec::with_capacity(14 + payload.len());
    out.push(0x80 | (opcode & 0x0F));
    let len = payload.len();
    if len < 126 {
        out.push(0x80 | (len as u8));
    } else if len <= u16::MAX as usize {
        out.push(0x80 | 126);
        out.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        out.push(0x80 | 127);
        out.extend_from_slice(&(len as u64).to_be_bytes());
    }
    out.extend_from_slice(&mask);
    for (i, &b) in payload.iter().enumerate() {
        out.push(b ^ mask[i % 4]);
    }
    out
}

fn find_crlf_crlf(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

pub fn compute_ws_accept(ws_key: &str) -> String {
    let mut combined = String::with_capacity(ws_key.len() + WS_MAGIC_GUID.len());
    combined.push_str(ws_key.trim());
    combined.push_str(WS_MAGIC_GUID);
    let digest = sha1_digest(combined.as_bytes());
    base64_encode(&digest)
}

/// Pure RFC 3174 SHA-1 used strictly for the RFC 6455 `Sec-WebSocket-Accept` handshake check.
fn sha1_digest(data: &[u8]) -> [u8; 20] {
    let mut h0: u32 = 0x6745_2301;
    let mut h1: u32 = 0xEFCD_AB89;
    let mut h2: u32 = 0x98BA_DCFE;
    let mut h3: u32 = 0x1032_5476;
    let mut h4: u32 = 0xC3D2_E1F0;

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = data.to_vec();
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }

        let (mut a, mut b, mut c, mut d, mut e) = (h0, h1, h2, h3, h4);
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A82_7999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1u32),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h0 = h0.wrapping_add(a);
        h1 = h1.wrapping_add(b);
        h2 = h2.wrapping_add(c);
        h3 = h3.wrapping_add(d);
        h4 = h4.wrapping_add(e);
    }

    let mut out = [0u8; 20];
    out[0..4].copy_from_slice(&h0.to_be_bytes());
    out[4..8].copy_from_slice(&h1.to_be_bytes());
    out[8..12].copy_from_slice(&h2.to_be_bytes());
    out[12..16].copy_from_slice(&h3.to_be_bytes());
    out[16..20].copy_from_slice(&h4.to_be_bytes());
    out
}

pub fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    let mut i = 0;
    while i < input.len() {
        let b0 = input[i] as u32;
        let b1 = if i + 1 < input.len() {
            input[i + 1] as u32
        } else {
            0
        };
        let b2 = if i + 2 < input.len() {
            input[i + 2] as u32
        } else {
            0
        };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if i + 1 < input.len() {
            out.push(TABLE[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if i + 2 < input.len() {
            out.push(TABLE[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        i += 3;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc6455_websocket_accept_vector_matches() {
        // Official RFC 6455 Section 1.3 handshake vector
        assert_eq!(
            compute_ws_accept("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
    }

    #[test]
    fn encodes_masked_frames_across_short_and_extended_lengths() {
        let mask = [0x37, 0xFA, 0x21, 0x3D];
        let short = encode_client_frame(0x1, b"Hello", mask);
        assert_eq!(short[0], 0x81);
        assert_eq!(short[1], 0x85);
        assert_eq!(&short[2..6], &mask);
        let unmasked: Vec<u8> = short[6..]
            .iter()
            .enumerate()
            .map(|(i, &b)| b ^ mask[i % 4])
            .collect();
        assert_eq!(unmasked, b"Hello");

        let big_payload = vec![0xAB; 300];
        let ext = encode_client_frame(0x2, &big_payload, mask);
        assert_eq!(ext[0], 0x82);
        assert_eq!(ext[1], 0x80 | 126);
        assert_eq!(u16::from_be_bytes([ext[2], ext[3]]), 300);
        assert_eq!(ext.len(), 2 + 2 + 4 + 300);
    }

    #[test]
    fn parses_wss_urls_and_blocks_plaintext_ws() {
        let p = parse_wss_url("wss://msg-frontier.feishu.cn/ws/v2?device_id=123&service_id=456")
            .unwrap();
        assert_eq!(p.host, "msg-frontier.feishu.cn");
        assert_eq!(p.port, 443);
        assert_eq!(p.path_and_query, "/ws/v2?device_id=123&service_id=456");

        assert!(parse_wss_url("ws://insecure.example.com/ws").is_err());
        assert!(parse_wss_url("wss://user:pass@evil.example.com/ws").is_err());
    }
}
