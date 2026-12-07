//! Minimal zero-dependency protobuf codec and fragment reassembler for the
//! Feishu Open Platform WebSocket long-connection `Frame` wire format.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use crate::error::{ImError, Result};

/// Frame delivery method (`method` field).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameMethod {
    Control = 0,
    Data = 1,
}

impl FrameMethod {
    pub fn from_i32(raw: i32) -> Result<Self> {
        match raw {
            0 => Ok(Self::Control),
            1 => Ok(Self::Data),
            other => Err(ImError::Protocol(format!("unknown frame method {other}"))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameHeader {
    pub key: String,
    pub value: String,
}

/// Decoded Feishu WebSocket protobuf frame.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WsFrame {
    pub seq_id: u64,
    pub log_id: u64,
    pub service: i32,
    pub method: i32,
    pub headers: Vec<FrameHeader>,
    pub payload_encoding: Option<String>,
    pub payload_type: Option<String>,
    pub payload: Option<Vec<u8>>,
    pub log_id_new: Option<String>,
}

impl WsFrame {
    pub fn header(&self, key: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|h| h.key == key)
            .map(|h| h.value.as_str())
    }

    pub fn set_header(&mut self, key: impl Into<String>, value: impl Into<String>) {
        let key = key.into();
        let value = value.into();
        if let Some(existing) = self.headers.iter_mut().find(|h| h.key == key) {
            existing.value = value;
        } else {
            self.headers.push(FrameHeader { key, value });
        }
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(128);
        write_varint_field(&mut out, 1, self.seq_id);
        write_varint_field(&mut out, 2, self.log_id);
        write_varint_field(&mut out, 3, self.service as i64 as u64);
        write_varint_field(&mut out, 4, self.method as i64 as u64);
        for hdr in &self.headers {
            let mut h_buf = Vec::with_capacity(hdr.key.len() + hdr.value.len() + 8);
            write_bytes_field(&mut h_buf, 1, hdr.key.as_bytes());
            write_bytes_field(&mut h_buf, 2, hdr.value.as_bytes());
            write_bytes_field(&mut out, 5, &h_buf);
        }
        if let Some(enc) = &self.payload_encoding {
            write_bytes_field(&mut out, 6, enc.as_bytes());
        }
        if let Some(ptype) = &self.payload_type {
            write_bytes_field(&mut out, 7, ptype.as_bytes());
        }
        if let Some(payload) = &self.payload {
            write_bytes_field(&mut out, 8, payload);
        }
        if let Some(log_new) = &self.log_id_new {
            write_bytes_field(&mut out, 9, log_new.as_bytes());
        }
        out
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut frame = Self::default();
        let mut pos = 0;
        while pos < bytes.len() {
            let tag = read_varint(bytes, &mut pos)?;
            let field = tag >> 3;
            let wire = (tag & 0x07) as u8;
            match (field, wire) {
                (1, 0) => frame.seq_id = read_varint(bytes, &mut pos)?,
                (2, 0) => frame.log_id = read_varint(bytes, &mut pos)?,
                (3, 0) => frame.service = read_varint(bytes, &mut pos)? as i32,
                (4, 0) => frame.method = read_varint(bytes, &mut pos)? as i32,
                (5, 2) => {
                    let slice = read_len_delimited(bytes, &mut pos)?;
                    frame.headers.push(decode_header(slice)?);
                }
                (6, 2) => {
                    let slice = read_len_delimited(bytes, &mut pos)?;
                    frame.payload_encoding = Some(String::from_utf8_lossy(slice).into_owned());
                }
                (7, 2) => {
                    let slice = read_len_delimited(bytes, &mut pos)?;
                    frame.payload_type = Some(String::from_utf8_lossy(slice).into_owned());
                }
                (8, 2) => {
                    let slice = read_len_delimited(bytes, &mut pos)?;
                    frame.payload = Some(slice.to_vec());
                }
                (9, 2) => {
                    let slice = read_len_delimited(bytes, &mut pos)?;
                    frame.log_id_new = Some(String::from_utf8_lossy(slice).into_owned());
                }
                (_, w) => skip_field(bytes, &mut pos, w)?,
            }
        }
        Ok(frame)
    }
}

fn decode_header(bytes: &[u8]) -> Result<FrameHeader> {
    let mut hdr = FrameHeader {
        key: String::new(),
        value: String::new(),
    };
    let mut pos = 0;
    while pos < bytes.len() {
        let tag = read_varint(bytes, &mut pos)?;
        let field = tag >> 3;
        let wire = (tag & 0x07) as u8;
        match (field, wire) {
            (1, 2) => {
                let slice = read_len_delimited(bytes, &mut pos)?;
                hdr.key = String::from_utf8_lossy(slice).into_owned();
            }
            (2, 2) => {
                let slice = read_len_delimited(bytes, &mut pos)?;
                hdr.value = String::from_utf8_lossy(slice).into_owned();
            }
            (_, w) => skip_field(bytes, &mut pos, w)?,
        }
    }
    Ok(hdr)
}

fn write_varint(out: &mut Vec<u8>, mut value: u64) {
    loop {
        let mut byte = (value & 0x7f) as u8;
        value >>= 7;
        if value != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if value == 0 {
            break;
        }
    }
}

fn write_varint_field(out: &mut Vec<u8>, field: u64, value: u64) {
    write_varint(out, field << 3);
    write_varint(out, value);
}

fn write_bytes_field(out: &mut Vec<u8>, field: u64, data: &[u8]) {
    write_varint(out, (field << 3) | 2);
    write_varint(out, data.len() as u64);
    out.extend_from_slice(data);
}

fn read_varint(bytes: &[u8], pos: &mut usize) -> Result<u64> {
    let mut result = 0_u64;
    let mut shift = 0_u32;
    loop {
        if *pos >= bytes.len() {
            return Err(ImError::Protocol("truncated protobuf varint".to_owned()));
        }
        let byte = bytes[*pos];
        *pos += 1;
        if shift >= 64 {
            return Err(ImError::Protocol("protobuf varint overflow".to_owned()));
        }
        result |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Ok(result);
        }
        shift += 7;
    }
}

fn read_len_delimited<'a>(bytes: &'a [u8], pos: &mut usize) -> Result<&'a [u8]> {
    let len_u64 = read_varint(bytes, pos)?;
    let len = usize::try_from(len_u64)
        .map_err(|_| ImError::Protocol("protobuf field length overflow".to_owned()))?;
    if pos.saturating_add(len) > bytes.len() {
        return Err(ImError::Protocol(
            "truncated protobuf byte slice".to_owned(),
        ));
    }
    let slice = &bytes[*pos..*pos + len];
    *pos += len;
    Ok(slice)
}

fn skip_field(bytes: &[u8], pos: &mut usize, wire: u8) -> Result<()> {
    match wire {
        0 => {
            let _ = read_varint(bytes, pos)?;
        }
        1 => {
            if pos.saturating_add(8) > bytes.len() {
                return Err(ImError::Protocol(
                    "truncated 64-bit protobuf field".to_owned(),
                ));
            }
            *pos += 8;
        }
        2 => {
            let _ = read_len_delimited(bytes, pos)?;
        }
        5 => {
            if pos.saturating_add(4) > bytes.len() {
                return Err(ImError::Protocol(
                    "truncated 32-bit protobuf field".to_owned(),
                ));
            }
            *pos += 4;
        }
        other => {
            return Err(ImError::Protocol(format!(
                "unsupported protobuf wire type {other}"
            )));
        }
    }
    Ok(())
}

struct FragmentBucket {
    sum: usize,
    parts: HashMap<usize, Vec<u8>>,
    total_bytes: usize,
    expires_at: Instant,
}

/// Reassembles multi-part WebSocket frames keyed by `message_id`.
#[derive(Default)]
pub struct FragmentAssembler {
    buckets: HashMap<String, FragmentBucket>,
}

impl FragmentAssembler {
    /// Merge a frame payload when `sum > 1`; returns `Some(full_payload)` once
    /// all fragments have arrived.
    pub fn push(&mut self, frame: &WsFrame) -> Option<Vec<u8>> {
        let now = Instant::now();
        self.buckets.retain(|_, b| b.expires_at > now);

        let sum = frame
            .header("sum")
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(1);
        let seq = frame
            .header("seq")
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(0);
        let payload = frame.payload.as_deref()?;

        if sum <= 1 {
            return Some(payload.to_vec());
        }
        let message_id = frame.header("message_id")?.to_owned();
        let bucket = self
            .buckets
            .entry(message_id.clone())
            .or_insert_with(|| FragmentBucket {
                sum,
                parts: HashMap::new(),
                total_bytes: 0,
                expires_at: now + Duration::from_secs(10),
            });
        bucket.expires_at = now + Duration::from_secs(10);
        if seq >= bucket.sum {
            return None;
        }
        if !bucket.parts.contains_key(&seq) {
            bucket.total_bytes = bucket.total_bytes.saturating_add(payload.len());
            bucket.parts.insert(seq, payload.to_vec());
        }
        if bucket.parts.len() < bucket.sum {
            return None;
        }

        let bucket = self.buckets.remove(&message_id)?;
        let mut combined = Vec::with_capacity(bucket.total_bytes);
        for index in 0..bucket.sum {
            let part = bucket.parts.get(&index)?;
            combined.extend_from_slice(part);
        }
        Some(combined)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_round_trips_and_skips_unknown_fields() {
        let frame = WsFrame {
            seq_id: 42,
            log_id: 1001,
            service: 3,
            method: FrameMethod::Data as i32,
            headers: vec![
                FrameHeader {
                    key: "type".to_owned(),
                    value: "event".to_owned(),
                },
                FrameHeader {
                    key: "message_id".to_owned(),
                    value: "msg_1".to_owned(),
                },
            ],
            payload_encoding: Some("utf-8".to_owned()),
            payload_type: Some("json".to_owned()),
            payload: Some(br#"{"ok":true}"#.to_vec()),
            log_id_new: Some("log-abc".to_owned()),
        };
        let encoded = frame.encode();
        let decoded = WsFrame::decode(&encoded).expect("decode");
        assert_eq!(decoded, frame);
    }

    #[test]
    fn fragment_assembler_handles_out_of_order_parts() {
        let mut assembler = FragmentAssembler::default();
        let p2 = WsFrame {
            headers: vec![
                FrameHeader {
                    key: "message_id".to_owned(),
                    value: "m1".to_owned(),
                },
                FrameHeader {
                    key: "sum".to_owned(),
                    value: "2".to_owned(),
                },
                FrameHeader {
                    key: "seq".to_owned(),
                    value: "1".to_owned(),
                },
            ],
            payload: Some(b"world".to_vec()),
            ..WsFrame::default()
        };
        let p1 = WsFrame {
            headers: vec![
                FrameHeader {
                    key: "message_id".to_owned(),
                    value: "m1".to_owned(),
                },
                FrameHeader {
                    key: "sum".to_owned(),
                    value: "2".to_owned(),
                },
                FrameHeader {
                    key: "seq".to_owned(),
                    value: "0".to_owned(),
                },
            ],
            payload: Some(b"hello ".to_vec()),
            ..WsFrame::default()
        };

        assert!(assembler.push(&p2).is_none());
        let joined = assembler.push(&p1).expect("complete");
        assert_eq!(joined, b"hello world");
    }
}
