#!/usr/bin/env python3
"""Extract all 85+4 Beni SDK topics and 48 HMS fault codes into beni/protocol/topics.yaml.

Reads the upstream Beni-SDK reference Markdown files directly so the wire codec,
Dashboard Topic Explorer, Mock robot, and test matrix share one single source of truth.
"""
from __future__ import annotations

from pathlib import Path
import json
import re
import yaml

REPO_ROOT = Path(__file__).resolve().parents[1]
PROTO_MD = REPO_ROOT / "third_party/Beni-SDK/docs/protocol-reference.md"
HMS_MD = REPO_ROOT / "third_party/Beni-SDK/docs/HMS 故障码参考表.md"
OUT_YAML = REPO_ROOT / "spec/topics.yaml"

# Danger tier overrides per ADR-005 / ADR-010
T3_PREFIXES = ("/cmd/nm/", "/cmd/payload/", "/cmd/system/payload_power")
T3_EXACT = {"/cmd/rc/joystick_calib_req"}
T2_EXACT = {
    "/cmd/mission/request",
    "/cmd/rc/joystick",
    "/cmd/tracking/ctrl_cmd",
    "/cmd/tracking/param_update_req",
    "/cmd/camera/record_req",
    "/cmd/camera/capture_controls_set_req",
    "/cmd/time/correction_req",
    "/cmd/rc/function_key_mode",
    "/cmd/rc/vibration_set_req",
    "/cmd/mic/source_select_req",
    "/cmd/parameter/update_req",
}
T1_EXACT = {
    "/cmd/vt/sdk_preview_req",
    "/cmd/led/ctrl_oneway",
    "/cmd/speaker/play_cmd",
    "/cmd/audio/op_req",
    "/data/audio/playback_data",
    "/cmd/camera/unified_cmd",
    "/cmd/mic/scan_req",
}

# Topics whose outer Envelope omits `header` completely (status broadcasts, data streams, RcJoystick, HMS query)
OMIT_HEADER_EXACT = {
    "/cmd/rc/joystick",
    "/status/hms/query_active",
}

# Requests with zero data fields that MUST still encode `data` as empty submessage `12 00`
EMPTY_DATA_12_00 = {
    "/cmd/common/get_version_req",
    "/cmd/system/payload_power_status_req",
}

# Fields requiring sensitive scrubbing before logging / capture export
SCRUB_FIELDS = {
    "/cmd/nm/wifi_scan_rsp": ["recent_psk"],
    "/cmd/nm/wifi_connect_req": ["psk"],
}

# Signed fields where User Guide says sint32 (zigzag) while protocol-reference says i16
ZIGZAG_CANDIDATES = {
    "/status/robot/status": {"velocity", "pitch_angle", "gimbal_angle", "roll_angle"},
}

# Explicit fixed-length padding rules verified from protocol docs
FIXED_PAD_BYTES = {
    "/cmd/payload/i2c_transfer_req": {"write_data": 128},
}


def classify_tier(topic: str, direction: str) -> str:
    if direction == "device_to_app":
        return "T0"
    if any(topic.startswith(p) for p in T3_PREFIXES) or topic in T3_EXACT:
        return "T3"
    if topic in T2_EXACT:
        return "T2"
    if topic in T1_EXACT:
        return "T1"
    return "T0"


def normalize_type(raw_type: str) -> tuple[str, int | None, bool]:
    """Return (base_type, array_len, is_bytes_array)."""
    t = raw_type.strip()
    arr = re.match(r"^([A-Za-z0-9_]+)\s*\[(\d+)\]$", t)
    if arr:
        base, n = arr.group(1), int(arr.group(2))
        if base == "u8":
            return "bytes", n, True
        return base, n, False
    return t, None, False


def parse_composite_tables(section_text: str) -> dict[str, list[dict]]:
    composites: dict[str, list[dict]] = {}
    parts = re.split(r"^#### 复合字段说明：([^\n]+)$", section_text, flags=re.M)
    for i in range(1, len(parts), 2):
        cname = parts[i].strip()
        body = parts[i + 1]
        fields = []
        for line in body.splitlines():
            m = re.match(r"^\|\s*([^|]+?)\s*\|\s*(\d+)\s*\|\s*([^|]+?)\s*\|$", line.strip())
            if not m:
                continue
            fname, tag, desc = m.group(1).strip(), int(m.group(2)), m.group(3).strip()
            # Infer wire type from description and known composite definitions
            ftype, repeated = infer_composite_field_type(cname, fname, desc)
            fields.append({
                "name": fname,
                "tag": tag,
                "type": ftype,
                "repeated": repeated,
                "description": desc,
            })
        composites[cname] = fields
    return composites


def infer_composite_field_type(cname: str, fname: str, desc: str) -> tuple[str, bool]:
    known: dict[tuple[str, str], tuple[str, bool]] = {
        ("mic_saved_device", "mac"): ("bytes", False),
        ("mic_saved_device", "name"): ("bytes", False),
        ("mic_saved_device", "last_success_ms"): ("u64", False),
        ("mic_scan_device", "mac"): ("bytes", False),
        ("mic_scan_device", "name"): ("bytes", False),
        ("mic_scan_device", "rssi"): ("i32", False),
        ("pitch_handoff", "held_pitch_rad"): ("f32", False),
        ("nm_wifi_ap_info", "ssid"): ("bytes", False),
        ("nm_wifi_ap_info", "bssid"): ("bytes", False),
        ("nm_wifi_ap_info", "rssi"): ("i32", False),
        ("sdk_imu_sample", "sample_ts_ns"): ("u64", False),
        ("sdk_imu_sample", "gyro"): ("f32", True),
        ("sdk_imu_sample", "accel"): ("f32", True),
        ("sdk_imu_sample", "euler"): ("f32", True),
        ("sdk_imu_sample", "online"): ("u32", False),
        ("sdk_joint_sample", "sample_ts_ns"): ("u64", False),
        ("sdk_joint_sample", "position"): ("f32", True),
        ("sdk_joint_sample", "velocity"): ("f32", True),
        ("sdk_joint_sample", "online_mask"): ("u32", False),
        ("tracking_target_info", "center_pos_x"): ("f32", False),
        ("tracking_target_info", "center_pos_y"): ("f32", False),
        ("uwb_rc_status_entry", "rssi"): ("i32", False),
        ("uwb_rc_status_entry", "sn_suffix"): ("bytes", False),
    }
    if (cname, fname) in known:
        return known[(cname, fname)]
    if "f32" in desc or "归一化" in desc:
        return "f32", False
    if "u64" in desc or "Unix" in desc:
        return "u64", False
    return "u32", False


def parse_protocol_reference() -> tuple[list[dict], dict[str, list[dict]]]:
    text = PROTO_MD.read_text(encoding="utf-8").replace("\r\n", "\n")
    sections = re.split(r"(?=^### `/[^`]+`)", text, flags=re.M)
    topics: list[dict] = []
    all_composites: dict[str, list[dict]] = {}

    for sec in sections:
        first_line = sec.strip().splitlines()[0] if sec.strip() else ""
        hdr = re.match(r"^### `(/[^`]+)`\s*(.*)$", first_line)
        if not hdr:
            continue
        topic_path = hdr.group(1).strip()
        summary = hdr.group(2).strip()

        dir_m = re.search(r"- \*\*方向\*\*：([^\n]+)", sec)
        raw_dir = dir_m.group(1) if dir_m else ""
        direction = "app_to_device" if "客户端 → 机器人" in raw_dir else "device_to_app"

        pb_m = re.search(r"- \*\*Protobuf 消息\*\*：`([^`]+)`", sec)
        pb_name = pb_m.group(1).strip() if pb_m else ""

        key_m = re.search(r"- \*\*消息键\*\*：`([^`]+)`", sec)
        key = key_m.group(1).strip() if key_m else (("app" if direction == "app_to_device" else "device") + topic_path)

        to_m = re.search(r"- \*\*回执超时\*\*：\*\*(\d+)\s*ms\*\*", sec)
        timeout_ms = int(to_m.group(1)) if to_m else None

        rsp_m = re.search(r"- \*\*对应回执\*\*：\[(/[^]]+)\]", sec)
        response_topic = rsp_m.group(1).strip() if rsp_m else None

        # Extract main field table (stop before any #### subsection)
        before_sub = re.split(r"^#### ", sec, maxsplit=1, flags=re.M)[0]
        fields = []
        in_table = False
        for line in before_sub.splitlines():
            s = line.strip()
            if s.startswith("| 字段 | 类型"):
                in_table = True
                continue
            if in_table:
                if s.startswith("| ---"):
                    continue
                if not s.startswith("|"):
                    in_table = False
                    continue
                cols = [c.strip() for c in s.strip("|").split("|")]
                if len(cols) >= 4 and cols[2].isdigit():
                    fname, raw_t, tag, desc = cols[0], cols[1], int(cols[2]), cols[3]
                    base_type, arr_len, is_bytes = normalize_type(raw_t)
                    is_repeated = (arr_len is not None and not is_bytes)
                    field_entry: dict = {
                        "name": fname,
                        "tag": tag,
                        "type": base_type,
                        "raw_type": raw_t,
                        "repeated": is_repeated,
                        "description": desc,
                    }
                    if arr_len is not None:
                        field_entry["max_len"] = arr_len
                    if topic_path in FIXED_PAD_BYTES and fname in FIXED_PAD_BYTES[topic_path]:
                        field_entry["fixed_len"] = FIXED_PAD_BYTES[topic_path][fname]
                    if topic_path in ZIGZAG_CANDIDATES and fname in ZIGZAG_CANDIDATES[topic_path]:
                        field_entry["zigzag_candidate"] = True
                    fields.append(field_entry)

        composites = parse_composite_tables(sec)
        all_composites.update(composites)

        omit_header = (
            topic_path in OMIT_HEADER_EXACT
            or (direction == "device_to_app" and (topic_path.startswith("/status/") or topic_path.startswith("/data/")))
        )
        entry = {
            "topic": topic_path,
            "key": key,
            "direction": direction,
            "protobuf": pb_name,
            "summary": summary,
            "danger_tier": classify_tier(topic_path, direction),
            "omit_header": omit_header,
            "empty_data_12_00": topic_path in EMPTY_DATA_12_00,
            "timeout_ms": timeout_ms,
            "response_topic": response_topic,
            "scrub_fields": SCRUB_FIELDS.get(topic_path, []),
            "fields": fields,
        }
        topics.append(entry)

    # Append the 4 User-Guide-only /cmd/parameter/* topics (flagged as user_guide_only)
    extra_param_topics = [
        {
            "topic": "/cmd/parameter/query_req",
            "key": "app/cmd/parameter/query_req",
            "direction": "app_to_device",
            "protobuf": "md.protocol.cmd.ParameterQueryReq",
            "summary": "查询手动控制运行参数（来自使用简介 4.1.2，固件开放状态待 Day-1 实测）",
            "danger_tier": "T0",
            "omit_header": False,
            "empty_data_12_00": False,
            "timeout_ms": 5000,
            "response_topic": "/cmd/parameter/query_rsp",
            "scrub_fields": [],
            "user_guide_only": True,
            "fields": [
                {"name": "mode_type", "tag": 1, "type": "u8", "raw_type": "u8", "repeated": False, "description": "参数组编号，手动控制固定填 1"},
                {"name": "param_id", "tag": 2, "type": "u8", "raw_type": "u8", "repeated": False, "description": "参数 ID（1/2/3/16/17/18）"},
                {"name": "reserved", "tag": 3, "type": "bytes", "raw_type": "u8 [2]", "repeated": False, "max_len": 2, "fixed_len": 2, "description": "全零保留"},
            ],
        },
        {
            "topic": "/cmd/parameter/query_rsp",
            "key": "device/cmd/parameter/query_rsp",
            "direction": "device_to_app",
            "protobuf": "md.protocol.cmd.ParameterQueryRsp",
            "summary": "手动控制运行参数查询回复",
            "danger_tier": "T0",
            "omit_header": False,
            "empty_data_12_00": False,
            "timeout_ms": None,
            "response_topic": None,
            "scrub_fields": [],
            "user_guide_only": True,
            "fields": [
                {"name": "mode_type", "tag": 1, "type": "u8", "raw_type": "u8", "repeated": False, "description": "回显参数组编号"},
                {"name": "param_id", "tag": 2, "type": "u8", "raw_type": "u8", "repeated": False, "description": "回显参数 ID"},
                {"name": "ret_code", "tag": 3, "type": "u8", "raw_type": "u8", "repeated": False, "description": "0=成功，1=参数不支持，2=模式不支持"},
                {"name": "reserved", "tag": 4, "type": "u8", "raw_type": "u8", "repeated": False, "description": "固定 0"},
                {"name": "param_value", "tag": 5, "type": "f32", "raw_type": "f32", "repeated": False, "description": "当前参数值"},
            ],
        },
        {
            "topic": "/cmd/parameter/update_req",
            "key": "app/cmd/parameter/update_req",
            "direction": "app_to_device",
            "protobuf": "md.protocol.cmd.ParameterUpdateReq",
            "summary": "修改手动控制运行参数（持久化，最大速度可达 8 m/s，谨慎操作）",
            "danger_tier": "T2",
            "omit_header": False,
            "empty_data_12_00": False,
            "timeout_ms": 5000,
            "response_topic": "/cmd/parameter/update_rsp",
            "scrub_fields": [],
            "user_guide_only": True,
            "fields": [
                {"name": "mode_type", "tag": 1, "type": "u8", "raw_type": "u8", "repeated": False, "description": "固定填 1"},
                {"name": "param_id", "tag": 2, "type": "u8", "raw_type": "u8", "repeated": False, "description": "参数 ID（1/2/3/16/17/18）"},
                {"name": "param_value", "tag": 3, "type": "f32", "raw_type": "f32", "repeated": False, "description": "目标参数值（拒绝 NaN/Inf）"},
                {"name": "reserved", "tag": 4, "type": "bytes", "raw_type": "u8 [2]", "repeated": False, "max_len": 2, "fixed_len": 2, "description": "全零保留"},
            ],
        },
        {
            "topic": "/cmd/parameter/update_rsp",
            "key": "device/cmd/parameter/update_rsp",
            "direction": "device_to_app",
            "protobuf": "md.protocol.cmd.ParameterUpdateRsp",
            "summary": "手动控制运行参数修改回复",
            "danger_tier": "T0",
            "omit_header": False,
            "empty_data_12_00": False,
            "timeout_ms": None,
            "response_topic": None,
            "scrub_fields": [],
            "user_guide_only": True,
            "fields": [
                {"name": "ret_code", "tag": 1, "type": "u8", "raw_type": "u8", "repeated": False, "description": "0=已应用，1=无效，2=不支持，3=存储错误"},
                {"name": "reserved", "tag": 2, "type": "bytes", "raw_type": "u8 [3]", "repeated": False, "max_len": 3, "description": "全零保留"},
            ],
        },
    ]
    topics.extend(extra_param_topics)
    return topics, all_composites


def parse_hms_codes() -> dict[str, str]:
    text = HMS_MD.read_text(encoding="utf-8")
    codes: dict[str, str] = {}
    for line in text.splitlines():
        m = re.match(r"^\|\s*(0x[0-9A-Fa-f]{8})\s*\|\s*([^|]+?)\s*\|$", line.strip())
        if m:
            codes[m.group(1).upper().replace("0X", "0x")] = m.group(2).strip()
    return codes


def emit_ts(doc: dict) -> None:

    ts_out = REPO_ROOT / "packages/protocol-ts/src/generated.ts"
    ts_out.parent.mkdir(parents=True, exist_ok=True)
    header = (
        "// AUTO-GENERATED from spec/topics.yaml by scripts/extract_topics.py. DO NOT EDIT.\n\n"
        "export type DangerTier = 'T0' | 'T1' | 'T2' | 'T3';\n"
        "export type TopicDirection = 'app_to_device' | 'device_to_app';\n\n"
        "export interface FieldSpec {\n"
        "  name: string;\n"
        "  tag: number;\n"
        "  type: string;\n"
        "  raw_type?: string;\n"
        "  repeated: boolean;\n"
        "  max_len?: number;\n"
        "  fixed_len?: number;\n"
        "  zigzag_candidate?: boolean;\n"
        "  description: string;\n"
        "}\n\n"
        "export interface TopicSpec {\n"
        "  topic: string;\n"
        "  key: string;\n"
        "  direction: TopicDirection;\n"
        "  protobuf: string;\n"
        "  summary: string;\n"
        "  danger_tier: DangerTier;\n"
        "  omit_header: boolean;\n"
        "  empty_data_12_00: boolean;\n"
        "  timeout_ms: number | null;\n"
        "  response_topic: string | null;\n"
        "  scrub_fields: string[];\n"
        "  user_guide_only?: boolean;\n"
        "  fields: FieldSpec[];\n"
        "}\n\n"
    )
    body = (
        f"export const TOPICS: TopicSpec[] = {json.dumps(doc['topics'], ensure_ascii=False, indent=2)};\n\n"
        f"export const COMPOSITES: Record<string, FieldSpec[]> = {json.dumps(doc['composites'], ensure_ascii=False, indent=2)};\n\n"
        f"export const HMS_FAULT_CODES: Record<string, string> = {json.dumps(doc['hms_fault_codes'], ensure_ascii=False, indent=2)};\n"
    )
    ts_out.write_text(header + body, encoding="utf-8")
    print(f"Generated {ts_out}")


def emit_english_labels() -> None:
    """Use the paired English SDK references for the dashboard's human-readable labels."""
    protocol = PROTO_MD.with_name("protocol-reference.en.md").read_text(encoding="utf-8")
    topics = dict(re.findall(r"^### `(/[^`]+)`[ \t]+(.+)$", protocol, flags=re.M))
    # Four additional topics come from section 4.1.2 of the user guide.
    topics.update({
        "/cmd/parameter/query_req": "Query manual control parameters (user guide §4.1.2; firmware support requires verification)",
        "/cmd/parameter/query_rsp": "Manual control parameter query response",
        "/cmd/parameter/update_req": "Update persistent manual control parameters (maximum speed up to 8 m/s; use with care)",
        "/cmd/parameter/update_rsp": "Manual control parameter update response",
    })
    hms = HMS_MD.with_name("hms-fault-codes.en.md").read_text(encoding="utf-8")
    faults = dict(re.findall(r"^\| (0x[0-9A-Fa-f]+) \| (.+?) \|$", hms, flags=re.M))
    labels = {"topics": topics, "faults": faults}
    path = REPO_ROOT / "apps/dashboard/src/registry.en.json"
    path.write_text(json.dumps(labels, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")


def main() -> None:
    topics, composites = parse_protocol_reference()
    hms_codes = parse_hms_codes()
    doc = {
        "schema_version": 1,
        "source": "third_party/Beni-SDK/docs/protocol-reference.md + MONDO SDK使用简介.md + HMS 故障码参考表.md",
        "topic_count": len(topics),
        "hms_fault_count": len(hms_codes),
        "composites": composites,
        "hms_fault_codes": hms_codes,
        "topics": topics,
    }
    OUT_YAML.write_text(
        yaml.safe_dump(doc, allow_unicode=True, sort_keys=False, width=120),
        encoding="utf-8",
    )
    print(f"Generated {OUT_YAML}: {len(topics)} topics, {len(composites)} composites, {len(hms_codes)} HMS fault codes")
    emit_ts(doc)
    emit_english_labels()


if __name__ == "__main__":
    main()
