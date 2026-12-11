//! Pure-Rust Protobuf wire codec for Feishu/Lark official WebSocket long-connection `pbbp2::Frame`.
//! Eliminates external `protoc` / `prost` dependencies while staying 100% wire-compatible.

use std::collections::HashMap;
use std::time::{Duration, Instant};

pub const FRAME_METHOD_CONTROL: i32 = 0;
pub const FRAME_METHOD_DATA: i32 = 1;

pub const HEADER_TYPE: &str = "type";
pub const HEADER_MESSAGE_ID: &str = "message_id";
pub const HEADER_SUM: &str = "sum";
pub const HEADER_SEQ: &str = "seq";
pub const HEADER_BIZ_RT: &str = "biz_rt";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Pbbp2Header {
    pub key: String,
    pub value: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Pbbp2Frame {
    pub seq_id: u64,
    pub log_id: u64,
    pub service: i32,
    pub method: i32,
    pub headers: Vec<Pbbp2Header>,
    pub payload_encoding: String,
    pub payload_type: String,
    pub payload: Vec<u8>,
    pub log_id_new: String,
}

impl Pbbp2Frame {
    pub fn header(&self, key: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|h| h.key == key)
            .map(|h| h.value.as_str())
    }

    pub fn set_header(&mut self, key: impl Into<String>, value: impl Into<String>) {
        let k = key.into();
        let v = value.into();
        if let Some(existing) = self.headers.iter_mut().find(|h| h.key == k) {
            existing.value = v;
        } else {
            self.headers.push(Pbbp2Header { key: k, value: v });
        }
    }

    pub fn new_ping(service: i32) -> Self {
        Self {
            seq_id: 0,
            log_id: 0,
            service,
            method: FRAME_METHOD_CONTROL,
            headers: vec![Pbbp2Header {
                key: HEADER_TYPE.to_string(),
                value: "ping".to_string(),
            }],
            payload_encoding: String::new(),
            payload_type: String::new(),
            payload: Vec::new(),
            log_id_new: String::new(),
        }
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(64 + self.payload.len());
        if self.seq_id != 0 {
            encode_varint_field(&mut out, 1, self.seq_id);
        }
        if self.log_id != 0 {
            encode_varint_field(&mut out, 2, self.log_id);
        }
        if self.service != 0 {
            encode_varint_field(&mut out, 3, self.service as i64 as u64);
        }
        if self.method != 0 {
            encode_varint_field(&mut out, 4, self.method as i64 as u64);
        }
        for hdr in &self.headers {
            let mut hbuf = Vec::with_capacity(hdr.key.len() + hdr.value.len() + 8);
            if !hdr.key.is_empty() {
                encode_bytes_field(&mut hbuf, 1, hdr.key.as_bytes());
            }
            if !hdr.value.is_empty() {
                encode_bytes_field(&mut hbuf, 2, hdr.value.as_bytes());
            }
            encode_bytes_field(&mut out, 5, &hbuf);
        }
        if !self.payload_encoding.is_empty() {
            encode_bytes_field(&mut out, 6, self.payload_encoding.as_bytes());
        }
        if !self.payload_type.is_empty() {
            encode_bytes_field(&mut out, 7, self.payload_type.as_bytes());
        }
        if !self.payload.is_empty() {
            encode_bytes_field(&mut out, 8, &self.payload);
        }
        if !self.log_id_new.is_empty() {
            encode_bytes_field(&mut out, 9, self.log_id_new.as_bytes());
        }
        out
    }

    pub fn decode(data: &[u8]) -> Result<Self, String> {
        let mut frame = Self::default();
        let mut pos = 0usize;
        while pos < data.len() {
            let tag = decode_varint(data, &mut pos)?;
            let field_num = tag >> 3;
            let wire_type = (tag & 0x07) as u8;
            match (field_num, wire_type) {
                (1, 0) => frame.seq_id = decode_varint(data, &mut pos)?,
                (2, 0) => frame.log_id = decode_varint(data, &mut pos)?,
                (3, 0) => frame.service = decode_varint(data, &mut pos)? as i32,
                (4, 0) => frame.method = decode_varint(data, &mut pos)? as i32,
                (5, 2) => {
                    let bytes = decode_len_delimited(data, &mut pos)?;
                    frame.headers.push(decode_header(bytes)?);
                }
                (6, 2) => {
                    let bytes = decode_len_delimited(data, &mut pos)?;
                    frame.payload_encoding = String::from_utf8_lossy(bytes).into_owned();
                }
                (7, 2) => {
                    let bytes = decode_len_delimited(data, &mut pos)?;
                    frame.payload_type = String::from_utf8_lossy(bytes).into_owned();
                }
                (8, 2) => {
                    let bytes = decode_len_delimited(data, &mut pos)?;
                    frame.payload = bytes.to_vec();
                }
                (9, 2) => {
                    let bytes = decode_len_delimited(data, &mut pos)?;
                    frame.log_id_new = String::from_utf8_lossy(bytes).into_owned();
                }
                (_, wt) => skip_field(data, &mut pos, wt)?,
            }
        }
        Ok(frame)
    }
}

fn decode_header(data: &[u8]) -> Result<Pbbp2Header, String> {
    let mut hdr = Pbbp2Header::default();
    let mut pos = 0usize;
    while pos < data.len() {
        let tag = decode_varint(data, &mut pos)?;
        let field_num = tag >> 3;
        let wire_type = (tag & 0x07) as u8;
        match (field_num, wire_type) {
            (1, 2) => {
                let b = decode_len_delimited(data, &mut pos)?;
                hdr.key = String::from_utf8_lossy(b).into_owned();
            }
            (2, 2) => {
                let b = decode_len_delimited(data, &mut pos)?;
                hdr.value = String::from_utf8_lossy(b).into_owned();
            }
            (_, wt) => skip_field(data, &mut pos, wt)?,
        }
    }
    Ok(hdr)
}

fn encode_varint(out: &mut Vec<u8>, mut v: u64) {
    loop {
        if (v & !0x7F) == 0 {
            out.push(v as u8);
            break;
        }
        out.push(((v as u8) & 0x7F) | 0x80);
        v >>= 7;
    }
}

fn encode_varint_field(out: &mut Vec<u8>, field_num: u64, val: u64) {
    encode_varint(out, field_num << 3);
    encode_varint(out, val);
}

fn encode_bytes_field(out: &mut Vec<u8>, field_num: u64, bytes: &[u8]) {
    encode_varint(out, (field_num << 3) | 2);
    encode_varint(out, bytes.len() as u64);
    out.extend_from_slice(bytes);
}

fn decode_varint(data: &[u8], pos: &mut usize) -> Result<u64, String> {
    let mut val: u64 = 0;
    let mut shift = 0u32;
    while *pos < data.len() {
        let b = data[*pos];
        *pos += 1;
        val |= ((b & 0x7F) as u64) << shift;
        if (b & 0x80) == 0 {
            return Ok(val);
        }
        shift += 7;
        if shift >= 64 {
            return Err("Protobuf varint overflow".to_string());
        }
    }
    Err("Unexpected EOF decoding protobuf varint".to_string())
}

fn decode_len_delimited<'a>(data: &'a [u8], pos: &mut usize) -> Result<&'a [u8], String> {
    let len = decode_varint(data, pos)? as usize;
    if *pos + len > data.len() {
        return Err("Unexpected EOF decoding protobuf bytes".to_string());
    }
    let slice = &data[*pos..*pos + len];
    *pos += len;
    Ok(slice)
}

fn skip_field(data: &[u8], pos: &mut usize, wire_type: u8) -> Result<(), String> {
    match wire_type {
        0 => {
            let _ = decode_varint(data, pos)?;
            Ok(())
        }
        1 => {
            if *pos + 8 > data.len() {
                return Err("EOF skipping fixed64".to_string());
            }
            *pos += 8;
            Ok(())
        }
        2 => {
            let _ = decode_len_delimited(data, pos)?;
            Ok(())
        }
        5 => {
            if *pos + 4 > data.len() {
                return Err("EOF skipping fixed32".to_string());
            }
            *pos += 4;
            Ok(())
        }
        other => Err(format!("Unsupported protobuf wire type {other}")),
    }
}

/// Reassembles multi-chunk Feishu `pbbp2` payloads (`sum > 1`) keyed by `message_id`.
#[derive(Default)]
pub struct FrameChunkAssembler {
    buckets: HashMap<String, (Instant, usize, Vec<Option<Vec<u8>>>)>,
}

impl FrameChunkAssembler {
    pub fn push(
        &mut self,
        msg_id: &str,
        sum: usize,
        seq: usize,
        payload: Vec<u8>,
    ) -> Option<Vec<u8>> {
        if sum <= 1 {
            return Some(payload);
        }
        if sum > 32 || seq >= sum {
            return None;
        }
        let now = Instant::now();
        self.buckets
            .retain(|_, (ts, _, _)| now.duration_since(*ts) < Duration::from_secs(15));
        let entry = self
            .buckets
            .entry(msg_id.to_string())
            .or_insert_with(|| (now, sum, vec![None; sum]));
        if entry.1 != sum {
            return None;
        }
        entry.2[seq] = Some(payload);
        if entry.2.iter().all(Option::is_some) {
            let (_, _, parts) = self.buckets.remove(msg_id)?;
            let mut full = Vec::new();
            for p in parts.into_iter().flatten() {
                full.extend_from_slice(&p);
            }
            return Some(full);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pbbp2_frame_roundtrips_with_headers_and_payload() {
        let mut orig = Pbbp2Frame {
            seq_id: 42,
            log_id: 987_654_321,
            service: 33554433,
            method: FRAME_METHOD_DATA,
            headers: vec![
                Pbbp2Header {
                    key: HEADER_TYPE.to_string(),
                    value: "event".to_string(),
                },
                Pbbp2Header {
                    key: HEADER_MESSAGE_ID.to_string(),
                    value: "msg-abc".to_string(),
                },
            ],
            payload_encoding: "json".to_string(),
            payload_type: "application/json".to_string(),
            payload: br#"{"schema":"2.0","header":{"event_type":"im.message.receive_v1"}}"#.to_vec(),
            log_id_new: "log-new-1".to_string(),
        };
        orig.set_header(HEADER_BIZ_RT, "12");
        let encoded = orig.encode();
        let decoded = Pbbp2Frame::decode(&encoded).expect("decode pbbp2 frame");
        assert_eq!(decoded, orig);
        assert_eq!(decoded.header(HEADER_TYPE), Some("event"));
        assert_eq!(decoded.header(HEADER_BIZ_RT), Some("12"));
    }

    #[test]
    fn chunk_assembler_combines_out_of_order_fragments() {
        let mut asm = FrameChunkAssembler::default();
        assert!(asm.push("m1", 2, 1, b"world".to_vec()).is_none());
        let full = asm.push("m1", 2, 0, b"hello ".to_vec()).expect("reassembled");
        assert_eq!(full, b"hello world");
    }
}
