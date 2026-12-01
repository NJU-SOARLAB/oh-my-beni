//! Bailian `qwen3.8-omni-flash-realtime` Real-Time Voice & Tool-Calling First-Model Bridge.
//!
//! Inspired by VibeWand's `QwenRealtimeConversation` + `ListeningModel` + `ModelEndpoint`:
//! - Exposes a local loopback OpenAI-compatible `/api/omni/v1/chat/completions` SSE endpoint
//!   authenticated by a per-launch random bearer token (`OHMYBENI_OMNI_BRIDGE_TOKEN`).
//! - DeepSeek Harness (`llm-pi-ai`) uses this endpoint as its default first model (`ohmybeni-omni`).
//! - Translates each turn into a Bailian WebSocket Realtime session (`wss://.../api-ws/v1/realtime`),
//!   preserving the live WebSocket across tool-call roundtrips (`function_call_output`).
//! - Streams `response.audio.delta` (24 kHz mono PCM) directly into `BeniCore::audio` (upsampled
//!   24 kHz -> 48 kHz -> 20 ms libopus frames -> Beni's physical speaker in real time!).
//! - Supports optional 16 kHz mono PCM user microphone audio injection (`input_audio_buffer.append`)
//!   so `qwen3.8-omni-flash-realtime` hears the human's actual voice directly.
//! - Also provides `say_pcm24k()` (consistent voice for `beni_say` / Dashboard TTS) and
//!   `transcribe_pcm16k()` (ASR preview via `qwen3-asr-flash-realtime`).

use crate::audio::RealtimePcmStreamHandle;
use crate::core::BeniCore;
use anyhow::{anyhow, bail, Context, Result};
use axum::body::Body;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use base64::Engine as _;
use beni_protocol::BodyMode;
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, Mutex, RwLock};
use tokio_stream::wrappers::UnboundedReceiverStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::header::{HeaderValue, AUTHORIZATION};
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};
use tracing::{debug, info, warn};

type WsConn = WebSocketStream<MaybeTlsStream<TcpStream>>;

const MAX_TOOL_OUTPUT_CHARS: usize = 60_000;
const HEARD_TTL_SECS: u64 = 60;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OmniVoiceOption {
    pub id: &'static str,
    pub name: &'static str,
    pub gender: &'static str,   // "female" | "male"
    pub category: &'static str, // "plain" | "dialect" | "foreign" | "character"
    pub style: &'static str,
}

/// Complete catalog of 56 official `qwen3.8-omni-flash-realtime` voices (matching VibeWand).
pub const OMNI_VOICES: &[OmniVoiceOption] = &[
    // 普通话女声
    OmniVoiceOption { id: "Serena", name: "苏瑶", gender: "female", category: "plain", style: "温柔自然（默认推荐）" },
    OmniVoiceOption { id: "Maia", name: "四月", gender: "female", category: "plain", style: "知性温柔" },
    OmniVoiceOption { id: "Liora Mira", name: "清欢", gender: "female", category: "plain", style: "温柔，有生活气" },
    OmniVoiceOption { id: "Mia", name: "舒然", gender: "female", category: "plain", style: "细腻治愈" },
    OmniVoiceOption { id: "Cici", name: "绵绵", gender: "female", category: "plain", style: "活泼可爱，软糯" },
    OmniVoiceOption { id: "Tina", name: "甜甜", gender: "female", category: "plain", style: "甜美温暖" },
    OmniVoiceOption { id: "Momo", name: "茉兔", gender: "female", category: "plain", style: "撒娇搞怪" },
    OmniVoiceOption { id: "Katerina", name: "卡捷琳娜", gender: "female", category: "plain", style: "御姐，有韵味" },
    OmniVoiceOption { id: "longanlingxin", name: "龙安灵心", gender: "female", category: "plain", style: "知心温暖" },
    OmniVoiceOption { id: "Cindy", name: "林欣宜", gender: "female", category: "plain", style: "嗲，台湾口音" },
    OmniVoiceOption { id: "Qiao", name: "小乔妹", gender: "female", category: "plain", style: "甜而有个性，台湾口音" },
    OmniVoiceOption { id: "Angel", name: "安琪", gender: "female", category: "plain", style: "很甜，略带台湾口音" },
    // 普通话男声
    OmniVoiceOption { id: "Raymond", name: "林川野", gender: "male", category: "plain", style: "清亮的年轻男声" },
    OmniVoiceOption { id: "Evan", name: "江晨", gender: "male", category: "plain", style: "阳光男大学生" },
    OmniVoiceOption { id: "Andre", name: "安德雷", gender: "male", category: "plain", style: "磁性沉稳" },
    OmniVoiceOption { id: "Zane", name: "泽恩", gender: "male", category: "plain", style: "低沉磁性" },
    OmniVoiceOption { id: "Theo Calm", name: "予安", gender: "male", category: "plain", style: "沉静疗愈" },
    OmniVoiceOption { id: "Ryan", name: "甜茶", gender: "male", category: "plain", style: "有节奏，戏感强" },
    OmniVoiceOption { id: "Wil", name: "伟伦", gender: "male", category: "plain", style: "港台腔小哥" },
    OmniVoiceOption { id: "Joyner", name: "阿逗", gender: "male", category: "plain", style: "搞笑夸张" },
    OmniVoiceOption { id: "Gold", name: "金爷", gender: "male", category: "plain", style: "说唱味" },
    // 特色角色
    OmniVoiceOption { id: "Li Cassian", name: "李公公", gender: "male", category: "character", style: "宫廷特色角色" },
    // 中国方言
    OmniVoiceOption { id: "Sunny", name: "晴儿", gender: "female", category: "dialect", style: "四川话，甜美" },
    OmniVoiceOption { id: "Eric", name: "程川", gender: "male", category: "dialect", style: "四川话，市井" },
    OmniVoiceOption { id: "Dylan", name: "晓东", gender: "male", category: "dialect", style: "北京话，胡同少年" },
    OmniVoiceOption { id: "Peter", name: "李彼得", gender: "male", category: "dialect", style: "天津话，相声捧哏" },
    OmniVoiceOption { id: "Marcus", name: "秦川", gender: "male", category: "dialect", style: "陕西话，声沉" },
    OmniVoiceOption { id: "Li", name: "老李", gender: "male", category: "dialect", style: "南京话，爱唠叨的伯伯" },
    OmniVoiceOption { id: "Joseph Chen", name: "阿樸伯", gender: "male", category: "dialect", style: "闽南话，南洋老华侨" },
    OmniVoiceOption { id: "Rocky", name: "阿强", gender: "male", category: "dialect", style: "粤语，幽默" },
    OmniVoiceOption { id: "Kiki", name: "阿清", gender: "female", category: "dialect", style: "粤语，甜美" },
    // 外语与多语种
    OmniVoiceOption { id: "Jennifer", name: "詹妮弗", gender: "female", category: "foreign", style: "美式英语，电影质感" },
    OmniVoiceOption { id: "Aiden", name: "艾登", gender: "male", category: "foreign", style: "美式英语，大男孩" },
    OmniVoiceOption { id: "Mione", name: "敏儿", gender: "female", category: "foreign", style: "英式英语，成熟知性" },
    OmniVoiceOption { id: "Ono Anna", name: "小野杏", gender: "female", category: "foreign", style: "日语，鬼灵精怪" },
    OmniVoiceOption { id: "Sohee", name: "素熙", gender: "female", category: "foreign", style: "韩语，温柔开朗" },
    OmniVoiceOption { id: "Emilien", name: "埃米尔安", gender: "male", category: "foreign", style: "法语，浪漫" },
    OmniVoiceOption { id: "Lenn", name: "莱恩", gender: "male", category: "foreign", style: "德语，理性" },
    OmniVoiceOption { id: "Dolce", name: "多尔切", gender: "male", category: "foreign", style: "意大利语，慵懒大叔" },
    OmniVoiceOption { id: "Bodega", name: "博德加", gender: "male", category: "foreign", style: "西班牙语，热情大叔" },
    OmniVoiceOption { id: "Sonrisa", name: "索尼莎", gender: "female", category: "foreign", style: "拉美西语，热情开朗" },
    OmniVoiceOption { id: "Radio Gol", name: "拉迪奥·戈尔", gender: "male", category: "foreign", style: "葡萄牙语，足球解说" },
    OmniVoiceOption { id: "Alek", name: "阿列克", gender: "male", category: "foreign", style: "俄语，外冷内暖" },
    OmniVoiceOption { id: "Jakub", name: "雅克", gender: "male", category: "foreign", style: "波兰语，磁性" },
    OmniVoiceOption { id: "Eliška", name: "艾莉卡", gender: "female", category: "foreign", style: "捷克语，温润" },
    OmniVoiceOption { id: "Griet", name: "海娜", gender: "female", category: "foreign", style: "荷兰语，成熟文艺" },
    OmniVoiceOption { id: "Siiri", name: "西芮", gender: "female", category: "foreign", style: "芬兰语，内敛舒缓" },
    OmniVoiceOption { id: "Ingrid", name: "林恩", gender: "female", category: "foreign", style: "挪威语，乡村姑娘" },
    OmniVoiceOption { id: "Sigga", name: "Sigga", gender: "female", category: "foreign", style: "冰岛语，知性" },
    OmniVoiceOption { id: "Arda", name: "阿尔达", gender: "male", category: "foreign", style: "土耳其语，干净温润" },
    OmniVoiceOption { id: "Roya", name: "萝雅", gender: "female", category: "foreign", style: "波斯语，爱运动洒脱" },
    OmniVoiceOption { id: "Marina", name: "玛丽娜", gender: "female", category: "foreign", style: "希腊语，都市女孩" },
    OmniVoiceOption { id: "Hana", name: "阿幸", gender: "female", category: "foreign", style: "越南语，成熟" },
    OmniVoiceOption { id: "Rizky", name: "阿力", gender: "male", category: "foreign", style: "印尼语，有个性" },
    OmniVoiceOption { id: "Bea", name: "雅娜", gender: "female", category: "foreign", style: "菲律宾语，甜美" },
    OmniVoiceOption { id: "Chloe", name: "思怡", gender: "female", category: "foreign", style: "马来西亚语，白领" },
];

/// Curated catalog of official Qwen Audio 3.1 voices (`qwen-audio-3.1-realtime-flash` & `qwen-audio-3.1-tts-flash`).
pub const AUDIO31_VOICES: &[OmniVoiceOption] = &[
    // 普通话女声
    OmniVoiceOption { id: "longanwen_v3.1", name: "龙安温", gender: "female", category: "plain", style: "优雅知性（3.1 默认推荐）" },
    OmniVoiceOption { id: "longanli_v3.1", name: "龙安莉", gender: "female", category: "plain", style: "利落从容" },
    OmniVoiceOption { id: "longyingtao_v3.1", name: "龙应桃", gender: "female", category: "plain", style: "温柔淡定" },
    OmniVoiceOption { id: "longxiaoxia_v3.1", name: "龙小夏", gender: "female", category: "plain", style: "沉稳权威" },
    OmniVoiceOption { id: "loongstella_v3.1", name: "Stella", gender: "female", category: "plain", style: "飒爽利落" },
    OmniVoiceOption { id: "longanya_v3.1", name: "龙安雅", gender: "female", category: "plain", style: "高雅" },
    OmniVoiceOption { id: "longwan_v3.1", name: "龙婉", gender: "female", category: "plain", style: "细腻柔声" },
    OmniVoiceOption { id: "longxing_v3.1", name: "龙星", gender: "female", category: "plain", style: "温婉邻家" },
    OmniVoiceOption { id: "longyuan_v3.1", name: "龙媛", gender: "female", category: "plain", style: "温暖治愈" },
    OmniVoiceOption { id: "yeqinghe_v3.1", name: "叶清禾", gender: "female", category: "plain", style: "亲切温柔" },
    OmniVoiceOption { id: "yezhiqing_v3.1", name: "叶知晴", gender: "female", category: "plain", style: "轻快自然" },
    OmniVoiceOption { id: "wenhuaiqing_v3.1", name: "温怀清", gender: "female", category: "plain", style: "清亮柔和" },
    OmniVoiceOption { id: "xieshurou_v3.1", name: "谢舒柔", gender: "female", category: "plain", style: "柔和知性" },
    OmniVoiceOption { id: "xuyuyuan_v3.1", name: "许玉远", gender: "female", category: "plain", style: "知性成熟" },
    OmniVoiceOption { id: "anxiaolan_v3.1", name: "安小岚", gender: "female", category: "plain", style: "清甜纯净" },
    OmniVoiceOption { id: "baiqinglan_v3.1", name: "白清岚", gender: "female", category: "plain", style: "明亮清纯" },
    OmniVoiceOption { id: "anruorou_v3.1", name: "安若柔", gender: "female", category: "plain", style: "气声知性" },
    OmniVoiceOption { id: "wenhuaizhi_v3.1", name: "闻怀之", gender: "female", category: "plain", style: "稳重成熟" },
    OmniVoiceOption { id: "guyunshu_v3.1", name: "顾云舒", gender: "female", category: "plain", style: "成熟稳重" },
    OmniVoiceOption { id: "yuxiaoyun_v3.1", name: "于小云", gender: "female", category: "plain", style: "元气亲切" },
    OmniVoiceOption { id: "longhua_v3.1", name: "龙华", gender: "female", category: "plain", style: "元气甜美" },
    OmniVoiceOption { id: "longanlingxi_v3.1", name: "龙安灵希", gender: "female", category: "plain", style: "可爱甜美" },
    OmniVoiceOption { id: "xuxiaoqiao_v3.1", name: "徐小俏", gender: "female", category: "plain", style: "自然俏皮" },
    OmniVoiceOption { id: "qiaoxiaojiao_v3.1", name: "乔小娇", gender: "female", category: "plain", style: "俏丽可爱" },
    OmniVoiceOption { id: "xiaxiaochen_v3.1", name: "夏小晨", gender: "female", category: "plain", style: "元气明亮" },
    OmniVoiceOption { id: "anyuqing_v3.1", name: "安语晴", gender: "female", category: "plain", style: "甜美" },
    OmniVoiceOption { id: "baianran_v3.1", name: "白安然", gender: "female", category: "plain", style: "浑厚气声" },
    OmniVoiceOption { id: "xuyanchu_v3.1", name: "许言初", gender: "female", category: "plain", style: "沉稳磁性" },
    OmniVoiceOption { id: "xiaoxingzhi_v3.1", name: "萧行之", gender: "female", category: "plain", style: "端庄贵气" },
    OmniVoiceOption { id: "longmiao_v3.1", name: "龙妙", gender: "female", category: "plain", style: "抑扬顿挫" },
    OmniVoiceOption { id: "longanhuan_v3.1", name: "龙安欢", gender: "female", category: "plain", style: "多语种自然" },
    OmniVoiceOption { id: "longanlingxin_v3.1", name: "龙安灵心", gender: "female", category: "plain", style: "多语种温暖" },
    OmniVoiceOption { id: "longanfengyue_v3.1", name: "龙安风悦", gender: "female", category: "plain", style: "多语种清朗" },
    // 普通话男声
    OmniVoiceOption { id: "longanlang_v3.1", name: "龙安朗", gender: "male", category: "plain", style: "清爽利落" },
    OmniVoiceOption { id: "longanzhi_v3.1", name: "龙安智", gender: "male", category: "plain", style: "睿智轻熟" },
    OmniVoiceOption { id: "longsanshu_v3.1", name: "龙三叔", gender: "male", category: "plain", style: "沉稳有质感" },
    OmniVoiceOption { id: "anmingyuan_v3.1", name: "安明远", gender: "male", category: "plain", style: "清亮自然" },
    OmniVoiceOption { id: "huozhuoshi_v3.1", name: "霍拙石", gender: "male", category: "plain", style: "清亮" },
    OmniVoiceOption { id: "longanyang_v3.1", name: "龙安洋", gender: "male", category: "plain", style: "阳光大男孩" },
    OmniVoiceOption { id: "longhan_v3.1", name: "龙寒", gender: "male", category: "plain", style: "温暖深情" },
    OmniVoiceOption { id: "longzhe_v3.1", name: "龙哲", gender: "male", category: "plain", style: "憨厚暖男" },
    OmniVoiceOption { id: "xunanchuan_v3.1", name: "许南川", gender: "male", category: "plain", style: "多语种男声" },
    OmniVoiceOption { id: "andi_v3.1", name: "安迪", gender: "male", category: "plain", style: "美式口音中文" },
    // 特色与英文
    OmniVoiceOption { id: "longniuniu_v3.1", name: "龙牛牛", gender: "male", category: "character", style: "可爱童声" },
    OmniVoiceOption { id: "longpaopao_v3.1", name: "龙泡泡", gender: "female", category: "character", style: "童趣活力" },
    OmniVoiceOption { id: "emily_v3.1", name: "Emily", gender: "female", category: "foreign", style: "英式英语" },
    OmniVoiceOption { id: "luna_v3.1", name: "Luna", gender: "female", category: "foreign", style: "英式英语" },
    OmniVoiceOption { id: "eric_v3.1", name: "Eric", gender: "male", category: "foreign", style: "英式英语" },
    OmniVoiceOption { id: "luca_v3.1", name: "Luca", gender: "male", category: "foreign", style: "英式英语" },
    OmniVoiceOption { id: "abby_v3.1", name: "Abby", gender: "female", category: "foreign", style: "美式英语" },
    OmniVoiceOption { id: "ava_v3.1", name: "Ava", gender: "female", category: "foreign", style: "美式英语" },
    OmniVoiceOption { id: "david_v3.1", name: "David", gender: "male", category: "foreign", style: "美式英语" },
    OmniVoiceOption { id: "brian_v3.1", name: "Brian", gender: "male", category: "foreign", style: "美式英语" },
];

fn default_wake_words() -> Vec<String> {
    vec![
        "Beni".into(),
        "班尼".into(),
        "Hey Beni".into(),
        "Hi Beni".into(),
        "本尼".into(),
    ]
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SecretFile {
    #[serde(default)]
    provider: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    voice_architecture: Option<String>,
    #[serde(default)]
    tts_model: Option<String>,
    #[serde(default)]
    tts_voice: Option<String>,
    #[serde(default)]
    worker_provider: Option<String>,
    #[serde(default)]
    worker_model: Option<String>,
    #[serde(default)]
    worker_reasoning_effort: Option<String>,
    #[serde(default)]
    host: Option<String>,
    #[serde(default)]
    http_base_url: Option<String>,
    #[serde(default)]
    ws_base_url: Option<String>,
    #[serde(default)]
    api_key: Option<String>,
    #[serde(default)]
    voice: Option<String>,
    #[serde(default)]
    speak_to_beni: Option<bool>,
    #[serde(default)]
    speaker_volume: Option<u8>,
    #[serde(default)]
    wake_mode: Option<String>,
    #[serde(default)]
    wake_words: Option<Vec<String>>,
    #[serde(default)]
    awake_window_secs: Option<u64>,
    #[serde(default)]
    wake_reply_text: Option<String>,
    #[serde(default)]
    vad_threshold: Option<f32>,
    #[serde(default)]
    vad_silence_ms: Option<u64>,
    #[serde(default)]
    mute_while_speaking: Option<bool>,
    barge_in_mode: Option<String>,
}

#[derive(Debug, Clone)]
pub struct OmniConfig {
    pub model: String,
    pub voice_architecture: String, // "layered" | "asr_worker_tts" | "omni_direct"
    pub tts_model: String,
    pub tts_voice: String,
    pub worker_provider: String,
    pub worker_model: String,
    pub worker_reasoning_effort: String,
    pub ws_base_url: String,
    pub api_key: Option<String>,
    pub voice: String,
    pub speak_to_beni: bool,
    pub speaker_volume: u8,
    pub wake_mode: String,
    pub wake_words: Vec<String>,
    pub awake_window_secs: u64,
    pub wake_reply_text: String,
    pub vad_threshold: f32,
    pub vad_silence_ms: u64,
    pub mute_while_speaking: bool,
    pub barge_in_mode: String,
    pub secret_path: PathBuf,
}

#[derive(Debug, Clone, Serialize)]
pub struct OmniPublicStatus {
    pub configured: bool,
    pub provider: String,
    pub model: String,
    pub voice_architecture: String,
    pub tts_model: String,
    pub tts_voice: String,
    pub worker_provider: String,
    pub worker_model: String,
    pub worker_reasoning_effort: String,
    pub ws_base_url: String,
    pub voice: String,
    pub speak_to_beni: bool,
    pub speaker_volume: u8,
    pub wake_mode: String,
    pub wake_words: Vec<String>,
    pub awake_window_secs: u64,
    pub wake_reply_text: String,
    pub vad_threshold: f32,
    pub vad_silence_ms: u64,
    pub mute_while_speaking: bool,
    pub barge_in_mode: String,
    pub api_key_masked: Option<String>,
    pub secret_path: String,
    pub voices: &'static [OmniVoiceOption],
    pub tts_voices: &'static [OmniVoiceOption],
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct OmniConfigPatch {
    pub api_key: Option<String>,
    pub ws_base_url: Option<String>,
    pub model: Option<String>,
    pub voice_architecture: Option<String>,
    pub tts_model: Option<String>,
    pub tts_voice: Option<String>,
    pub worker_provider: Option<String>,
    pub worker_model: Option<String>,
    pub worker_reasoning_effort: Option<String>,
    pub voice: Option<String>,
    pub speak_to_beni: Option<bool>,
    pub speaker_volume: Option<u8>,
    pub wake_mode: Option<String>,
    pub wake_words: Option<Vec<String>>,
    pub awake_window_secs: Option<u64>,
    pub wake_reply_text: Option<String>,
    pub vad_threshold: Option<f32>,
    pub vad_silence_ms: Option<u64>,
    pub mute_while_speaking: Option<bool>,
    pub barge_in_mode: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WakeMatch {
    NoMatch,
    WakeOnly,
    WakeWithCommand(String),
}

fn is_wake_ignored_char(c: char) -> bool {
    c.is_whitespace()
        || matches!(
            c,
            ',' | '.'
                | '!'
                | '?'
                | ':'
                | ';'
                | '\''
                | '"'
                | '-'
                | '_'
                | '~'
                | '～'
                | '，'
                | '。'
                | '！'
                | '？'
                | '：'
                | '；'
                | '、'
                | '“'
                | '”'
                | '‘'
                | '’'
        )
}

/// Normalize text by stripping whitespace/punctuation and lowercasing, while tracking each normalized
/// char's end byte offset in the original string so trailing commands slice cleanly.
fn normalize_for_wake(s: &str) -> (String, Vec<usize>) {
    let mut norm = String::with_capacity(s.len());
    let mut end_offsets = Vec::with_capacity(s.len());
    for (byte_idx, ch) in s.char_indices() {
        if is_wake_ignored_char(ch) {
            continue;
        }
        let end = byte_idx + ch.len_utf8();
        for lc in ch.to_lowercase() {
            norm.push(lc);
            end_offsets.push(end);
        }
    }
    (norm, end_offsets)
}

/// Expand user-configured wake words with punctuation-free forms + common Beni ASR phonetic variants
/// (so e.g. "Hi Benn" / "嗨 班尼。" / "Hey Beni" reliably match "Hi, Beni.", "Hey Benny!", "嗨，班尼", etc.).
fn expand_wake_patterns(wake_words: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut has_beni_family = false;

    for raw in wake_words {
        let (norm, _) = normalize_for_wake(raw);
        if norm.is_empty() {
            continue;
        }
        if !out.contains(&norm) {
            out.push(norm.clone());
        }
        // Strip leading greeting from a multi-word wake phrase (e.g. "hibeni" -> also match "heybeni" / "beni")
        for g in ["hey", "hi", "hei", "hello", "ok", "okay", "嘿", "嗨", "哈喽", "喂", "你好"] {
            if let Some(rest) = norm.strip_prefix(g) {
                if rest.chars().count() >= 2 && !out.contains(&rest.to_string()) {
                    out.push(rest.to_string());
                }
            }
        }
        if ["beni", "benn", "benny", "benni", "penny", "班尼", "本尼", "巴尼", "板尼"]
            .iter()
            .any(|k| norm.contains(k))
        {
            has_beni_family = true;
        }
    }

    if has_beni_family {
        for alias in [
            "beni", "benny", "benni", "bennie", "benn", "penny", "banni",
            "heyben", "hiben", "heiben", "helloben", "okben",
            "班尼", "本尼", "巴尼", "板尼", "半尼", "搬尼",
        ] {
            if !out.iter().any(|p| p == alias) {
                out.push(alias.to_string());
            }
        }
    }
    out
}

/// Match a wake word in Chinese/English ASR output (punctuation/space-insensitive + phonetic Beni aliases)
/// and split out any immediate trailing command.
pub fn match_wake_word(transcript: &str, wake_words: &[String]) -> WakeMatch {
    let clean = transcript.trim();
    if clean.is_empty() {
        return WakeMatch::NoMatch;
    }
    let (norm, end_offsets) = normalize_for_wake(clean);
    if norm.is_empty() {
        return WakeMatch::NoMatch;
    }

    let patterns = expand_wake_patterns(wake_words);
    let mut best_orig_end: Option<usize> = None;

    for pat in &patterns {
        let Some(byte_pos) = norm.find(pat.as_str()) else {
            continue;
        };
        let char_pos = norm[..byte_pos].chars().count();
        // Allow short prefix greetings like "hey", "hi", "hello", "嘿", "嗨", "你好" (<= 8 normalized chars)
        if char_pos > 8 {
            continue;
        }
        let pat_chars = pat.chars().count();
        let norm_end_char = char_pos + pat_chars;

        // Avoid matching ASCII wake patterns inside a longer English word (e.g. "benn" inside "bennett")
        if pat.is_ascii() {
            if let Some(next_ch) = norm.chars().nth(norm_end_char) {
                if next_ch.is_ascii_alphabetic() {
                    // Exception: allow "benny" / "beni" when prefix was "benn" — actually handled by longer match,
                    // wait: what if user said "Hey Beni look" -> norm is "heybenilook" (no space!).
                    // Check original string right after the matched char for word boundary!
                    if let Some(&orig_end) = end_offsets.get(norm_end_char.saturating_sub(1)) {
                        if let Some(orig_next) = clean[orig_end..].chars().next() {
                            if orig_next.is_ascii_alphabetic() {
                                continue;
                            }
                        }
                    }
                }
            }
        }

        if let Some(&orig_end) = end_offsets.get(norm_end_char.saturating_sub(1)) {
            if best_orig_end.is_none_or(|prev| orig_end > prev) {
                best_orig_end = Some(orig_end);
            }
        }
    }

    let Some(end_idx) = best_orig_end else {
        return WakeMatch::NoMatch;
    };

    let tail = if clean.is_char_boundary(end_idx) {
        &clean[end_idx..]
    } else {
        ""
    };
    let stripped = tail
        .trim_start_matches(|c: char| {
            is_wake_ignored_char(c) || matches!(c, '呀' | '啊' | '呐' | '哦' | '呢')
        })
        .trim();

    let stripped_core = stripped
        .trim_end_matches(|c: char| {
            is_wake_ignored_char(c) || matches!(c, '呀' | '啊' | '呐' | '哦' | '呢')
        })
        .to_lowercase();

    if stripped_core.is_empty()
        || matches!(
            stripped_core.as_str(),
            "你好" | "在吗" | "在不在" | "嗨" | "哈喽" | "hello" | "hi" | "hey" | "hei"
        )
    {
        WakeMatch::WakeOnly
    } else {
        WakeMatch::WakeWithCommand(stripped.to_string())
    }
}

struct LiveSession {
    ws: WsConn,
    pending_calls: HashSet<String>,
    voice: String,
    spoken: bool,
}

struct WarmAsrConn {
    ws: WsConn,
    corpus_key: String,
    last_used: Instant,
}

struct StandbyWs {
    ws: WsConn,
    model: String,
    created_at: Instant,
}

struct HeardAudio {
    prompt_hint: String,
    pcm_16k: Vec<u8>,
    captured_at: Instant,
}

#[derive(Debug, Clone, Serialize)]
pub struct LayeredTurnResult {
    pub ack_text: String,
    pub delegated_task: Option<String>,
    pub spoke_audio: bool,
    pub front_model: String,
    pub front_voice: String,
}

pub struct OmniRealtimeManager {
    config: RwLock<OmniConfig>,
    bridge_token: String,
    live: Mutex<Option<LiveSession>>,
    asr_ws: Mutex<Option<WarmAsrConn>>,
    standby_ws: Mutex<Option<StandbyWs>>,
    wake_ack_cache: Mutex<Option<(String, String, Vec<u8>)>>,
    heard: Mutex<Option<HeardAudio>>,
    /// Pure chitchat turns only — NEVER polluted with delegated acks or `(后台执行结果)`!
    layered_history: Mutex<VecDeque<ExchangeLine>>,
    /// Concise read-only factual outcomes from recent DeepSeek worker turns (injected into system instructions).
    worker_facts: Mutex<VecDeque<String>>,
    last_native_audio_ms: AtomicU64,
    http_client: reqwest::Client,
}

impl OmniRealtimeManager {
    pub fn load(secret_path: impl AsRef<Path>) -> Arc<Self> {
        let path = secret_path.as_ref().to_path_buf();
        let file_cfg = std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str::<SecretFile>(&s).ok());

        let api_key = std::env::var("OHMYBENI_BAILIAN_API_KEY")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                file_cfg
                    .as_ref()
                    .and_then(|f| f.api_key.clone())
                    .filter(|s| !s.trim().is_empty())
            });

        let raw_endpoint = std::env::var("OHMYBENI_BAILIAN_WS_URL")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| file_cfg.as_ref().and_then(|f| f.ws_base_url.clone()))
            .or_else(|| file_cfg.as_ref().and_then(|f| f.http_base_url.clone()))
            .or_else(|| file_cfg.as_ref().and_then(|f| f.host.clone()))
            .unwrap_or_else(|| "wss://dashscope.aliyuncs.com/api-ws/v1/realtime".into());

        let model = std::env::var("OHMYBENI_BAILIAN_MODEL")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| file_cfg.as_ref().and_then(|f| f.model.clone()))
            .unwrap_or_else(|| "qwen-audio-3.1-realtime-flash".into());

        let voice_architecture = file_cfg
            .as_ref()
            .and_then(|f| f.voice_architecture.clone())
            .filter(|m| matches!(m.as_str(), "layered" | "asr_worker_tts" | "omni_direct"))
            .unwrap_or_else(|| "layered".into());

        let tts_model = file_cfg
            .as_ref()
            .and_then(|f| f.tts_model.clone())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "qwen-audio-3.1-tts-flash".into());

        let tts_voice = file_cfg
            .as_ref()
            .and_then(|f| f.tts_voice.clone())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "longanwen_v3.1".into());

        let worker_provider = file_cfg
            .as_ref()
            .and_then(|f| f.worker_provider.clone())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "deepseek-official".into());

        let worker_model = file_cfg
            .as_ref()
            .and_then(|f| f.worker_model.clone())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "deepseek-flash".into());

        let worker_reasoning_effort = file_cfg
            .as_ref()
            .and_then(|f| f.worker_reasoning_effort.clone())
            .filter(|e| matches!(e.as_str(), "off" | "low" | "high" | "max"))
            .unwrap_or_else(|| "off".into());

        let voice = std::env::var("OHMYBENI_BAILIAN_VOICE")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| file_cfg.as_ref().and_then(|f| f.voice.clone()))
            .unwrap_or_else(|| "Serena".into());

        let speak_to_beni = file_cfg
            .as_ref()
            .and_then(|f| f.speak_to_beni)
            .unwrap_or(true);
        let wake_mode = file_cfg
            .as_ref()
            .and_then(|f| f.wake_mode.clone())
            .filter(|m| matches!(m.as_str(), "wake_word" | "continuous" | "manual"))
            .unwrap_or_else(|| "wake_word".into());
        let wake_words = file_cfg
            .as_ref()
            .and_then(|f| f.wake_words.clone())
            .filter(|v| !v.is_empty())
            .unwrap_or_else(default_wake_words);
        let awake_window_secs = file_cfg
            .as_ref()
            .and_then(|f| f.awake_window_secs)
            .unwrap_or(15)
            .clamp(5, 120);
        // Default empty ("") -> instant 15ms onboard happy chime + cyan LED + nod (zero mic blackout!).
        let wake_reply_text = file_cfg
            .as_ref()
            .and_then(|f| f.wake_reply_text.clone())
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        let vad_threshold = file_cfg
            .as_ref()
            .and_then(|f| f.vad_threshold)
            .unwrap_or(0.012)
            .clamp(0.004, 0.15);
        let vad_silence_ms = file_cfg
            .as_ref()
            .and_then(|f| f.vad_silence_ms)
            .unwrap_or(500)
            .clamp(250, 3000);
        let mute_while_speaking = file_cfg
            .as_ref()
            .and_then(|f| f.mute_while_speaking)
            .unwrap_or(true);
        let speaker_volume = file_cfg
            .as_ref()
            .and_then(|f| f.speaker_volume)
            .unwrap_or(100)
            .min(150);

        let ws_base_url = normalize_realtime_ws_base(&raw_endpoint);
        let configured = api_key.is_some();
        if configured {
            info!(
                model = %model,
                voice = %voice,
                speaker_volume,
                endpoint = %ws_base_url,
                "Loaded Bailian Qwen Realtime Omni configuration"
            );
        }

        let mgr = Arc::new(Self {
            config: RwLock::new(OmniConfig {
                model,
                voice_architecture,
                tts_model,
                tts_voice,
                worker_provider,
                worker_model,
                worker_reasoning_effort,
                ws_base_url,
                api_key,
                voice,
                speak_to_beni,
                speaker_volume,
                wake_mode,
                wake_words,
                awake_window_secs,
                wake_reply_text,
                vad_threshold,
                vad_silence_ms,
                mute_while_speaking,
                barge_in_mode: file_cfg
                    .as_ref()
                    .and_then(|f| f.barge_in_mode.clone())
                    .filter(|m| matches!(m.as_str(), "on" | "off" | "shadow"))
                    .unwrap_or_else(|| "on".into()),
                secret_path: path,
            }),
            bridge_token: format!("omni-{}", uuid::Uuid::new_v4().simple()),
            live: Mutex::new(None),
            asr_ws: Mutex::new(None),
            standby_ws: Mutex::new(None),
            wake_ack_cache: Mutex::new(None),
            heard: Mutex::new(None),
            layered_history: Mutex::new(VecDeque::with_capacity(16)),
            worker_facts: Mutex::new(VecDeque::with_capacity(4)),
            last_native_audio_ms: AtomicU64::new(0),
            http_client: reqwest::Client::builder()
                .timeout(Duration::from_secs(20))
                .build()
                .unwrap_or_else(|_| reqwest::Client::new()),
        });
        if configured {
            mgr.spawn_prewarm();
        }
        mgr
    }

    pub async fn snapshot_config(&self) -> OmniConfig {
        self.config.read().await.clone()
    }

    pub fn bridge_token(&self) -> &str {
        &self.bridge_token
    }

    pub async fn is_configured(&self) -> bool {
        self.config
            .read()
            .await
            .api_key
            .as_deref()
            .is_some_and(|k| !k.trim().is_empty())
    }

    pub async fn public_status(&self) -> OmniPublicStatus {
        let cfg = self.config.read().await;
        OmniPublicStatus {
            configured: cfg.api_key.as_deref().is_some_and(|k| !k.trim().is_empty()),
            provider: "ohmybeni-omni".into(),
            model: cfg.model.clone(),
            voice_architecture: cfg.voice_architecture.clone(),
            tts_model: cfg.tts_model.clone(),
            tts_voice: cfg.tts_voice.clone(),
            worker_provider: cfg.worker_provider.clone(),
            worker_model: cfg.worker_model.clone(),
            worker_reasoning_effort: cfg.worker_reasoning_effort.clone(),
            ws_base_url: cfg.ws_base_url.clone(),
            voice: cfg.voice.clone(),
            speak_to_beni: cfg.speak_to_beni,
            speaker_volume: cfg.speaker_volume,
            wake_mode: cfg.wake_mode.clone(),
            wake_words: cfg.wake_words.clone(),
            awake_window_secs: cfg.awake_window_secs,
            wake_reply_text: cfg.wake_reply_text.clone(),
            vad_threshold: cfg.vad_threshold,
            vad_silence_ms: cfg.vad_silence_ms,
            mute_while_speaking: cfg.mute_while_speaking,
            barge_in_mode: cfg.barge_in_mode.clone(),
            api_key_masked: cfg.api_key.as_deref().map(mask_key),
            secret_path: cfg.secret_path.display().to_string(),
            voices: OMNI_VOICES,
            tts_voices: AUDIO31_VOICES,
        }
    }

    pub async fn update_config(&self, patch: OmniConfigPatch) -> Result<OmniPublicStatus> {
        if patch
            .barge_in_mode
            .as_deref()
            .is_some_and(|m| !matches!(m, "on" | "shadow" | "off"))
        {
            anyhow::bail!("Unknown barge_in_mode");
        }
        let should_reset_caches = patch.api_key.is_some()
            || patch.ws_base_url.is_some()
            || patch.model.is_some()
            || patch.voice_architecture.is_some()
            || patch.tts_model.is_some()
            || patch.tts_voice.is_some()
            || patch.voice.is_some()
            || patch.wake_words.is_some()
            || patch.wake_reply_text.is_some();
        let mut cfg = self.config.write().await;
        if let Some(k) = patch.api_key {
            let trimmed = k.trim().to_string();
            if !trimmed.is_empty() {
                cfg.api_key = Some(trimmed);
            }
        }
        if let Some(ep) = patch.ws_base_url {
            let trimmed = ep.trim();
            if !trimmed.is_empty() {
                cfg.ws_base_url = normalize_realtime_ws_base(trimmed);
            }
        }
        if let Some(m) = patch.model {
            let trimmed = m.trim();
            if !trimmed.is_empty() {
                cfg.model = trimmed.to_string();
            }
        }
        if let Some(arch) = patch.voice_architecture {
            if matches!(arch.as_str(), "layered" | "asr_worker_tts" | "omni_direct") {
                cfg.voice_architecture = arch;
            }
        }
        if let Some(tm) = patch.tts_model {
            let trimmed = tm.trim();
            if !trimmed.is_empty() {
                cfg.tts_model = trimmed.to_string();
            }
        }
        if let Some(tv) = patch.tts_voice {
            let trimmed = tv.trim();
            if !trimmed.is_empty() {
                cfg.tts_voice = trimmed.to_string();
            }
        }
        if let Some(wp) = patch.worker_provider {
            let trimmed = wp.trim();
            if !trimmed.is_empty() {
                cfg.worker_provider = trimmed.to_string();
            }
        }
        if let Some(wm) = patch.worker_model {
            let trimmed = wm.trim();
            if !trimmed.is_empty() {
                cfg.worker_model = trimmed.to_string();
            }
        }
        if let Some(re) = patch.worker_reasoning_effort {
            if matches!(re.as_str(), "off" | "low" | "high" | "max") {
                cfg.worker_reasoning_effort = re;
            }
        }
        if let Some(v) = patch.voice {
            let trimmed = v.trim();
            if !trimmed.is_empty() {
                cfg.voice = trimmed.to_string();
            }
        }
        if let Some(sp) = patch.speak_to_beni {
            cfg.speak_to_beni = sp;
        }
        if let Some(vol) = patch.speaker_volume {
            cfg.speaker_volume = vol.min(150);
        }
        if let Some(wm) = patch.wake_mode {
            if matches!(wm.as_str(), "wake_word" | "continuous" | "manual") {
                cfg.wake_mode = wm;
            }
        }
        if let Some(ww) = patch.wake_words {
            let cleaned: Vec<String> = ww
                .into_iter()
                .map(|s| {
                    s.trim()
                        .trim_matches(|c: char| is_wake_ignored_char(c))
                        .to_string()
                })
                .filter(|s| !s.is_empty())
                .collect();
            if !cleaned.is_empty() {
                cfg.wake_words = cleaned;
            }
        }
        if let Some(secs) = patch.awake_window_secs {
            cfg.awake_window_secs = secs.clamp(5, 120);
        }
        if let Some(reply) = patch.wake_reply_text {
            cfg.wake_reply_text = reply.trim().to_string();
        }
        if let Some(th) = patch.vad_threshold {
            cfg.vad_threshold = th.clamp(0.004, 0.15);
        }
        if let Some(sil) = patch.vad_silence_ms {
            cfg.vad_silence_ms = sil.clamp(250, 3000);
        }
        if let Some(mode) = patch.barge_in_mode {
            cfg.barge_in_mode = mode;
        }
        if let Some(mws) = patch.mute_while_speaking {
            cfg.mute_while_speaking = mws;
        }

        // Persist with strict 0600 permissions inside gitignored secrets/
        if let Some(parent) = cfg.secret_path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        let body = serde_json::to_string_pretty(&json!({
            "provider": "bailian-realtime",
            "model": cfg.model,
            "voice_architecture": cfg.voice_architecture,
            "tts_model": cfg.tts_model,
            "tts_voice": cfg.tts_voice,
            "worker_provider": cfg.worker_provider,
            "worker_model": cfg.worker_model,
            "worker_reasoning_effort": cfg.worker_reasoning_effort,
            "ws_base_url": cfg.ws_base_url,
            "voice": cfg.voice,
            "speak_to_beni": cfg.speak_to_beni,
            "speaker_volume": cfg.speaker_volume,
            "wake_mode": cfg.wake_mode,
            "wake_words": cfg.wake_words,
            "awake_window_secs": cfg.awake_window_secs,
            "wake_reply_text": cfg.wake_reply_text,
            "vad_threshold": cfg.vad_threshold,
            "vad_silence_ms": cfg.vad_silence_ms,
            "barge_in_mode":cfg.barge_in_mode,
            "mute_while_speaking": cfg.mute_while_speaking,
            "api_key": cfg.api_key,
        }))?;
        tokio::fs::write(&cfg.secret_path, body).await?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&cfg.secret_path, std::fs::Permissions::from_mode(0o600));
        }
        drop(cfg);

        // Reset cached sockets & wake-ack PCM only when endpoint/model/voice/wake settings changed
        if should_reset_caches {
            self.clear_live().await;
            if let Some(mut old_asr) = self.asr_ws.lock().await.take() {
                let _ = old_asr.ws.close(None).await;
            }
            if let Some(mut old_sb) = self.standby_ws.lock().await.take() {
                let _ = old_sb.ws.close(None).await;
            }
            *self.wake_ack_cache.lock().await = None;
        }
        Ok(self.public_status().await)
    }

    /// Resolve which voice parameter matches a given Realtime model (`_v3.1` voices for Qwen Audio 3.1,
    /// Omni voice IDs for Qwen3.8 Omni Realtime).
    fn resolve_realtime_voice(cfg: &OmniConfig, target_model: &str) -> String {
        if is_audio31_model(target_model) {
            cfg.tts_voice.clone()
        } else {
            cfg.voice.clone()
        }
    }

    pub fn note_native_audio_frame(&self) {
        let now = chrono::Utc::now().timestamp_millis() as u64;
        self.last_native_audio_ms.store(now, Ordering::Relaxed);
    }

    pub fn native_audio_active_within(&self, window_ms: u64) -> bool {
        let last = self.last_native_audio_ms.load(Ordering::Relaxed);
        if last == 0 {
            return false;
        }
        let now = chrono::Utc::now().timestamp_millis() as u64;
        now.saturating_sub(last) <= window_ms
    }

    /// Record DeepSeek worker agent's final summary into read-only background facts (NEVER as
    /// an assistant chat message in `layered_history`, which would poison the small Realtime model
    /// into mimicking "(后台执行结果) ..." and skipping `delegate_to_worker`!).
    pub async fn note_worker_result(&self, text: &str) {
        let clean = text.trim();
        if clean.is_empty() {
            return;
        }
        let compact: String = clean.chars().take(180).collect();
        let mut facts = self.worker_facts.lock().await;
        facts.push_back(compact);
        while facts.len() > 3 {
            facts.pop_front();
        }
    }

    /// Return cached 24 kHz PCM bytes for the configured short wake reply (e.g. "在"), synthesizing
    /// once per `(voice, text)` so subsequent wakes play in < 15 ms with zero cloud wait!
    pub async fn cached_wake_ack_pcm24k(&self, text: &str) -> Result<Vec<u8>> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Ok(Vec::new());
        }
        let cfg = self.config.read().await.clone();
        let active_voice = if cfg.voice_architecture == "asr_worker_tts" || is_audio31_model(&cfg.model) {
            cfg.tts_voice.clone()
        } else {
            cfg.voice.clone()
        };
        {
            let guard = self.wake_ack_cache.lock().await;
            if let Some((ref v, ref t, ref pcm)) = *guard {
                if v == &active_voice && t == trimmed && !pcm.is_empty() {
                    return Ok(pcm.clone());
                }
            }
        }
        let (pcm, _) = self.synthesize_best_pcm24k(trimmed, Some(&active_voice)).await?;
        if !pcm.is_empty() {
            *self.wake_ack_cache.lock().await = Some((active_voice, trimmed.to_string(), pcm.clone()));
        }
        Ok(pcm)
    }

    /// Background pre-warmer: keeps one fresh TLS+WebSocket handshake ready past `session.created`
    /// and pre-caches `wake_reply_text` PCM if configured so wake + replies feel instantaneous!
    pub fn spawn_prewarm(self: &Arc<Self>) {
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let mgr = self.clone();
        tokio::spawn(async move {
            let cfg = mgr.config.read().await.clone();
            let Some(api_key) = cfg.api_key.filter(|k| !k.trim().is_empty()) else {
                return;
            };
            if !cfg.wake_reply_text.trim().is_empty() {
                let mgr_ack = mgr.clone();
                let reply_txt = cfg.wake_reply_text.clone();
                tokio::spawn(async move {
                    let _ = mgr_ack.cached_wake_ack_pcm24k(&reply_txt).await;
                });
            }
            if cfg.voice_architecture == "asr_worker_tts" {
                return;
            }
            {
                let guard = mgr.standby_ws.lock().await;
                if guard.as_ref().is_some_and(|s| s.model == cfg.model && s.created_at.elapsed().as_secs() < 35) {
                    return;
                }
            }
            if let Ok(mut ws) = open_ws(&cfg.ws_base_url, &cfg.model, &api_key).await {
                if wait_for_event(&mut ws, "session.created").await.is_ok() {
                    let mut guard = mgr.standby_ws.lock().await;
                    if let Some(mut stale) = guard.replace(StandbyWs {
                        ws,
                        model: cfg.model.clone(),
                        created_at: Instant::now(),
                    }) {
                        let _ = stale.ws.close(None).await;
                    }
                } else {
                    let _ = ws.close(None).await;
                }
            }
        });
    }

    /// Attach a 16 kHz mono s16le PCM user recording so the next Omni turn hears the user directly.
    pub async fn set_heard_audio(&self, prompt_hint: String, pcm_16k: Vec<u8>) {
        *self.heard.lock().await = Some(HeardAudio {
            prompt_hint,
            pcm_16k,
            captured_at: Instant::now(),
        });
    }

    pub async fn clear_live(&self) {
        if let Some(mut live) = self.live.lock().await.take() {
            let _ = live.ws.close(None).await;
        }
    }

    /// Synthesize text via Bailian SOTA HTTP TTS (`qwen-audio-3.1-tts-flash`, matching VibeWand's
    /// `QwenSpeechSynthesis.swift`), returning 24 kHz mono s16le PCM in ~600 ms.
    pub async fn tts_31_pcm24k(
        &self,
        text: &str,
        voice_override: Option<&str>,
    ) -> Result<(Vec<u8>, String)> {
        let clean = strip_markdown_for_tts(text);
        if clean.is_empty() {
            return Ok((Vec::new(), String::new()));
        }
        let cfg = self.config.read().await.clone();
        let Some(api_key) = cfg.api_key.filter(|k| !k.trim().is_empty()) else {
            bail!("Bailian Realtime API key not configured");
        };
        let voice = voice_override
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&cfg.tts_voice)
            .to_string();
        let endpoint = tts_31_http_url(&cfg.ws_base_url)?;
        let resp = self
            .http_client
            .post(&endpoint)
            .bearer_auth(&api_key)
            .json(&json!({
                "model": cfg.tts_model,
                "input": {
                    "text": clean,
                    "voice": voice,
                    "format": "pcm",
                    "sample_rate": 24000
                }
            }))
            .send()
            .await
            .context("qwen-audio-3.1-tts-flash HTTP request failed")?
            .error_for_status()
            .context("qwen-audio-3.1-tts-flash HTTP error status")?;
        let val: Value = resp.json().await?;
        let raw_url = val
            .pointer("/output/audio/url")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("qwen-audio-3.1-tts-flash response missing output.audio.url: {val}"))?;
        let secure_url = if let Some(rest) = raw_url.strip_prefix("http://") {
            format!("https://{rest}")
        } else {
            raw_url.to_string()
        };
        let pcm = self
            .http_client
            .get(&secure_url)
            .send()
            .await
            .context("Failed to fetch synthesized PCM audio")?
            .error_for_status()?
            .bytes()
            .await?
            .to_vec();
        Ok((pcm, format!("{}({})", cfg.tts_model, voice)))
    }

    /// Synthesize text in the best matching voice for the active architecture & model:
    /// - Uses `qwen-audio-3.1-tts-flash` (~630ms HTTP) for `_v3.1` voices, 3.1 models, or `asr_worker_tts`
    /// - Uses `qwen3.8-omni-flash-realtime` for Omni voices (`Serena`, `Maia`, etc.)
    pub async fn synthesize_best_pcm24k(
        &self,
        text: &str,
        voice_override: Option<&str>,
    ) -> Result<(Vec<u8>, String)> {
        let cfg = self.config.read().await.clone();
        let explicit = voice_override.map(str::trim).filter(|s| !s.is_empty());
        let use_31 = match explicit {
            Some(v) => is_audio31_voice(v),
            None => cfg.voice_architecture == "asr_worker_tts" || is_audio31_model(&cfg.model),
        };
        if use_31 {
            let target_voice = explicit.unwrap_or(&cfg.tts_voice);
            match self.tts_31_pcm24k(text, Some(target_voice)).await {
                Ok(res) if res.0.len() >= 2 => Ok(res),
                Err(e) => {
                    warn!("qwen-audio-3.1-tts-flash failed ({e:#}), falling back to Realtime say_pcm24k");
                    self.say_pcm24k_with_voice(text, Some(&cfg.voice)).await
                }
                Ok(_) => self.say_pcm24k_with_voice(text, Some(&cfg.voice)).await,
            }
        } else {
            let target_voice = explicit.unwrap_or(&cfg.voice);
            self.say_pcm24k_with_voice(text, Some(target_voice)).await
        }
    }

    /// Synthesize a specific line in the active voice (`24 kHz mono s16le PCM`) for `beni_say` / Dashboard TTS.
    pub async fn say_pcm24k(&self, text: &str) -> Result<(Vec<u8>, String)> {
        self.synthesize_best_pcm24k(text, None).await
    }

    /// Layered Dual-Brain Front-End Turn (`voice_architecture == "layered"`):
    /// - Real-time voice model (`qwen-audio-3.1-realtime-flash` or `qwen3.8-omni-flash-realtime`)
    ///   hears the human's actual 16 kHz recording directly and speaks a natural, low-latency reply.
    /// - For pure chitchat, replies directly in < 1 s with zero worker latency.
    /// - For any robot action, vision, tracking, time, or web task, SIMULTANEOUSLY speaks a brief
    ///   confirmation aloud AND invokes `on_delegate(task)` IMMEDIATELY so `DeepSeek-V4.1-Flash`
    ///   executes the real multi-step work in DSH right away!
    pub async fn run_layered_front_turn<F>(
        self: &Arc<Self>,
        core: Arc<BeniCore>,
        user_text: &str,
        user_pcm16k: Option<Vec<u8>>,
        on_delegate: F,
    ) -> Result<LayeredTurnResult>
    where
        F: FnOnce(String) + Send + 'static,
    {
        let cfg = self.config.read().await.clone();
        let Some(api_key) = cfg.api_key.clone().filter(|k| !k.trim().is_empty()) else {
            bail!("Bailian Realtime API key not configured");
        };
        let front_model = cfg.model.clone();
        let front_voice = Self::resolve_realtime_voice(&cfg, &front_model);

        let body_st = core.body_state().await;
        let is_paused = body_st.mode == BodyMode::Paused;
        let companion_on = core.config.read().await.companion_mode;
        let is_locked = body_st.digest.get("is_locked").and_then(Value::as_i64).unwrap_or(1);
        let soc = body_st
            .digest
            .get("battery_soc")
            .and_then(Value::as_i64)
            .map(|v| format!("{v}%"))
            .unwrap_or_else(|| "未知".into());
        let posture = if is_locked == 0 { "站立中" } else { "趴着/待机(可站起)" };

        let recent_facts: Vec<String> = {
            let guard = self.worker_facts.lock().await;
            guard.iter().cloned().collect()
        };
        let facts_block = if recent_facts.is_empty() {
            String::new()
        } else {
            format!(
                "\n【后台近期已知的环境与状态参考（只读背景，严禁前台模仿格式或替后台宣称动作已完成）】\n- {}\n",
                recent_facts.join("\n- ")
            )
        };

        let instructions = format!(
            "你是机器人班尼（Beni）的纯语音前台，**你没有任何电机、轮子、云台、灯环或摄像头控制权**。\n\
             当前真实硬件状态：mode={:?}, paused={is_paused}, 姿态={posture}, 电量={soc}, companion_mode={companion_on}。{facts_block}\n\
             【核心分工规则（必须严格遵守）】\n\
             1. 语气温和自然、像日常聊天一样表达精炼，严禁浮夸撒娇或多余感叹词（不用「哎呀」「好嘞」「哇」）。\n\
             2. 纯打招呼、闲聊、安慰聊天：直接用 1～2 句自然完整的口语回答（约 15～40 字，信息简洁但不敷衍，不要生硬地只回三四个字，也不要长篇大论），不调用工具。\n\
             3. 凡涉及任何实际动作、移动、位置变更或查询——包括往前/往后/往某处去、左转/右转/转圈/转身、站立/趴下/坐下/蹲低/跳、点头/摇头/云台转动、开关灯、看摄像头画面、视觉追踪/跟随、拍照、查时间、查电量、调音量或音色、联网搜索——**必须立刻调用 `delegate_to_worker` 工具**把完整任务交给后台执行大脑（DeepSeek-V4.1-Flash）！\n\
             4. 调用 `delegate_to_worker` 时，语音说一句简短自然的收到确认（6～14 字，例如「好的，我转过去看看。」「收到，我来帮你查一下。」），不要提前播报未执行的结果。\n\
             5. **绝对禁止**：严禁编造或宣称「我已经转好了」「我已经走到……」「我看到……」，严禁输出「(后台执行结果)」字样！你无法自己执行动作，必须等后台 DeepSeek 执行完后再播报真实结果。",
            body_st.mode,
        );

        let tools = json!([{
            "type": "function",
            "name": "delegate_to_worker",
            "description": "将需要执行的机器人动作（站立、趴下、行走、转圈、云台、眼灯、表情、模式切换、追踪跟随）、摄像头视觉查看、查询当前时间/遥测/里程计、更换音色或联网搜索等任务，交给后台 DeepSeek-V4.1-Flash 执行大脑立即执行。",
            "parameters": {
                "type": "object",
                "properties": {
                    "task": {
                        "type": "string",
                        "description": "清晰、完整的执行指令（保留用户的全部要求与细节）。"
                    }
                },
                "required": ["task"]
            }
        }]);

        let session_obj = json!({
            "modalities": if cfg.speak_to_beni && !is_paused { json!(["text", "audio"]) } else { json!(["text"]) },
            "turn_detection": null,
            "voice": front_voice,
            "instructions": instructions,
            "tools": tools,
        });

        // Pop pre-warmed standby WS if matching model, otherwise open fresh
        let mut ws = {
            let cached = {
                let mut guard = self.standby_ws.lock().await;
                match guard.take() {
                    Some(s) if s.model == front_model && s.created_at.elapsed().as_secs() < 45 => Some(s.ws),
                    Some(mut stale) => {
                        let _ = stale.ws.close(None).await;
                        None
                    }
                    None => None,
                }
            };
            self.spawn_prewarm();

            let mut ready = None;
            if let Some(mut warm) = cached {
                if send_ws_json(&mut warm, &json!({ "type": "session.update", "session": session_obj })).await.is_ok()
                    && wait_for_event(&mut warm, "session.updated").await.is_ok()
                {
                    ready = Some(warm);
                } else {
                    let _ = warm.close(None).await;
                }
            }
            match ready {
                Some(w) => w,
                None => {
                    let mut fresh = open_ws(&cfg.ws_base_url, &front_model, &api_key).await?;
                    wait_for_event(&mut fresh, "session.created").await?;
                    send_ws_json(&mut fresh, &json!({ "type": "session.update", "session": session_obj })).await?;
                    wait_for_event(&mut fresh, "session.updated").await?;
                    fresh
                }
            }
        };

        // Replay compact recent conversation history
        let history_snapshot: Vec<(bool, String)> = {
            let guard = self.layered_history.lock().await;
            guard.iter().map(|l| (l.from_model, l.text.clone())).collect()
        };
        let assistant_type = if is_audio31_model(&front_model) { "output_text" } else { "text" };
        for (from_model, text) in history_snapshot {
            send_ws_json(
                &mut ws,
                &json!({
                    "type": "conversation.item.create",
                    "item": {
                        "type": "message",
                        "role": if from_model { "assistant" } else { "user" },
                        "content": [{
                            "type": if from_model { assistant_type } else { "input_text" },
                            "text": text,
                        }]
                    }
                }),
            )
            .await?;
        }

        // Send user's actual audio (if available) + ASR text so front-end hears true tone & words
        if let Some(pcm) = user_pcm16k.as_deref().filter(|p| p.len() >= 1600) {
            send_images_to_realtime(&mut ws, &[], Some(pcm)).await?;
        }
        send_ws_json(
            &mut ws,
            &json!({
                "type": "conversation.item.create",
                "item": {
                    "type": "message",
                    "role": "user",
                    "content": [{ "type": "input_text", "text": user_text }]
                }
            }),
        )
        .await?;
        send_ws_json(&mut ws, &json!({ "type": "response.create" })).await?;

        let mut ack_text = String::new();
        let mut delegated_task: Option<String> = None;
        let mut on_delegate_opt = Some(on_delegate);
        let mut audio_player: Option<RealtimePcmStreamHandle> = None;
        let mut got_audio = false;
        let mut prev_led: Option<String> = None;
        let want_speak = cfg.speak_to_beni && !is_paused;

        loop {
            let msg = recv_ws_json(&mut ws, Duration::from_secs(20)).await?;
            match msg.get("type").and_then(Value::as_str).unwrap_or("") {
                "response.audio_transcript.delta"
                | "response.text.delta"
                | "response.output_audio_transcript.delta"
                | "response.output_text.delta" => {
                    if let Some(d) = msg.get("delta").and_then(Value::as_str) {
                        ack_text.push_str(d);
                    }
                }
                "response.audio.delta" | "response.output_audio.delta" => {
                    if want_speak {
                        if let Some(b64) = msg.get("delta").and_then(Value::as_str) {
                            if let Ok(pcm_bytes) = base64::engine::general_purpose::STANDARD.decode(b64) {
                                if !pcm_bytes.is_empty() {
                                    if audio_player.is_none() {
                                        if let Some(sess) = core.current_session().await {
                                            let cur_led = core.body_state().await
                                                .digest
                                                .get("led_preset")
                                                .and_then(Value::as_str)
                                                .unwrap_or("idle_breath")
                                                .to_string();
                                            prev_led = Some(cur_led);
                                            core.set_led_preset("speaking_wave").await;
                                            audio_player = Some(
                                                core.audio.start_realtime_pcm24k_playback(
                                                    sess,
                                                    format!("{front_model}({front_voice})"),
                                                ),
                                            );
                                        }
                                    }
                                    if let Some(ref player) = audio_player {
                                        got_audio = true;
                                        let _ = player.tx.send(pcm_bytes);
                                    }
                                }
                            }
                        }
                    }
                }
                "response.function_call_arguments.done" => {
                    let name = msg.get("name").and_then(Value::as_str).unwrap_or("");
                    if name == "delegate_to_worker" {
                        let raw_args = msg.get("arguments").and_then(Value::as_str).unwrap_or("{}");
                        let parsed_task = serde_json::from_str::<Value>(raw_args)
                            .ok()
                            .and_then(|v| v.get("task").and_then(Value::as_str).map(str::to_string))
                            .filter(|s| !s.trim().is_empty())
                            .unwrap_or_else(|| user_text.to_string());
                        delegated_task = Some(parsed_task.clone());
                        // Dispatch to DeepSeek-V4.1-Flash IMMEDIATELY while Beni is still speaking the ack!
                        if let Some(cb) = on_delegate_opt.take() {
                            cb(parsed_task);
                        }
                    }
                }
                "response.done" => break,
                "error" => {
                    let _ = ws.close(None).await;
                    bail!("Layered front-end Realtime error: {}", summarize_provider_error(&msg));
                }
                _ => {}
            }
        }
        let _ = ws.close(None).await;

        let clean_ack = ack_text.trim().to_string();

        // Deterministic safety net: if the user gave an obvious robot movement/posture/vision/query
        // command (or the front-end tried to hallucinate a completed action without calling the tool),
        // FORCE dispatch to DeepSeek-V4.1-Flash so physical commands are NEVER silently swallowed!
        if delegated_task.is_none()
            && (needs_worker_delegation(user_text)
                || looks_like_hallucinated_worker_reply(&clean_ack))
        {
            let fallback_task = user_text.trim().to_string();
            if !fallback_task.is_empty() {
                warn!(
                    user_text = %user_text,
                    ack = %clean_ack,
                    "Layered front-end omitted delegate_to_worker on action/query command; forcing DeepSeek worker dispatch"
                );
                delegated_task = Some(fallback_task.clone());
                if let Some(cb) = on_delegate_opt.take() {
                    cb(fallback_task);
                }
            }
        }

        if let Some(player) = audio_player.take() {
            drop(player.tx);
            let core_led = core.clone();
            let text_done = clean_ack.clone();
            let had_delegate = delegated_task.is_some();
            tokio::spawn(async move {
                let _ = player.done.await;
                if had_delegate {
                    // Show amber thinking ring while DeepSeek-V4.1-Flash finishes background work
                    core_led.set_led_preset("thinking_amber").await;
                } else if let Some(prev) = prev_led {
                    if core_led.body_state().await
                        .digest
                        .get("led_preset")
                        .and_then(Value::as_str)
                        == Some("speaking_wave")
                    {
                        core_led
                            .set_led_preset(if prev == "alert_red" { "idle_breath" } else { &prev })
                            .await;
                    }
                }
                if !text_done.is_empty() {
                    core_led.audio.note_stream_transcript(&text_done).await;
                }
            });
        }
        if got_audio && !clean_ack.is_empty() {
            core.record_agent_spoken(&clean_ack).await;
        }

        // Only store pure chitchat turns in `layered_history` so delegated ack/result pairs NEVER
        // create an in-context pattern that causes the front-end to mimic worker completion text!
        if delegated_task.is_none() {
            let mut hist = self.layered_history.lock().await;
            hist.push_back(ExchangeLine {
                from_model: false,
                text: user_text.to_string(),
            });
            if !clean_ack.is_empty() {
                hist.push_back(ExchangeLine {
                    from_model: true,
                    text: clean_ack.clone(),
                });
            }
            while hist.len() > 10 {
                hist.pop_front();
            }
        }

        info!(
            front_model = %front_model,
            front_voice = %front_voice,
            ack = %clean_ack,
            delegated = ?delegated_task,
            "Layered voice front-end completed turn"
        );

        Ok(LayeredTurnResult {
            ack_text: clean_ack,
            delegated_task,
            spoke_audio: got_audio,
            front_model,
            front_voice,
        })
    }

    pub async fn say_pcm24k_with_voice(
        &self,
        text: &str,
        voice_override: Option<&str>,
    ) -> Result<(Vec<u8>, String)> {
        let cfg = self.config.read().await.clone();
        let Some(api_key) = cfg.api_key.filter(|k| !k.trim().is_empty()) else {
            bail!("Bailian Realtime API key not configured");
        };
        let voice = voice_override
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&cfg.voice)
            .to_string();
        if is_audio31_voice(&voice) {
            return self.tts_31_pcm24k(text, Some(&voice)).await;
        }
        let target_model = if is_audio31_model(&cfg.model) {
            "qwen3.8-omni-flash-realtime"
        } else {
            cfg.model.as_str()
        };
        let mut ws = open_ws(&cfg.ws_base_url, target_model, &api_key).await?;
        wait_for_event(&mut ws, "session.created").await?;

        let mut session = json!({
            "modalities": ["text", "audio"],
            "turn_detection": null,
            "instructions": "",
            "tools": [],
        });
        if !voice.is_empty() {
            session["voice"] = json!(voice);
        }
        send_ws_json(&mut ws, &json!({ "type": "session.update", "session": session })).await?;
        wait_for_event(&mut ws, "session.updated").await?;

        let prompt = format!("请说下面引号里的话（只说这句话，原样，不加别的）：\n「{}」", text.trim());
        send_ws_json(
            &mut ws,
            &json!({
                "type": "conversation.item.create",
                "item": {
                    "type": "message",
                    "role": "user",
                    "content": [{ "type": "input_text", "text": prompt }]
                }
            }),
        )
        .await?;
        send_ws_json(&mut ws, &json!({ "type": "response.create" })).await?;

        let mut pcm = Vec::new();
        loop {
            let msg = recv_ws_json(&mut ws, Duration::from_secs(25)).await?;
            match msg.get("type").and_then(Value::as_str).unwrap_or("") {
                "response.audio.delta" | "response.output_audio.delta" => {
                    if let Some(b64) = msg.get("delta").and_then(Value::as_str) {
                        if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(b64) {
                            pcm.extend_from_slice(&bytes);
                        }
                    }
                }
                "response.done" => break,
                "error" => {
                    let _ = ws.close(None).await;
                    bail!("Qwen Realtime say error: {}", summarize_provider_error(&msg));
                }
                _ => {}
            }
        }
        let _ = ws.close(None).await;
        Ok((pcm, format!("{}({})", cfg.model, voice)))
    }

    /// Transcribe 16 kHz mono s16le PCM using `qwen3-asr-flash-realtime` in VibeWand's fast
    /// `listening = true` mode (NO `response.create` LLM turn!), biased by `corpus.text` hotwords,
    /// soft room-distance PCM gain normalization, and a warm reusable ASR WebSocket!
    pub async fn transcribe_pcm16k(&self, pcm_16k: &[u8]) -> Result<String> {
        if pcm_16k.len() < 1600 {
            bail!("录音太短，请至少说话 0.2 秒");
        }
        let cfg = self.config.read().await.clone();
        let Some(api_key) = cfg.api_key.filter(|k| !k.trim().is_empty()) else {
            bail!("Bailian Realtime API key not configured");
        };

        let normalized = normalize_pcm16k_for_asr(pcm_16k);
        let corpus_text = build_asr_corpus(&cfg.wake_words);

        // Attempt warm ASR socket first (saves ~450-600ms TLS+WS handshake), transparently
        // falling back once to a brand-new connection if the cached socket expired or closed.
        for attempt in 0..2 {
            let mut ws_opt = if attempt == 0 {
                let mut guard = self.asr_ws.lock().await;
                match guard.take() {
                    Some(c) if c.corpus_key == corpus_text && c.last_used.elapsed().as_secs() < 50 => {
                        Some((c.ws, true))
                    }
                    Some(mut stale) => {
                        let _ = stale.ws.close(None).await;
                        None
                    }
                    None => None,
                }
            } else {
                None
            };

            let (mut ws, reused) = match ws_opt.take() {
                Some(pair) => pair,
                None => {
                    // Always host `qwen3-asr-flash-realtime` + `corpus.text` on `qwen3.8-omni-flash-realtime`
                    // (proven ~300ms warm ASR regardless of which model is picked for speaking).
                    let mut fresh = open_ws(&cfg.ws_base_url, "qwen3.8-omni-flash-realtime", &api_key).await?;
                    wait_for_event(&mut fresh, "session.created").await?;
                    send_ws_json(
                        &mut fresh,
                        &json!({
                            "type": "session.update",
                            "session": {
                                "modalities": ["text"],
                                "turn_detection": null,
                                "instructions": "",
                                "input_audio_transcription": {
                                    "model": "qwen3-asr-flash-realtime",
                                    "corpus": { "text": corpus_text }
                                },
                                "audio": {
                                    "input": {
                                        "format": {
                                            "type": "pcm",
                                            "sample_rate": 16000,
                                            "sample_format": "s16le",
                                            "channels": 1,
                                            "packing": "interleaved",
                                            "channel_layout": "mono"
                                        }
                                    }
                                }
                            }
                        }),
                    )
                    .await?;
                    wait_for_event(&mut fresh, "session.updated").await?;
                    (fresh, false)
                }
            };

            let turn_res: Result<String> = async {
                for chunk in normalized.chunks(16_000) {
                    let b64 = base64::engine::general_purpose::STANDARD.encode(chunk);
                    send_ws_json(&mut ws, &json!({ "type": "input_audio_buffer.append", "audio": b64 })).await?;
                }
                send_ws_json(&mut ws, &json!({ "type": "input_audio_buffer.commit" })).await?;

                let mut delta_buf = String::new();
                loop {
                    let msg = recv_ws_json(&mut ws, Duration::from_secs(12)).await?;
                    match msg.get("type").and_then(Value::as_str).unwrap_or("") {
                        "conversation.item.input_audio_transcription.delta" => {
                            if let Some(text) = msg.get("text").and_then(Value::as_str) {
                                let stash = msg.get("stash").and_then(Value::as_str).unwrap_or("");
                                delta_buf = format!("{text}{stash}");
                            } else if let Some(d) = msg.get("delta").and_then(Value::as_str) {
                                delta_buf.push_str(d);
                            }
                        }
                        "conversation.item.input_audio_transcription.completed" => {
                            let final_t = msg
                                .get("transcript")
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(str::to_string)
                                .unwrap_or_else(|| delta_buf.trim().to_string());
                            return Ok(final_t);
                        }
                        "conversation.item.input_audio_transcription.failed" => {
                            return Ok(String::new());
                        }
                        "error" => {
                            bail!("Qwen ASR error: {}", summarize_provider_error(&msg));
                        }
                        _ => {}
                    }
                }
            }
            .await;

            match turn_res {
                Ok(text) => {
                    // Return healthy ASR socket to warm cache for the next utterance
                    let mut guard = self.asr_ws.lock().await;
                    if let Some(mut prev) = guard.replace(WarmAsrConn {
                        ws,
                        corpus_key: corpus_text.clone(),
                        last_used: Instant::now(),
                    }) {
                        let _ = prev.ws.close(None).await;
                    }
                    let clean = text.trim().to_string();
                    if clean.is_empty() {
                        bail!("未识别到有效语音内容");
                    }
                    if is_asr_corpus_hallucination(&clean, &corpus_text) {
                        warn!(transcript = %clean, "Filtered Qwen3-ASR corpus prompt hallucination");
                        bail!("未识别到有效语音内容");
                    }
                    return Ok(clean);
                }
                Err(e) => {
                    let _ = ws.close(None).await;
                    if reused && attempt == 0 {
                        debug!("Warm ASR WebSocket closed/errored ({e:#}), retrying on fresh connection");
                        continue;
                    }
                    return Err(e);
                }
            }
        }
        bail!("未识别到有效语音内容")
    }

    /// OpenAI-compatible `POST /api/omni/v1/chat/completions` handler for DSH (`llm-pi-ai`).
    pub async fn handle_chat_completions(
        self: Arc<Self>,
        core: Arc<BeniCore>,
        headers: HeaderMap,
        body: Value,
    ) -> Response {
        // Verify local bridge bearer token so arbitrary external callers cannot invoke the model
        let auth = headers
            .get(axum::http::header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        let expected = format!("Bearer {}", self.bridge_token);
        if auth != expected {
            return (
                StatusCode::UNAUTHORIZED,
                axum::Json(json!({ "error": { "message": "Invalid Omni bridge token", "type": "authentication_error" } })),
            )
                .into_response();
        }

        let cfg = self.config.read().await.clone();
        let Some(api_key) = cfg.api_key.clone().filter(|k| !k.trim().is_empty()) else {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                axum::Json(json!({ "error": { "message": "Bailian Realtime API key is not configured in secrets/bailian_realtime.json", "type": "configuration_error" } })),
            )
                .into_response();
        };

        let stream = body.get("stream").and_then(Value::as_bool).unwrap_or(true);
        let req_model = body
            .get("model")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&cfg.model)
            .to_string();
        let mut exchange = ModelExchange::parse(&body);

        // Silent mode for utility requests (e.g. DSH auto session-title generator) or when robot is PAUSED
        let is_title_request = exchange.tools.is_empty()
            && (exchange.instructions.to_lowercase().contains("title")
                || exchange.instructions.contains("标题"));
        let body_st = core.body_state().await;
        let is_paused = body_st.mode == BodyMode::Paused;
        let want_speak = cfg.speak_to_beni && stream && !is_title_request && !is_paused;

        // Ground EVERY live turn with authoritative real-time hardware state so the model NEVER
        // hallucinates stale PAUSED/locked refusals from earlier chat history!
        if !is_title_request && !exchange.tools.is_empty() {
            let companion_on = core.config.read().await.companion_mode;
            let connected = body_st.link.as_ref().is_some_and(|l| l.connected);
            let is_locked = body_st
                .digest
                .get("is_locked")
                .and_then(Value::as_i64)
                .unwrap_or(1);
            let soc = body_st
                .digest
                .get("battery_soc")
                .and_then(Value::as_i64)
                .map(|v| format!("{v}%"))
                .unwrap_or_else(|| "unknown".into());
            let obs = body_st
                .digest
                .get("obstacle_cm")
                .and_then(Value::as_i64)
                .unwrap_or(0);
            let posture = if is_locked == 0 {
                "standing (islock=0)"
            } else {
                "sitting/folded (islock=1; call beni_stand_sit(stand:true) before walking)"
            };
            let live_banner = format!(
                "\n\n[LIVE ROBOT HARDWARE STATE NOW — AUTHORITATIVE OVER EARLIER TURNS]\n\
                 connected={connected}, mode={:?}, paused={}, posture={posture}, battery={soc}, \
                 companion_mode={companion_on}, obstacle_cm={obs}.\n\
                 RULE: Earlier turns may have happened while Beni was PAUSED. Trust ONLY the LIVE state above. \
                 When mode=Ready and paused=false, Beni is UNLOCKED and ready to stand (`beni_stand_sit`) and move (`beni_move_twist`) — NEVER claim it is locked without calling a tool!",
                body_st.mode,
                is_paused,
            );
            exchange.instructions.push_str(&live_banner);
        }

        if !stream {
            return match self
                .run_non_streaming(&cfg, &api_key, &req_model, exchange)
                .await
            {
                Ok(resp_json) => (StatusCode::OK, axum::Json(resp_json)).into_response(),
                Err(e) => {
                    warn!("Omni non-streaming chat/completions failed: {e:#}");
                    (
                        StatusCode::BAD_GATEWAY,
                        axum::Json(json!({ "error": { "message": e.to_string(), "type": "upstream_error" } })),
                    )
                        .into_response()
                }
            };
        }

        // Open/reuse WebSocket session BEFORE sending 200 SSE headers so upstream auth/connect errors return proper HTTP status!
        let (ws, voice, spoken) = match self
            .prepare_session(&cfg, &api_key, &req_model, &exchange, want_speak)
            .await
        {
            Ok(s) => s,
            Err(e) => {
                warn!("Omni Realtime session open failed: {e:#}");
                return (
                    StatusCode::BAD_GATEWAY,
                    axum::Json(json!({ "error": { "message": e.to_string(), "type": "upstream_error" } })),
                )
                    .into_response();
            }
        };

        let (sse_tx, sse_rx) = mpsc::unbounded_channel::<Result<String, std::io::Error>>();
        let mgr = self.clone();
        let core_bg = core.clone();
        let completion_id = format!("chatcmpl-{}", uuid::Uuid::new_v4().simple());
        let created = chrono::Utc::now().timestamp();

        tokio::spawn(async move {
            mgr.pump_realtime_to_sse(
                ws,
                core_bg,
                sse_tx,
                completion_id,
                created,
                req_model,
                voice,
                spoken,
            )
            .await;
        });

        let body_stream = UnboundedReceiverStream::new(sse_rx);
        Response::builder()
            .status(StatusCode::OK)
            .header("content-type", "text/event-stream; charset=utf-8")
            .header("cache-control", "no-cache")
            .header("connection", "keep-alive")
            .body(Body::from_stream(body_stream))
            .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
    }

    async fn prepare_session(
        self: &Arc<Self>,
        cfg: &OmniConfig,
        api_key: &str,
        model: &str,
        exchange: &ModelExchange,
        want_speak: bool,
    ) -> Result<(WsConn, String, bool)> {
        // 1. Reuse live WebSocket session if this request carries the exact tool results it is waiting for!
        let incoming_ids: HashSet<String> = exchange.results.iter().map(|r| r.call.clone()).collect();
        if !incoming_ids.is_empty() {
            if let Some(mut held) = self.live.lock().await.take() {
                if !held.pending_calls.is_empty() && incoming_ids == held.pending_calls {
                    let mut ok = true;
                    let mut tool_images: Vec<String> = Vec::new();
                    for r in &exchange.results {
                        for img in &r.images {
                            if tool_images.len() < 2 {
                                tool_images.push(img.clone());
                            }
                        }
                        if send_ws_json(
                            &mut held.ws,
                            &json!({
                                "type": "conversation.item.create",
                                "item": {
                                    "type": "function_call_output",
                                    "call_id": r.call,
                                    "output": r.output,
                                }
                            }),
                        )
                        .await
                        .is_err()
                        {
                            ok = false;
                            break;
                        }
                    }
                    if ok && !tool_images.is_empty() {
                        if send_images_to_realtime(&mut held.ws, &tool_images, None)
                            .await
                            .is_err()
                        {
                            ok = false;
                        } else {
                            info!(
                                images = tool_images.len(),
                                "Injected live camera/tool image(s) into Qwen3.8 Omni Realtime session"
                            );
                        }
                    }
                    if ok && send_ws_json(&mut held.ws, &json!({ "type": "response.create" })).await.is_ok() {
                        debug!(
                            calls = incoming_ids.len(),
                            images = tool_images.len(),
                            "Reused live Qwen Realtime WebSocket for tool-call continuation"
                        );
                        return Ok((held.ws, held.voice, held.spoken));
                    }
                    let _ = held.ws.close(None).await;
                } else {
                    let _ = held.ws.close(None).await;
                }
            }
        } else {
            self.clear_live().await;
        }

        // 2. Pop a pre-warmed Bailian Realtime WebSocket (saves ~450ms TLS+WS handshake), or open fresh
        let voice = Self::resolve_realtime_voice(cfg, model);
        let mut session_obj = json!({
            "modalities": if want_speak { json!(["text", "audio"]) } else { json!(["text"]) },
            "turn_detection": null,
            "instructions": exchange.instructions,
            "tools": exchange.tools,
        });
        if want_speak && !voice.is_empty() {
            session_obj["voice"] = json!(voice);
        }

        let mut ws = {
            let cached = {
                let mut guard = self.standby_ws.lock().await;
                match guard.take() {
                    Some(s) if s.model == model && s.created_at.elapsed().as_secs() < 45 => Some(s.ws),
                    Some(mut stale) => {
                        let _ = stale.ws.close(None).await;
                        None
                    }
                    None => None,
                }
            };
            self.spawn_prewarm();

            let mut configured_ws = None;
            if let Some(mut warm) = cached {
                if send_ws_json(&mut warm, &json!({ "type": "session.update", "session": session_obj })).await.is_ok()
                    && wait_for_event(&mut warm, "session.updated").await.is_ok()
                {
                    configured_ws = Some(warm);
                } else {
                    let _ = warm.close(None).await;
                }
            }
            match configured_ws {
                Some(w) => w,
                None => {
                    let mut fresh = open_ws(&cfg.ws_base_url, model, api_key).await?;
                    wait_for_event(&mut fresh, "session.created").await?;
                    send_ws_json(&mut fresh, &json!({ "type": "session.update", "session": session_obj })).await?;
                    wait_for_event(&mut fresh, "session.updated").await?;
                    fresh
                }
            }
        };

        // Check if we have a fresh user mic recording matching the latest user turn
        let heard = {
            let mut guard = self.heard.lock().await;
            match guard.take() {
                Some(h) if h.captured_at.elapsed().as_secs() <= HEARD_TTL_SECS => Some(h),
                _ => None,
            }
        };
        let heard_turn_idx = heard.as_ref().and_then(|h| {
            exchange.lines.iter().rposition(|line| {
                !line.from_model && (!h.prompt_hint.is_empty() && line.text.contains(&h.prompt_hint))
            })
        });

        let assistant_type = if is_audio31_model(model) { "output_text" } else { "text" };
        let mut images_injected = false;
        for (idx, line) in exchange.lines.iter().enumerate() {
            let is_last = idx + 1 == exchange.lines.len();
            if Some(idx) == heard_turn_idx {
                if let Some(ref h) = heard {
                    let attach_imgs = if is_last && !exchange.latest_images.is_empty() {
                        images_injected = true;
                        exchange.latest_images.as_slice()
                    } else {
                        &[]
                    };
                    send_images_to_realtime(&mut ws, attach_imgs, Some(&h.pcm_16k)).await?;
                }
            }
            send_ws_json(
                &mut ws,
                &json!({
                    "type": "conversation.item.create",
                    "item": {
                        "type": "message",
                        "role": if line.from_model { "assistant" } else { "user" },
                        "content": [{
                            "type": if line.from_model { assistant_type } else { "input_text" },
                            "text": line.text,
                        }]
                    }
                }),
            )
            .await?;
        }

        if !images_injected && !exchange.latest_images.is_empty() {
            send_images_to_realtime(&mut ws, &exchange.latest_images, None).await?;
            info!(
                images = exchange.latest_images.len(),
                "Injected latest image(s) into fresh Qwen3.8 Omni Realtime session"
            );
        }

        send_ws_json(&mut ws, &json!({ "type": "response.create" })).await?;
        Ok((ws, voice, want_speak))
    }

    #[allow(clippy::too_many_arguments)]
    async fn pump_realtime_to_sse(
        self: Arc<Self>,
        mut ws: WsConn,
        core: Arc<BeniCore>,
        sse_tx: mpsc::UnboundedSender<Result<String, std::io::Error>>,
        completion_id: String,
        created: i64,
        model: String,
        voice: String,
        spoken: bool,
    ) {
        let mut pending_calls: HashSet<String> = HashSet::new();
        let mut tool_index: usize = 0;
        let mut full_text = String::new();
        let mut audio_player: Option<RealtimePcmStreamHandle> = None;
        let mut got_audio = false;
        let mut input_tokens: u64 = 0;
        let mut output_tokens: u64 = 0;
        let mut prev_led: Option<String> = None;

        // Note native audio turn immediately so DSH VoiceBridge UDS stream never double-speaks
        if spoken {
            self.note_native_audio_frame();
        }

        // Emit initial role delta for strict OpenAI SSE clients
        let init_chunk = json!({
            "id": completion_id,
            "object": "chat.completion.chunk",
            "created": created,
            "model": model,
            "choices": [{
                "index": 0,
                "delta": { "role": "assistant" },
                "finish_reason": null
            }]
        });
        let _ = sse_tx.send(Ok(format!("data: {init_chunk}\n\n")));

        let loop_res: Result<()> = async {
            loop {
                if sse_tx.is_closed() {
                    // Downstream DSH cancelled the request (stop button / barge-in)
                    let _ = send_ws_json(&mut ws, &json!({ "type": "response.cancel" })).await;
                    let _ = core.audio.cancel(None).await;
                    return Ok(());
                }

                let msg = recv_ws_json(&mut ws, Duration::from_secs(45)).await?;
                let kind = msg.get("type").and_then(Value::as_str).unwrap_or("");
                match kind {
                    "response.audio_transcript.delta"
                    | "response.text.delta"
                    | "response.output_audio_transcript.delta"
                    | "response.output_text.delta" => {
                        if spoken {
                            self.note_native_audio_frame();
                        }
                        if let Some(delta) = msg.get("delta").and_then(Value::as_str) {
                            if !delta.is_empty() {
                                full_text.push_str(delta);
                                let chunk = json!({
                                    "id": completion_id,
                                    "object": "chat.completion.chunk",
                                    "created": created,
                                    "model": model,
                                    "choices": [{
                                        "index": 0,
                                        "delta": { "content": delta },
                                        "finish_reason": null
                                    }]
                                });
                                let _ = sse_tx.send(Ok(format!("data: {chunk}\n\n")));
                            }
                        }
                    }
                    "response.audio.delta" | "response.output_audio.delta" => {
                        if spoken {
                            self.note_native_audio_frame();
                            if let Some(b64) = msg.get("delta").and_then(Value::as_str) {
                                if let Ok(pcm_bytes) =
                                    base64::engine::general_purpose::STANDARD.decode(b64)
                                {
                                    if !pcm_bytes.is_empty() {
                                        if audio_player.is_none() {
                                            if let Some(sess) = core.current_session().await {
                                                let cur_led = core.body_state().await
                                                    .digest
                                                    .get("led_preset")
                                                    .and_then(Value::as_str)
                                                    .unwrap_or("idle_breath")
                                                    .to_string();
                                                prev_led = Some(cur_led);
                                                core.set_led_preset("speaking_wave").await;
                                                audio_player = Some(
                                                    core.audio.start_realtime_pcm24k_playback(
                                                        sess,
                                                        format!("{model}({voice})"),
                                                    ),
                                                );
                                            }
                                        }
                                        if let Some(ref player) = audio_player {
                                            got_audio = true;
                                            let _ = player.tx.send(pcm_bytes);
                                        }
                                    }
                                }
                            }
                        }
                    }
                    "response.function_call_arguments.done" => {
                        let call_id = msg
                            .get("call_id")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let name = msg
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let arguments = msg
                            .get("arguments")
                            .and_then(Value::as_str)
                            .unwrap_or("{}")
                            .to_string();
                        if !call_id.is_empty() && !name.is_empty() {
                            pending_calls.insert(call_id.clone());
                            let chunk = json!({
                                "id": completion_id,
                                "object": "chat.completion.chunk",
                                "created": created,
                                "model": model,
                                "choices": [{
                                    "index": 0,
                                    "delta": {
                                        "tool_calls": [{
                                            "index": tool_index,
                                            "id": call_id,
                                            "type": "function",
                                            "function": {
                                                "name": name,
                                                "arguments": arguments
                                            }
                                        }]
                                    },
                                    "finish_reason": null
                                }]
                            });
                            tool_index += 1;
                            let _ = sse_tx.send(Ok(format!("data: {chunk}\n\n")));
                        }
                    }
                    "response.done" => {
                        if let Some(resp) = msg.get("response") {
                            if let Some(status) = resp.get("status").and_then(Value::as_str) {
                                if status != "completed" && status != "incomplete" {
                                    bail!("Qwen Realtime response ended with status={status}");
                                }
                            }
                            if let Some(usage) = resp.get("usage") {
                                input_tokens = usage.get("input_tokens").and_then(Value::as_u64).unwrap_or(0);
                                output_tokens = usage.get("output_tokens").and_then(Value::as_u64).unwrap_or(0);
                            }
                        }
                        break;
                    }
                    "error" => {
                        bail!("Qwen Realtime error: {}", summarize_provider_error(&msg));
                    }
                    _ => {}
                }
            }
            Ok(())
        }
        .await;

        if spoken {
            self.note_native_audio_frame();
        }
        // Signal EOF to the live Beni PCM streamer (it finishes draining queued audio cleanly in background)
        if let Some(player) = audio_player.take() {
            drop(player.tx);
            let core_led = core.clone();
            let omni_done = self.clone();
            let text_done = full_text.clone();
            tokio::spawn(async move {
                let _ = player.done.await;
                omni_done.note_native_audio_frame();
                if let Some(prev) = prev_led {
                    if core_led.body_state().await
                        .digest
                        .get("led_preset")
                        .and_then(Value::as_str)
                        == Some("speaking_wave")
                    {
                        core_led
                            .set_led_preset(if prev == "alert_red" { "idle_breath" } else { &prev })
                            .await;
                    }
                }
                if !text_done.trim().is_empty() {
                    core_led.audio.note_stream_transcript(&text_done).await;
                }
            });
        }

        if got_audio && !full_text.trim().is_empty() {
            core.record_agent_spoken(&full_text).await;
        }

        match loop_res {
            Ok(()) => {
                let finish_reason = if pending_calls.is_empty() { "stop" } else { "tool_calls" };
                let end_chunk = json!({
                    "id": completion_id,
                    "object": "chat.completion.chunk",
                    "created": created,
                    "model": model,
                    "choices": [{
                        "index": 0,
                        "delta": {},
                        "finish_reason": finish_reason
                    }]
                });
                let _ = sse_tx.send(Ok(format!("data: {end_chunk}\n\n")));

                let usage_chunk = json!({
                    "id": completion_id,
                    "object": "chat.completion.chunk",
                    "created": created,
                    "model": model,
                    "choices": [],
                    "usage": {
                        "prompt_tokens": input_tokens,
                        "completion_tokens": output_tokens,
                        "total_tokens": input_tokens + output_tokens
                    }
                });
                let _ = sse_tx.send(Ok(format!("data: {usage_chunk}\n\n")));
                let _ = sse_tx.send(Ok("data: [DONE]\n\n".to_string()));

                if !pending_calls.is_empty() {
                    *self.live.lock().await = Some(LiveSession {
                        ws,
                        pending_calls,
                        voice,
                        spoken,
                    });
                } else {
                    let _ = ws.close(None).await;
                }
            }
            Err(e) => {
                warn!("Omni Realtime stream interrupted: {e:#}");
                let _ = ws.close(None).await;
                let err_chunk = json!({
                    "error": { "message": e.to_string(), "type": "upstream_error" }
                });
                let _ = sse_tx.send(Ok(format!("data: {err_chunk}\n\n")));
                let _ = sse_tx.send(Ok("data: [DONE]\n\n".to_string()));
            }
        }
    }

    async fn run_non_streaming(
        &self,
        cfg: &OmniConfig,
        api_key: &str,
        model: &str,
        exchange: ModelExchange,
    ) -> Result<Value> {
        let mut ws = open_ws(&cfg.ws_base_url, model, api_key).await?;
        wait_for_event(&mut ws, "session.created").await?;
        send_ws_json(
            &mut ws,
            &json!({
                "type": "session.update",
                "session": {
                    "modalities": ["text"],
                    "turn_detection": null,
                    "instructions": exchange.instructions,
                    "tools": exchange.tools,
                }
            }),
        )
        .await?;
        wait_for_event(&mut ws, "session.updated").await?;

        let assistant_type = if is_audio31_model(model) { "output_text" } else { "text" };
        for line in &exchange.lines {
            send_ws_json(
                &mut ws,
                &json!({
                    "type": "conversation.item.create",
                    "item": {
                        "type": "message",
                        "role": if line.from_model { "assistant" } else { "user" },
                        "content": [{
                            "type": if line.from_model { assistant_type } else { "input_text" },
                            "text": line.text,
                        }]
                    }
                }),
            )
            .await?;
        }
        if !exchange.latest_images.is_empty() {
            send_images_to_realtime(&mut ws, &exchange.latest_images, None).await?;
        }
        send_ws_json(&mut ws, &json!({ "type": "response.create" })).await?;

        let mut text = String::new();
        let mut tool_calls: Vec<Value> = Vec::new();
        let mut input_tokens = 0u64;
        let mut output_tokens = 0u64;

        loop {
            let msg = recv_ws_json(&mut ws, Duration::from_secs(30)).await?;
            match msg.get("type").and_then(Value::as_str).unwrap_or("") {
                "response.text.delta"
                | "response.output_text.delta"
                | "response.audio_transcript.delta"
                | "response.output_audio_transcript.delta" => {
                    if let Some(d) = msg.get("delta").and_then(Value::as_str) {
                        text.push_str(d);
                    }
                }
                "response.function_call_arguments.done" => {
                    if let (Some(id), Some(name)) = (
                        msg.get("call_id").and_then(Value::as_str),
                        msg.get("name").and_then(Value::as_str),
                    ) {
                        tool_calls.push(json!({
                            "id": id,
                            "type": "function",
                            "function": {
                                "name": name,
                                "arguments": msg.get("arguments").and_then(Value::as_str).unwrap_or("{}"),
                            }
                        }));
                    }
                }
                "response.done" => {
                    if let Some(usage) = msg.pointer("/response/usage") {
                        input_tokens = usage.get("input_tokens").and_then(Value::as_u64).unwrap_or(0);
                        output_tokens = usage.get("output_tokens").and_then(Value::as_u64).unwrap_or(0);
                    }
                    break;
                }
                "error" => {
                    let _ = ws.close(None).await;
                    bail!("Qwen Realtime error: {}", summarize_provider_error(&msg));
                }
                _ => {}
            }
        }
        let _ = ws.close(None).await;

        let mut message = json!({
            "role": "assistant",
            "content": if text.is_empty() && !tool_calls.is_empty() { Value::Null } else { json!(text) },
        });
        if !tool_calls.is_empty() {
            message["tool_calls"] = json!(tool_calls);
        }
        Ok(json!({
            "id": format!("chatcmpl-{}", uuid::Uuid::new_v4().simple()),
            "object": "chat.completion",
            "created": chrono::Utc::now().timestamp(),
            "model": model,
            "choices": [{
                "index": 0,
                "message": message,
                "finish_reason": if tool_calls.is_empty() { "stop" } else { "tool_calls" }
            }],
            "usage": {
                "prompt_tokens": input_tokens,
                "completion_tokens": output_tokens,
                "total_tokens": input_tokens + output_tokens
            }
        }))
    }
}

struct ExchangeLine {
    from_model: bool,
    text: String,
}

struct ExchangeToolResult {
    call: String,
    output: String,
    images: Vec<String>,
}

struct ModelExchange {
    instructions: String,
    tools: Vec<Value>,
    lines: Vec<ExchangeLine>,
    results: Vec<ExchangeToolResult>,
    latest_images: Vec<String>,
}

impl ModelExchange {
    fn parse(req: &Value) -> Self {
        let mut instructions = String::new();
        let mut lines = Vec::new();
        let mut results = Vec::new();
        let mut latest_images: Vec<String> = Vec::new();
        let mut call_desc: HashMap<String, String> = HashMap::new();

        if let Some(msgs) = req.get("messages").and_then(Value::as_array) {
            for msg in msgs {
                let role = msg.get("role").and_then(Value::as_str).unwrap_or("user");
                let text = extract_content_text(msg.get("content"));
                let mut imgs = extract_content_images(msg.get("content"));
                match role {
                    "system" | "developer" => {
                        if !text.is_empty() {
                            if !instructions.is_empty() {
                                instructions.push_str("\n\n");
                            }
                            instructions.push_str(&text);
                        }
                    }
                    "assistant" => {
                        if !text.is_empty() {
                            lines.push(ExchangeLine {
                                from_model: true,
                                text,
                            });
                        }
                        if let Some(tcs) = msg.get("tool_calls").and_then(Value::as_array) {
                            for tc in tcs {
                                if let Some(id) = tc.get("id").and_then(Value::as_str) {
                                    let name = tc
                                        .pointer("/function/name")
                                        .and_then(Value::as_str)
                                        .unwrap_or("");
                                    let args = tc
                                        .pointer("/function/arguments")
                                        .and_then(Value::as_str)
                                        .unwrap_or("");
                                    call_desc.insert(id.to_string(), format!("{name} {args}"));
                                }
                            }
                        }
                        // Never carry previous turns' camera/tool images forward into future turns!
                        results.clear();
                        latest_images.clear();
                    }
                    "tool" => {
                        let id = msg
                            .get("tool_call_id")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        if imgs.is_empty() {
                            imgs = extract_beni_look_snapshot_images(&text);
                        }
                        let clipped: String = text.chars().take(MAX_TOOL_OUTPUT_CHARS).collect();
                        let desc = call_desc.get(&id).cloned().unwrap_or_default();
                        if !imgs.is_empty() {
                            latest_images = imgs.iter().take(2).cloned().collect();
                        }
                        results.push(ExchangeToolResult {
                            call: id,
                            output: clipped.clone(),
                            images: imgs,
                        });
                        lines.push(ExchangeLine {
                            from_model: false,
                            text: format!("(tool record) {desc} returned: {clipped}"),
                        });
                    }
                    _ => {
                        // Each new user turn starts with ONLY the images explicitly attached to THAT turn.
                        latest_images = imgs.into_iter().take(2).collect();
                        if !text.is_empty() {
                            lines.push(ExchangeLine {
                                from_model: false,
                                text,
                            });
                        }
                        results.clear();
                    }
                }
            }
        }

        let tools = req
            .get("tools")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|t| {
                        let f = t.get("function")?;
                        let name = f.get("name")?.as_str()?;
                        Some(json!({
                            "type": "function",
                            "name": name,
                            "description": f.get("description").and_then(Value::as_str).unwrap_or(""),
                            "parameters": f.get("parameters").cloned().unwrap_or_else(|| json!({ "type": "object", "properties": {} })),
                        }))
                    })
                    .collect()
            })
            .unwrap_or_default();

        Self {
            instructions,
            tools,
            lines,
            results,
            latest_images,
        }
    }
}

/// Bailian Qwen3.8 Omni Realtime requires `input_audio_buffer.append` BEFORE `input_image_buffer.append`,
/// followed by `input_audio_buffer.commit`. Uses real user 16kHz PCM when present, or 250ms silent PCM.
async fn send_images_to_realtime(
    ws: &mut WsConn,
    images_b64: &[String],
    audio_pcm_16k: Option<&[u8]>,
) -> Result<()> {
    if let Some(pcm) = audio_pcm_16k {
        for chunk in pcm.chunks(16_000) {
            let b64 = base64::engine::general_purpose::STANDARD.encode(chunk);
            send_ws_json(ws, &json!({ "type": "input_audio_buffer.append", "audio": b64 })).await?;
        }
    } else {
        // 250ms of 16 kHz mono s16le silence (8000 bytes) satisfies the realtime multimodal gate
        let silent = base64::engine::general_purpose::STANDARD.encode(vec![0u8; 8_000]);
        send_ws_json(ws, &json!({ "type": "input_audio_buffer.append", "audio": silent })).await?;
    }
    for img in images_b64.iter().take(2) {
        if !img.is_empty() {
            send_ws_json(ws, &json!({ "type": "input_image_buffer.append", "image": img })).await?;
        }
    }
    send_ws_json(ws, &json!({ "type": "input_audio_buffer.commit" })).await?;
    Ok(())
}

fn extract_content_images(content: Option<&Value>) -> Vec<String> {
    let Some(arr) = content.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in arr {
        let kind = item.get("type").and_then(Value::as_str).unwrap_or("");
        let raw_url = match kind {
            "image_url" => item
                .pointer("/image_url/url")
                .and_then(Value::as_str)
                .or_else(|| item.get("image_url").and_then(Value::as_str)),
            "input_image" => item
                .get("image_url")
                .and_then(Value::as_str)
                .or_else(|| item.get("image").and_then(Value::as_str)),
            "image" => item.get("data").and_then(Value::as_str),
            _ => None,
        };
        if let Some(raw) = raw_url {
            if let Some((_, b64)) = raw.split_once(";base64,") {
                if !b64.is_empty() {
                    out.push(b64.trim().to_string());
                }
            } else if kind == "image" && raw.len() > 64 {
                out.push(raw.trim().to_string());
            }
        }
    }
    out
}

/// Fallback extractor: when `beni_look` saves a real JPEG snapshot to `/tmp/ohmybeni-*/look-*.jpg`,
/// read the raw bytes so Qwen3.8 Omni Realtime always receives the real camera image even if an OpenAI
/// client strips `image_url` blocks from `role: "tool"` messages.
fn extract_beni_look_snapshot_images(tool_text: &str) -> Vec<String> {
    let Ok(val) = serde_json::from_str::<Value>(tool_text) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let Some(images) = val.get("images").and_then(Value::as_array) else {
        return out;
    };
    for img in images {
        let is_real = img
            .get("hasRealCameraFrame")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let Some(p) = img.get("snapshotPath").and_then(Value::as_str) else {
            continue;
        };
        if !is_real || !p.starts_with("/tmp/ohmybeni-") || p.contains("..") {
            continue;
        }
        if let Ok(bytes) = std::fs::read(p) {
            if !bytes.is_empty() && bytes.len() <= 2 * 1024 * 1024 {
                out.push(base64::engine::general_purpose::STANDARD.encode(bytes));
            }
        }
    }
    out
}

fn extract_content_text(content: Option<&Value>) -> String {
    let Some(c) = content else {
        return String::new();
    };
    if let Some(s) = c.as_str() {
        return s.to_string();
    }
    if let Some(arr) = c.as_array() {
        let parts: Vec<String> = arr
            .iter()
            .filter_map(|item| {
                if let Some(t) = item.get("text").and_then(Value::as_str) {
                    return Some(t.to_string());
                }
                if item.get("type").and_then(Value::as_str) == Some("image_url") {
                    return Some("[attached image]".to_string());
                }
                None
            })
            .collect();
        return parts.join("\n");
    }
    String::new()
}

/// Softly auto-gain quiet room-distance 16 kHz mono s16le PCM clips before sending to
/// `qwen3-asr-flash-realtime` so 1–2 m desk speech hits near-field dynamic range without clipping.
fn normalize_pcm16k_for_asr(pcm_16k: &[u8]) -> Vec<u8> {
    let mut max_abs: i32 = 0;
    for pair in pcm_16k.chunks_exact(2) {
        let s = i16::from_le_bytes([pair[0], pair[1]]) as i32;
        let a = s.abs();
        if a > max_abs {
            max_abs = a;
        }
    }
    if max_abs < 120 || max_abs >= 14_000 {
        return pcm_16k.to_vec();
    }
    let gain = (18_000.0f32 / max_abs as f32).min(6.0);
    let mut out = Vec::with_capacity(pcm_16k.len());
    for pair in pcm_16k.chunks_exact(2) {
        let s = i16::from_le_bytes([pair[0], pair[1]]) as f32 * gain;
        let clamped = s.round().clamp(i16::MIN as f32, i16::MAX as f32) as i16;
        out.extend_from_slice(&clamped.to_le_bytes());
    }
    out
}

/// Build `input_audio_transcription.corpus.text` hotword bias list for `qwen3-asr-flash-realtime`.
///
/// IMPORTANT: Keep this strictly to short wake-word hotwords and NEVER include fast-stop
/// keywords (`停下`, `别动`, `stop`, etc.) or long command lists — when given silence or
/// brief room noise, Qwen3-ASR can hallucinate `corpus.text` verbatim!
fn build_asr_corpus(wake_words: &[String]) -> String {
    const FORBIDDEN_CORPUS_TERMS: [&str; 9] = [
        "停下", "停止", "别动", "住手", "暂停", "急停", "闭嘴", "stop", "halt",
    ];
    let mut terms: Vec<String> = vec![
        "Hey Beni".into(),
        "Hi Beni".into(),
        "Beni".into(),
        "班尼".into(),
        "本尼".into(),
    ];
    for w in wake_words {
        let trimmed = w.trim();
        let lower = trimmed.to_lowercase();
        if trimmed.is_empty()
            || FORBIDDEN_CORPUS_TERMS.iter().any(|bad| lower.contains(bad))
            || terms.iter().any(|t| t.eq_ignore_ascii_case(trimmed))
        {
            continue;
        }
        terms.push(trimmed.to_string());
        if terms.len() >= 8 {
            break;
        }
    }
    terms.join(", ")
}

/// Detect Qwen3-ASR hallucinating its own `corpus.text` hotword list verbatim (or near-verbatim)
/// on silence / brief ambient noise clips so it can NEVER trigger wake, dispatch, or fast-stop.
pub fn is_asr_corpus_hallucination(transcript: &str, corpus_text: &str) -> bool {
    let clean = transcript.trim();
    if clean.is_empty() {
        return false;
    }
    let corpus_terms: Vec<String> = corpus_text
        .split([',', '，', '、'])
        .map(|s| normalize_for_wake(s).0)
        .filter(|s| !s.is_empty())
        .collect();

    // 1) Comma-separated list echoing >=3 corpus hotwords (e.g., "Hey Beni, Hi Beni, Beni, 班尼, 本尼")
    let parts: Vec<String> = clean
        .split([',', '，', '、'])
        .map(|s| normalize_for_wake(s).0)
        .filter(|s| !s.is_empty())
        .collect();
    if parts.len() >= 3 {
        let hits = parts
            .iter()
            .filter(|p| corpus_terms.iter().any(|c| c == *p))
            .count();
        if hits >= 3 && hits * 2 >= parts.len() {
            return true;
        }
        // Also catch legacy/extended hotword-list hallucinations containing >=4 comma-delimited
        // command words (e.g., "Hey Beni, Hi Beni, Beni, 班尼, 站起来, 趴下, 坐下, 停下, ...").
        if parts.len() >= 6 && hits >= 2 {
            return true;
        }
    }

    // 2) Exact or near-exact normalized match of the full corpus string
    let norm_tx = normalize_for_wake(clean).0;
    let norm_corpus = normalize_for_wake(corpus_text).0;
    if !norm_corpus.is_empty() && norm_tx == norm_corpus {
        return true;
    }

    false
}

fn is_audio31_model(model: &str) -> bool {
    let lower = model.to_lowercase();
    lower.contains("audio-3.1") || lower.contains("audio-3.0") || lower.contains("tts")
}

fn is_audio31_voice(voice: &str) -> bool {
    let lower = voice.to_lowercase();
    lower.ends_with("_v3.1")
        || lower.ends_with("_v3.6")
        || AUDIO31_VOICES.iter().any(|v| v.id.eq_ignore_ascii_case(voice))
}

fn tts_31_http_url(ws_base_url: &str) -> Result<String> {
    let parsed = reqwest::Url::parse(ws_base_url)
        .with_context(|| format!("Invalid Bailian Realtime URL: {ws_base_url}"))?;
    let host = parsed
        .host_str()
        .ok_or_else(|| anyhow!("Missing host in Bailian URL: {ws_base_url}"))?;
    let scheme = if parsed.scheme() == "ws" { "http" } else { "https" };
    let port_part = parsed.port().map(|p| format!(":{p}")).unwrap_or_default();
    Ok(format!("{scheme}://{host}{port_part}/api/v1/services/audio/tts/SpeechSynthesizer"))
}

fn strip_markdown_for_tts(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for line in raw.lines() {
        let trimmed = line
            .trim()
            .trim_start_matches('#')
            .trim_start_matches('-')
            .trim_start_matches('*')
            .trim();
        if trimmed.is_empty() || trimmed.starts_with("```") {
            continue;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        for ch in trimmed.chars() {
            if !matches!(ch, '*' | '`' | '_' | '~') {
                out.push(ch);
            }
        }
    }
    out.trim().to_string()
}

pub fn normalize_realtime_ws_base(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return "wss://dashscope.aliyuncs.com/api-ws/v1/realtime".into();
    }
    let with_scheme = if trimmed.contains("://") {
        trimmed.to_string()
    } else {
        format!("wss://{trimmed}")
    };
    let Ok(mut url) = reqwest::Url::parse(&with_scheme) else {
        return with_scheme;
    };
    let new_scheme = match url.scheme() {
        "http" | "ws" => "ws",
        _ => "wss",
    };
    let _ = url.set_scheme(new_scheme);
    let path = url.path().trim_end_matches('/');
    if path.is_empty() || path == "/api/v1" || path == "/compatible-mode/v1" {
        url.set_path("/api-ws/v1/realtime");
    }
    url.set_query(None);
    url.set_fragment(None);
    url.to_string()
}

async fn open_ws(ws_base_url: &str, model: &str, api_key: &str) -> Result<WsConn> {
    let mut url = reqwest::Url::parse(ws_base_url)
        .with_context(|| format!("Invalid Bailian Realtime WebSocket URL: {ws_base_url}"))?;
    url.query_pairs_mut().append_pair("model", model);

    let mut req = url
        .as_str()
        .into_client_request()
        .context("Failed to build WebSocket handshake request")?;
    let auth_val = HeaderValue::from_str(&format!("Bearer {api_key}"))
        .context("Invalid characters in Bailian API key")?;
    req.headers_mut().insert(AUTHORIZATION, auth_val);

    let (ws, _resp) = tokio::time::timeout(
        Duration::from_secs(15),
        tokio_tungstenite::connect_async(req),
    )
    .await
    .context("Timed out connecting to Bailian Qwen Realtime WebSocket")?
    .context("Failed to connect to Bailian Qwen Realtime WebSocket")?;
    Ok(ws)
}

async fn send_ws_json(ws: &mut WsConn, payload: &Value) -> Result<()> {
    let txt = serde_json::to_string(payload)?;
    ws.send(WsMessage::Text(txt.into()))
        .await
        .context("Failed to send WebSocket message to Bailian Realtime")
}

async fn recv_ws_json(ws: &mut WsConn, timeout: Duration) -> Result<Value> {
    loop {
        let next = tokio::time::timeout(timeout, ws.next())
            .await
            .context("Timed out waiting for Bailian Realtime event")?;
        match next {
            Some(Ok(WsMessage::Text(txt))) => {
                let v: Value = serde_json::from_str(txt.as_ref())
                    .context("Invalid JSON frame from Bailian Realtime")?;
                return Ok(v);
            }
            Some(Ok(WsMessage::Binary(bin))) => {
                let v: Value = serde_json::from_slice(&bin)
                    .context("Invalid binary JSON frame from Bailian Realtime")?;
                return Ok(v);
            }
            Some(Ok(WsMessage::Ping(p))) => {
                let _ = ws.send(WsMessage::Pong(p)).await;
            }
            Some(Ok(WsMessage::Pong(_))) => {}
            Some(Ok(WsMessage::Close(frame))) => {
                bail!("Bailian Realtime WebSocket closed: {:?}", frame);
            }
            Some(Ok(WsMessage::Frame(_))) => {}
            Some(Err(e)) => bail!("Bailian Realtime WebSocket read error: {e}"),
            None => bail!("Bailian Realtime WebSocket stream ended unexpectedly"),
        }
    }
}

async fn wait_for_event(ws: &mut WsConn, expected: &str) -> Result<Value> {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let rem = deadline
            .checked_duration_since(Instant::now())
            .ok_or_else(|| anyhow!("Timed out waiting for `{expected}` from Bailian Realtime"))?;
        let msg = recv_ws_json(ws, rem).await?;
        let kind = msg.get("type").and_then(Value::as_str).unwrap_or("");
        if kind == expected {
            return Ok(msg);
        }
        if kind == "error" {
            bail!("Bailian Realtime rejected `{expected}`: {}", summarize_provider_error(&msg));
        }
    }
}

fn summarize_provider_error(msg: &Value) -> String {
    msg.pointer("/error/message")
        .and_then(Value::as_str)
        .or_else(|| msg.pointer("/error/code").and_then(Value::as_str))
        .unwrap_or("upstream realtime error")
        .chars()
        .take(200)
        .collect()
}

fn mask_key(key: &str) -> String {
    let trimmed = key.trim();
    if trimmed.len() <= 10 {
        return "****".into();
    }
    format!("{}****{}", &trimmed[..6], &trimmed[trimmed.len() - 4..])
}

/// Deterministic safety net for `layered` mode: catches unmistakable physical movement, posture,
/// camera vision, tracking, hardware control, or live-fact queries so they NEVER get silently
/// dropped if the Realtime voice front-end forgets to emit `delegate_to_worker`.
fn needs_worker_delegation(text: &str) -> bool {
    let clean = text.trim();
    if clean.is_empty() {
        return false;
    }
    let lower = clean.to_lowercase();
    const ZH_TRIGGERS: &[&str] = &[
        // Motion & navigation
        "往前", "向前", "前进", "往后", "向后", "后退", "倒退", "往左", "向左", "左转", "往右", "向右", "右转",
        "转圈", "转身", "转一下", "转一转", "转过去", "掉头", "回头", "走两", "走一", "走过去", "过去", "过来",
        "靠近", "远离", "移动", "挪一下", "去书包", "去背包", "去那里", "去那边", "去门口", "去充电", "回充",
        // Posture & gestures
        "站起来", "起立", "站好", "趴下", "躺下", "坐下", "蹲下", "蹲低", "放低", "抬高", "跳一下", "跳起来",
        "点头", "点一下头", "摇头", "摇一下头", "歪头", "抬头", "低头", "云台",
        // Vision & tracking
        "看看", "看一下", "看下", "前面有什么", "前面有啥", "前面都有些啥", "周围有什么", "四周", "摄像头", "拍照", "画面",
        "跟随", "跟着我", "跟着", "追踪", "锁定目标", "找一下",
        // Hardware & live queries
        "开灯", "关灯", "换灯", "呼吸灯", "彩虹灯", "眼灯", "灯光",
        "音量", "声音大", "声音小", "轻一点", "响一点", "静音", "换音色", "换个声音", "换声音",
        "几点", "时间", "几号", "星期几", "电量", "多少电", "还有电", "电池", "搜一下", "搜索", "查一下", "查下",
    ];
    if ZH_TRIGGERS.iter().any(|k| clean.contains(k)) {
        return true;
    }
    // Short directional imperatives like "去XX那里" / "到XX旁边"
    if (clean.contains('去') || clean.contains('到'))
        && (clean.contains("那里") || clean.contains("那边") || clean.contains("旁边") || clean.contains("前面") || clean.contains("这里"))
    {
        return true;
    }
    const EN_TRIGGERS: &[&str] = &[
        "walk", "move ", "forward", "backward", "turn left", "turn right", "spin", "stand up",
        "sit down", "crouch", "jump", "nod", "shake head", "look around", "what do you see",
        "camera", "follow me", "track ", "led", "light", "volume", "battery", "what time",
    ];
    EN_TRIGGERS.iter().any(|k| lower.contains(k))
}

/// Detect if the front-end Realtime model hallucinated executing a worker task itself.
fn looks_like_hallucinated_worker_reply(ack: &str) -> bool {
    const MARKERS: &[&str] = &[
        "后台执行结果",
        "已经走到",
        "已经转好",
        "已经转向",
        "已经站起来了",
        "已经趴下",
        "已经换好",
        "已经调整",
    ];
    MARKERS.iter().any(|m| ack.contains(m))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_bailian_workspace_endpoints_to_realtime_ws() {
        assert_eq!(
            normalize_realtime_ws_base(
                "https://ws-ti1x6kpmds87lygs.cn-beijing.maas.aliyuncs.com/compatible-mode/v1"
            ),
            "wss://ws-ti1x6kpmds87lygs.cn-beijing.maas.aliyuncs.com/api-ws/v1/realtime"
        );
        assert_eq!(
            normalize_realtime_ws_base("ws-ti1x6kpmds87lygs.cn-beijing.maas.aliyuncs.com"),
            "wss://ws-ti1x6kpmds87lygs.cn-beijing.maas.aliyuncs.com/api-ws/v1/realtime"
        );
        assert_eq!(
            normalize_realtime_ws_base("wss://dashscope.aliyuncs.com/api-ws/v1/realtime/"),
            "wss://dashscope.aliyuncs.com/api-ws/v1/realtime"
        );
    }

    #[test]
    fn parses_openai_chat_request_into_model_exchange() {
        let req = json!({
            "messages": [
                { "role": "system", "content": "You are Beni." },
                { "role": "user", "content": "点亮彩虹灯" },
                { "role": "assistant", "content": "", "tool_calls": [{ "id": "call_1", "type": "function", "function": { "name": "beni_set_led", "arguments": "{\"preset\":\"happy_rainbow\"}" } }] },
                { "role": "tool", "tool_call_id": "call_1", "content": "{\"ok\":true}" }
            ],
            "tools": [{
                "type": "function",
                "function": {
                    "name": "beni_set_led",
                    "description": "Set LED",
                    "parameters": { "type": "object", "properties": { "preset": { "type": "string" } } }
                }
            }]
        });
        let ex = ModelExchange::parse(&req);
        assert_eq!(ex.instructions, "You are Beni.");
        assert_eq!(ex.tools.len(), 1);
        assert_eq!(ex.results.len(), 1);
        assert_eq!(ex.results[0].call, "call_1");
        assert!(ex.lines.last().unwrap().text.contains("beni_set_led"));
    }

    #[test]
    fn matches_wake_words_and_splits_immediate_commands() {
        let words = default_wake_words();
        assert_eq!(match_wake_word("今天天气真不错", &words), WakeMatch::NoMatch);
        assert_eq!(match_wake_word("班尼", &words), WakeMatch::WakeOnly);
        assert_eq!(match_wake_word("嘿，班尼你好！", &words), WakeMatch::WakeOnly);
        assert_eq!(
            match_wake_word("班尼，点亮彩虹灯再讲个故事", &words),
            WakeMatch::WakeWithCommand("点亮彩虹灯再讲个故事".into())
        );
        assert_eq!(
            match_wake_word("Hey Beni, look ahead", &words),
            WakeMatch::WakeWithCommand("look ahead".into())
        );
        assert_eq!(
            match_wake_word("班尼，现在几点了？", &words),
            WakeMatch::WakeWithCommand("现在几点了？".into())
        );
        // Punctuation/space-insensitive + phonetic Beni alias matching even on user-edited wake words!
        let user_words = vec!["Hi Benn".to_string(), "嗨 班尼。".to_string()];
        assert_eq!(match_wake_word("Hi, Beni.", &user_words), WakeMatch::WakeOnly);
        assert_eq!(match_wake_word("Hey, Benny!", &user_words), WakeMatch::WakeOnly);
        assert_eq!(match_wake_word("Hei Beni!", &user_words), WakeMatch::WakeOnly);
        assert_eq!(match_wake_word("嗨，班尼！", &user_words), WakeMatch::WakeOnly);
        assert_eq!(
            match_wake_word("Hi, Beni, what is in front of you?", &user_words),
            WakeMatch::WakeWithCommand("what is in front of you?".into())
        );
    }

    #[test]
    fn parses_multimodal_image_url_parts_from_tool_and_user_messages() {
        let req = json!({
            "messages": [
                { "role": "system", "content": "You are Beni." },
                { "role": "user", "content": "前面是什么？" },
                { "role": "assistant", "content": "", "tool_calls": [{ "id": "call_look", "type": "function", "function": { "name": "beni_look", "arguments": "{}" } }] },
                { "role": "tool", "tool_call_id": "call_look", "content": [
                    { "type": "text", "text": "{\"camera\":\"main\",\"hasRealCameraFrame\":true}" },
                    { "type": "image_url", "image_url": { "url": "data:image/jpeg;base64,AAAA1234" } }
                ]}
            ]
        });
        let ex = ModelExchange::parse(&req);
        assert_eq!(ex.results.len(), 1);
        assert_eq!(ex.results[0].images, vec!["AAAA1234".to_string()]);
        assert_eq!(ex.latest_images, vec!["AAAA1234".to_string()]);
    }

    #[test]
    fn does_not_reinject_stale_images_from_earlier_turns() {
        let req = json!({
            "messages": [
                { "role": "system", "content": "You are Beni." },
                { "role": "user", "content": "前面是什么？" },
                { "role": "assistant", "content": "", "tool_calls": [{ "id": "call_old", "type": "function", "function": { "name": "beni_look", "arguments": "{}" } }] },
                { "role": "tool", "tool_call_id": "call_old", "content": [
                    { "type": "text", "text": "{\"camera\":\"main\",\"hasRealCameraFrame\":true}" },
                    { "type": "image_url", "image_url": { "url": "data:image/jpeg;base64,OLDIMAGE999" } }
                ]},
                { "role": "assistant", "content": "前面有个白色置物架。" },
                { "role": "user", "content": "现在你面前有什么？" }
            ]
        });
        let ex = ModelExchange::parse(&req);
        assert!(ex.results.is_empty());
        assert!(
            ex.latest_images.is_empty(),
            "stale image from Turn 1 must NOT be re-injected into Turn 2!"
        );
    }

    #[test]
    fn derives_audio31_tts_endpoint_and_resolves_compatible_voices() {
        assert_eq!(
            tts_31_http_url("wss://ws-ti1x6kpmds87lygs.cn-beijing.maas.aliyuncs.com/api-ws/v1/realtime").unwrap(),
            "https://ws-ti1x6kpmds87lygs.cn-beijing.maas.aliyuncs.com/api/v1/services/audio/tts/SpeechSynthesizer"
        );
        assert!(is_audio31_model("qwen-audio-3.1-realtime-flash"));
        assert!(!is_audio31_model("qwen3.8-omni-flash-realtime"));
        assert!(is_audio31_voice("longanwen_v3.1"));
        assert!(!is_audio31_voice("Serena"));

        let cfg = OmniConfig {
            model: "qwen-audio-3.1-realtime-flash".into(),
            voice_architecture: "layered".into(),
            tts_model: "qwen-audio-3.1-tts-flash".into(),
            tts_voice: "longanwen_v3.1".into(),
            worker_provider: "deepseek-official".into(),
            worker_model: "deepseek-flash".into(),
            worker_reasoning_effort: "off".into(),
            ws_base_url: "wss://dashscope.aliyuncs.com/api-ws/v1/realtime".into(),
            api_key: None,
            voice: "Serena".into(),
            speak_to_beni: true,
            speaker_volume: 100,
            wake_mode: "wake_word".into(),
            wake_words: default_wake_words(),
            awake_window_secs: 15,
            wake_reply_text: "在".into(),
            vad_threshold: 0.012,
            vad_silence_ms: 500,
            mute_while_speaking: true,
            barge_in_mode: "on".into(),
            secret_path: PathBuf::from("secrets/bailian_realtime.json"),
        };
        assert_eq!(
            OmniRealtimeManager::resolve_realtime_voice(&cfg, "qwen-audio-3.1-realtime-flash"),
            "longanwen_v3.1"
        );
        assert_eq!(
            OmniRealtimeManager::resolve_realtime_voice(&cfg, "qwen3.8-omni-flash-realtime"),
            "Serena"
        );
        assert_eq!(
            strip_markdown_for_tts("**现在**是 `21:30`！\n- 电量 90%"),
            "现在是 21:30！ 电量 90%"
        );
    }

    #[test]
    fn detects_action_and_query_utterances_for_layered_delegation_guard() {
        assert!(needs_worker_delegation("向左转。"));
        assert!(needs_worker_delegation("你去书包那里。"));
        assert!(needs_worker_delegation("站起来走两圈"));
        assert!(needs_worker_delegation("你前面都有些啥呀"));
        assert!(needs_worker_delegation("现在几点了"));
        assert!(needs_worker_delegation("把音量调到50%"));
        assert!(!needs_worker_delegation("你好呀，今天心情不错"));
        assert!(!needs_worker_delegation("谢谢你陪我聊天"));
        assert!(looks_like_hallucinated_worker_reply(
            "好的，我向左转。(后台执行结果) 我向左转好了。"
        ));
        assert!(!looks_like_hallucinated_worker_reply("好的，我向左转。"));
    }

    #[test]
    fn filters_asr_corpus_hallucinations_and_excludes_stop_words_from_corpus() {
        let corpus = build_asr_corpus(&default_wake_words());
        assert!(!corpus.contains("停下"), "corpus must never include fast-stop words");
        assert!(!corpus.contains("别动"), "corpus must never include fast-stop words");

        // Exact user-observed Qwen3-ASR hallucination must be filtered AND rejected by fast-stop!
        let real_bug = "Hey Beni, Hi Beni, Beni, 班尼, 本尼, 站起来, 趴下, 坐下, 停下, 别动, 转个圈, 看看前面, 跟着我, 追踪我, 抬头, 低头, 左转, 右转, 前进, 后退, 点头, 摇头, 拍照, 换音色, 彩虹灯, 几点了。";
        assert!(is_asr_corpus_hallucination(real_bug, &corpus));
        assert!(!BeniCore::is_real_fast_stop_utterance(real_bug));

        // Slim corpus verbatim echo must also be filtered
        assert!(is_asr_corpus_hallucination("Hey Beni, Hi Beni, Beni, 班尼, 本尼", &corpus));
        assert!(is_asr_corpus_hallucination("Hey Beni, Hi Beni, Beni", &corpus));

        // Genuine user speech and urgent stops must NEVER be filtered
        assert!(!is_asr_corpus_hallucination("Hi Beni, 站起来", &corpus));
        assert!(!is_asr_corpus_hallucination("班尼，看看前面有什么", &corpus));
        assert!(!is_asr_corpus_hallucination("停下", &corpus));
        assert!(BeniCore::is_real_fast_stop_utterance("停下"));
        assert!(BeniCore::is_real_fast_stop_utterance("班尼快停下！"));
        assert!(BeniCore::is_real_fast_stop_utterance("Hey Beni stop!"));
    }
}
