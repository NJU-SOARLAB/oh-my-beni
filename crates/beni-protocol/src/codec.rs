use crate::registry::{FieldSpec, TopicRegistry};
use anyhow::{anyhow, bail, Result};
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};

const WIRE_VARINT: u32 = 0;
const WIRE_64BIT: u32 = 1;
const WIRE_LEN: u32 = 2;
const WIRE_32BIT: u32 = 5;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UnknownField {
    pub tag: u32,
    pub wire_type: u32,
    pub raw: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DecodedEnvelope {
    pub topic: String,
    pub key: String,
    pub header_seq_num: Option<u32>,
    pub data: Map<String, Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unknown_fields: Vec<UnknownField>,
}

pub fn encode_varint(mut v: u64, out: &mut Vec<u8>) {
    loop {
        let b = (v & 0x7F) as u8;
        v >>= 7;
        if v != 0 {
            out.push(b | 0x80);
        } else {
            out.push(b);
            break;
        }
    }
}

pub fn decode_varint(buf: &[u8], pos: &mut usize) -> Result<u64> {
    let mut shift = 0u32;
    let mut result = 0u64;
    while *pos < buf.len() {
        let b = buf[*pos];
        *pos += 1;
        result |= ((b & 0x7F) as u64) << shift;
        if (b & 0x80) == 0 {
            return Ok(result);
        }
        shift += 7;
        if shift >= 70 {
            bail!("Malformed protobuf varint");
        }
    }
    bail!("Truncated protobuf varint");
}

#[inline]
pub fn zigzag_encode(n: i64) -> u64 {
    ((n << 1) ^ (n >> 63)) as u64
}

#[inline]
pub fn zigzag_decode(n: u64) -> i64 {
    ((n >> 1) as i64) ^ -((n & 1) as i64)
}

fn to_signed(raw: u64, bits: u32) -> i64 {
    match bits {
        8 => (raw as u8) as i8 as i64,
        16 => (raw as u16) as i16 as i64,
        32 => (raw as u32) as i32 as i64,
        _ => raw as i64,
    }
}

fn encode_tag(tag: u32, wire_type: u32, out: &mut Vec<u8>) {
    encode_varint(((tag as u64) << 3) | (wire_type as u64), out);
}

fn encode_len_delimited(tag: u32, payload: &[u8], out: &mut Vec<u8>) {
    encode_tag(tag, WIRE_LEN, out);
    encode_varint(payload.len() as u64, out);
    out.extend_from_slice(payload);
}

enum RawVal<'a> {
    Varint(u64),
    Fixed64(&'a [u8]),
    Bytes(&'a [u8]),
    Fixed32(&'a [u8]),
}

fn decode_raw_fields(buf: &[u8]) -> Result<Vec<(u32, u32, RawVal<'_>)>> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < buf.len() {
        let key = decode_varint(buf, &mut pos)?;
        let tag = (key >> 3) as u32;
        let wt = (key & 0x07) as u32;
        match wt {
            WIRE_VARINT => {
                let v = decode_varint(buf, &mut pos)?;
                out.push((tag, wt, RawVal::Varint(v)));
            }
            WIRE_64BIT => {
                if pos + 8 > buf.len() {
                    bail!("Truncated 64-bit protobuf field at tag {tag}");
                }
                out.push((tag, wt, RawVal::Fixed64(&buf[pos..pos + 8])));
                pos += 8;
            }
            WIRE_LEN => {
                let len = decode_varint(buf, &mut pos)? as usize;
                if pos + len > buf.len() {
                    bail!("Truncated length-delimited field at tag {tag}");
                }
                out.push((tag, wt, RawVal::Bytes(&buf[pos..pos + len])));
                pos += len;
            }
            WIRE_32BIT => {
                if pos + 4 > buf.len() {
                    bail!("Truncated 32-bit protobuf field at tag {tag}");
                }
                out.push((tag, wt, RawVal::Fixed32(&buf[pos..pos + 4])));
                pos += 4;
            }
            _ => bail!("Unsupported wire type {wt} at tag {tag}"),
        }
    }
    Ok(out)
}

pub fn coerce_bytes(val: &Value) -> Result<Vec<u8>> {
    match val {
        Value::String(s) => {
            let trimmed = s.trim();
            if let Some(h) = trimmed.strip_prefix("hex:") {
                let compact: String = h.chars().filter(|c| !c.is_whitespace()).collect();
                Ok(hex::decode(compact)?)
            } else if let Some(b) = trimmed.strip_prefix("b64:") {
                Ok(base64::engine::general_purpose::STANDARD.decode(b)?)
            } else {
                Ok(trimmed.as_bytes().to_vec())
            }
        }
        Value::Array(arr) => {
            let mut out = Vec::with_capacity(arr.len());
            for item in arr {
                let n = item
                    .as_u64()
                    .ok_or_else(|| anyhow!("Byte array element must be unsigned integer"))?;
                out.push((n & 0xFF) as u8);
            }
            Ok(out)
        }
        _ => bail!("Expected hex:/b64:/string or byte array, got {val}"),
    }
}

#[derive(Debug, Clone)]
pub struct BeniCodec {
    registry: TopicRegistry,
    pub zigzag_robot_status: bool,
}

impl Default for BeniCodec {
    fn default() -> Self {
        Self::new(TopicRegistry::default_global().clone(), true)
    }
}

impl BeniCodec {
    pub fn new(registry: TopicRegistry, zigzag_robot_status: bool) -> Self {
        Self {
            registry,
            zigzag_robot_status,
        }
    }

    pub fn registry(&self) -> &TopicRegistry {
        &self.registry
    }

    fn encode_scalar_value(
        &self,
        tag: u32,
        ftype: &str,
        val: &Value,
        zigzag: bool,
        out: &mut Vec<u8>,
    ) -> Result<()> {
        match ftype {
            "bool" => {
                let b = val
                    .as_bool()
                    .or_else(|| val.as_u64().map(|n| n != 0))
                    .ok_or_else(|| anyhow!("Expected bool at tag {tag}"))?;
                encode_varint(u64::from(b), out);
            }
            "f32" => {
                let f = val
                    .as_f64()
                    .ok_or_else(|| anyhow!("Expected float at tag {tag}"))? as f32;
                if !f.is_finite() {
                    bail!("Non-finite f32 rejected at tag {tag}");
                }
                out.extend_from_slice(&f.to_le_bytes());
            }
            "f64" => {
                let f = val
                    .as_f64()
                    .ok_or_else(|| anyhow!("Expected f64 at tag {tag}"))?;
                if !f.is_finite() {
                    bail!("Non-finite f64 rejected at tag {tag}");
                }
                out.extend_from_slice(&f.to_le_bytes());
            }
            "i8" | "i16" | "i32" | "i64" => {
                let n = val
                    .as_i64()
                    .ok_or_else(|| anyhow!("Expected signed int at tag {tag}"))?;
                let wire = if zigzag { zigzag_encode(n) } else { n as u64 };
                encode_varint(wire, out);
            }
            _ => {
                let n = val
                    .as_u64()
                    .or_else(|| val.as_i64().map(|i| i as u64))
                    .ok_or_else(|| anyhow!("Expected uint/enum at tag {tag}, got {val}"))?;
                encode_varint(n, out);
            }
        }
        Ok(())
    }

    fn encode_scalar(
        &self,
        tag: u32,
        ftype: &str,
        val: &Value,
        zigzag: bool,
        out: &mut Vec<u8>,
    ) -> Result<()> {
        match ftype {
            "bool" | "i8" | "i16" | "i32" | "i64" => {
                encode_tag(tag, WIRE_VARINT, out);
                self.encode_scalar_value(tag, ftype, val, zigzag, out)?;
            }
            "f32" => {
                encode_tag(tag, WIRE_32BIT, out);
                self.encode_scalar_value(tag, ftype, val, zigzag, out)?;
            }
            "f64" => {
                encode_tag(tag, WIRE_64BIT, out);
                self.encode_scalar_value(tag, ftype, val, zigzag, out)?;
            }
            "bytes" | "string" => {
                let raw = coerce_bytes(val)?;
                encode_len_delimited(tag, &raw, out);
            }
            _ => {
                // Unsigned integers (u8/u16/u32/u64) & enums
                encode_tag(tag, WIRE_VARINT, out);
                self.encode_scalar_value(tag, ftype, val, zigzag, out)?;
            }
        }
        Ok(())
    }

    fn encode_fields(&self, fields: &[FieldSpec], data: &Map<String, Value>) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        for f in fields {
            let Some(val) = data.get(&f.name) else {
                continue;
            };
            if val.is_null() {
                continue;
            }
            let use_zigzag = f.zigzag_candidate && self.zigzag_robot_status;
            if let Some(sub_fields) = self.registry.composites.get(&f.field_type) {
                if f.repeated {
                    let arr = val
                        .as_array()
                        .ok_or_else(|| anyhow!("Field {} expects array", f.name))?;
                    for item in arr {
                        let obj = item
                            .as_object()
                            .ok_or_else(|| anyhow!("Composite element {} must be object", f.name))?;
                        let sub = self.encode_fields(sub_fields, obj)?;
                        encode_len_delimited(f.tag, &sub, &mut out);
                    }
                } else {
                    let obj = val
                        .as_object()
                        .ok_or_else(|| anyhow!("Composite {} must be object", f.name))?;
                    let sub = self.encode_fields(sub_fields, obj)?;
                    encode_len_delimited(f.tag, &sub, &mut out);
                }
            } else if f.repeated {
                let arr = val
                    .as_array()
                    .ok_or_else(|| anyhow!("Repeated field {} expects array", f.name))?;
                if f.field_type == "bytes" || f.field_type == "string" {
                    for item in arr {
                        self.encode_scalar(f.tag, &f.field_type, item, use_zigzag, &mut out)?;
                    }
                } else if !arr.is_empty() {
                    // Canonical Protobuf 3 packed repeated scalar encoding (wire type 2)
                    let mut packed = Vec::with_capacity(arr.len() * 5);
                    for item in arr {
                        self.encode_scalar_value(f.tag, &f.field_type, item, use_zigzag, &mut packed)?;
                    }
                    encode_len_delimited(f.tag, &packed, &mut out);
                }
            } else if f.field_type == "bytes" {
                let mut raw = coerce_bytes(val)?;
                if let Some(fixed) = f.fixed_len {
                    if raw.len() > fixed {
                        bail!("Field {} length {} exceeds fixed_len {}", f.name, raw.len(), fixed);
                    }
                    raw.resize(fixed, 0);
                }
                encode_len_delimited(f.tag, &raw, &mut out);
            } else {
                self.encode_scalar(f.tag, &f.field_type, val, use_zigzag, &mut out)?;
            }
        }
        Ok(out)
    }

    pub fn encode_envelope(
        &self,
        topic_or_key: &str,
        data: &Value,
        seq_num: Option<u32>,
    ) -> Result<Vec<u8>> {
        let spec = self
            .registry
            .resolve(topic_or_key)
            .ok_or_else(|| anyhow!("Unknown Beni topic: {topic_or_key}"))?;
        let mut out = Vec::new();
        if !spec.omit_header {
            if let Some(seq) = seq_num {
                let mut hdr = Vec::new();
                encode_tag(1, WIRE_VARINT, &mut hdr);
                encode_varint(seq as u64, &mut hdr);
                encode_len_delimited(1, &hdr, &mut out);
            }
        }
        let empty_map = Map::new();
        let data_map = data.as_object().unwrap_or(&empty_map);
        let payload = self.encode_fields(&spec.fields, data_map)?;
        // Always emit tag 2 (`12 00` when empty) per Beni SDK spec
        encode_len_delimited(2, &payload, &mut out);
        Ok(out)
    }

    fn decode_scalar(&self, ftype: &str, raw: &RawVal<'_>, zigzag: bool) -> Value {
        match (ftype, raw) {
            ("bool", RawVal::Varint(v)) => Value::Bool(*v != 0),
            ("f32", RawVal::Fixed32(b)) => {
                let f = f32::from_le_bytes([b[0], b[1], b[2], b[3]]);
                serde_json::json!(f)
            }
            ("f64", RawVal::Fixed64(b)) => {
                let f = f64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]);
                serde_json::json!(f)
            }
            ("bytes", RawVal::Bytes(b)) => Value::String(format!("hex:{}", hex::encode(b))),
            ("string", RawVal::Bytes(b)) => Value::String(String::from_utf8_lossy(b).into_owned()),
            ("i8", RawVal::Varint(v)) => {
                let n = if zigzag { zigzag_decode(*v) } else { to_signed(*v, 8) };
                serde_json::json!(n)
            }
            ("i16", RawVal::Varint(v)) => {
                let n = if zigzag { zigzag_decode(*v) } else { to_signed(*v, 16) };
                serde_json::json!(n)
            }
            ("i32", RawVal::Varint(v)) => {
                let n = if zigzag { zigzag_decode(*v) } else { to_signed(*v, 32) };
                serde_json::json!(n)
            }
            ("i64", RawVal::Varint(v)) => {
                let n = if zigzag { zigzag_decode(*v) } else { *v as i64 };
                serde_json::json!(n)
            }
            (_, RawVal::Varint(v)) => serde_json::json!(*v),
            (_, RawVal::Bytes(b)) => Value::String(format!("hex:{}", hex::encode(b))),
            (_, RawVal::Fixed32(b)) => Value::String(format!("hex:{}", hex::encode(b))),
            (_, RawVal::Fixed64(b)) => Value::String(format!("hex:{}", hex::encode(b))),
        }
    }

    fn decode_packed(&self, ftype: &str, buf: &[u8], zigzag: bool) -> Result<Vec<Value>> {
        let mut vals = Vec::new();
        let mut pos = 0usize;
        if ftype == "f32" {
            while pos + 4 <= buf.len() {
                let f = f32::from_le_bytes([buf[pos], buf[pos + 1], buf[pos + 2], buf[pos + 3]]);
                vals.push(serde_json::json!(f));
                pos += 4;
            }
            return Ok(vals);
        }
        if ftype == "f64" {
            while pos + 8 <= buf.len() {
                let f = f64::from_le_bytes(buf[pos..pos + 8].try_into().unwrap());
                vals.push(serde_json::json!(f));
                pos += 8;
            }
            return Ok(vals);
        }
        while pos < buf.len() {
            let v = decode_varint(buf, &mut pos)?;
            vals.push(self.decode_scalar(ftype, &RawVal::Varint(v), zigzag));
        }
        Ok(vals)
    }

    fn decode_fields(
        &self,
        fields: &[FieldSpec],
        buf: &[u8],
    ) -> Result<(Map<String, Value>, Vec<UnknownField>)> {
        let by_tag: HashMap<u32, &FieldSpec> = fields.iter().map(|f| (f.tag, f)).collect();
        let mut decoded = Map::new();
        let mut unknown = Vec::new();
        for f in fields {
            if f.repeated {
                decoded.insert(f.name.clone(), Value::Array(Vec::new()));
            }
        }
        for (tag, wt, raw) in decode_raw_fields(buf)? {
            let Some(f) = by_tag.get(&tag) else {
                let rv = match raw {
                    RawVal::Varint(v) => serde_json::json!(v),
                    RawVal::Bytes(b) | RawVal::Fixed32(b) | RawVal::Fixed64(b) => {
                        Value::String(format!("hex:{}", hex::encode(b)))
                    }
                };
                unknown.push(UnknownField {
                    tag,
                    wire_type: wt,
                    raw: rv,
                });
                continue;
            };
            let use_zigzag = f.zigzag_candidate && self.zigzag_robot_status;
            if let Some(sub_fields) = self.registry.composites.get(&f.field_type) {
                if let RawVal::Bytes(b) = raw {
                    let (sub_map, _) = self.decode_fields(sub_fields, b)?;
                    if f.repeated {
                        if let Some(Value::Array(arr)) = decoded.get_mut(&f.name) {
                            arr.push(Value::Object(sub_map));
                        }
                    } else {
                        decoded.insert(f.name.clone(), Value::Object(sub_map));
                    }
                }
            } else if f.repeated {
                if let Some(Value::Array(arr)) = decoded.get_mut(&f.name) {
                    if let RawVal::Bytes(b) = raw {
                        if f.field_type != "bytes" && f.field_type != "string" {
                            arr.extend(self.decode_packed(&f.field_type, b, use_zigzag)?);
                        } else {
                            arr.push(self.decode_scalar(&f.field_type, &raw, use_zigzag));
                        }
                    } else {
                        arr.push(self.decode_scalar(&f.field_type, &raw, use_zigzag));
                    }
                }
            } else {
                decoded.insert(
                    f.name.clone(),
                    self.decode_scalar(&f.field_type, &raw, use_zigzag),
                );
            }
        }
        Ok((decoded, unknown))
    }

    pub fn decode_envelope(&self, topic_or_key: &str, payload: &[u8]) -> Result<DecodedEnvelope> {
        let spec = self
            .registry
            .resolve(topic_or_key)
            .ok_or_else(|| anyhow!("Unknown Beni topic: {topic_or_key}"))?;
        let mut header_seq_num = None;
        let mut data = Map::new();
        let mut unknown_fields = Vec::new();
        for (tag, _wt, raw) in decode_raw_fields(payload)? {
            match (tag, raw) {
                (1, RawVal::Bytes(b)) => {
                    for (ht, _hwt, hv) in decode_raw_fields(b)? {
                        if ht == 1 {
                            if let RawVal::Varint(seq) = hv {
                                header_seq_num = Some(seq as u32);
                            }
                        }
                    }
                }
                (2, RawVal::Bytes(b)) => {
                    let (d, u) = self.decode_fields(&spec.fields, b)?;
                    data = d;
                    unknown_fields = u;
                }
                _ => {}
            }
        }
        Ok(DecodedEnvelope {
            topic: spec.topic.clone(),
            key: spec.key.clone(),
            header_seq_num,
            data,
            unknown_fields,
        })
    }

    /// Return a scrubbed copy of decoded data with sensitive fields (e.g. Wi-Fi PSK) redacted.
    pub fn scrub_envelope(&self, env: &DecodedEnvelope) -> DecodedEnvelope {
        let scrub_set: HashSet<&str> = self
            .registry
            .resolve(&env.topic)
            .map(|s| s.scrub_fields.iter().map(String::as_str).collect())
            .unwrap_or_default();
        if scrub_set.is_empty() {
            return env.clone();
        }
        let mut out = env.clone();
        for k in scrub_set {
            if out.data.contains_key(k) {
                out.data.insert(k.to_string(), Value::String("<REDACTED>".into()));
            }
        }
        out
    }
}
