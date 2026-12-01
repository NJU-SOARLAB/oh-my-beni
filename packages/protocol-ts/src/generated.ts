// AUTO-GENERATED from spec/topics.yaml by scripts/extract_topics.py. DO NOT EDIT.

export type DangerTier = 'T0' | 'T1' | 'T2' | 'T3';
export type TopicDirection = 'app_to_device' | 'device_to_app';

export interface FieldSpec {
  name: string;
  tag: number;
  type: string;
  raw_type?: string;
  repeated: boolean;
  max_len?: number;
  fixed_len?: number;
  zigzag_candidate?: boolean;
  description: string;
}

export interface TopicSpec {
  topic: string;
  key: string;
  direction: TopicDirection;
  protobuf: string;
  summary: string;
  danger_tier: DangerTier;
  omit_header: boolean;
  empty_data_12_00: boolean;
  timeout_ms: number | null;
  response_topic: string | null;
  scrub_fields: string[];
  user_guide_only?: boolean;
  fields: FieldSpec[];
}

export const TOPICS: TopicSpec[] = [
  {
    "topic": "/cmd/rc/joystick",
    "key": "app/cmd/rc/joystick",
    "direction": "app_to_device",
    "protobuf": "md.protocol.cmd.RcJoystick",
    "summary": "遥控摇杆指令",
    "danger_tier": "T2",
    "omit_header": true,
    "empty_data_12_00": false,
    "timeout_ms": null,
    "response_topic": null,
    "scrub_fields": [],
    "fields": [
      {
        "name": "joystick",
        "tag": 1,
        "type": "u64",
        "raw_type": "u64",
        "repeated": false,
        "description": "64 位位域，具体分配见下表。"
      }
    ]
  },
  {
    "topic": "/cmd/audio/op_req",
    "key": "app/cmd/audio/op_req",
    "direction": "app_to_device",
    "protobuf": "md.protocol.cmd.AudioOpReq",
    "summary": "开启或关闭实时通话",
    "danger_tier": "T1",
    "omit_header": false,
    "empty_data_12_00": false,
    "timeout_ms": 5000,
    "response_topic": "/cmd/audio/op_rsp",
    "scrub_fields": [],
    "fields": [
      {
        "name": "operation_type",
        "tag": 1,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "通话操作：0=开启，1=关闭。本手册不开放其他操作值。"
      }
    ]
  },
  {
    "topic": "/cmd/audio/op_rsp",
    "key": "device/cmd/audio/op_rsp",
    "direction": "device_to_app",
    "protobuf": "md.protocol.cmd.AudioOpRsp",
    "summary": "实时通话操作响应",
    "danger_tier": "T0",
    "omit_header": false,
    "empty_data_12_00": false,
    "timeout_ms": null,
    "response_topic": null,
    "scrub_fields": [],
    "fields": [
      {
        "name": "ret_code",
        "tag": 1,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "通话操作结果：0=成功；非零表示操作失败，不应开始发送音频。"
      }
    ]
  },
  {
    "topic": "/data/audio/playback_data",
    "key": "app/data/audio/playback_data",
    "direction": "app_to_device",
    "protobuf": "md.protocol.data.AudioPlaybackData",
    "summary": "向机器人发送实时音频，由机器人扬声器播放；需先开启通话。",
    "danger_tier": "T1",
    "omit_header": false,
    "empty_data_12_00": false,
    "timeout_ms": null,
    "response_topic": null,
    "scrub_fields": [],
    "fields": [
      {
        "name": "encoding_type",
        "tag": 1,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "音频编码类型：0=Opus。"
      },
      {
        "name": "sample_rate",
        "tag": 2,
        "type": "u32",
        "raw_type": "u32",
        "repeated": false,
        "description": "音频采样率，单位 Hz；发送端使用 48000，接收端按消息值解码。"
      },
      {
        "name": "channels",
        "tag": 3,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "声道数；当前发送格式为 1（单声道）。"
      },
      {
        "name": "frame_duration_ms",
        "tag": 4,
        "type": "u16",
        "raw_type": "u16",
        "repeated": false,
        "description": "每帧音频时长，单位毫秒；当前发送格式为 20。"
      },
      {
        "name": "timestamp",
        "tag": 5,
        "type": "u32",
        "raw_type": "u32",
        "repeated": false,
        "description": "音频帧时间戳，单位毫秒；用于同一音频流的时序，不直接视为日期时间。"
      },
      {
        "name": "seq_num_audio",
        "tag": 6,
        "type": "u32",
        "raw_type": "u32",
        "repeated": false,
        "description": "音频帧序号，每帧递增，用于识别连续性。"
      },
      {
        "name": "data_size",
        "tag": 7,
        "type": "u32",
        "raw_type": "u32",
        "repeated": false,
        "description": "有效编码字节数 (<=960)"
      },
      {
        "name": "data",
        "tag": 8,
        "type": "bytes",
        "raw_type": "u8 [960]",
        "repeated": false,
        "description": "一帧编码后的音频字节；只使用 data_size 指定的有效长度。",
        "max_len": 960
      }
    ]
  },
  {
    "topic": "/status/audio/status",
    "key": "device/status/audio/status",
    "direction": "device_to_app",
    "protobuf": "md.protocol.status.AudioStatus",
    "summary": "音频采集状态与录像响应能力",
    "danger_tier": "T0",
    "omit_header": true,
    "empty_data_12_00": false,
    "timeout_ms": null,
    "response_topic": null,
    "scrub_fields": [],
    "fields": [
      {
        "name": "record_enabled",
        "tag": 1,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "当前音频采集或音频录制是否启用：0=未启用，1=已启用；不等同于录像音轨偏好，也不能单独证明视频正在录像。"
      },
      {
        "name": "record_executor_version",
        "tag": 2,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "2 表示录像动作执行与终态反馈。"
      }
    ]
  },
  {
    "topic": "/cmd/camera/capture_controls_set_req",
    "key": "app/cmd/camera/capture_controls_set_req",
    "direction": "app_to_device",
    "protobuf": "md.protocol.cmd.CaptureControlsSetReq",
    "summary": "按 update_mask 局部设置相机参数，数值使用原始单位，不使用档位索引",
    "danger_tier": "T2",
    "omit_header": false,
    "empty_data_12_00": false,
    "timeout_ms": 5000,
    "response_topic": "/cmd/camera/capture_controls_set_rsp",
    "scrub_fields": [],
    "fields": [
      {
        "name": "update_mask",
        "tag": 1,
        "type": "u32",
        "raw_type": "u32",
        "repeated": false,
        "description": "更新位：bit0=整体专业模式，bit1=快门，bit2=ISO，bit3=白平衡，bit4=曝光补偿；可按位或组合，其余位为 0。"
      },
      {
        "name": "is_pro_mode",
        "tag": 2,
        "type": "bool",
        "raw_type": "bool",
        "repeated": false,
        "description": "整体专业模式：true=专业、false=自动；仅当 update_mask 的 bit0 置位时修改。"
      },
      {
        "name": "shutter_mode",
        "tag": 3,
        "type": "camera_parameter_mode",
        "raw_type": "camera_parameter_mode",
        "repeated": false,
        "description": "快门模式：1=自动、2=手动；设置时不能用 0（未知）。"
      },
      {
        "name": "shutter_ns",
        "tag": 4,
        "type": "u64",
        "raw_type": "u64",
        "repeated": false,
        "description": "手动曝光时间，ns；快门为自动时忽略。"
      },
      {
        "name": "iso_mode",
        "tag": 5,
        "type": "camera_parameter_mode",
        "raw_type": "camera_parameter_mode",
        "repeated": false,
        "description": "ISO 模式：1=自动、2=手动；设置时不能用 0（未知）。"
      },
      {
        "name": "iso",
        "tag": 6,
        "type": "u32",
        "raw_type": "u32",
        "repeated": false,
        "description": "手动 ISO；ISO为自动时忽略。"
      },
      {
        "name": "wb_mode",
        "tag": 7,
        "type": "camera_parameter_mode",
        "raw_type": "camera_parameter_mode",
        "repeated": false,
        "description": "白平衡模式：1=自动、2=手动；设置时不能用 0（未知）。"
      },
      {
        "name": "wb_kelvin",
        "tag": 8,
        "type": "u32",
        "raw_type": "u32",
        "repeated": false,
        "description": "手动色温，K；白平衡为自动时忽略。"
      },
      {
        "name": "ev_compensation",
        "tag": 9,
        "type": "f32",
        "raw_type": "f32",
        "repeated": false,
        "description": "曝光补偿，EV。拒绝 NaN/Inf；当前范围 -3..+3、步进 1/3 EV，距最近合法步进不超过 0.000001 EV 才接受。"
      }
    ]
  },
  {
    "topic": "/cmd/camera/capture_controls_set_rsp",
    "key": "device/cmd/camera/capture_controls_set_rsp",
    "direction": "device_to_app",
    "protobuf": "md.protocol.cmd.CaptureControlsSetRsp",
    "summary": "相机参数提交响应，标准头序号回显请求序号",
    "danger_tier": "T0",
    "omit_header": false,
    "empty_data_12_00": false,
    "timeout_ms": null,
    "response_topic": null,
    "scrub_fields": [],
    "fields": [
      {
        "name": "result",
        "tag": 1,
        "type": "capture_controls_set_result",
        "raw_type": "capture_controls_set_result",
        "repeated": false,
        "description": "提交结果：0=成功，1=参数无效，2=不支持，3=忙，4=设置失败，5=部分成功；成功不代表下一帧图像参数已稳定。"
      },
      {
        "name": "applied_mask",
        "tag": 2,
        "type": "u32",
        "raw_type": "u32",
        "repeated": false,
        "description": "成功设置的参数组。更新位：bit0=整体专业模式，bit1=快门，bit2=ISO，bit3=白平衡，bit4=曝光补偿；可按位或组合，其余位为 0。"
      },
      {
        "name": "failed_mask",
        "tag": 3,
        "type": "u32",
        "raw_type": "u32",
        "repeated": false,
        "description": "未成功设置的参数组。更新位：bit0=整体专业模式，bit1=快门，bit2=ISO，bit3=白平衡，bit4=曝光补偿；可按位或组合，其余位为 0。"
      }
    ]
  },
  {
    "topic": "/cmd/camera/record_req",
    "key": "app/cmd/camera/record_req",
    "direction": "app_to_device",
    "protobuf": "md.protocol.cmd.CameraRecordReq",
    "summary": "录制请求",
    "danger_tier": "T2",
    "omit_header": false,
    "empty_data_12_00": false,
    "timeout_ms": 80000,
    "response_topic": "/cmd/camera/record_rsp",
    "scrub_fields": [],
    "fields": [
      {
        "name": "action",
        "tag": 1,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "录像动作：1=开始，2=停止。"
      },
      {
        "name": "request_id",
        "tag": 2,
        "type": "u64",
        "raw_type": "u64",
        "repeated": false,
        "description": "App 连接会话内的请求身份；响应回显该值供 App 关联本次请求"
      }
    ]
  },
  {
    "topic": "/cmd/camera/record_rsp",
    "key": "device/cmd/camera/record_rsp",
    "direction": "device_to_app",
    "protobuf": "md.protocol.cmd.CameraRecordRsp",
    "summary": "请求序号与 request_id 回显请求身份",
    "danger_tier": "T0",
    "omit_header": false,
    "empty_data_12_00": false,
    "timeout_ms": null,
    "response_topic": null,
    "scrub_fields": [],
    "fields": [
      {
        "name": "action",
        "tag": 1,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "回显请求动作：1=开始，2=停止。"
      },
      {
        "name": "request_id",
        "tag": 2,
        "type": "u64",
        "raw_type": "u64",
        "repeated": false,
        "description": "回显请求身份"
      },
      {
        "name": "ret_code",
        "tag": 3,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "结果：0=成功，1=请求无效，2=状态冲突，3=存储忙，4=存储不可用，5=开始失败，6=停止失败，7=服务不可用，8=开始提示音失败，9=操作取消，10=空间不足，11=主摄异常，12=存储正被电脑占用。成功含义须结合录像响应版本判断。"
      },
      {
        "name": "state",
        "tag": 4,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "响应时的实际录像状态：0=空闲，1=正在启动，2=正在录像，3=正在停止。版本 2 开始成功要求状态为 2，停止成功要求为 0。"
      }
    ]
  },
  {
    "topic": "/cmd/camera/unified_cmd",
    "key": "app/cmd/camera/unified_cmd",
    "direction": "app_to_device",
    "protobuf": "md.protocol.cmd.CameraUnifiedCmd",
    "summary": "相机控制：拍照、变焦、防抖、旧版拍摄参数、高光标记及录像收音",
    "danger_tier": "T1",
    "omit_header": false,
    "empty_data_12_00": false,
    "timeout_ms": null,
    "response_topic": null,
    "scrub_fields": [],
    "fields": [
      {
        "name": "cmd_type",
        "tag": 1,
        "type": "u16",
        "raw_type": "u16",
        "repeated": false,
        "description": "操作选择值，见下表。每次只填写一个已列出的命令值；本手册未开放的位保持 0。"
      },
      {
        "name": "trigger_flags",
        "tag": 2,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "仅用于触发动作：拍照时为 1（bit0）；旧版开始录像为 2（bit1），停止录像为 0。其他操作填 0。"
      },
      {
        "name": "zoom_data",
        "tag": 3,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "变焦倍率乘以 10：10=1.0 倍、20=2.0 倍。通常范围 10–20；部分录像规格只接受 10 或 20，支持范围及录像中的切换限制以设备为准。"
      },
      {
        "name": "eis_enable",
        "tag": 4,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "电子防抖开关请求：0=关闭、1=开启。部分设备采用常开防抖，仅支持切换 eis_level，不能通过此字段关闭。"
      },
      {
        "name": "eis_level",
        "tag": 5,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "防抖等级：0=基础、1=标准、2=增强；实际支持等级以设备为准。仅在 cmd_type=0x0008 时使用。"
      },
      {
        "name": "horizon_lock",
        "tag": 6,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "当前不作为对外可用设置，填 0。"
      },
      {
        "name": "storage_type",
        "tag": 7,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "本命令不用于切换存储位置，填 0。"
      },
      {
        "name": "raw_record_enable",
        "tag": 8,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "cmd_type=0x0040 时，1=请求单帧 RAW 采集，0=不执行。不是持续录像开关；仅设备支持 RAW 采集且满足执行条件时生效。"
      },
      {
        "name": "record_profile_id",
        "tag": 9,
        "type": "u16",
        "raw_type": "u16",
        "repeated": false,
        "description": "本手册不开放此字段对应的设置，填 0。"
      },
      {
        "name": "vt_config_index",
        "tag": 10,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "本手册不开放此字段对应的设置，填 0。"
      },
      {
        "name": "pro_mode_enable",
        "tag": 11,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "cmd_type=0x0080 时，0=自动模式、1=专业模式；同时提交快门、ISO、EV、白平衡四项字段，不能把未填写项理解为保持原值。"
      },
      {
        "name": "exp_time_index",
        "tag": 12,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "旧版快门档位：0=自动；1–25 的映射见下方。它是索引，不能直接填写曝光纳秒值。仅随 0x0080 使用。"
      },
      {
        "name": "iso_index",
        "tag": 13,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "旧版 ISO 档位：0=自动；非零索引按目标设备的档位定义解释，不可将 ISO 数值直接填入，也不可跨设备套用索引。需要实际 ISO 数值设置时，在支持设备上使用 capture_controls_set_req。"
      },
      {
        "name": "ev_index",
        "tag": 14,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "旧版曝光补偿档位：0–18，9=0 EV；目标补偿约为 (index−9)/3 EV，范围 −3 至 +3 EV。实际量化值以状态为准。仅随 0x0080 使用，未使用时建议填 9。"
      },
      {
        "name": "wb_index",
        "tag": 15,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "旧版白平衡档位：0=自动；1–81 对应 2000–10000 K，色温=(index−1)×100+2000。仅随 0x0080 使用。"
      },
      {
        "name": "reserved",
        "tag": 16,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "保留字段；发送时置0，接收时忽略。"
      }
    ]
  },
  {
    "topic": "/status/camera/capture_controls",
    "key": "device/status/camera/capture_controls",
    "direction": "device_to_app",
    "protobuf": "md.protocol.status.CaptureControlsStatus",
    "summary": "相机参数权威完整快照",
    "danger_tier": "T0",
    "omit_header": true,
    "empty_data_12_00": false,
    "timeout_ms": null,
    "response_topic": null,
    "scrub_fields": [],
    "fields": [
      {
        "name": "is_pro_mode",
        "tag": 1,
        "type": "bool",
        "raw_type": "bool",
        "repeated": false,
        "description": "当前是否处于专业模式：true=是、false=否。"
      },
      {
        "name": "shutter_mode",
        "tag": 2,
        "type": "camera_parameter_mode",
        "raw_type": "camera_parameter_mode",
        "repeated": false,
        "description": "快门模式：0=未知，1=自动，2=手动。"
      },
      {
        "name": "iso_mode",
        "tag": 3,
        "type": "camera_parameter_mode",
        "raw_type": "camera_parameter_mode",
        "repeated": false,
        "description": "ISO 模式：0=未知，1=自动，2=手动。"
      },
      {
        "name": "wb_mode",
        "tag": 4,
        "type": "camera_parameter_mode",
        "raw_type": "camera_parameter_mode",
        "repeated": false,
        "description": "白平衡模式：0=未知，1=自动，2=手动。"
      },
      {
        "name": "ev_mode",
        "tag": 5,
        "type": "camera_ev_mode",
        "raw_type": "camera_ev_mode",
        "repeated": false,
        "description": "曝光补偿状态：0=未知，1=启用，2=禁用。快门与 ISO 均为手动时禁用。"
      },
      {
        "name": "shutter_ns",
        "tag": 6,
        "type": "u64",
        "raw_type": "u64",
        "repeated": false,
        "description": "当前实际曝光时间，单位纳秒；0 表示暂不可用。"
      },
      {
        "name": "iso",
        "tag": 7,
        "type": "u32",
        "raw_type": "u32",
        "repeated": false,
        "description": "当前实际 ISO 数值；0 表示暂不可用。"
      },
      {
        "name": "wb_kelvin",
        "tag": 8,
        "type": "u32",
        "raw_type": "u32",
        "repeated": false,
        "description": "当前实际色温，单位 K；0 表示暂不可用。"
      },
      {
        "name": "ev_compensation",
        "tag": 9,
        "type": "f32",
        "raw_type": "f32",
        "repeated": false,
        "description": "当前生效的曝光补偿，EV；禁用时为 0。"
      }
    ]
  },
  {
    "topic": "/status/camera/status",
    "key": "device/status/camera/status",
    "direction": "device_to_app",
    "protobuf": "md.protocol.status.CameraStatus",
    "summary": "相机状态上报：录像状态、时长、分辨率、帧率及变焦等信息",
    "danger_tier": "T0",
    "omit_header": true,
    "empty_data_12_00": false,
    "timeout_ms": null,
    "response_topic": null,
    "scrub_fields": [],
    "fields": [
      {
        "name": "rec_state",
        "tag": 1,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "录像标志：0=未正式录像，1=正在正式录像；不能单独用于判断预录状态。"
      },
      {
        "name": "cur_rec_width",
        "tag": 2,
        "type": "u16",
        "raw_type": "u16",
        "repeated": false,
        "description": "当前录像画面宽度，单位像素。"
      },
      {
        "name": "cur_rec_height",
        "tag": 3,
        "type": "u16",
        "raw_type": "u16",
        "repeated": false,
        "description": "当前录像画面高度，单位像素。"
      },
      {
        "name": "cur_rec_bitrate",
        "tag": 4,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "设备上报的录像码率，单位 Mbps。"
      },
      {
        "name": "cur_snap_width",
        "tag": 5,
        "type": "u16",
        "raw_type": "u16",
        "repeated": false,
        "description": "当前拍照画面宽度，单位像素。"
      },
      {
        "name": "cur_snap_height",
        "tag": 6,
        "type": "u16",
        "raw_type": "u16",
        "repeated": false,
        "description": "当前拍照画面高度，单位像素。"
      },
      {
        "name": "camera_width",
        "tag": 7,
        "type": "u16",
        "raw_type": "u16",
        "repeated": false,
        "description": "相机采集画幅宽度，单位像素；不等同于录像或图传输出宽度。"
      },
      {
        "name": "camera_height",
        "tag": 8,
        "type": "u16",
        "raw_type": "u16",
        "repeated": false,
        "description": "相机采集画幅高度，单位像素；不等同于录像或图传输出高度。"
      },
      {
        "name": "rec_frame_rate",
        "tag": 9,
        "type": "u16",
        "raw_type": "u16",
        "repeated": false,
        "description": "录像帧率，单位 fps。"
      },
      {
        "name": "vt_width",
        "tag": 10,
        "type": "u16",
        "raw_type": "u16",
        "repeated": false,
        "description": "图传画面宽度，单位像素。"
      },
      {
        "name": "vt_height",
        "tag": 11,
        "type": "u16",
        "raw_type": "u16",
        "repeated": false,
        "description": "图传画面高度，单位像素。"
      },
      {
        "name": "vt_frame_rate",
        "tag": 12,
        "type": "u16",
        "raw_type": "u16",
        "repeated": false,
        "description": "图传帧率，单位 fps。"
      },
      {
        "name": "vt_bitrate",
        "tag": 13,
        "type": "u16",
        "raw_type": "u16",
        "repeated": false,
        "description": "设备上报的图传码率，单位 kbps；不代表客户端实时测得的网络吞吐量。"
      },
      {
        "name": "eis_status",
        "tag": 14,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "电子防抖状态或等级；不同设备版本可能采用不同取值定义，不应直接当作统一的开关布尔值。"
      },
      {
        "name": "pro_shutter_idx",
        "tag": 15,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "旧版快门档位索引，不是曝光时长。需要实际时长时读取 capture_controls 的 shutter_ns。"
      },
      {
        "name": "pro_iso_idx",
        "tag": 16,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "旧版 ISO 档位索引，不是 ISO 数值。需要实际数值时读取 capture_controls 的 iso。"
      },
      {
        "name": "pro_ev_idx",
        "tag": 17,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "旧版曝光补偿档位索引。需要实际 EV 值时读取 capture_controls 的 ev_compensation。"
      },
      {
        "name": "pro_wb_idx",
        "tag": 18,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "旧版白平衡档位索引，不是色温值。需要实际色温时读取 capture_controls 的 wb_kelvin。"
      },
      {
        "name": "rec_duration_s",
        "tag": 19,
        "type": "u16",
        "raw_type": "u16",
        "repeated": false,
        "description": "时长，单位秒。recording_state=2时为当前预录视频窗口时长，=1时为正式录像经过时长（不含预录历史），=0时为0。正式起录后重新计时；无有效读数时为0，最大65535。"
      },
      {
        "name": "zoom_data",
        "tag": 20,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "变焦倍率的 10 倍整数值，例如 10=1.0 倍、20=2.0 倍；支持范围取决于设备，0 表示未知。"
      },
      {
        "name": "current_mode",
        "tag": 21,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "兼容模式字段，含义取决于设备版本；255 表示无效。不要用它判断是否正在录像，任务模式应读取调度状态。"
      },
      {
        "name": "current_preset",
        "tag": 22,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "兼容预设编号，含义取决于设备版本；255 表示无效，不应推断为录像规格档位。"
      },
      {
        "name": "cur_lux",
        "tag": 23,
        "type": "u32",
        "raw_type": "u32",
        "repeated": false,
        "description": "环境照度估计，单位 lux；0 表示无有效估计，不应解释为全黑。"
      },
      {
        "name": "lux_level",
        "tag": 24,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "环境明暗等级，越大越亮：1=极暗（1–<5 lux），2=很暗（5–<20），3=暗（20–<50），4=偏暗（50–<100），5=正常（100–<300），6=明亮（300–<750），7=很亮（750–<2000），8=强光（2000–<10000），9=极强光（≥10000）；255=无效。"
      },
      {
        "name": "current_profile_id",
        "tag": 25,
        "type": "u16",
        "raw_type": "u16",
        "repeated": false,
        "description": "当前录像规格的档位标识；未提供或为 0 时不能确认档位。查看规格请结合录像宽度、高度及帧率，不能把编号直接当作分辨率。"
      },
      {
        "name": "recording_state",
        "tag": 26,
        "type": "camera_recording_state",
        "raw_type": "camera_recording_state",
        "repeated": false,
        "description": "录像状态：0=空闲，1=正式录像，2=预录或起录准备中。空闲不保证文件收尾完成。字段缺失表示设备未声明此状态，不能用缺省值覆盖 rec_state。"
      },
      {
        "name": "record_response_version",
        "tag": 27,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "相机响应版本：0=未声明；1=请求准入校验；2=录像动作执行与终态反馈。"
      }
    ]
  },
  {
    "topic": "/status/capability/voice_language",
    "key": "device/status/capability/voice_language",
    "direction": "device_to_app",
    "protobuf": "md.protocol.status.VoiceLanguageStatus",
    "summary": "语音语言与资源可用状态",
    "danger_tier": "T0",
    "omit_header": true,
    "empty_data_12_00": false,
    "timeout_ms": null,
    "response_topic": null,
    "scrub_fields": [],
    "fields": [
      {
        "name": "version",
        "tag": 1,
        "type": "u16",
        "raw_type": "u16",
        "repeated": false,
        "description": "状态格式版本，当前为 1；不表示语音功能已经就绪。"
      },
      {
        "name": "source_monotonic_ns",
        "tag": 2,
        "type": "u64",
        "raw_type": "u64",
        "repeated": false,
        "description": "状态生成时的设备单调时钟时间，单位 ns；不能与客户端时钟直接比较。"
      },
      {
        "name": "supported_mask",
        "tag": 3,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "可用播报资源位：bit0=简体中文，bit1=美式英文；其余位为 0，整体为 0 表示没有可用播报资源包。此字段不表示语音识别模型是否可用。"
      },
      {
        "name": "current_language",
        "tag": 4,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "当前语言设置：0=未知，1=简体中文，2=美式英文；其他值按未知处理。设置用于播报语言和本地语音指令识别语言，不是对用户当前说话语言的检测结果。"
      }
    ]
  },
  {
    "topic": "/cmd/common/get_version_req",
    "key": "app/cmd/common/get_version_req",
    "direction": "app_to_device",
    "protobuf": "md.protocol.cmd.CommonGetVersionReq",
    "summary": "查询设备版本信息",
    "danger_tier": "T0",
    "omit_header": false,
    "empty_data_12_00": true,
    "timeout_ms": 5000,
    "response_topic": "/cmd/common/get_version_rsp",
    "scrub_fields": [],
    "fields": []
  },
  {
    "topic": "/cmd/common/get_version_rsp",
    "key": "device/cmd/common/get_version_rsp",
    "direction": "device_to_app",
    "protobuf": "md.protocol.cmd.CommonGetVersionRsp",
    "summary": "设备版本信息响应",
    "danger_tier": "T0",
    "omit_header": false,
    "empty_data_12_00": false,
    "timeout_ms": null,
    "response_topic": null,
    "scrub_fields": [],
    "fields": [
      {
        "name": "ret_code",
        "tag": 1,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "版本查询结果：0=成功；非零表示失败。"
      },
      {
        "name": "major_version",
        "tag": 2,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "兼容版本编码字节；低4位为次版本，高4位为主版本，见位定义。"
      },
      {
        "name": "minor_version",
        "tag": 3,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "独立次版本字节；与打包版本字节分别保留，不应将两者混为同一字段。"
      },
      {
        "name": "hardware_version",
        "tag": 4,
        "type": "bytes",
        "raw_type": "u8 [16]",
        "repeated": false,
        "description": "设备硬件版本标识，最大16字节；不是芯片型号说明。",
        "max_len": 16
      },
      {
        "name": "loader_version",
        "tag": 5,
        "type": "bytes",
        "raw_type": "u8 [4]",
        "repeated": false,
        "description": "启动程序版本编码，4字节；未约定格式时保留原始字节。",
        "max_len": 4
      },
      {
        "name": "firmware_version",
        "tag": 6,
        "type": "bytes",
        "raw_type": "u8 [4]",
        "repeated": false,
        "description": "固件版本编码，4字节；未约定格式时保留原始字节。",
        "max_len": 4
      },
      {
        "name": "is_mass_product",
        "tag": 7,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "量产标志：bit0=1 表示量产版本；其余位保留。"
      }
    ]
  },
  {
    "topic": "/cmd/common/ping_req",
    "key": "app/cmd/common/ping_req",
    "direction": "app_to_device",
    "protobuf": "md.protocol.cmd.CommonPingReq",
    "summary": "通信连通性探测请求",
    "danger_tier": "T0",
    "omit_header": false,
    "empty_data_12_00": false,
    "timeout_ms": 5000,
    "response_topic": "/cmd/common/ping_rsp",
    "scrub_fields": [],
    "fields": [
      {
        "name": "ping_data",
        "tag": 1,
        "type": "bytes",
        "raw_type": "u8 [16]",
        "repeated": false,
        "description": "16字节探测数据；请求由客户端填写，响应原样回显，用于匹配探测及确认通信可达。",
        "max_len": 16
      }
    ]
  },
  {
    "topic": "/cmd/common/ping_rsp",
    "key": "device/cmd/common/ping_rsp",
    "direction": "device_to_app",
    "protobuf": "md.protocol.cmd.CommonPingRsp",
    "summary": "通信探测响应与数据回显",
    "danger_tier": "T0",
    "omit_header": false,
    "empty_data_12_00": false,
    "timeout_ms": null,
    "response_topic": null,
    "scrub_fields": [],
    "fields": [
      {
        "name": "ret_code",
        "tag": 1,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "探测结果：0=成功；非零表示失败。"
      },
      {
        "name": "ping_data",
        "tag": 2,
        "type": "bytes",
        "raw_type": "u8 [16]",
        "repeated": false,
        "description": "16字节探测数据；请求由客户端填写，响应原样回显，用于匹配探测及确认通信可达。",
        "max_len": 16
      }
    ]
  },
  {
    "topic": "/status/hms/active_snapshot",
    "key": "device/status/hms/active_snapshot",
    "direction": "device_to_app",
    "protobuf": "md.protocol.status.HmsActiveSnapshot",
    "summary": "当前有效故障的完整快照",
    "danger_tier": "T0",
    "omit_header": true,
    "empty_data_12_00": false,
    "timeout_ms": null,
    "response_topic": null,
    "scrub_fields": [],
    "fields": [
      {
        "name": "at_offset",
        "tag": 1,
        "type": "u64",
        "raw_type": "u64",
        "repeated": false,
        "description": "生成快照时对应的故障事件序号，用于与事件流衔接。"
      },
      {
        "name": "count",
        "tag": 2,
        "type": "u32",
        "raw_type": "u32",
        "repeated": false,
        "description": "有效故障数 (<=256)"
      },
      {
        "name": "module_ids",
        "tag": 3,
        "type": "u32",
        "raw_type": "u32 [256]",
        "repeated": true,
        "description": "故障所属模块编号数组；前 count 项有效。",
        "max_len": 256
      },
      {
        "name": "fault_codes",
        "tag": 4,
        "type": "u32",
        "raw_type": "u32 [256]",
        "repeated": true,
        "description": "完整32位故障码数组，与其他故障数组按相同下标对应。",
        "max_len": 256
      },
      {
        "name": "instance_ids",
        "tag": 5,
        "type": "u32",
        "raw_type": "u32 [256]",
        "repeated": true,
        "description": "故障实例编号数组；同一故障码可能有多个实例。",
        "max_len": 256
      },
      {
        "name": "severities",
        "tag": 6,
        "type": "u32",
        "raw_type": "u32 [256]",
        "repeated": true,
        "description": "故障严重程度数组：0=信息，1=警告，2=错误，3=致命；与其他故障数组按相同下标对应。",
        "max_len": 256
      },
      {
        "name": "first_assert_ts",
        "tag": 7,
        "type": "u64",
        "raw_type": "u64 [256]",
        "repeated": true,
        "description": "各故障实例首次出现的时间计数；保留原始值，不自行推断时间原点。",
        "max_len": 256
      },
      {
        "name": "last_update_ts",
        "tag": 8,
        "type": "u64",
        "raw_type": "u64 [256]",
        "repeated": true,
        "description": "各故障实例最近更新时间计数；与 first_assert_ts 使用同一时间基准。",
        "max_len": 256
      },
      {
        "name": "daemon_instance_id",
        "tag": 9,
        "type": "u64",
        "raw_type": "u64",
        "repeated": false,
        "description": "故障状态会话标识；变化表示原状态会话失效，应重新获取完整快照。"
      },
      {
        "name": "state_revision",
        "tag": 10,
        "type": "u64",
        "raw_type": "u64",
        "repeated": false,
        "description": "当前故障状态修订号，用于拒绝旧状态和关联后续事件。"
      },
      {
        "name": "recovery_state",
        "tag": 11,
        "type": "hms_recovery_state",
        "raw_type": "hms_recovery_state",
        "repeated": false,
        "description": "状态有效性：0=无效，1=恢复中，2=就绪；只有有效且就绪的完整快照才能用于清除旧故障状态。"
      },
      {
        "name": "ret_code",
        "tag": 12,
        "type": "u32",
        "raw_type": "u32",
        "repeated": false,
        "description": "0=成功，1=筛选条件无效，2=超出容量；失败时不能当作空故障列表。"
      },
      {
        "name": "request_id",
        "tag": 13,
        "type": "u64",
        "raw_type": "u64",
        "repeated": false,
        "description": "对应 hms_query_active.request_id；APP 仅接受当前查询代际。"
      }
    ]
  },
  {
    "topic": "/status/hms/event_broadcast",
    "key": "device/status/hms/event_broadcast",
    "direction": "device_to_app",
    "protobuf": "md.protocol.status.HmsEventBroadcast",
    "summary": "故障事件通知",
    "danger_tier": "T0",
    "omit_header": true,
    "empty_data_12_00": false,
    "timeout_ms": null,
    "response_topic": null,
    "scrub_fields": [],
    "fields": [
      {
        "name": "offset",
        "tag": 1,
        "type": "u64",
        "raw_type": "u64",
        "repeated": false,
        "description": "故障事件序号，用于检测事件缺口及与完整快照衔接。"
      },
      {
        "name": "module_id",
        "tag": 2,
        "type": "u16",
        "raw_type": "u16",
        "repeated": false,
        "description": "故障模块编号；完整故障码=(module_id<<16)\\"
      },
      {
        "name": "fault_code",
        "tag": 3,
        "type": "u16",
        "raw_type": "u16",
        "repeated": false,
        "description": "故障码低16位，须与 module_id 合并后查故障码参考表。"
      },
      {
        "name": "instance_id",
        "tag": 4,
        "type": "u16",
        "raw_type": "u16",
        "repeated": false,
        "description": "发生变化的故障实例编号。"
      },
      {
        "name": "kind",
        "tag": 5,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "故障事件类型：1=出现，2=解除，3=更新。事件可能遗漏，不能代替完整故障快照。"
      },
      {
        "name": "severity",
        "tag": 6,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "严重程度：0=信息，1=警告，2=错误，3=致命。"
      },
      {
        "name": "timestamp_ms",
        "tag": 7,
        "type": "u64",
        "raw_type": "u64",
        "repeated": false,
        "description": "事件时间计数，单位毫秒；不自行推断时间原点。"
      },
      {
        "name": "daemon_instance_id",
        "tag": 8,
        "type": "u64",
        "raw_type": "u64",
        "repeated": false,
        "description": "故障状态会话标识，与完整快照的同名字段匹配。"
      },
      {
        "name": "state_revision",
        "tag": 9,
        "type": "u64",
        "raw_type": "u64",
        "repeated": false,
        "description": "事件对应的故障状态修订号；出现缺口或回退时重新查询快照。"
      },
      {
        "name": "origin",
        "tag": 10,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "事件来源：0=无效，1=实时变化，2=状态重同步，3=来源失联后处理。"
      },
      {
        "name": "recovery_state",
        "tag": 11,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "状态有效性：0=无效，1=恢复中，2=就绪；恢复期间不能仅凭事件清除旧约束。"
      }
    ]
  },
  {
    "topic": "/status/hms/query_active",
    "key": "app/status/hms/query_active",
    "direction": "app_to_device",
    "protobuf": "md.protocol.status.HmsQueryActive",
    "summary": "查询全部或指定模块的当前故障",
    "danger_tier": "T0",
    "omit_header": true,
    "empty_data_12_00": false,
    "timeout_ms": null,
    "response_topic": null,
    "scrub_fields": [],
    "fields": [
      {
        "name": "filter_kind",
        "tag": 1,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "查询范围：0=全部故障，1=指定模块；其他值无效。"
      },
      {
        "name": "_pad0",
        "tag": 2,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "保留字段，固定为0。"
      },
      {
        "name": "module_id",
        "tag": 3,
        "type": "u16",
        "raw_type": "u16",
        "repeated": false,
        "description": "filter_kind=1 时指定的故障模块编号；查询全部时填0。"
      },
      {
        "name": "request_id",
        "tag": 4,
        "type": "u64",
        "raw_type": "u64",
        "repeated": false,
        "description": "查询标识；active_snapshot 必须原样回显。"
      }
    ]
  },
  {
    "topic": "/cmd/led/ctrl_oneway",
    "key": "app/cmd/led/ctrl_oneway",
    "direction": "app_to_device",
    "protobuf": "md.protocol.cmd.LedCtrlOneway",
    "summary": "直接设置14颗灯的颜色",
    "danger_tier": "T1",
    "omit_header": false,
    "empty_data_12_00": false,
    "timeout_ms": null,
    "response_topic": null,
    "scrub_fields": [],
    "fields": [
      {
        "name": "seq",
        "tag": 1,
        "type": "u32",
        "raw_type": "u32",
        "repeated": false,
        "description": "灯光帧递增序号，用于识别帧连续性。"
      },
      {
        "name": "timestamp_us",
        "tag": 2,
        "type": "u64",
        "raw_type": "u64",
        "repeated": false,
        "description": "发送时间戳，单位微秒，用于时序及过期判断。"
      },
      {
        "name": "rgbw_data",
        "tag": 3,
        "type": "u32",
        "raw_type": "u32 [14]",
        "repeated": true,
        "description": "14颗灯的颜色值数组；每项32位，编码为 (R<<24)\\",
        "max_len": 14
      }
    ]
  },
  {
    "topic": "/status/media/catalog_changed",
    "key": "device/status/media/catalog_changed",
    "direction": "device_to_app",
    "protobuf": "md.protocol.status.MediaCatalogChanged",
    "summary": "媒体列表变化通知",
    "danger_tier": "T0",
    "omit_header": true,
    "empty_data_12_00": false,
    "timeout_ms": null,
    "response_topic": null,
    "scrub_fields": [],
    "fields": [
      {
        "name": "revision",
        "tag": 1,
        "type": "u64",
        "raw_type": "u64",
        "repeated": false,
        "description": "媒体列表修订号；变化后客户端应重新查询媒体列表。"
      },
      {
        "name": "storage_kind",
        "tag": 2,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "发生变化的存储位置：0=内置存储，1=SD卡，255=未知。"
      },
      {
        "name": "change_reason",
        "tag": 3,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "变化原因：1=录像停止，2=重新扫描完成，3=拍照完成，4=存储恢复可用，5=存储离线。"
      },
      {
        "name": "reserved",
        "tag": 4,
        "type": "u16",
        "raw_type": "u16",
        "repeated": false,
        "description": "保留字段；发送时置0，接收时忽略。"
      },
      {
        "name": "mount_generation",
        "tag": 5,
        "type": "u64",
        "raw_type": "u64",
        "repeated": false,
        "description": "存储连接代次，用于识别更换或重新挂载后的新存储会话。"
      }
    ]
  },
  {
    "topic": "/cmd/mic/saved_list_req",
    "key": "app/cmd/mic/saved_list_req",
    "direction": "app_to_device",
    "protobuf": "md.protocol.cmd.MicSavedListReq",
    "summary": "请求重新上报已保存的麦克风列表",
    "danger_tier": "T0",
    "omit_header": false,
    "empty_data_12_00": false,
    "timeout_ms": 5000,
    "response_topic": "/cmd/mic/saved_list_rsp",
    "scrub_fields": [],
    "fields": [
      {
        "name": "reserved0",
        "tag": 1,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "保留字段；发送时置0，接收时忽略。"
      }
    ]
  },
  {
    "topic": "/cmd/mic/saved_list_rsp",
    "key": "device/cmd/mic/saved_list_rsp",
    "direction": "device_to_app",
    "protobuf": "md.protocol.cmd.MicSavedListRsp",
    "summary": "请求重新上报麦克风列表的受理结果",
    "danger_tier": "T0",
    "omit_header": false,
    "empty_data_12_00": false,
    "timeout_ms": null,
    "response_topic": null,
    "scrub_fields": [],
    "fields": [
      {
        "name": "ret_code",
        "tag": 1,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "请求处理结果：0=成功受理；非零表示未受理或处理失败。音源切换的最终结果仍读取麦克风状态。"
      }
    ]
  },
  {
    "topic": "/cmd/mic/scan_req",
    "key": "app/cmd/mic/scan_req",
    "direction": "app_to_device",
    "protobuf": "md.protocol.cmd.MicScanReq",
    "summary": "开始或停止搜索附近的蓝牙麦克风",
    "danger_tier": "T1",
    "omit_header": false,
    "empty_data_12_00": false,
    "timeout_ms": 5000,
    "response_topic": "/cmd/mic/scan_rsp",
    "scrub_fields": [],
    "fields": [
      {
        "name": "action",
        "tag": 1,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "0=停止搜索，1=开始搜索"
      },
      {
        "name": "duration_s",
        "tag": 2,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "搜索时长秒；0=持续搜索直到显式停止（搜索半弹窗用 0）"
      }
    ]
  },
  {
    "topic": "/cmd/mic/scan_rsp",
    "key": "device/cmd/mic/scan_rsp",
    "direction": "device_to_app",
    "protobuf": "md.protocol.cmd.MicScanRsp",
    "summary": "麦克风搜索请求的受理结果",
    "danger_tier": "T0",
    "omit_header": false,
    "empty_data_12_00": false,
    "timeout_ms": null,
    "response_topic": null,
    "scrub_fields": [],
    "fields": [
      {
        "name": "ret_code",
        "tag": 1,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "请求处理结果：0=成功受理；非零表示未受理或处理失败。音源切换的最终结果仍读取麦克风状态。"
      }
    ]
  },
  {
    "topic": "/cmd/mic/source_select_req",
    "key": "app/cmd/mic/source_select_req",
    "direction": "app_to_device",
    "protobuf": "md.protocol.cmd.MicSourceSelectReq",
    "summary": "选择视频收音音源并联动录像收音设置",
    "danger_tier": "T2",
    "omit_header": false,
    "empty_data_12_00": false,
    "timeout_ms": 5000,
    "response_topic": "/cmd/mic/source_select_rsp",
    "scrub_fields": [],
    "fields": [
      {
        "name": "kind",
        "tag": 1,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "0=关闭全部收音，1=启用内置麦克风，2=启用指定蓝牙麦克风；取值见 mic_source_kind"
      },
      {
        "name": "mac",
        "tag": 2,
        "type": "bytes",
        "raw_type": "u8 [6]",
        "repeated": false,
        "description": "kind=2时填写目标蓝牙麦克风的6字节地址；kind=0或1时全部填0。",
        "max_len": 6
      }
    ]
  },
  {
    "topic": "/cmd/mic/source_select_rsp",
    "key": "device/cmd/mic/source_select_rsp",
    "direction": "device_to_app",
    "protobuf": "md.protocol.cmd.MicSourceSelectRsp",
    "summary": "收音来源切换请求的受理结果",
    "danger_tier": "T0",
    "omit_header": false,
    "empty_data_12_00": false,
    "timeout_ms": null,
    "response_topic": null,
    "scrub_fields": [],
    "fields": [
      {
        "name": "ret_code",
        "tag": 1,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "请求处理结果：0=成功受理；非零表示未受理或处理失败。音源切换的最终结果仍读取麦克风状态。"
      }
    ]
  },
  {
    "topic": "/status/mic/saved_list",
    "key": "device/status/mic/saved_list",
    "direction": "device_to_app",
    "protobuf": "md.protocol.status.MicSavedList",
    "summary": "已保存麦克风列表的主动推送，是列表数据的唯一来源：电量变化、可用性变化、新增与移除都推这条，展示端不轮询",
    "danger_tier": "T0",
    "omit_header": true,
    "empty_data_12_00": false,
    "timeout_ms": null,
    "response_topic": null,
    "scrub_fields": [],
    "fields": [
      {
        "name": "entries",
        "tag": 1,
        "type": "mic_saved_device",
        "raw_type": "mic_saved_device [32]",
        "repeated": true,
        "description": "已保存麦克风列表，最多32项；每项包含蓝牙地址、名称、连接状态、电量有效标志、电量及连接记录，见复合字段说明。",
        "max_len": 32
      }
    ]
  },
  {
    "topic": "/status/mic/scan_result",
    "key": "device/status/mic/scan_result",
    "direction": "device_to_app",
    "protobuf": "md.protocol.status.MicScanResult",
    "summary": "搜索结果全量快照",
    "danger_tier": "T0",
    "omit_header": true,
    "empty_data_12_00": false,
    "timeout_ms": null,
    "response_topic": null,
    "scrub_fields": [],
    "fields": [
      {
        "name": "scanning",
        "tag": 1,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "当前是否正在搜索：0=否，1=是。"
      },
      {
        "name": "entries",
        "tag": 2,
        "type": "mic_scan_device",
        "raw_type": "mic_scan_device [32]",
        "repeated": true,
        "description": "本次搜索结果完整列表，最多32项；每项包含蓝牙地址、名称、信号强度、型号标识和是否已保存。",
        "max_len": 32
      }
    ]
  },
  {
    "topic": "/status/mic/status",
    "key": "device/status/mic/status",
    "direction": "device_to_app",
    "protobuf": "md.protocol.status.MicStatus",
    "summary": "视频收音的权威状态：实际生效音源、连接中目标、最近一次可感知事件、输入电平",
    "danger_tier": "T0",
    "omit_header": true,
    "empty_data_12_00": false,
    "timeout_ms": null,
    "response_topic": null,
    "scrub_fields": [],
    "fields": [
      {
        "name": "active_kind",
        "tag": 1,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "当前实际收音来源：0=无，1=内置麦克风，2=蓝牙麦克风；需结合 record_audio_enabled 判断是否启用收音。"
      },
      {
        "name": "active_mac",
        "tag": 2,
        "type": "bytes",
        "raw_type": "u8 [6]",
        "repeated": false,
        "description": "active_kind=2时为当前蓝牙麦克风地址，否则全0。",
        "max_len": 6
      },
      {
        "name": "switching",
        "tag": 3,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "1=正在为某个目标建立连接，展示端显示等待指示"
      },
      {
        "name": "target_mac",
        "tag": 4,
        "type": "bytes",
        "raw_type": "u8 [6]",
        "repeated": false,
        "description": "switching=1 时表示正在连接的目标；switching=0 时表示最近事件关联的设备。全局关闭收音事件中为全0。",
        "max_len": 6
      },
      {
        "name": "last_event_kind",
        "tag": 5,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "最近事件：0=无，1=切换成功，2=切换失败或超时，3=切换取消，4=意外断开，5=关闭收音，6=启用内置收音。"
      },
      {
        "name": "last_event_reason",
        "tag": 6,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "失败原因，仅事件2时解释：0=无，1=设备未知，2=蓝牙音频服务不可用，3=认证失败，4=忙，5=无响应，6=音频格式未就绪，7=无法打开音频，8=设备已被移除，9=录像收音设置提交失败。"
      },
      {
        "name": "result_seq",
        "tag": 7,
        "type": "u16",
        "raw_type": "u16",
        "repeated": false,
        "description": "事件序号，每次新事件递增，16位循环计数。客户端用它避免重复提示；首次收到的快照用于初始化，不应重复弹出历史事件。"
      },
      {
        "name": "input_valid",
        "tag": 8,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "当前能否取得音频输入。0 表示取不到，是「当前无声音」的判据，不等于设备故障。**不能用 input_level==0 代替**：那既可能是取不到、也可能是环境静音"
      },
      {
        "name": "input_level",
        "tag": 9,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "声音强度刻度0–100，input_valid=0时无效。按分贝映射：−60 dBFS对应0，0 dBFS对应100；表示两次上报间的峰值，不是线性振幅。"
      },
      {
        "name": "record_audio_enabled",
        "tag": 10,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "录像音轨开关，只读。1=录制实际声音，0=静音（默认）。通过 camera_unified_cmd 的 cmd_type bit11 与 reserved 字段设置，命令发送成功不等于设置已生效；修改从下一次录像生效。"
      }
    ]
  },
  {
    "topic": "/cmd/mission/request",
    "key": "app/cmd/mission/request",
    "direction": "app_to_device",
    "protobuf": "md.protocol.cmd.MissionRequest",
    "summary": "任务请求命令",
    "danger_tier": "T2",
    "omit_header": false,
    "empty_data_12_00": false,
    "timeout_ms": 5000,
    "response_topic": "/cmd/mission/request_ack",
    "scrub_fields": [],
    "fields": []
  },
  {
    "topic": "/cmd/mission/request_ack",
    "key": "device/cmd/mission/request_ack",
    "direction": "device_to_app",
    "protobuf": "md.protocol.cmd.MissionRequestAck",
    "summary": "任务请求应答，仅表示任务生命周期的处理结果，不表示具体动作已执行完成。",
    "danger_tier": "T0",
    "omit_header": false,
    "empty_data_12_00": false,
    "timeout_ms": null,
    "response_topic": null,
    "scrub_fields": [],
    "fields": [
      {
        "name": "result_code",
        "tag": 1,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "0=成功，1=任务切换失败，2=子模式切换失败，3=参数设置失败。"
      },
      {
        "name": "current_mission_id",
        "tag": 2,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "当前生效的 mission_id"
      },
      {
        "name": "current_sub_mode",
        "tag": 3,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "当前生效的 sub_mode"
      },
      {
        "name": "error_code_lo",
        "tag": 4,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "error_code 低字节"
      },
      {
        "name": "error_code_hi",
        "tag": 5,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "error_code 高字节"
      },
      {
        "name": "pitch_handoff",
        "tag": 6,
        "type": "pitch_handoff",
        "raw_type": "pitch_handoff",
        "repeated": false,
        "description": "成功切换到相机手动模式时可选返回的俯仰保持目标。只接受当前连接且与请求序号匹配的值，恢复旧版绝对俯仰控制前应用一次；缺失不表示归零。内部 held_pitch_rad 为弧度单位的绝对俯仰目标。"
      }
    ]
  },
  {
    "topic": "/cmd/nm/wifi_connect_req",
    "key": "app/cmd/nm/wifi_connect_req",
    "direction": "app_to_device",
    "protobuf": "md.protocol.cmd.NmWifiConnectReq",
    "summary": "配网第 1 步：提交 Wi-Fi 凭据与本次配网标识",
    "danger_tier": "T3",
    "omit_header": false,
    "empty_data_12_00": false,
    "timeout_ms": 5000,
    "response_topic": "/cmd/nm/wifi_connect_rsp",
    "scrub_fields": [
      "psk"
    ],
    "fields": [
      {
        "name": "ssid_len",
        "tag": 1,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "ssid 有效字节数, 1..32"
      },
      {
        "name": "ssid",
        "tag": 2,
        "type": "bytes",
        "raw_type": "u8 [32]",
        "repeated": false,
        "description": "目标 SSID 原始字节 (不含结尾 0, 通常为 UTF-8)",
        "max_len": 32
      },
      {
        "name": "psk_len",
        "tag": 3,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "psk 有效字节数; 开放网络填 0"
      },
      {
        "name": "psk",
        "tag": 4,
        "type": "bytes",
        "raw_type": "u8 [64]",
        "repeated": false,
        "description": "Wi-Fi 密码：WPA-PSK passphrase 为 8..63 字节，或 64 字节 hex PSK；开放网络留空。",
        "max_len": 64
      },
      {
        "name": "security",
        "tag": 5,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "网络加密方式：0=开放网络，1=WEP，2=WPA，3=WPA2，4=WPA3，5=WPA2/WPA3混合。"
      },
      {
        "name": "timeout_sec",
        "tag": 6,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "第 2 步设备等待关联+DHCP 的总超时 (秒); 0 = 用设备默认 15s, >60 按 60 处理"
      },
      {
        "name": "uuid",
        "tag": 7,
        "type": "bytes",
        "raw_type": "u8 [16]",
        "repeated": false,
        "description": "本次配网的来源 uuid (App 每次配网新生成的 16 字节随机 session id); 设备连同配网结果一起存下, 供 /cmd/nm/wifi_provision_result_req 按 uuid 查询",
        "max_len": 16
      },
      {
        "name": "resv",
        "tag": 8,
        "type": "bytes",
        "raw_type": "u8 [4]",
        "repeated": false,
        "description": "保留字段；发送时置0，接收时忽略。",
        "max_len": 4
      }
    ]
  },
  {
    "topic": "/cmd/nm/wifi_connect_rsp",
    "key": "device/cmd/nm/wifi_connect_rsp",
    "direction": "device_to_app",
    "protobuf": "md.protocol.cmd.NmWifiConnectRsp",
    "summary": "配网凭据接收确认",
    "danger_tier": "T0",
    "omit_header": false,
    "empty_data_12_00": false,
    "timeout_ms": null,
    "response_topic": null,
    "scrub_fields": [],
    "fields": [
      {
        "name": "result",
        "tag": 1,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "0=凭据已接收，1=忙且未覆盖原凭据，2=凭据参数无效。"
      },
      {
        "name": "ssid_len",
        "tag": 2,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "回显的 ssid 有效字节数; result != 0 时为 0"
      },
      {
        "name": "ssid",
        "tag": 3,
        "type": "bytes",
        "raw_type": "u8 [32]",
        "repeated": false,
        "description": "设备实际存下的 SSID 原始字节, 供 App 核对下发是否被正确接收",
        "max_len": 32
      },
      {
        "name": "resv",
        "tag": 4,
        "type": "bytes",
        "raw_type": "u8 [6]",
        "repeated": false,
        "description": "保留字段；发送时置0，接收时忽略。",
        "max_len": 6
      }
    ]
  },
  {
    "topic": "/cmd/nm/wifi_provision_commit_req",
    "key": "app/cmd/nm/wifi_provision_commit_req",
    "direction": "app_to_device",
    "protobuf": "md.protocol.cmd.NmWifiProvisionCommitReq",
    "summary": "确认执行配网并切换网络",
    "danger_tier": "T3",
    "omit_header": false,
    "empty_data_12_00": false,
    "timeout_ms": 1000,
    "response_topic": "/cmd/nm/wifi_provision_commit_rsp",
    "scrub_fields": [],
    "fields": [
      {
        "name": "trigger_source",
        "tag": 1,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "来源：0=其他，1=设备按键，2=客户端，3=生产设置。"
      },
      {
        "name": "resv",
        "tag": 2,
        "type": "bytes",
        "raw_type": "u8 [7]",
        "repeated": false,
        "description": "保留字段；发送时置0，接收时忽略。",
        "max_len": 7
      },
      {
        "name": "uuid",
        "tag": 3,
        "type": "bytes",
        "raw_type": "u8 [16]",
        "repeated": false,
        "description": "必须与已准备成功的配网会话标识一致；同 UUID 重试幂等",
        "max_len": 16
      }
    ]
  },
  {
    "topic": "/cmd/nm/wifi_provision_commit_rsp",
    "key": "device/cmd/nm/wifi_provision_commit_rsp",
    "direction": "device_to_app",
    "protobuf": "md.protocol.cmd.NmWifiProvisionCommitRsp",
    "summary": "配网执行提交响应",
    "danger_tier": "T0",
    "omit_header": false,
    "empty_data_12_00": false,
    "timeout_ms": null,
    "response_topic": null,
    "scrub_fields": [],
    "fields": [
      {
        "name": "result",
        "tag": 1,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "0=成功，1=忙，2=没有凭据，3=无法启动配网，4=会话标识不匹配。"
      },
      {
        "name": "timeout_sec",
        "tag": 2,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "设备关联+DHCP 超时（秒）"
      },
      {
        "name": "resv",
        "tag": 3,
        "type": "bytes",
        "raw_type": "u8 [6]",
        "repeated": false,
        "description": "保留字段；发送时置0，接收时忽略。",
        "max_len": 6
      },
      {
        "name": "total_timeout_sec",
        "tag": 4,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "预留的配网总预算；0 表示 App 使用默认云端确认窗口"
      },
      {
        "name": "uuid",
        "tag": 5,
        "type": "bytes",
        "raw_type": "u8 [16]",
        "repeated": false,
        "description": "回显配网执行提交的会话标识",
        "max_len": 16
      }
    ]
  },
  {
    "topic": "/cmd/nm/wifi_provision_result_req",
    "key": "app/cmd/nm/wifi_provision_result_req",
    "direction": "app_to_device",
    "protobuf": "md.protocol.cmd.NmWifiProvisionResultReq",
    "summary": "查询最近一次配网结果",
    "danger_tier": "T3",
    "omit_header": false,
    "empty_data_12_00": false,
    "timeout_ms": 5000,
    "response_topic": "/cmd/nm/wifi_provision_result_rsp",
    "scrub_fields": [],
    "fields": [
      {
        "name": "uuid",
        "tag": 1,
        "type": "bytes",
        "raw_type": "u8 [16]",
        "repeated": false,
        "description": "第 1 步下发的来源 uuid; 全 0 表示「不校验 uuid, 直接把设备最后一条记录给我」",
        "max_len": 16
      },
      {
        "name": "resv",
        "tag": 2,
        "type": "bytes",
        "raw_type": "u8 [8]",
        "repeated": false,
        "description": "保留字段；发送时置0，接收时忽略。",
        "max_len": 8
      }
    ]
  },
  {
    "topic": "/cmd/nm/wifi_provision_result_rsp",
    "key": "device/cmd/nm/wifi_provision_result_rsp",
    "direction": "device_to_app",
    "protobuf": "md.protocol.cmd.NmWifiProvisionResultRsp",
    "summary": "最近一次配网结果",
    "danger_tier": "T0",
    "omit_header": false,
    "empty_data_12_00": false,
    "timeout_ms": null,
    "response_topic": null,
    "scrub_fields": [],
    "fields": [
      {
        "name": "result",
        "tag": 1,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "0=有结果记录，其他字段有效；1=无结果记录，其他字段为0。"
      },
      {
        "name": "uuid_match",
        "tag": 2,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "1 = 记录的 uuid 与请求一致 (或请求 uuid 全 0 表示不校验), 可以采信; 0 = 设备记录属于另一次配网 (被别的 App/手机覆盖了), state/fail_reason 与本次无关"
      },
      {
        "name": "state",
        "tag": 3,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "0=无记录，1=凭据已提交但未执行，2=配网中，3=成功，4=失败且已恢复热点。"
      },
      {
        "name": "fail_reason",
        "tag": 4,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "仅state=4时解释：2=参数无效，3=网络接口异常，4=模式切换失败，5=配置失败，6=无线认证服务失败，7=关联超时，8=地址分配超时，9=配网中断，10=密码错误，11=热点拒绝连接，12=未找到热点，13=云端未确认联网。其他状态为0。"
      },
      {
        "name": "uuid",
        "tag": 5,
        "type": "bytes",
        "raw_type": "u8 [16]",
        "repeated": false,
        "description": "设备记录里的来源 uuid",
        "max_len": 16
      },
      {
        "name": "ssid_len",
        "tag": 6,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "ssid 有效字节数"
      },
      {
        "name": "ssid",
        "tag": 7,
        "type": "bytes",
        "raw_type": "u8 [32]",
        "repeated": false,
        "description": "本次配网的目标 SSID 原始字节",
        "max_len": 32
      },
      {
        "name": "ipv4",
        "tag": 8,
        "type": "bytes",
        "raw_type": "u8 [4]",
        "repeated": false,
        "description": "state=3时取得的IPv4地址，网络字节序，ipv4[0]为最高位；其他情况全0。",
        "max_len": 4
      },
      {
        "name": "channel",
        "tag": 9,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "state=3时连接热点的信道号；未知为0。"
      },
      {
        "name": "rssi",
        "tag": 10,
        "type": "i8",
        "raw_type": "i8",
        "repeated": false,
        "description": "state=3时连接热点的接收信号强度，单位dBm；未取得时为0。"
      },
      {
        "name": "resv",
        "tag": 11,
        "type": "bytes",
        "raw_type": "u8 [4]",
        "repeated": false,
        "description": "保留字段；发送时置0，接收时忽略。",
        "max_len": 4
      }
    ]
  },
  {
    "topic": "/cmd/nm/wifi_provision_start_req",
    "key": "app/cmd/nm/wifi_provision_start_req",
    "direction": "app_to_device",
    "protobuf": "md.protocol.cmd.NmWifiProvisionStartReq",
    "summary": "校验配网信息并准备切换",
    "danger_tier": "T3",
    "omit_header": false,
    "empty_data_12_00": false,
    "timeout_ms": 5000,
    "response_topic": "/cmd/nm/wifi_provision_start_rsp",
    "scrub_fields": [],
    "fields": [
      {
        "name": "trigger_source",
        "tag": 1,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "来源：0=其他，1=设备按键，2=客户端，3=生产设置。"
      },
      {
        "name": "resv",
        "tag": 2,
        "type": "bytes",
        "raw_type": "u8 [7]",
        "repeated": false,
        "description": "保留字段；发送时置0，接收时忽略。",
        "max_len": 7
      },
      {
        "name": "uuid",
        "tag": 3,
        "type": "bytes",
        "raw_type": "u8 [16]",
        "repeated": false,
        "description": "本次配网会话 UUID，必须与第 1 步 wifi_connect_req.uuid 一致；同一 UUID 重试由设备幂等处理",
        "max_len": 16
      },
      {
        "name": "mqtt_endpoint_len",
        "tag": 4,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "MQTT 接入点域名有效字节数, 1..127, 不含结尾 0"
      },
      {
        "name": "mqtt_endpoint",
        "tag": 5,
        "type": "bytes",
        "raw_type": "u8 [128]",
        "repeated": false,
        "description": "服务接入点域名，ASCII/UTF-8 字节。",
        "max_len": 128
      },
      {
        "name": "mqtt_resv",
        "tag": 6,
        "type": "bytes",
        "raw_type": "u8 [7]",
        "repeated": false,
        "description": "保留字段；发送时置0，接收时忽略。",
        "max_len": 7
      }
    ]
  },
  {
    "topic": "/cmd/nm/wifi_provision_start_rsp",
    "key": "device/cmd/nm/wifi_provision_start_rsp",
    "direction": "device_to_app",
    "protobuf": "md.protocol.cmd.NmWifiProvisionStartRsp",
    "summary": "配网准备结果",
    "danger_tier": "T0",
    "omit_header": false,
    "empty_data_12_00": false,
    "timeout_ms": null,
    "response_topic": null,
    "scrub_fields": [],
    "fields": [
      {
        "name": "result",
        "tag": 1,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "0=准备成功或同一会话的重复请求，1=配网已提交正在执行，2=没有凭据，4=会话标识不匹配。"
      },
      {
        "name": "timeout_sec",
        "tag": 2,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "设备本次实际采用的关联+DHCP 总超时 (秒), 已按设备上下限收敛; App 用它决定等待窗口长度, 而不是自己硬编码"
      },
      {
        "name": "resv",
        "tag": 3,
        "type": "bytes",
        "raw_type": "u8 [6]",
        "repeated": false,
        "description": "保留字段；发送时置0，接收时忽略。",
        "max_len": 6
      },
      {
        "name": "total_timeout_sec",
        "tag": 4,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "预留: 设备本次配网的总预算 (秒), 含关联+DHCP+云端联网确认窗口, 即「App 最晚什么时候能等到结果」。0 = 设备未提供 (当前设备固定填 0), App 必须自己兜底补上云端确认窗口, 不能直接把 timeout_sec 当总预算 —— 后者只覆盖关联+DHCP"
      },
      {
        "name": "uuid",
        "tag": 5,
        "type": "bytes",
        "raw_type": "u8 [16]",
        "repeated": false,
        "description": "回显请求的配网会话 UUID，App 必须校验后才能接受该响应",
        "max_len": 16
      }
    ]
  },
  {
    "topic": "/cmd/nm/wifi_scan_req",
    "key": "app/cmd/nm/wifi_scan_req",
    "direction": "app_to_device",
    "protobuf": "md.protocol.cmd.NmWifiScanReq",
    "summary": "搜索周边无线网络",
    "danger_tier": "T3",
    "omit_header": false,
    "empty_data_12_00": false,
    "timeout_ms": 15000,
    "response_topic": "/cmd/nm/wifi_scan_rsp",
    "scrub_fields": [],
    "fields": [
      {
        "name": "force_scan",
        "tag": 1,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "1=发起新扫描（可能耗时数秒）；0=返回已有扫描结果。"
      },
      {
        "name": "max_count",
        "tag": 2,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "最多返回几个 AP (按信号从强到弱截断); 0 或 >64 按 64 处理"
      },
      {
        "name": "resv",
        "tag": 3,
        "type": "bytes",
        "raw_type": "u8 [6]",
        "repeated": false,
        "description": "保留字段；发送时置0，接收时忽略。",
        "max_len": 6
      }
    ]
  },
  {
    "topic": "/cmd/nm/wifi_scan_rsp",
    "key": "device/cmd/nm/wifi_scan_rsp",
    "direction": "device_to_app",
    "protobuf": "md.protocol.cmd.NmWifiScanRsp",
    "summary": "无线网络搜索结果",
    "danger_tier": "T0",
    "omit_header": false,
    "empty_data_12_00": false,
    "timeout_ms": null,
    "response_topic": null,
    "scrub_fields": [
      "recent_psk"
    ],
    "fields": [
      {
        "name": "result",
        "tag": 1,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "0=成功，1=正在搜索，2=网络接口异常，3=无线控制接口异常，4=搜索失败；失败时结果可能来自已有记录或为空。"
      },
      {
        "name": "ap_count",
        "tag": 2,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "aps 有效项数, 0..20"
      },
      {
        "name": "total_found",
        "tag": 3,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "去重后实际扫描到的 AP 总数 (可能 > ap_count, 表示被截断); 上限 255"
      },
      {
        "name": "resv",
        "tag": 4,
        "type": "bytes",
        "raw_type": "u8 [5]",
        "repeated": false,
        "description": "保留字段；发送时置0，接收时忽略。",
        "max_len": 5
      },
      {
        "name": "aps",
        "tag": 5,
        "type": "nm_wifi_ap_info",
        "raw_type": "nm_wifi_ap_info [64]",
        "repeated": true,
        "description": "扫描结果列表；当前最多返回 20 项。",
        "max_len": 64
      },
      {
        "name": "recent_ssid_len",
        "tag": 6,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "最近一次成功配网的 SSID 长度；仅当该 SSID 在本次扫描结果中出现时返回，否则为 0"
      },
      {
        "name": "recent_ssid",
        "tag": 7,
        "type": "bytes",
        "raw_type": "u8 [32]",
        "repeated": false,
        "description": "最近一次成功配网且当前扫描可见的 SSID",
        "max_len": 32
      },
      {
        "name": "recent_psk_len",
        "tag": 8,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "与 recent_ssid 对应的已保存密码长度；仅当 SSID 在本次扫描中可见时非 0"
      },
      {
        "name": "recent_psk",
        "tag": 9,
        "type": "bytes",
        "raw_type": "u8 [64]",
        "repeated": false,
        "description": "仅返回与当前扫描可见的最近配网 SSID 对应的已保存密码；日志必须脱敏",
        "max_len": 64
      }
    ]
  },
  {
    "topic": "/cmd/nm/wifi_switch_to_station_req",
    "key": "app/cmd/nm/wifi_switch_to_station_req",
    "direction": "app_to_device",
    "protobuf": "md.protocol.cmd.NmWifiSwitchToStationReq",
    "summary": "请求设备切换为无线网络客户端模式",
    "danger_tier": "T3",
    "omit_header": false,
    "empty_data_12_00": false,
    "timeout_ms": 5000,
    "response_topic": "/cmd/nm/wifi_switch_to_station_rsp",
    "scrub_fields": [],
    "fields": [
      {
        "name": "trigger_source",
        "tag": 1,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "请求来源：0=其他，1=设备按键，2=客户端，3=生产设置。"
      },
      {
        "name": "watchdog_sec",
        "tag": 2,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "切换后的联网监测超时，单位秒；0=禁用该超时监测。"
      },
      {
        "name": "resv",
        "tag": 3,
        "type": "bytes",
        "raw_type": "u8 [6]",
        "repeated": false,
        "description": "保留字段；发送时置0，接收时忽略。",
        "max_len": 6
      }
    ]
  },
  {
    "topic": "/cmd/nm/wifi_switch_to_station_result_req",
    "key": "app/cmd/nm/wifi_switch_to_station_result_req",
    "direction": "app_to_device",
    "protobuf": "md.protocol.cmd.NmWifiSwitchToStationResultReq",
    "summary": "查询网络模式切换结果",
    "danger_tier": "T3",
    "omit_header": false,
    "empty_data_12_00": false,
    "timeout_ms": 5000,
    "response_topic": "/cmd/nm/wifi_switch_to_station_result_rsp",
    "scrub_fields": [],
    "fields": [
      {
        "name": "resv",
        "tag": 1,
        "type": "bytes",
        "raw_type": "u8 [8]",
        "repeated": false,
        "description": "保留字段；发送时置0，接收时忽略。",
        "max_len": 8
      }
    ]
  },
  {
    "topic": "/cmd/nm/wifi_switch_to_station_result_rsp",
    "key": "device/cmd/nm/wifi_switch_to_station_result_rsp",
    "direction": "device_to_app",
    "protobuf": "md.protocol.cmd.NmWifiSwitchToStationResultRsp",
    "summary": "网络模式切换的当前进度和结果",
    "danger_tier": "T0",
    "omit_header": false,
    "empty_data_12_00": false,
    "timeout_ms": null,
    "response_topic": null,
    "scrub_fields": [],
    "fields": [
      {
        "name": "valid",
        "tag": 1,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "1=存在最近一次请求; 0=尚无请求"
      },
      {
        "name": "pending",
        "tag": 2,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "1=切换仍在执行; 0=result/current_mode 为最终值"
      },
      {
        "name": "result",
        "tag": 3,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "实际执行结果：0=成功，1=已处于客户端模式，3=热点停止失败，4=无线接口启动失败，5=联网监测启动失败。pending=1时尚未完成。"
      },
      {
        "name": "current_mode",
        "tag": 4,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "Wi-Fi工作模式：0=未知，1=设备热点，2=客户端模式就绪但未连接，3=已连接上游无线网络。"
      },
      {
        "name": "resv",
        "tag": 5,
        "type": "bytes",
        "raw_type": "u8 [4]",
        "repeated": false,
        "description": "保留字段；发送时置0，接收时忽略。",
        "max_len": 4
      }
    ]
  },
  {
    "topic": "/cmd/nm/wifi_switch_to_station_rsp",
    "key": "device/cmd/nm/wifi_switch_to_station_rsp",
    "direction": "device_to_app",
    "protobuf": "md.protocol.cmd.NmWifiSwitchToStationRsp",
    "summary": "网络模式切换请求的受理结果",
    "danger_tier": "T0",
    "omit_header": false,
    "empty_data_12_00": false,
    "timeout_ms": null,
    "response_topic": null,
    "scrub_fields": [],
    "fields": [
      {
        "name": "result",
        "tag": 1,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "0=成功，1=已经处于客户端模式，2=蓝牙停止失败，3=热点停止失败，4=无线接口启动失败，5=联网监测启动失败；实际结果以切换结果查询为准。"
      },
      {
        "name": "current_mode",
        "tag": 2,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "Wi-Fi工作模式：0=未知，1=设备热点，2=客户端模式就绪但未连接，3=已连接上游无线网络。"
      },
      {
        "name": "resv",
        "tag": 3,
        "type": "bytes",
        "raw_type": "u8 [6]",
        "repeated": false,
        "description": "保留字段；发送时置0，接收时忽略。",
        "max_len": 6
      }
    ]
  },
  {
    "topic": "/cmd/payload/i2c_transfer_req",
    "key": "app/cmd/payload/i2c_transfer_req",
    "direction": "app_to_device",
    "protobuf": "md.protocol.cmd.PayloadI2cTransferReq",
    "summary": "头顶配件原始 I²C 读写透传",
    "danger_tier": "T3",
    "omit_header": false,
    "empty_data_12_00": false,
    "timeout_ms": 3000,
    "response_topic": "/cmd/payload/i2c_transfer_rsp",
    "scrub_fields": [],
    "fields": [
      {
        "name": "address",
        "tag": 1,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "7 位 I²C 从机地址，合法范围 `0x08`–`0x77`。"
      },
      {
        "name": "write_len",
        "tag": 2,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "写入字节数（`0`–`128`），与 `read_len` 至少一个非零。"
      },
      {
        "name": "read_len",
        "tag": 3,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "读取字节数（`0`–`128`），与 `write_len` 至少一个非零。"
      },
      {
        "name": "write_data",
        "tag": 4,
        "type": "bytes",
        "raw_type": "u8 [128]",
        "repeated": false,
        "description": "固定 128 字节写入缓冲（不足 128 字节须补 `0` 填满，否则请求会被丢弃）；仅前 `write_len` 字节有效。",
        "max_len": 128,
        "fixed_len": 128
      }
    ]
  },
  {
    "topic": "/cmd/payload/i2c_transfer_rsp",
    "key": "device/cmd/payload/i2c_transfer_rsp",
    "direction": "device_to_app",
    "protobuf": "md.protocol.cmd.PayloadI2cTransferRsp",
    "summary": "头顶配件原始 I²C 读写响应",
    "danger_tier": "T0",
    "omit_header": false,
    "empty_data_12_00": false,
    "timeout_ms": null,
    "response_topic": null,
    "scrub_fields": [],
    "fields": [
      {
        "name": "ret_code",
        "tag": 1,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "执行结果：`0`=成功，`1`=参数无效，`2`=地址占用，`3`=从机未应答（NACK），`4`=总线超时，`5`=传输失败。"
      },
      {
        "name": "read_len",
        "tag": 2,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "实际有效读取字节数（`0`–`128`）；失败时为 `0`。"
      },
      {
        "name": "read_data",
        "tag": 3,
        "type": "bytes",
        "raw_type": "u8 [128]",
        "repeated": false,
        "description": "读取数据缓冲，仅前 `read_len` 字节有效。",
        "max_len": 128
      }
    ]
  },
  {
    "topic": "/status/pmu/osd_status",
    "key": "device/status/pmu/osd_status",
    "direction": "device_to_app",
    "protobuf": "md.protocol.status.PmuOsdStatus",
    "summary": "电源状态；底部充电触点与 Type-C 供电通路的开关状态相互独立。",
    "danger_tier": "T0",
    "omit_header": true,
    "empty_data_12_00": false,
    "timeout_ms": null,
    "response_topic": null,
    "scrub_fields": [],
    "fields": [
      {
        "name": "soc",
        "tag": 1,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "电池剩余电量百分比。"
      },
      {
        "name": "power_bits",
        "tag": 2,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "bit0=input_present，bit1=is_charging；bit2=底部充电触点通路开关，bit3=Type-C 供电通路开关。bit2、bit3 均为 1=开启、0=关闭，可同时开启或关闭，不表示互斥电源来源，也不表示正在充电；bit4–7 保留为 0。"
      },
      {
        "name": "abnormal_flags",
        "tag": 3,
        "type": "u16",
        "raw_type": "u16",
        "repeated": false,
        "description": "电源异常标志位，0表示没有已置位的异常；具体位按设备电源故障定义解释，不能直接作为完整故障码。"
      }
    ]
  },
  {
    "topic": "/cmd/rc/function_key_mode_ack",
    "key": "device/cmd/rc/function_key_mode_ack",
    "direction": "device_to_app",
    "protobuf": "md.protocol.cmd.RcFunctionKeyModeAck",
    "summary": "遥控器功能按键模式响应",
    "danger_tier": "T0",
    "omit_header": false,
    "empty_data_12_00": false,
    "timeout_ms": null,
    "response_topic": null,
    "scrub_fields": [],
    "fields": [
      {
        "name": "ret_code",
        "tag": 1,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "按键模式设置结果：0=成功，非零=失败。"
      },
      {
        "name": "reserved",
        "tag": 2,
        "type": "bytes",
        "raw_type": "u8 [3]",
        "repeated": false,
        "description": "保留字段；发送时置0，接收时忽略。",
        "max_len": 3
      }
    ]
  },
  {
    "topic": "/cmd/rc/function_key_mode",
    "key": "app/cmd/rc/function_key_mode",
    "direction": "app_to_device",
    "protobuf": "md.protocol.cmd.RcFunctionKeyMode",
    "summary": "遥控器功能按键模式",
    "danger_tier": "T2",
    "omit_header": false,
    "empty_data_12_00": false,
    "timeout_ms": 5000,
    "response_topic": "/cmd/rc/function_key_mode_ack",
    "scrub_fields": [],
    "fields": [
      {
        "name": "camera_btn_mode",
        "tag": 1,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "遥控器相机功能键的目标模式编号，仅在 update_flag 的 bit0 置位时更新；按遥控器模式定义解释，不直接套用任务编号。"
      },
      {
        "name": "update_flag",
        "tag": 3,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "更新选择值：固定为 1，仅更新相机功能键。"
      },
      {
        "name": "reserved",
        "tag": 4,
        "type": "u16",
        "raw_type": "u16",
        "repeated": false,
        "description": "保留字段；发送时置0，接收时忽略。"
      }
    ]
  },
  {
    "topic": "/cmd/rc/joystick_calib_req",
    "key": "app/cmd/rc/joystick_calib_req",
    "direction": "app_to_device",
    "protobuf": "md.protocol.cmd.RcJoystickCalibReq",
    "summary": "开始或停止遥控器摇杆校准",
    "danger_tier": "T3",
    "omit_header": false,
    "empty_data_12_00": false,
    "timeout_ms": null,
    "response_topic": null,
    "scrub_fields": [],
    "fields": [
      {
        "name": "action",
        "tag": 1,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "校准操作：1=开始，2=停止；进度通过遥控器校准进度消息上报。"
      },
      {
        "name": "receiver_type",
        "tag": 2,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "目标遥控器设备类型；UWB遥控器为7。"
      },
      {
        "name": "receiver_index",
        "tag": 3,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "目标遥控器地址索引；四个UWB遥控器位置对应0x01、0x11、0x21、0x31，应使用实际设备地址。"
      }
    ]
  },
  {
    "topic": "/cmd/rc/vibration_get_req",
    "key": "app/cmd/rc/vibration_get_req",
    "direction": "app_to_device",
    "protobuf": "md.protocol.cmd.RcVibrationGetReq",
    "summary": "查询遥控器震动强度",
    "danger_tier": "T0",
    "omit_header": false,
    "empty_data_12_00": false,
    "timeout_ms": 5000,
    "response_topic": "/cmd/rc/vibration_get_rsp",
    "scrub_fields": [],
    "fields": [
      {
        "name": "receiver_type",
        "tag": 1,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "目标遥控器设备类型；UWB遥控器为7。"
      },
      {
        "name": "receiver_index",
        "tag": 2,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "目标遥控器地址索引；四个UWB遥控器位置对应0x01、0x11、0x21、0x31，应使用实际设备地址。"
      }
    ]
  },
  {
    "topic": "/cmd/rc/vibration_get_rsp",
    "key": "device/cmd/rc/vibration_get_rsp",
    "direction": "device_to_app",
    "protobuf": "md.protocol.cmd.RcVibrationGetRsp",
    "summary": "遥控器震动强度查询结果",
    "danger_tier": "T0",
    "omit_header": false,
    "empty_data_12_00": false,
    "timeout_ms": null,
    "response_topic": null,
    "scrub_fields": [],
    "fields": [
      {
        "name": "level",
        "tag": 1,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "遥控器震动强度：1=低，2=中，3=高；设置响应返回设备报告的强度。"
      }
    ]
  },
  {
    "topic": "/cmd/rc/vibration_set_req",
    "key": "app/cmd/rc/vibration_set_req",
    "direction": "app_to_device",
    "protobuf": "md.protocol.cmd.RcVibrationSetReq",
    "summary": "设置遥控器震动强度",
    "danger_tier": "T2",
    "omit_header": false,
    "empty_data_12_00": false,
    "timeout_ms": 5000,
    "response_topic": "/cmd/rc/vibration_set_rsp",
    "scrub_fields": [],
    "fields": [
      {
        "name": "level",
        "tag": 1,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "遥控器震动强度：1=低，2=中，3=高；设置响应返回设备报告的强度。"
      },
      {
        "name": "receiver_type",
        "tag": 2,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "目标遥控器设备类型；UWB遥控器为7。"
      },
      {
        "name": "receiver_index",
        "tag": 3,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "目标遥控器地址索引；四个UWB遥控器位置对应0x01、0x11、0x21、0x31，应使用实际设备地址。"
      }
    ]
  },
  {
    "topic": "/cmd/rc/vibration_set_rsp",
    "key": "device/cmd/rc/vibration_set_rsp",
    "direction": "device_to_app",
    "protobuf": "md.protocol.cmd.RcVibrationSetRsp",
    "summary": "遥控器震动强度设置结果",
    "danger_tier": "T0",
    "omit_header": false,
    "empty_data_12_00": false,
    "timeout_ms": null,
    "response_topic": null,
    "scrub_fields": [],
    "fields": [
      {
        "name": "level",
        "tag": 1,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "遥控器震动强度：1=低，2=中，3=高；设置响应返回设备报告的强度。"
      }
    ]
  },
  {
    "topic": "/status/rc/fsm_state",
    "key": "device/status/rc/fsm_state",
    "direction": "device_to_app",
    "protobuf": "md.protocol.status.RcFsmState",
    "summary": "遥控器状态变化事件",
    "danger_tier": "T0",
    "omit_header": true,
    "empty_data_12_00": false,
    "timeout_ms": null,
    "response_topic": null,
    "scrub_fields": [],
    "fields": [
      {
        "name": "timestamp_ms",
        "tag": 1,
        "type": "u32",
        "raw_type": "u32",
        "repeated": false,
        "description": "遥控器状态变化时间戳，单位毫秒。"
      },
      {
        "name": "prev_state",
        "tag": 2,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "变化前的遥控器主状态编号。"
      },
      {
        "name": "prev_sub",
        "tag": 3,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "变化前的子状态编码，需结合主状态解释。"
      },
      {
        "name": "key_id",
        "tag": 4,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "触发变化的按键编号；由设备状态变化触发时为0。"
      },
      {
        "name": "event_type",
        "tag": 5,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "触发变化的按键事件类型；由设备状态变化触发时为0。"
      },
      {
        "name": "next_state",
        "tag": 6,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "变化后的遥控器主状态编号。"
      },
      {
        "name": "next_sub",
        "tag": 7,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "变化后的子状态编码，需结合主状态解释。"
      }
    ]
  },
  {
    "topic": "/status/rc/joystick_calib_progress",
    "key": "device/status/rc/joystick_calib_progress",
    "direction": "device_to_app",
    "protobuf": "md.protocol.status.RcJoystickCalibProgress",
    "summary": "遥控器摇杆校准状态与进度",
    "danger_tier": "T0",
    "omit_header": true,
    "empty_data_12_00": false,
    "timeout_ms": null,
    "response_topic": null,
    "scrub_fields": [],
    "fields": [
      {
        "name": "status",
        "tag": 1,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "校准状态：0=正常进行或已完成，1=失败；状态0且进度100表示完成。"
      },
      {
        "name": "progress",
        "tag": 2,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "校准进度百分比，0–100。"
      }
    ]
  },
  {
    "topic": "/status/rc/joystick_raw",
    "key": "device/status/rc/joystick_raw",
    "direction": "device_to_app",
    "protobuf": "md.protocol.status.RcJoystickRaw",
    "summary": "遥控器摇杆原始位置",
    "danger_tier": "T0",
    "omit_header": true,
    "empty_data_12_00": false,
    "timeout_ms": null,
    "response_topic": null,
    "scrub_fields": [],
    "fields": [
      {
        "name": "x",
        "tag": 1,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "摇杆横轴原始值；按有符号8位补码解释，显示范围−100至100，0为中位。"
      },
      {
        "name": "y",
        "tag": 2,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "摇杆纵轴原始值；按有符号8位补码解释，显示范围−100至100，0为中位。"
      }
    ]
  },
  {
    "topic": "/cmd/robot/sn_req",
    "key": "app/cmd/robot/sn_req",
    "direction": "app_to_device",
    "protobuf": "md.protocol.cmd.RobotSnReq",
    "summary": "查询机器人序列号",
    "danger_tier": "T0",
    "omit_header": false,
    "empty_data_12_00": false,
    "timeout_ms": 5000,
    "response_topic": "/cmd/robot/sn_rsp",
    "scrub_fields": [],
    "fields": [
      {
        "name": "sn_type",
        "tag": 1,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "序列号查询类型；查询本机器人时填0，响应回显请求值。"
      }
    ]
  },
  {
    "topic": "/cmd/robot/sn_rsp",
    "key": "device/cmd/robot/sn_rsp",
    "direction": "device_to_app",
    "protobuf": "md.protocol.cmd.RobotSnRsp",
    "summary": "机器人序列号查询响应",
    "danger_tier": "T0",
    "omit_header": false,
    "empty_data_12_00": false,
    "timeout_ms": null,
    "response_topic": null,
    "scrub_fields": [],
    "fields": [
      {
        "name": "sn_type",
        "tag": 1,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "序列号查询类型；查询本机器人时填0，响应回显请求值。"
      },
      {
        "name": "lens",
        "tag": 2,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "sn 中有效字节数；0表示未取得有效序列号。"
      },
      {
        "name": "sn",
        "tag": 3,
        "type": "bytes",
        "raw_type": "u8 [128]",
        "repeated": false,
        "description": "设备序列号字节，按 lens 取有效内容，不包含末尾填充。",
        "max_len": 128
      }
    ]
  },
  {
    "topic": "/status/robot/status",
    "key": "device/status/robot/status",
    "direction": "device_to_app",
    "protobuf": "md.protocol.status.RobotStatus",
    "summary": "机器人运动状态",
    "danger_tier": "T0",
    "omit_header": true,
    "empty_data_12_00": false,
    "timeout_ms": null,
    "response_topic": null,
    "scrub_fields": [],
    "fields": [
      {
        "name": "robot_state",
        "tag": 1,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "机身状态：0=释放/未驱动，1=正在起身，2=正在收纳，3=活动状态；仍须结合暂停及故障状态判断能否运动。"
      },
      {
        "name": "velocity",
        "tag": 2,
        "type": "i16",
        "raw_type": "i16",
        "repeated": false,
        "description": "速度 cm/s (m/s = /100.0)",
        "zigzag_candidate": true
      },
      {
        "name": "trip_odom_dis",
        "tag": 3,
        "type": "f32",
        "raw_type": "f32",
        "repeated": false,
        "description": "累计里程 m"
      },
      {
        "name": "obstacle_dis",
        "tag": 4,
        "type": "u16",
        "raw_type": "u16",
        "repeated": false,
        "description": "最近障碍距离 cm (0xFFFF 无效)"
      },
      {
        "name": "pitch_angle",
        "tag": 5,
        "type": "i16",
        "raw_type": "i16",
        "repeated": false,
        "description": "机身俯仰角，单位0.1度。",
        "zigzag_candidate": true
      },
      {
        "name": "gimbal_angle",
        "tag": 6,
        "type": "i16",
        "raw_type": "i16",
        "repeated": false,
        "description": "云台角 0.1度",
        "zigzag_candidate": true
      },
      {
        "name": "roll_angle",
        "tag": 7,
        "type": "i16",
        "raw_type": "i16",
        "repeated": false,
        "description": "机身横滚角，单位0.1度。",
        "zigzag_candidate": true
      },
      {
        "name": "height",
        "tag": 8,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "高度 0.1cm"
      },
      {
        "name": "sport_mode",
        "tag": 9,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "当前运动模式编号，按设备运动模式定义解释。"
      },
      {
        "name": "abnormal_flags",
        "tag": 10,
        "type": "u32",
        "raw_type": "u32",
        "repeated": false,
        "description": "机身异常标志位；0表示本字段未报告异常，完整故障状态仍通过故障接口获取。"
      },
      {
        "name": "session_odom_dis",
        "tag": 11,
        "type": "f32",
        "raw_type": "f32",
        "repeated": false,
        "description": "起身里程，单位 m。"
      }
    ]
  },
  {
    "topic": "/data/robot/sdk_sensor_batch",
    "key": "device/data/robot/sdk_sensor_batch",
    "direction": "device_to_app",
    "protobuf": "md.protocol.data.RobotSdkSensorBatch",
    "summary": "25 Hz 批量传感器遥测（机身 IMU / 云台 IMU / 关节编码器）",
    "danger_tier": "T0",
    "omit_header": true,
    "empty_data_12_00": false,
    "timeout_ms": null,
    "response_topic": null,
    "scrub_fields": [],
    "fields": [
      {
        "name": "version",
        "tag": 1,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "批量遥测格式版本，当前固定为 `1`。"
      },
      {
        "name": "batch_seq",
        "tag": 2,
        "type": "u32",
        "raw_type": "u32",
        "repeated": false,
        "description": "递增批次序号（每 25 Hz 批次加 1），用于检测丢包与乱序。"
      },
      {
        "name": "body_imu",
        "tag": 3,
        "type": "sdk_imu_sample",
        "raw_type": "sdk_imu_sample [4]",
        "repeated": true,
        "description": "机身 IMU 样本序列（100 Hz，时间升序，最多 4 条），见下方复合字段说明。",
        "max_len": 4
      },
      {
        "name": "gimbal_imu",
        "tag": 4,
        "type": "sdk_imu_sample",
        "raw_type": "sdk_imu_sample [2]",
        "repeated": true,
        "description": "云台 IMU 样本序列（50 Hz，时间升序，最多 2 条），见下方复合字段说明。",
        "max_len": 2
      },
      {
        "name": "joints",
        "tag": 5,
        "type": "sdk_joint_sample",
        "raw_type": "sdk_joint_sample [2]",
        "repeated": true,
        "description": "7 关节编码器样本序列（50 Hz，时间升序，最多 2 条；下标 6 为云台 yaw 电机），见下方复合字段说明。",
        "max_len": 2
      }
    ]
  },
  {
    "topic": "/status/scheduler/status",
    "key": "device/status/scheduler/status",
    "direction": "device_to_app",
    "protobuf": "md.protocol.status.SchedulerStatus",
    "summary": "设备任务与运动状态",
    "danger_tier": "T0",
    "omit_header": true,
    "empty_data_12_00": false,
    "timeout_ms": null,
    "response_topic": null,
    "scrub_fields": [],
    "fields": [
      {
        "name": "current_mode",
        "tag": 1,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "当前生效的任务编号；本手册中的1=相机、3=宠物。未列出的值不应按已知任务推断。"
      },
      {
        "name": "sub_mode",
        "tag": 2,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "当前任务的子模式。相机任务：0=手动，1=聚焦，2=跟随；其他任务按各自定义解释。"
      },
      {
        "name": "request_source",
        "tag": 3,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "模式请求来源：0=客户端，1=遥控器，2=语音，3=设备自主行为，4=安全处理。"
      },
      {
        "name": "is_locked",
        "tag": 4,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "姿态锁定状态：0=已起身，1=未起身、过渡中或异常；表示实际状态，不是上一次按键意图。"
      },
      {
        "name": "is_paused",
        "tag": 5,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "当前暂停状态：0=正常，1=暂停。"
      },
      {
        "name": "timestamp_ns",
        "tag": 6,
        "type": "u64",
        "raw_type": "u64",
        "repeated": false,
        "description": "状态生成的单调时间戳，单位纳秒。"
      },
      {
        "name": "sub_mode_state",
        "tag": 7,
        "type": "bytes",
        "raw_type": "u8 [14]",
        "repeated": false,
        "description": "当前任务与子模式的14字节扩展状态，具体布局见任务请求中的对应说明；第14字节（下标13）保留为0。",
        "max_len": 14
      },
      {
        "name": "ego_active",
        "tag": 8,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "当前是否处于设备自主互动状态：0=否，1=是；不等同于任务编号。"
      },
      {
        "name": "obstacle_avoidance_flags",
        "tag": 9,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "避障状态位：bit0=请求避障，bit1=避障实际生效，bit2=用户控制已介入，bit3=支持四状态表示，bit4–7保留为0。"
      }
    ]
  },
  {
    "topic": "/cmd/speaker/play_cmd",
    "key": "app/cmd/speaker/play_cmd",
    "direction": "app_to_device",
    "protobuf": "md.protocol.cmd.SpeakerPlayCmd",
    "summary": "播放设备内置喇叭音效",
    "danger_tier": "T1",
    "omit_header": false,
    "empty_data_12_00": false,
    "timeout_ms": 5000,
    "response_topic": "/cmd/speaker/play_rsp",
    "scrub_fields": [],
    "fields": [
      {
        "name": "sound_effect_id",
        "tag": 1,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "内置喇叭音效编号：0或1；不能填写文件路径。"
      }
    ]
  },
  {
    "topic": "/cmd/speaker/play_rsp",
    "key": "device/cmd/speaker/play_rsp",
    "direction": "device_to_app",
    "protobuf": "md.protocol.cmd.SpeakerPlayRsp",
    "summary": "内置音效播放请求的受理结果",
    "danger_tier": "T0",
    "omit_header": false,
    "empty_data_12_00": false,
    "timeout_ms": null,
    "response_topic": null,
    "scrub_fields": [],
    "fields": [
      {
        "name": "ret_code",
        "tag": 1,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "0=已接受，1=音效编号无效，2=提交失败，3=重复请求已去重，4=格式异常；已接受不表示播放完成。"
      }
    ]
  },
  {
    "topic": "/status/storage/status",
    "key": "device/status/storage/status",
    "direction": "device_to_app",
    "protobuf": "md.protocol.status.StorageStatus",
    "summary": "存储状态",
    "danger_tier": "T0",
    "omit_header": true,
    "empty_data_12_00": false,
    "timeout_ms": null,
    "response_topic": null,
    "scrub_fields": [],
    "fields": [
      {
        "name": "internal_used_space",
        "tag": 1,
        "type": "u32",
        "raw_type": "u32",
        "repeated": false,
        "description": "内置存储已用容量，单位KiB（1024字节）。"
      },
      {
        "name": "internal_total_space",
        "tag": 2,
        "type": "u32",
        "raw_type": "u32",
        "repeated": false,
        "description": "内置存储总容量，单位KiB（1024字节）。"
      },
      {
        "name": "sd_used_space",
        "tag": 3,
        "type": "u32",
        "raw_type": "u32",
        "repeated": false,
        "description": "SD卡已用容量，单位KiB（1024字节）。"
      },
      {
        "name": "sd_total_space",
        "tag": 4,
        "type": "u32",
        "raw_type": "u32",
        "repeated": false,
        "description": "SD卡总容量，单位KiB（1024字节）。"
      },
      {
        "name": "storage_type",
        "tag": 5,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "当前存储选择：0=内置存储，1=SD卡。"
      },
      {
        "name": "sd_status",
        "tag": 6,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "SD卡状态：0=未插入，1=可用，2=未挂载/不可用于本机访问，3=异常；需结合 msd_active 区分电脑占用。"
      },
      {
        "name": "sd_transfer_speed",
        "tag": 7,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "SD卡速度等级：0=低速，1=高速；不是实时吞吐量数值。"
      },
      {
        "name": "sd_fs_type",
        "tag": 8,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "SD卡文件系统类型：0=未格式化，1=exFAT，2=FAT32，3=未知。"
      },
      {
        "name": "internal_threshold_alert",
        "tag": 9,
        "type": "u16",
        "raw_type": "u16",
        "repeated": false,
        "description": "内置存储空间提示：0=正常，1=空间阈值告警。"
      },
      {
        "name": "sd_threshold_alert",
        "tag": 10,
        "type": "u16",
        "raw_type": "u16",
        "repeated": false,
        "description": "SD卡空间提示：0=正常，1=空间阈值告警。"
      },
      {
        "name": "internal_exported_to_host",
        "tag": 11,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "内置存储是否正导出给电脑：0=否，1=是；导出期间不能当作本机可正常写入。"
      },
      {
        "name": "msd_active",
        "tag": 12,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "存储是否正作为 USB 大容量设备导出给主机；1=被主机占用，此时 sd_status 折叠为 UNMOUNTED"
      },
      {
        "name": "recording_min_free_space_mb",
        "tag": 13,
        "type": "u32",
        "raw_type": "u32",
        "repeated": false,
        "description": "起录和停录的剩余可用容量下限；单位MB=1000000字节，0 表示设备未提供该容量下限，客户端仍需遵守现有存储空间限制"
      }
    ]
  },
  {
    "topic": "/cmd/system/payload_power_req",
    "key": "app/cmd/system/payload_power_req",
    "direction": "app_to_device",
    "protobuf": "md.protocol.cmd.SystemPayloadPowerReq",
    "summary": "头顶配件供电控制与 SDK I²C 模式切换",
    "danger_tier": "T3",
    "omit_header": false,
    "empty_data_12_00": false,
    "timeout_ms": 3000,
    "response_topic": "/cmd/system/payload_power_rsp",
    "scrub_fields": [],
    "fields": [
      {
        "name": "duration_ms",
        "tag": 1,
        "type": "u32",
        "raw_type": "u32",
        "repeated": false,
        "description": "`TEST_ON` 供电时长：`1`–`60000` ms；其他模式填 `0`。"
      },
      {
        "name": "mode",
        "tag": 2,
        "type": "system_payload_power_mode",
        "raw_type": "system_payload_power_mode",
        "repeated": false,
        "description": "目标模式：`0`=AUTO，`1`=OFF，`2`=TEST_ON，`3`=ON。"
      }
    ]
  },
  {
    "topic": "/cmd/system/payload_power_rsp",
    "key": "device/cmd/system/payload_power_rsp",
    "direction": "device_to_app",
    "protobuf": "md.protocol.cmd.SystemPayloadPowerRsp",
    "summary": "头顶配件供电控制响应",
    "danger_tier": "T0",
    "omit_header": false,
    "empty_data_12_00": false,
    "timeout_ms": null,
    "response_topic": null,
    "scrub_fields": [],
    "fields": [
      {
        "name": "result",
        "tag": 1,
        "type": "system_payload_power_result",
        "raw_type": "system_payload_power_result",
        "repeated": false,
        "description": "执行结果：`0`=已应用（APPLIED），`1`=参数无效（INVALID），`2`=正忙（BUSY），`3`=硬件控制失败（IO_ERROR），`4`=请求过期（STALE），`5`=拒绝/非 SDK 控制态（DENIED）。"
      },
      {
        "name": "mode",
        "tag": 2,
        "type": "system_payload_power_mode",
        "raw_type": "system_payload_power_mode",
        "repeated": false,
        "description": "当前供电模式：`0`=AUTO，`1`=OFF，`2`=TEST_ON，`3`=ON。"
      },
      {
        "name": "inserted",
        "tag": 3,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "最近一次有效在位读数：`0`=未接入，`1`=已接入。"
      },
      {
        "name": "enabled",
        "tag": 4,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "电源使能状态回读：`0`=关闭，`1`=开启，`2`=无法确认。"
      }
    ]
  },
  {
    "topic": "/cmd/system/payload_power_status_req",
    "key": "app/cmd/system/payload_power_status_req",
    "direction": "app_to_device",
    "protobuf": "md.protocol.cmd.SystemPayloadPowerStatusReq",
    "summary": "查询头顶配件供电状态",
    "danger_tier": "T3",
    "omit_header": false,
    "empty_data_12_00": true,
    "timeout_ms": 3000,
    "response_topic": "/cmd/system/payload_power_status_rsp",
    "scrub_fields": [],
    "fields": []
  },
  {
    "topic": "/cmd/system/payload_power_status_rsp",
    "key": "device/cmd/system/payload_power_status_rsp",
    "direction": "device_to_app",
    "protobuf": "md.protocol.cmd.SystemPayloadPowerStatusRsp",
    "summary": "头顶配件供电状态响应",
    "danger_tier": "T0",
    "omit_header": false,
    "empty_data_12_00": false,
    "timeout_ms": null,
    "response_topic": null,
    "scrub_fields": [],
    "fields": [
      {
        "name": "remaining_ms",
        "tag": 1,
        "type": "u32",
        "raw_type": "u32",
        "repeated": false,
        "description": "距 `TEST_ON` 到期的剩余毫秒数（向上取整）；其他模式或已到期时为 `0`。"
      },
      {
        "name": "mode",
        "tag": 2,
        "type": "system_payload_power_mode",
        "raw_type": "system_payload_power_mode",
        "repeated": false,
        "description": "当前供电模式：`0`=AUTO，`1`=OFF，`2`=TEST_ON，`3`=ON。"
      },
      {
        "name": "inserted",
        "tag": 3,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "最近一次有效在位读数：`0`=未在位或检测异常，`1`=已在位。"
      },
      {
        "name": "enabled",
        "tag": 4,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "电源使能状态回读：`0`=关闭，`1`=开启，`2`=无法确认。"
      },
      {
        "name": "daemon_running",
        "tag": 5,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "`1`=最近一次检查确认配件服务已运行或正在启动，`0`=未确认。"
      }
    ]
  },
  {
    "topic": "/cmd/time/correction_req",
    "key": "app/cmd/time/correction_req",
    "direction": "app_to_device",
    "protobuf": "md.protocol.cmd.TimeCorrectionReq",
    "summary": "校正机器人系统时间",
    "danger_tier": "T2",
    "omit_header": false,
    "empty_data_12_00": false,
    "timeout_ms": 5000,
    "response_topic": "/cmd/time/correction_rsp",
    "scrub_fields": [],
    "fields": [
      {
        "name": "timestamp",
        "tag": 1,
        "type": "u64",
        "raw_type": "u64",
        "repeated": false,
        "description": "客户端提供的Unix时间戳，单位毫秒。"
      },
      {
        "name": "offset",
        "tag": 2,
        "type": "u32",
        "raw_type": "u32",
        "repeated": false,
        "description": "附加时间补偿，单位毫秒，设备按 timestamp+offset 计算目标时间；不是时区偏移，无补偿时填0。"
      }
    ]
  },
  {
    "topic": "/cmd/time/correction_rsp",
    "key": "device/cmd/time/correction_rsp",
    "direction": "device_to_app",
    "protobuf": "md.protocol.cmd.TimeCorrectionRsp",
    "summary": "系统时间校正响应",
    "danger_tier": "T0",
    "omit_header": false,
    "empty_data_12_00": false,
    "timeout_ms": null,
    "response_topic": null,
    "scrub_fields": [],
    "fields": [
      {
        "name": "ret_code",
        "tag": 1,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "0=校时请求处理成功（也可能因频率限制未重复调整），非零=失败；不能据此推断时钟同步精度。"
      }
    ]
  },
  {
    "topic": "/cmd/tracking/ctrl_cmd",
    "key": "app/cmd/tracking/ctrl_cmd",
    "direction": "app_to_device",
    "protobuf": "md.protocol.cmd.TrackingCtrlCmd",
    "summary": "选择或取消视觉跟踪目标",
    "danger_tier": "T2",
    "omit_header": false,
    "empty_data_12_00": false,
    "timeout_ms": 5000,
    "response_topic": "/cmd/tracking/ctrl_cmd_ack",
    "scrub_fields": [],
    "fields": [
      {
        "name": "selected_id",
        "tag": 1,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "客户端选中的目标编号；请求填写目标上报中的 id，响应返回设备确认的目标编号。"
      },
      {
        "name": "start_tracking",
        "tag": 2,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "跟踪操作：1=开始，0=取消；响应回显确认的操作。"
      },
      {
        "name": "selected_pos_x",
        "tag": 3,
        "type": "f32",
        "raw_type": "f32",
        "repeated": false,
        "description": "目标中心的归一化横坐标，0–1，左侧为0；坐标以有效视频画面为准，不包含显示黑边。"
      },
      {
        "name": "selected_pos_y",
        "tag": 4,
        "type": "f32",
        "raw_type": "f32",
        "repeated": false,
        "description": "目标中心的归一化纵坐标，0–1，上侧为0。"
      },
      {
        "name": "request_mode",
        "tag": 5,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "选择方式：0=用户点选，1=辅助聚焦。用户点选需同时提供正确目标坐标。"
      },
      {
        "name": "reserved1",
        "tag": 6,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "保留字段；发送时置0，接收时忽略。"
      },
      {
        "name": "reserved2",
        "tag": 7,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "保留字段；发送时置0，接收时忽略。"
      },
      {
        "name": "reserved3",
        "tag": 8,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "保留字段；发送时置0，接收时忽略。"
      }
    ]
  },
  {
    "topic": "/cmd/tracking/ctrl_cmd_ack",
    "key": "device/cmd/tracking/ctrl_cmd_ack",
    "direction": "device_to_app",
    "protobuf": "md.protocol.cmd.TrackingCtrlCmdAck",
    "summary": "目标跟踪请求的处理结果",
    "danger_tier": "T0",
    "omit_header": false,
    "empty_data_12_00": false,
    "timeout_ms": null,
    "response_topic": null,
    "scrub_fields": [],
    "fields": [
      {
        "name": "result",
        "tag": 1,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "0=成功，1=目标编号无效，2=目标不可用或已丢失。"
      },
      {
        "name": "selected_id",
        "tag": 2,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "客户端选中的目标编号；请求填写目标上报中的 id，响应返回设备确认的目标编号。"
      },
      {
        "name": "start_tracking",
        "tag": 3,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "跟踪操作：1=开始，0=取消；响应回显确认的操作。"
      },
      {
        "name": "reserved",
        "tag": 4,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "保留字段；发送时置0，接收时忽略。"
      }
    ]
  },
  {
    "topic": "/cmd/tracking/param_query_req",
    "key": "app/cmd/tracking/param_query_req",
    "direction": "app_to_device",
    "protobuf": "md.protocol.cmd.TrackingParamQueryReq",
    "summary": "查询目标跟踪参数",
    "danger_tier": "T0",
    "omit_header": false,
    "empty_data_12_00": false,
    "timeout_ms": 5000,
    "response_topic": "/cmd/tracking/param_query_rsp",
    "scrub_fields": [],
    "fields": [
      {
        "name": "param_id",
        "tag": 1,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "跟踪参数编号：1=参考人体身高，2=遥控器定位参与跟随的用户开关。"
      },
      {
        "name": "reserved",
        "tag": 2,
        "type": "bytes",
        "raw_type": "u8 [3]",
        "repeated": false,
        "description": "保留字段；发送时置0，接收时忽略。",
        "max_len": 3
      }
    ]
  },
  {
    "topic": "/cmd/tracking/param_query_rsp",
    "key": "device/cmd/tracking/param_query_rsp",
    "direction": "device_to_app",
    "protobuf": "md.protocol.cmd.TrackingParamQueryRsp",
    "summary": "目标跟踪参数查询响应",
    "danger_tier": "T0",
    "omit_header": false,
    "empty_data_12_00": false,
    "timeout_ms": null,
    "response_topic": null,
    "scrub_fields": [],
    "fields": [
      {
        "name": "param_id",
        "tag": 1,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "跟踪参数编号：1=参考人体身高，2=遥控器定位参与跟随的用户开关。"
      },
      {
        "name": "ret_code",
        "tag": 2,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "0=成功，1=未知参数；失败时不使用 param_value。"
      },
      {
        "name": "reserved",
        "tag": 3,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "保留字段；发送时置0，接收时忽略。"
      },
      {
        "name": "param_value",
        "tag": 4,
        "type": "f32",
        "raw_type": "f32",
        "repeated": false,
        "description": "编号1：身高，单位米，范围0.1–3.0；编号2：只允许0.0关闭或1.0开启。编号2查询返回用户选择，实际生效状态读取 uwb_follow_enabled。"
      }
    ]
  },
  {
    "topic": "/cmd/tracking/param_update_req",
    "key": "app/cmd/tracking/param_update_req",
    "direction": "app_to_device",
    "protobuf": "md.protocol.cmd.TrackingParamUpdateReq",
    "summary": "设置目标跟踪参数",
    "danger_tier": "T2",
    "omit_header": false,
    "empty_data_12_00": false,
    "timeout_ms": 5000,
    "response_topic": "/cmd/tracking/param_update_rsp",
    "scrub_fields": [],
    "fields": [
      {
        "name": "param_id",
        "tag": 1,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "跟踪参数编号：1=参考人体身高，2=遥控器定位参与跟随的用户开关。"
      },
      {
        "name": "param_value",
        "tag": 2,
        "type": "f32",
        "raw_type": "f32",
        "repeated": false,
        "description": "编号1：身高，单位米，范围0.1–3.0；编号2：只允许0.0关闭或1.0开启。编号2查询返回用户选择，实际生效状态读取 uwb_follow_enabled。"
      },
      {
        "name": "reserved",
        "tag": 3,
        "type": "bytes",
        "raw_type": "u8 [3]",
        "repeated": false,
        "description": "保留字段；发送时置0，接收时忽略。",
        "max_len": 3
      }
    ]
  },
  {
    "topic": "/cmd/tracking/param_update_rsp",
    "key": "device/cmd/tracking/param_update_rsp",
    "direction": "device_to_app",
    "protobuf": "md.protocol.cmd.TrackingParamUpdateRsp",
    "summary": "目标跟踪参数设置响应",
    "danger_tier": "T0",
    "omit_header": false,
    "empty_data_12_00": false,
    "timeout_ms": null,
    "response_topic": null,
    "scrub_fields": [],
    "fields": [
      {
        "name": "ret_code",
        "tag": 1,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "0=设置已接受，1=未知参数，2=数值无效；成功不保证所有设置在重启后保留。"
      },
      {
        "name": "reserved",
        "tag": 2,
        "type": "bytes",
        "raw_type": "u8 [3]",
        "repeated": false,
        "description": "保留字段；发送时置0，接收时忽略。",
        "max_len": 3
      }
    ]
  },
  {
    "topic": "/data/tracking/target_data",
    "key": "device/data/tracking/target_data",
    "direction": "device_to_app",
    "protobuf": "md.protocol.data.TrackingTargetData",
    "summary": "可选视觉目标列表",
    "danger_tier": "T0",
    "omit_header": true,
    "empty_data_12_00": false,
    "timeout_ms": null,
    "response_topic": null,
    "scrub_fields": [],
    "fields": [
      {
        "name": "target_count",
        "tag": 1,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "有效目标数量，最多5个。"
      },
      {
        "name": "targets",
        "tag": 2,
        "type": "tracking_target_info",
        "raw_type": "tracking_target_info [5]",
        "repeated": true,
        "description": "目标信息列表，前 target_count 项有效；每项含编号、中心坐标、目标框尺寸和跟踪状态，见复合字段说明。",
        "max_len": 5
      }
    ]
  },
  {
    "topic": "/status/tracking/status",
    "key": "device/status/tracking/status",
    "direction": "device_to_app",
    "protobuf": "md.protocol.status.TrackingStatus",
    "summary": "目标跟踪状态、距离与速度",
    "danger_tier": "T0",
    "omit_header": true,
    "empty_data_12_00": false,
    "timeout_ms": null,
    "response_topic": null,
    "scrub_fields": [],
    "fields": [
      {
        "name": "status",
        "tag": 1,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "跟踪状态：0=空闲，1=跟踪中，2=目标丢失，255=错误。"
      },
      {
        "name": "tracking_id",
        "tag": 2,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "正在跟踪的目标编号；255表示没有跟踪目标。"
      },
      {
        "name": "target_type",
        "tag": 3,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "目标类型：0=人，1=狗。"
      },
      {
        "name": "horizontal_dis",
        "tag": 4,
        "type": "u16",
        "raw_type": "u16",
        "repeated": false,
        "description": "目标水平距离，单位厘米；65535表示无效。"
      },
      {
        "name": "horizontal_speed",
        "tag": 5,
        "type": "u16",
        "raw_type": "u16",
        "repeated": false,
        "description": "目标水平速度，单位厘米/秒；65535表示无效。"
      },
      {
        "name": "uwb_follow_enabled",
        "tag": 6,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "遥控器定位参与跟随的实际生效状态：1=参与，0=不参与。"
      }
    ]
  },
  {
    "topic": "/status/uwb/rc_status_list",
    "key": "device/status/uwb/rc_status_list",
    "direction": "device_to_app",
    "protobuf": "md.protocol.status.UwbRcStatusList",
    "summary": "在线遥控器电量、充电状态与信号强度",
    "danger_tier": "T0",
    "omit_header": true,
    "empty_data_12_00": false,
    "timeout_ms": null,
    "response_topic": null,
    "scrub_fields": [],
    "fields": [
      {
        "name": "entries",
        "tag": 1,
        "type": "uwb_rc_status_entry",
        "raw_type": "uwb_rc_status_entry [4]",
        "repeated": true,
        "description": "最多4个在线遥控器状态条目，包含电量、充电状态、信号强度、地址和序列号末6位，见复合字段说明。",
        "max_len": 4
      }
    ]
  },
  {
    "topic": "/cmd/vt/sdk_preview_req",
    "key": "app/cmd/vt/sdk_preview_req",
    "direction": "app_to_device",
    "protobuf": "md.protocol.cmd.VtSdkPreviewReq",
    "summary": "查询或设置当前 SDK 会话的视频预览开关（主摄 / 双目拼接）",
    "danger_tier": "T1",
    "omit_header": false,
    "empty_data_12_00": false,
    "timeout_ms": 3000,
    "response_topic": "/cmd/vt/sdk_preview_rsp",
    "scrub_fields": [],
    "fields": [
      {
        "name": "version",
        "tag": 1,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "预览控制协议版本：`1`=仅主摄，`2`=按 `stream_mask` 控制主摄与双目流。"
      },
      {
        "name": "operation",
        "tag": 2,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "`0`=查询当前状态，`1`=设置开关。"
      },
      {
        "name": "enabled",
        "tag": 3,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "`version=1` 且 `operation=1` 时：`0`=关闭，`1`=开启；查询时填 `0`；`version=2` 时取值仍须为 `0` 或 `1`（实际开关以 `stream_mask` 为准）。"
      },
      {
        "name": "session_id",
        "tag": 4,
        "type": "bytes",
        "raw_type": "u8 [16]",
        "repeated": false,
        "description": "当前控制连接的 16 字节会话 ID，取 `beni/session` 载荷前 16 字节；重连后须重新获取。",
        "max_len": 16
      },
      {
        "name": "stream_mask",
        "tag": 5,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "可选（默认 `0`）。`version=2` 目标流掩码：`bit0`=主摄，`bit1`=双目上下拼接（640×960）；其余位必须为 `0`。"
      }
    ]
  },
  {
    "topic": "/cmd/vt/sdk_preview_rsp",
    "key": "device/cmd/vt/sdk_preview_rsp",
    "direction": "device_to_app",
    "protobuf": "md.protocol.cmd.VtSdkPreviewRsp",
    "summary": "当前会话的预览开关响应",
    "danger_tier": "T0",
    "omit_header": false,
    "empty_data_12_00": false,
    "timeout_ms": null,
    "response_topic": null,
    "scrub_fields": [],
    "fields": [
      {
        "name": "ret_code",
        "tag": 1,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "`0`=成功，`1`=会话未授权/失效或对应媒体轨未就绪，`2`=参数无效，`3`=双目流未开放。"
      },
      {
        "name": "enabled",
        "tag": 2,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "设备确认的汇总预览状态：`0`=全部关闭，`1`=至少一路已开启；仅成功响应有效。"
      },
      {
        "name": "stream_mask",
        "tag": 3,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "可选（默认 `0`）。当前生效流掩码：`bit0`=主摄，`bit1`=双目上下拼接（640×960）。"
      }
    ]
  },
  {
    "topic": "/cmd/parameter/query_req",
    "key": "app/cmd/parameter/query_req",
    "direction": "app_to_device",
    "protobuf": "md.protocol.cmd.ParameterQueryReq",
    "summary": "查询手动控制运行参数（来自使用简介 4.1.2，固件开放状态待 Day-1 实测）",
    "danger_tier": "T0",
    "omit_header": false,
    "empty_data_12_00": false,
    "timeout_ms": 5000,
    "response_topic": "/cmd/parameter/query_rsp",
    "scrub_fields": [],
    "user_guide_only": true,
    "fields": [
      {
        "name": "mode_type",
        "tag": 1,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "参数组编号，手动控制固定填 1"
      },
      {
        "name": "param_id",
        "tag": 2,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "参数 ID（1/2/3/16/17/18）"
      },
      {
        "name": "reserved",
        "tag": 3,
        "type": "bytes",
        "raw_type": "u8 [2]",
        "repeated": false,
        "max_len": 2,
        "fixed_len": 2,
        "description": "全零保留"
      }
    ]
  },
  {
    "topic": "/cmd/parameter/query_rsp",
    "key": "device/cmd/parameter/query_rsp",
    "direction": "device_to_app",
    "protobuf": "md.protocol.cmd.ParameterQueryRsp",
    "summary": "手动控制运行参数查询回复",
    "danger_tier": "T0",
    "omit_header": false,
    "empty_data_12_00": false,
    "timeout_ms": null,
    "response_topic": null,
    "scrub_fields": [],
    "user_guide_only": true,
    "fields": [
      {
        "name": "mode_type",
        "tag": 1,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "回显参数组编号"
      },
      {
        "name": "param_id",
        "tag": 2,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "回显参数 ID"
      },
      {
        "name": "ret_code",
        "tag": 3,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "0=成功，1=参数不支持，2=模式不支持"
      },
      {
        "name": "reserved",
        "tag": 4,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "固定 0"
      },
      {
        "name": "param_value",
        "tag": 5,
        "type": "f32",
        "raw_type": "f32",
        "repeated": false,
        "description": "当前参数值"
      }
    ]
  },
  {
    "topic": "/cmd/parameter/update_req",
    "key": "app/cmd/parameter/update_req",
    "direction": "app_to_device",
    "protobuf": "md.protocol.cmd.ParameterUpdateReq",
    "summary": "修改手动控制运行参数（持久化，最大速度可达 8 m/s，谨慎操作）",
    "danger_tier": "T2",
    "omit_header": false,
    "empty_data_12_00": false,
    "timeout_ms": 5000,
    "response_topic": "/cmd/parameter/update_rsp",
    "scrub_fields": [],
    "user_guide_only": true,
    "fields": [
      {
        "name": "mode_type",
        "tag": 1,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "固定填 1"
      },
      {
        "name": "param_id",
        "tag": 2,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "参数 ID（1/2/3/16/17/18）"
      },
      {
        "name": "param_value",
        "tag": 3,
        "type": "f32",
        "raw_type": "f32",
        "repeated": false,
        "description": "目标参数值（拒绝 NaN/Inf）"
      },
      {
        "name": "reserved",
        "tag": 4,
        "type": "bytes",
        "raw_type": "u8 [2]",
        "repeated": false,
        "max_len": 2,
        "fixed_len": 2,
        "description": "全零保留"
      }
    ]
  },
  {
    "topic": "/cmd/parameter/update_rsp",
    "key": "device/cmd/parameter/update_rsp",
    "direction": "device_to_app",
    "protobuf": "md.protocol.cmd.ParameterUpdateRsp",
    "summary": "手动控制运行参数修改回复",
    "danger_tier": "T0",
    "omit_header": false,
    "empty_data_12_00": false,
    "timeout_ms": null,
    "response_topic": null,
    "scrub_fields": [],
    "user_guide_only": true,
    "fields": [
      {
        "name": "ret_code",
        "tag": 1,
        "type": "u8",
        "raw_type": "u8",
        "repeated": false,
        "description": "0=已应用，1=无效，2=不支持，3=存储错误"
      },
      {
        "name": "reserved",
        "tag": 2,
        "type": "bytes",
        "raw_type": "u8 [3]",
        "repeated": false,
        "max_len": 3,
        "description": "全零保留"
      }
    ]
  }
];

export const COMPOSITES: Record<string, FieldSpec[]> = {
  "mic_saved_device": [
    {
      "name": "mac",
      "tag": 1,
      "type": "bytes",
      "repeated": false,
      "description": "6字节蓝牙地址，作为设备标识。"
    },
    {
      "name": "name",
      "tag": 2,
      "type": "bytes",
      "repeated": false,
      "description": "UTF-8设备名，不包含字符串终止符。"
    },
    {
      "name": "state",
      "tag": 3,
      "type": "u32",
      "repeated": false,
      "description": "0=未知，1=当前不可用，2=本轮搜索可见，3=连接中，4=已连接。当前不可用不等于已关机。"
    },
    {
      "name": "battery_valid",
      "tag": 4,
      "type": "u32",
      "repeated": false,
      "description": "0=电量不可用，1=电量有效。"
    },
    {
      "name": "battery_pct",
      "tag": 5,
      "type": "u32",
      "repeated": false,
      "description": "电量百分比0–100；需先检查battery_valid。"
    },
    {
      "name": "last_success_seq",
      "tag": 6,
      "type": "u32",
      "repeated": false,
      "description": "最近一次连接成功的序号，不用于列表排序。"
    },
    {
      "name": "last_success_ms",
      "tag": 7,
      "type": "u64",
      "repeated": false,
      "description": "最近连接成功的Unix时间，单位毫秒；0表示时间不可用。"
    },
    {
      "name": "supported",
      "tag": 8,
      "type": "u32",
      "repeated": false,
      "description": "当前设备软件是否支持此型号：0=不支持，1=支持。"
    }
  ],
  "mic_scan_device": [
    {
      "name": "mac",
      "tag": 1,
      "type": "bytes",
      "repeated": false,
      "description": "6字节蓝牙地址。"
    },
    {
      "name": "name",
      "tag": 2,
      "type": "bytes",
      "repeated": false,
      "description": "UTF-8设备名，不包含字符串终止符。"
    },
    {
      "name": "rssi",
      "tag": 3,
      "type": "i32",
      "repeated": false,
      "description": "接收信号强度，单位dBm。"
    },
    {
      "name": "model_id",
      "tag": 4,
      "type": "u32",
      "repeated": false,
      "description": "设备型号标识，用于区分搜索结果中的型号。"
    },
    {
      "name": "saved",
      "tag": 5,
      "type": "u32",
      "repeated": false,
      "description": "0=未保存，1=已在保存列表中。"
    }
  ],
  "pitch_handoff": [
    {
      "name": "held_pitch_rad",
      "tag": 1,
      "type": "f32",
      "repeated": false,
      "description": "本次切换锁定的绝对俯仰控制目标，单位弧度；只用于匹配的成功请求，不是延迟到达的姿态测量。"
    }
  ],
  "nm_wifi_ap_info": [
    {
      "name": "ssid_len",
      "tag": 1,
      "type": "u32",
      "repeated": false,
      "description": "网络名称的有效字节数，1–32。"
    },
    {
      "name": "ssid",
      "tag": 2,
      "type": "bytes",
      "repeated": false,
      "description": "网络名称原始字节，通常为UTF-8，不含末尾终止符。"
    },
    {
      "name": "bssid",
      "tag": 3,
      "type": "bytes",
      "repeated": false,
      "description": "热点的6字节MAC地址（BSSID）。"
    },
    {
      "name": "channel",
      "tag": 4,
      "type": "u32",
      "repeated": false,
      "description": "无线信道号；1–14为2.4GHz，36及以上为5GHz，0为未知。"
    },
    {
      "name": "rssi",
      "tag": 5,
      "type": "i32",
      "repeated": false,
      "description": "接收信号强度，单位dBm；0表示未取得。"
    },
    {
      "name": "security",
      "tag": 6,
      "type": "u32",
      "repeated": false,
      "description": "0=开放网络，1=WEP，2=WPA，3=WPA2，4=WPA3，5=WPA2/WPA3混合。"
    },
    {
      "name": "resv",
      "tag": 7,
      "type": "u32",
      "repeated": false,
      "description": "保留字段，接收时忽略。"
    }
  ],
  "sdk_imu_sample": [
    {
      "name": "sample_ts_ns",
      "tag": 1,
      "type": "u64",
      "repeated": false,
      "description": "`u64`，设备单调时钟采样时间戳，单位 ns。"
    },
    {
      "name": "gyro",
      "tag": 2,
      "type": "f32",
      "repeated": true,
      "description": "`f32 [3]`，三轴角速度 `[x, y, z]`，单位 rad/s。"
    },
    {
      "name": "accel",
      "tag": 3,
      "type": "f32",
      "repeated": true,
      "description": "`f32 [3]`，三轴线加速度 `[x, y, z]`，单位 m/s²。"
    },
    {
      "name": "euler",
      "tag": 4,
      "type": "f32",
      "repeated": true,
      "description": "`f32 [3]`，姿态欧拉角 `[roll, pitch, yaw]`，单位 rad。"
    },
    {
      "name": "online",
      "tag": 5,
      "type": "u32",
      "repeated": false,
      "description": "`u8`，传感器在线状态：`0`=离线，`1`=在线。"
    }
  ],
  "sdk_joint_sample": [
    {
      "name": "sample_ts_ns",
      "tag": 1,
      "type": "u64",
      "repeated": false,
      "description": "`u64`，设备单调时钟采样时间戳，单位 ns。"
    },
    {
      "name": "position",
      "tag": 2,
      "type": "f32",
      "repeated": true,
      "description": "`f32 [7]`，7 关节编码器位置（输出轴角），单位 rad；下标 6 为云台 yaw 电机编码器角。"
    },
    {
      "name": "velocity",
      "tag": 3,
      "type": "f32",
      "repeated": true,
      "description": "`f32 [7]`，7 关节输出轴角速度，单位 rad/s。"
    },
    {
      "name": "online_mask",
      "tag": 4,
      "type": "u32",
      "repeated": false,
      "description": "`u8`，关节在线掩码，`bit0`–`bit6` 依次对应 7 个关节：`1`=在线，`0`=离线。"
    }
  ],
  "tracking_target_info": [
    {
      "name": "id",
      "tag": 1,
      "type": "u32",
      "repeated": false,
      "description": "目标编号，0–255。"
    },
    {
      "name": "center_pos_x",
      "tag": 2,
      "type": "f32",
      "repeated": false,
      "description": "目标框中心横坐标，归一化到0–1。"
    },
    {
      "name": "center_pos_y",
      "tag": 3,
      "type": "f32",
      "repeated": false,
      "description": "目标框中心纵坐标，归一化到0–1。"
    },
    {
      "name": "width",
      "tag": 4,
      "type": "u32",
      "repeated": false,
      "description": "目标框宽度，单位像素。"
    },
    {
      "name": "height",
      "tag": 5,
      "type": "u32",
      "repeated": false,
      "description": "目标框高度，单位像素。"
    },
    {
      "name": "target_state",
      "tag": 6,
      "type": "u32",
      "repeated": false,
      "description": "0=普通候选，1=用户正在跟踪，2=用户跟踪目标已丢失。"
    },
    {
      "name": "reserved_state_flags",
      "tag": 7,
      "type": "u32",
      "repeated": false,
      "description": "保留状态位，接收时忽略。"
    }
  ],
  "uwb_rc_status_entry": [
    {
      "name": "battery",
      "tag": 1,
      "type": "u32",
      "repeated": false,
      "description": "电量百分比0–100；0表示真实0%，不表示未知。"
    },
    {
      "name": "is_charging",
      "tag": 2,
      "type": "u32",
      "repeated": false,
      "description": "0=未充电，1=正在充电。"
    },
    {
      "name": "rssi",
      "tag": 3,
      "type": "i32",
      "repeated": false,
      "description": "接收信号强度，单位dBm；0表示未取得有效值。"
    },
    {
      "name": "receiver_type",
      "tag": 4,
      "type": "u32",
      "repeated": false,
      "description": "遥控器设备类型，当前UWB遥控器为7。"
    },
    {
      "name": "receiver_index",
      "tag": 5,
      "type": "u32",
      "repeated": false,
      "description": "遥控器地址索引，四个位置对应0x01、0x11、0x21、0x31。"
    },
    {
      "name": "sn_suffix",
      "tag": 6,
      "type": "bytes",
      "repeated": false,
      "description": "序列号末6个字符，仅用于显示，不能作为唯一设备标识。"
    }
  ]
};

export const HMS_FAULT_CODES: Record<string, string> = {
  "0xF0010001": "内部存储空间不足",
  "0xF0010002": "SD卡存储空间不足",
  "0xF0010003": "USB大容量存储正在占用机内磁盘",
  "0xF0010004": "设备正在有线充电",
  "0xF0010005": "机器人电量低于25%",
  "0xF0010006": "机器人电量低于10%",
  "0xF0010007": "当前存储可用空间低于1GiB",
  "0xF0010008": "SD卡录制过程中被热拔",
  "0xF0010009": "设备下电通知",
  "0xF0020001": "图传信号弱",
  "0xF0020002": "图传信号干扰严重",
  "0xF0020003": "无图传数据",
  "0xF0030101": "IMU 在 500ms 内无通信反馈",
  "0xF0030102": "IMU 数据值异常",
  "0xF0030201": "电机在 500ms 内无通信反馈",
  "0xF0030202": "电机温度超限",
  "0xF0030203": "电机连续 1.5s 堵转",
  "0xF0030204": "电机反馈硬件错误码",
  "0xF0030205": "关节持续过载（力矩超限），按运动状态卸力/刹车",
  "0xF0030206": "整机关节电流持续过载",
  "0xF0030301": "DDS 超时无深度帧",
  "0xF0030401": "机身倾倒 (grav_z 超阈值持续 2s)",
  "0xF0030402": "失控 (ctrl_cmd 断流)",
  "0xF0030403": "空翻失败 (姿态异常/落地后倒地)",
  "0xF0031001": "云台执行复位命令超时",
  "0xF0031002": "关节执行复位命令超时",
  "0xF0031003": "多次起身重试仍失败",
  "0xF0031004": "起身前大小轮自检异常 (无轮/一大一小/检测失败)，仅上报，不阻止起身",
  "0xF0031005": "设备未激活且累计成功起身达到5次后, 阻止后续起身请求",
  "0xF0031006": "设备惯量异常 (复位时云台扫频惯量超阈, 疑似安装非授权负载), 上报异常",
  "0xF0031007": "关节复位后静止站立验证失败，立即卸力并等待用户重新使能复位",
  "0xF0040001": "电池包过压 (MD_PMU_ABN_PACK_OVP, bit0)",
  "0xF0040002": "电池包欠压 (MD_PMU_ABN_PACK_UVP, bit1)",
  "0xF0040003": "电池包过流/充放电流异常 (MD_PMU_ABN_PACK_OCP, bit2)",
  "0xF0040004": "电池包过温 (MD_PMU_ABN_PACK_OTP, bit3)",
  "0xF0040005": "电池包低温 (MD_PMU_ABN_PACK_LTP, bit4)",
  "0xF0040006": "电池包短路保护 (MD_PMU_ABN_PACK_SCP, bit5)",
  "0xF0040007": "BMS 通信异常 (MD_PMU_ABN_BMS_COMM_ERR, bit6)",
  "0xF0040008": "充电 IC 通信异常 (MD_PMU_ABN_CHGIC_COMM_ERR, bit7)",
  "0xF0080001": "避障实际速度超限",
  "0xF0080002": "避障环境光线过暗",
  "0xF0080003": "避障软件或数据异常",
  "0xF0080004": "碰撞检测服务判定发生有效碰撞",
  "0xF0080005": "环境照度过低，自动跳楼梯不可用",
  "0xF0080006": "双目标定异常导致自动避障和自动跳楼梯不可用",
  "0xF0080007": "用户俯仰指令超限，自动避障功能受限",
  "0xF0090001": "主摄整体不可用",
  "0xF00A0001": "配件固件版本与升级基准不一致，待一致性升级",
  "0xF00A0002": "设备正在执行固件升级，升级期间禁止外部运动控制"
};
