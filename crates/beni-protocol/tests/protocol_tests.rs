use beni_protocol::*;
use serde_json::json;

#[test]
fn registry_loads_all_89_topics_and_49_hms_codes() {
    let reg = TopicRegistry::default_global();
    assert_eq!(reg.topics.len(), 89);
    assert_eq!(reg.hms_fault_codes.len(), 49);
    assert_eq!(reg.composites.len(), 8);
    assert_eq!(
        reg.decode_hms_code(0xF0030402),
        "失控 (ctrl_cmd 断流)"
    );
    assert_eq!(
        reg.resolve("/cmd/rc/joystick").unwrap().omit_header,
        true
    );
    assert_eq!(
        reg.resolve("/cmd/nm/wifi_provision_commit_req").unwrap().danger_tier,
        DangerTier::T3
    );
}

#[test]
fn golden_rc_joystick_1000_exact_wire_bytes_no_header() {
    let codec = BeniCodec::default();
    let encoded = codec
        .encode_envelope("/cmd/rc/joystick", &json!({ "joystick": 1000 }), Some(99))
        .unwrap();
    // Per Beni-SDK/docs/protocol-reference.md: exact bytes `12 03 08 E8 07`, header strictly omitted!
    assert_eq!(hex::encode_upper(&encoded), "120308E807");

    let dec = codec.decode_envelope("/cmd/rc/joystick", &encoded).unwrap();
    assert_eq!(dec.header_seq_num, None);
    assert_eq!(dec.data["joystick"], json!(1000));
}

#[test]
fn golden_zero_arg_request_encodes_empty_data_12_00() {
    let codec = BeniCodec::default();
    let encoded = codec
        .encode_envelope("/cmd/common/get_version_req", &json!({}), Some(1))
        .unwrap();
    // header: 0a 02 08 01, empty data: 12 00
    assert_eq!(hex::encode_upper(&encoded), "0A0208011200");
}

#[test]
fn explicit_zero_values_encoded_for_payload_power_req() {
    let codec = BeniCodec::default();
    let encoded = codec
        .encode_envelope(
            "/cmd/system/payload_power_req",
            &json!({ "duration_ms": 0, "mode": 0 }),
            Some(7),
        )
        .unwrap();
    let dec = codec
        .decode_envelope("/cmd/system/payload_power_req", &encoded)
        .unwrap();
    assert_eq!(dec.header_seq_num, Some(7));
    assert_eq!(dec.data["duration_ms"], json!(0));
    assert_eq!(dec.data["mode"], json!(0));
}

#[test]
fn fixed_length_i2c_pads_128_bytes_while_audio_playback_is_exact() {
    let codec = BeniCodec::default();
    let i2c_bytes = codec
        .encode_envelope(
            "/cmd/payload/i2c_transfer_req",
            &json!({
                "address": 0x42,
                "write_len": 2,
                "read_len": 4,
                "write_data": "hex:dead"
            }),
            Some(3),
        )
        .unwrap();
    let dec_i2c = codec
        .decode_envelope("/cmd/payload/i2c_transfer_req", &i2c_bytes)
        .unwrap();
    let raw_hex = dec_i2c.data["write_data"].as_str().unwrap();
    assert_eq!(raw_hex.len(), 4 + 128 * 2);
    assert!(raw_hex.starts_with("hex:dead0000"));

    // AudioPlaybackData MUST NOT pad to 960 bytes
    let opus_frame = vec![0xAAu8; 42];
    let aud_bytes = codec
        .encode_envelope(
            "/data/audio/playback_data",
            &json!({
                "encoding_type": 0,
                "sample_rate": 48000,
                "channels": 1,
                "frame_duration_ms": 20,
                "timestamp": 100,
                "seq_num_audio": 1,
                "data_size": 42,
                "data": format!("hex:{}", hex::encode(&opus_frame))
            }),
            None,
        )
        .unwrap();
    let dec_aud = codec
        .decode_envelope("/data/audio/playback_data", &aud_bytes)
        .unwrap();
    let aud_hex = dec_aud.data["data"].as_str().unwrap();
    assert_eq!(aud_hex.len(), 4 + 42 * 2);
}

#[test]
fn robot_status_signed_zigzag_and_twos_complement_toggle() {
    let zigzag_codec = BeniCodec::new(TopicRegistry::default_global().clone(), true);
    let bytes = zigzag_codec
        .encode_envelope(
            "/status/robot/status",
            &json!({ "robot_state": 3, "velocity": -125, "pitch_angle": -45 }),
            None,
        )
        .unwrap();
    let dec = zigzag_codec
        .decode_envelope("/status/robot/status", &bytes)
        .unwrap();
    assert_eq!(dec.data["velocity"], json!(-125));
    assert_eq!(dec.data["pitch_angle"], json!(-45));

    let raw_codec = BeniCodec::new(TopicRegistry::default_global().clone(), false);
    let bytes2 = raw_codec
        .encode_envelope(
            "/status/robot/status",
            &json!({ "robot_state": 3, "velocity": -125, "pitch_angle": -45 }),
            None,
        )
        .unwrap();
    let dec2 = raw_codec
        .decode_envelope("/status/robot/status", &bytes2)
        .unwrap();
    assert_eq!(dec2.data["velocity"], json!(-125));
    assert_eq!(dec2.data["pitch_angle"], json!(-45));
}

#[test]
fn wifi_scan_rsp_scrubs_recent_psk() {
    let codec = BeniCodec::default();
    let bytes = codec
        .encode_envelope(
            "/cmd/nm/wifi_scan_rsp",
            &json!({
                "result": 0,
                "ap_count": 0,
                "recent_ssid": "LabWiFi",
                "recent_psk": "SuperSecretPass123"
            }),
            Some(5),
        )
        .unwrap();
    let dec = codec.decode_envelope("/cmd/nm/wifi_scan_rsp", &bytes).unwrap();
    let scrubbed = codec.scrub_envelope(&dec);
    assert_eq!(scrubbed.data["recent_psk"], json!("<REDACTED>"));
}

#[test]
fn joystick_bitfield_roundtrip_and_mode_params_guard() {
    let frame = JoystickFrame::neutral(1, 0, 1, 0, DEFAULT_ROLL_NEUTRAL, DEFAULT_HEIGHT_NEUTRAL);
    let packed = frame.pack();
    assert_ne!(packed, 0, "Neutral joystick word must NEVER be 0");
    assert_eq!(JoystickFrame::unpack(packed), frame);

    assert!(build_camera_manual_mode_params(1, 0, 1).is_err());
    let mp = build_camera_manual_mode_params(1, 0, 2).unwrap();
    assert_eq!(mp, [1, 0, 0, 0, 2, 0, 0, 0, 0]);
}

#[test]
fn stereo_sei_roundtrip_with_emulation_prevention_bytes() {
    // Timestamps deliberately contain runs of 0x00 bytes triggering RBSP `00 00 03` insertion!
    let meta = StereoSeiMetadata {
        version: 1,
        layout: 1,
        left_seq: 0x0000_0100,
        right_seq: 0x0000_0101,
        left_mono_ns: 0x0000_0001_0000_0003,
        right_mono_ns: 0x0000_0002_0000_0000,
        unix_ns: 1_796_055_422_000_000_000,
    };
    let nalu = build_stereo_sei_nalu(&meta);
    assert!(nalu.windows(3).any(|w| w == [0, 0, 3]), "Expected RBSP escape bytes");
    let parsed = parse_stereo_sei(&nalu).expect("Must parse escaped SEI");
    assert_eq!(parsed, meta);
}

#[test]
fn hms_sync_state_handles_snapshot_events_and_gap_detection() {
    let mut hms = HmsSyncState::default();
    hms.pending_request_id = Some(42);
    let snap = json!({
        "at_offset": 10,
        "count": 1,
        "module_ids": [0xF001],
        "fault_codes": [0xF0010005u32],
        "instance_ids": [0],
        "severities": [1],
        "first_assert_ts": [1000],
        "last_update_ts": [1500],
        "daemon_instance_id": 777,
        "state_revision": 5,
        "recovery_state": 2,
        "ret_code": 0,
        "request_id": 42
    });
    assert!(hms.apply_snapshot(snap.as_object().unwrap()));
    assert!(hms.synced);
    assert!(!hms.needs_resync);
    assert!(hms.has_fault(0xF0010005));

    // Next contiguous event (offset 11) asserts collision fault 0xF0080004
    let ev1 = json!({
        "offset": 11,
        "module_id": 0xF008,
        "fault_code": 0x0004,
        "instance_id": 0,
        "kind": 1,
        "severity": 2,
        "timestamp_ms": 2000,
        "daemon_instance_id": 777,
        "state_revision": 6,
        "origin": 1,
        "recovery_state": 2
    });
    assert!(hms.apply_event(ev1.as_object().unwrap()));
    assert!(hms.has_fault(0xF0080004));
    assert_eq!(hms.max_severity(), Some(2));

    // Gap (offset 13 skips 12) must trigger needs_resync without clearing faults!
    let ev_gap = json!({
        "offset": 13,
        "module_id": 0xF008,
        "fault_code": 0x0004,
        "instance_id": 0,
        "kind": 2,
        "severity": 2,
        "timestamp_ms": 2500,
        "daemon_instance_id": 777,
        "state_revision": 7,
        "origin": 1,
        "recovery_state": 2
    });
    assert!(!hms.apply_event(ev_gap.as_object().unwrap()));
    assert!(hms.needs_resync);
    assert!(hms.has_fault(0xF0080004));
}

#[test]
fn led_ctrl_oneway_encodes_seq_timestamp_and_packed_rgbw_data() {
    let codec = BeniCodec::default();
    let pixels: Vec<u32> = (0..14)
        .map(|i| if i < 7 { 0xFF000000 } else { 0x00FF0000 })
        .collect();
    let wire = codec
        .encode_envelope(
            "/cmd/led/ctrl_oneway",
            &json!({
                "seq": 42u32,
                "timestamp_us": 1_796_157_000_000u64,
                "rgbw_data": pixels,
            }),
            None,
        )
        .expect("encode LedCtrlOneway");

    // Envelope starts with tag 2 (`0x12`, data) and inside data tag 3 (`rgbw_data`) uses packed wire type 2 (`0x1a`)
    assert_eq!(wire[0], 0x12);
    assert!(
        wire.contains(&0x1a),
        "rgbw_data must use canonical proto3 packed tag 0x1a"
    );

    let dec = codec
        .decode_envelope("/cmd/led/ctrl_oneway", &wire)
        .expect("decode LedCtrlOneway");
    assert_eq!(dec.data["seq"], json!(42));
    assert_eq!(dec.data["timestamp_us"], json!(1_796_157_000_000u64));
    let out = dec.data["rgbw_data"].as_array().expect("rgbw_data array");
    assert_eq!(out.len(), 14);
    assert_eq!(out[0], json!(0xFF000000u32));
    assert_eq!(out[7], json!(0x00FF0000u32));
}
