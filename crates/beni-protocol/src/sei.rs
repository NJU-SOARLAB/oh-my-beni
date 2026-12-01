use serde::{Deserialize, Serialize};

pub const STEREO_SEI_UUID: &[u8; 16] = b"MDSTEREOPAIRV1\x00\x01";
const HEVC_NAL_PREFIX_SEI: u8 = 39;
const HEVC_NAL_SUFFIX_SEI: u8 = 40;
const SEI_USER_DATA_UNREGISTERED: u32 = 0x05;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct StereoSeiMetadata {
    pub version: u8,
    pub layout: u8,
    pub left_seq: u32,
    pub right_seq: u32,
    pub left_mono_ns: u64,
    pub right_mono_ns: u64,
    pub unix_ns: u64,
}

/// Remove H.265 RBSP emulation prevention bytes (`00 00 03` -> `00 00`).
pub fn rbsp_unescape(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    let mut zeros = 0usize;
    for &b in data {
        if zeros >= 2 && b == 0x03 {
            zeros = 0;
            continue;
        }
        out.push(b);
        zeros = if b == 0x00 { zeros + 1 } else { 0 };
    }
    out
}

/// Insert H.265 RBSP emulation prevention bytes for spec-compliant synthetic SEI NALUs.
pub fn rbsp_escape(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + 8);
    let mut zeros = 0usize;
    for &b in data {
        if zeros >= 2 && b <= 0x03 {
            out.push(0x03);
            zeros = 0;
        }
        out.push(b);
        zeros = if b == 0x00 { zeros + 1 } else { 0 };
    }
    out
}

fn split_annexb_nalus(au: &[u8]) -> Vec<&[u8]> {
    let mut starts: Vec<(usize, usize)> = Vec::new();
    let mut i = 0usize;
    while i + 2 < au.len() {
        if au[i] == 0 && au[i + 1] == 0 {
            if au[i + 2] == 1 {
                starts.push((i, i + 3));
                i += 3;
                continue;
            }
            if i + 3 < au.len() && au[i + 2] == 0 && au[i + 3] == 1 {
                starts.push((i, i + 4));
                i += 4;
                continue;
            }
        }
        i += 1;
    }
    let mut nalus = Vec::with_capacity(starts.len());
    for idx in 0..starts.len() {
        let payload_start = starts[idx].1;
        let end = if idx + 1 < starts.len() {
            starts[idx + 1].0
        } else {
            au.len()
        };
        if payload_start < end {
            nalus.push(&au[payload_start..end]);
        }
    }
    nalus
}

pub fn parse_stereo_sei(annexb_au: &[u8]) -> Option<StereoSeiMetadata> {
    for nalu in split_annexb_nalus(annexb_au) {
        if nalu.len() < 4 {
            continue;
        }
        let nal_type = (nalu[0] >> 1) & 0x3F;
        if nal_type != HEVC_NAL_PREFIX_SEI && nal_type != HEVC_NAL_SUFFIX_SEI {
            continue;
        }
        let rbsp = rbsp_unescape(&nalu[2..]);
        let mut pos = 0usize;
        while pos < rbsp.len() && rbsp[pos] != 0x80 {
            let mut payload_type = 0u32;
            while pos < rbsp.len() && rbsp[pos] == 0xFF {
                payload_type += 255;
                pos += 1;
            }
            if pos >= rbsp.len() {
                break;
            }
            payload_type += rbsp[pos] as u32;
            pos += 1;

            let mut payload_size = 0usize;
            while pos < rbsp.len() && rbsp[pos] == 0xFF {
                payload_size += 255;
                pos += 1;
            }
            if pos >= rbsp.len() {
                break;
            }
            payload_size += rbsp[pos] as usize;
            pos += 1;

            if pos + payload_size > rbsp.len() {
                break;
            }
            let payload = &rbsp[pos..pos + payload_size];
            pos += payload_size;

            if payload_type == SEI_USER_DATA_UNREGISTERED
                && payload_size >= 50
                && &payload[0..16] == STEREO_SEI_UUID
            {
                let d = &payload[16..50];
                return Some(StereoSeiMetadata {
                    version: d[0],
                    layout: d[1],
                    left_seq: u32::from_le_bytes(d[2..6].try_into().ok()?),
                    right_seq: u32::from_le_bytes(d[6..10].try_into().ok()?),
                    left_mono_ns: u64::from_le_bytes(d[10..18].try_into().ok()?),
                    right_mono_ns: u64::from_le_bytes(d[18..26].try_into().ok()?),
                    unix_ns: u64::from_le_bytes(d[26..34].try_into().ok()?),
                });
            }
        }
    }
    None
}

pub fn build_stereo_sei_nalu(meta: &StereoSeiMetadata) -> Vec<u8> {
    let mut payload = Vec::with_capacity(50);
    payload.extend_from_slice(STEREO_SEI_UUID);
    payload.push(meta.version);
    payload.push(meta.layout);
    payload.extend_from_slice(&meta.left_seq.to_le_bytes());
    payload.extend_from_slice(&meta.right_seq.to_le_bytes());
    payload.extend_from_slice(&meta.left_mono_ns.to_le_bytes());
    payload.extend_from_slice(&meta.right_mono_ns.to_le_bytes());
    payload.extend_from_slice(&meta.unix_ns.to_le_bytes());

    let mut rbsp = Vec::with_capacity(53);
    rbsp.push(SEI_USER_DATA_UNREGISTERED as u8);
    rbsp.push(payload.len() as u8);
    rbsp.extend_from_slice(&payload);
    rbsp.push(0x80);

    let mut out = vec![0x00, 0x00, 0x00, 0x01, 0x4E, 0x01];
    out.extend_from_slice(&rbsp_escape(&rbsp));
    out
}
