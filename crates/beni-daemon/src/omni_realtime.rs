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

use crate::audio::{transcode_bytes_to_pcm48k, AudioEngine, RealtimePcmStreamHandle};
use crate::core::BeniCore;
use anyhow::{anyhow, bail, Context, Result};
use axum::body::Body;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use base64::Engine as _;
use beni_protocol::BodyMode;
use beni_transport::BeniClientSession;
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot, Mutex, RwLock};
use tokio_stream::wrappers::UnboundedReceiverStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::header::{HeaderName, HeaderValue, AUTHORIZATION};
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

/// System voices of `qwen-audio-3.0-tts-plus`, the only TTS model on Bailian Token Plan. Voice ids
/// are model-specific and cannot be mixed with the 3.1 catalog below.
pub const AUDIO30_PLUS_VOICES: &[OmniVoiceOption] = &[
    OmniVoiceOption { id: "longanlingxin", name: "龙安灵心", gender: "female", category: "plain", style: "知心温暖" },
    OmniVoiceOption { id: "longanlufeng", name: "龙安鲁风", gender: "male", category: "plain", style: "明亮开朗" },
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

pub const DEFAULT_DEEPSEEK_TTS_HTTP_URL: &str = "https://api.deepseek.com/v1/tools/tts";
pub const DEFAULT_DEEPSEEK_TTS_WS_URL: &str = "wss://api.deepseek.com/v1/tools/tts";
pub const DEFAULT_DEEPSEEK_ASR_URL: &str = "https://api.deepseek.com/v1/tools/asr";
pub const DEFAULT_OPENROUTER_TTS_URL: &str = "https://openrouter.ai/api/v1/chat/completions";
pub const DEFAULT_OPENROUTER_TTS_MODEL: &str = "openai/gpt-audio-mini";
pub const DEFAULT_OPENROUTER_ASR_URL: &str = "https://openrouter.ai/api/v1/chat/completions";
pub const DEFAULT_OPENROUTER_ASR_MODEL: &str = "google/gemini-3.8-flash";

/// Official DeepSeek `/v1/tools/tts` voices (first-class default TTS provider in OhMyBeni).
pub const DEEPSEEK_VOICES: &[OmniVoiceOption] = &[
    OmniVoiceOption {
        id: "stella",
        name: "Stella",
        gender: "female",
        category: "plain",
        style: "自然明亮、口语流畅（DeepSeek 默认推荐）",
    },
    OmniVoiceOption {
        id: "tide",
        name: "Tide",
        gender: "male",
        category: "plain",
        style: "低沉松弛、青年男声",
    },
];

/// Common OpenAI-compatible voice presets for the OpenRouter TTS template.
pub const OPENROUTER_VOICE_PRESETS: &[OmniVoiceOption] = &[
    OmniVoiceOption { id: "alloy", name: "Alloy", gender: "female", category: "plain", style: "中性平衡（默认）" },
    OmniVoiceOption { id: "nova", name: "Nova", gender: "female", category: "plain", style: "温暖明快女声" },
    OmniVoiceOption { id: "shimmer", name: "Shimmer", gender: "female", category: "plain", style: "清透柔和女声" },
    OmniVoiceOption { id: "echo", name: "Echo", gender: "male", category: "plain", style: "清晰自然男声" },
    OmniVoiceOption { id: "fable", name: "Fable", gender: "male", category: "plain", style: "故事感表达" },
    OmniVoiceOption { id: "onyx", name: "Onyx", gender: "male", category: "plain", style: "低沉厚重男声" },
];

/// Synthesized TTS audio returned by the unified provider-first router.
#[derive(Debug, Clone)]
pub enum SynthesizedTts {
    /// Raw 24 kHz mono s16le PCM bytes (DeepSeek, Bailian, OpenAI/OpenRouter `pcm`).
    Pcm24k { bytes: Vec<u8>, label: String },
    /// Decoded 48 kHz mono i16 PCM samples (WAV / transcoded audio from OpenRouter or custom endpoints).
    Pcm48k { samples: Vec<i16>, label: String },
    /// Route to platform-native offline `SystemTtsProvider` (Apple Gryphon Neural) / desktop fallback.
    UseSystem { voice_hint: Option<String> },
}

pub fn is_valid_tts_provider(provider: &str) -> bool {
    matches!(provider, "deepseek" | "system" | "bailian" | "openrouter" | "custom")
}

pub fn is_valid_asr_provider(provider: &str) -> bool {
    matches!(provider, "deepseek" | "system" | "bailian" | "openrouter" | "custom")
}

pub fn is_valid_asr_bailian_mode(mode: &str) -> bool {
    matches!(mode, "realtime_stream" | "http_batch")
}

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
    tts_provider: Option<String>,
    #[serde(default)]
    asr_provider: Option<String>,
    #[serde(default)]
    asr_bailian_mode: Option<String>,
    #[serde(default)]
    asr_openrouter_base_url: Option<String>,
    #[serde(default)]
    asr_openrouter_model: Option<String>,
    #[serde(default)]
    asr_custom_base_url: Option<String>,
    #[serde(default)]
    asr_custom_api_key: Option<String>,
    #[serde(default)]
    asr_custom_model: Option<String>,
    #[serde(default)]
    asr_custom_language: Option<String>,
    #[serde(default)]
    deepseek_tts_voice: Option<String>,
    #[serde(default)]
    deepseek_api_key: Option<String>,
    #[serde(default)]
    system_tts_voice: Option<String>,
    #[serde(default)]
    openrouter_base_url: Option<String>,
    #[serde(default)]
    openrouter_api_key: Option<String>,
    #[serde(default)]
    openrouter_model: Option<String>,
    #[serde(default)]
    openrouter_voice: Option<String>,
    #[serde(default)]
    openrouter_format: Option<String>,
    #[serde(default)]
    custom_tts_base_url: Option<String>,
    #[serde(default)]
    custom_tts_api_key: Option<String>,
    #[serde(default)]
    custom_tts_model: Option<String>,
    #[serde(default)]
    custom_tts_voice: Option<String>,
    #[serde(default)]
    custom_tts_format: Option<String>,
    #[serde(default)]
    tts_model: Option<String>,
    #[serde(default)]
    tts_voice: Option<String>,
    tts_voice_explicit: Option<bool>,
    voice_explicit: Option<bool>,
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
    #[serde(default)]
    barge_in_mode: Option<String>,
    #[serde(default)]
    gatekeeper_enabled: Option<bool>,
    #[serde(default)]
    gatekeeper_backend: Option<String>,
    #[serde(default)]
    gatekeeper_model: Option<String>,
    #[serde(default)]
    gatekeeper_timeout_ms: Option<u64>,
    #[serde(default)]
    gatekeeper_window_secs: Option<u64>,
    #[serde(default)]
    gemini_api_key: Option<String>,
    #[serde(default)]
    mailbox_ttl_secs: Option<u64>,
    #[serde(default)]
    mailbox_idle_coalesce_ms: Option<u64>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ConversationLanguage {
    #[default]
    Zh,
    En,
}

impl ConversationLanguage {
    pub fn code(self) -> &'static str {
        match self {
            Self::Zh => "zh",
            Self::En => "en",
        }
    }

    fn bailian_voice<'a>(self, model: &str, configured: &'a str) -> &'a str {
        if self == Self::En {
            if model.contains("audio-3.1") && configured == "longanwen_v3.1" {
                return "emily_v3.1";
            }
            if !is_audio31_model(model) && configured == "Serena" {
                return "Jennifer";
            }
        }
        configured
    }

    fn reply_instruction(self) -> &'static str {
        match self {
            Self::Zh => "Write and speak your replies to the user in Mandarin Chinese.",
            Self::En => "Write and speak your replies to the user in English.",
        }
    }
}

#[derive(Deserialize, Serialize)]
pub(crate) struct LanguageSetting {
    pub language: ConversationLanguage,
}

#[derive(Debug, Clone)]
pub struct OmniConfig {
    pub language: ConversationLanguage,
    tts_voice_explicit: bool,
    voice_explicit: bool,
    pub model: String,
    pub voice_architecture: String, // "layered" | "asr_worker_tts" | "omni_direct"
    /// Explicit provider-first TTS engine: "deepseek" | "system" | "bailian" | "openrouter" | "custom"
    pub tts_provider: String,
    /// Explicit provider-first ASR engine: "deepseek" | "system" | "bailian" | "openrouter" | "custom"
    pub asr_provider: String,
    /// Whether `asr_provider` was explicitly configured (persisted / env / patched) vs auto-defaulted.
    pub asr_provider_explicit: bool,
    /// Bailian ASR sub-mode: "realtime_stream" (live VAD-gated WS) | "http_batch" (qwen3-asr-flash HTTP, enable_itn=false)
    pub asr_bailian_mode: String,
    pub asr_openrouter_base_url: String,
    pub asr_openrouter_model: String,
    pub asr_custom_base_url: String,
    pub asr_custom_api_key: Option<String>,
    pub asr_custom_model: String,
    // None follows the conversation. An explicit empty string requests auto-detection.
    pub asr_custom_language: Option<String>,
    pub deepseek_tts_voice: String,
    pub deepseek_api_key: Option<String>,
    pub system_tts_voice: String,
    pub openrouter_base_url: String,
    pub openrouter_api_key: Option<String>,
    pub openrouter_model: String,
    pub openrouter_voice: String,
    pub openrouter_format: String,
    pub custom_tts_base_url: String,
    pub custom_tts_api_key: Option<String>,
    pub custom_tts_model: String,
    pub custom_tts_voice: String,
    pub custom_tts_format: String,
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
    pub robot_name: String,
    pub awake_window_secs: u64,
    pub wake_reply_text: String,
    pub vad_threshold: f32,
    pub vad_silence_ms: u64,
    pub mute_while_speaking: bool,
    pub barge_in_mode: String,
    pub gatekeeper_enabled: bool,
    pub gatekeeper_backend: String,
    pub gatekeeper_model: String,
    pub gatekeeper_timeout_ms: u64,
    pub gatekeeper_window_secs: u64,
    pub gemini_api_key: Option<String>,
    pub mailbox_ttl_secs: u64,
    pub mailbox_idle_coalesce_ms: u64,
    pub secret_path: PathBuf,
}

impl OmniConfig {
    /// Zero disables follow-up listening. Wake evidence belongs to one utterance only.
    pub(crate) fn single_command_wake(&self) -> bool {
        self.wake_mode == "wake_word" && self.awake_window_secs == 0
    }

    fn custom_asr_language(&self) -> &str {
        self.asr_custom_language.as_deref().unwrap_or(self.language.code())
    }

    fn effective_voice(&self, model: &str) -> &str {
        let (configured, explicit) = if is_audio31_model(model) {
            (&self.tts_voice, self.tts_voice_explicit)
        } else {
            (&self.voice, self.voice_explicit)
        };
        if explicit { configured } else { self.language.bailian_voice(model, configured) }
    }

    /// Active wake-word list combining `robot_name` (from SOUL settings) + user `wake_words`.
    pub fn effective_wake_words(&self) -> Vec<String> {
        crate::core::effective_wake_words(&self.robot_name, &self.wake_words)
    }
}

fn normalize_awake_window(secs: u64) -> u64 {
    if secs == 0 { 0 } else { secs.clamp(5, 120) }
}

#[derive(Debug, Clone, Serialize)]
pub struct OmniPublicStatus {
    pub configured: bool,
    pub provider: String,
    pub model: String,
    pub voice_architecture: String,
    pub tts_provider: String,
    pub asr_provider: String,
    pub asr_configured: bool,
    pub asr_bailian_mode: String,
    pub asr_openrouter_base_url: String,
    pub asr_openrouter_model: String,
    pub asr_custom_base_url: String,
    pub asr_custom_configured: bool,
    pub asr_custom_key_masked: Option<String>,
    pub asr_custom_model: String,
    pub asr_custom_language: String,
    pub asr_custom_follow_language: bool,
    pub deepseek_tts_voice: String,
    pub deepseek_key_configured: bool,
    pub deepseek_key_masked: Option<String>,
    pub deepseek_key_source: Option<String>,
    pub system_tts_voice: String,
    pub openrouter_base_url: String,
    pub openrouter_configured: bool,
    pub openrouter_key_masked: Option<String>,
    pub openrouter_key_source: Option<String>,
    pub openrouter_model: String,
    pub openrouter_voice: String,
    pub openrouter_format: String,
    pub custom_tts_base_url: String,
    pub custom_tts_configured: bool,
    pub custom_tts_key_masked: Option<String>,
    pub custom_tts_model: String,
    pub custom_tts_voice: String,
    pub custom_tts_format: String,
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
    pub robot_name: String,
    pub awake_window_secs: u64,
    pub wake_reply_text: String,
    pub vad_threshold: f32,
    pub vad_silence_ms: u64,
    pub mute_while_speaking: bool,
    pub barge_in_mode: String,
    pub gatekeeper_enabled: bool,
    pub gatekeeper_backend: String,
    pub gatekeeper_model: String,
    pub gatekeeper_timeout_ms: u64,
    pub gatekeeper_window_secs: u64,
    pub gemini_key_configured: bool,
    pub gemini_key_masked: Option<String>,
    /// The Bailian key slot holds a Token Plan subscription key (`ws_base_url` on a token-plan host).
    pub bailian_token_plan: bool,
    pub mailbox_ttl_secs: u64,
    pub mailbox_idle_coalesce_ms: u64,
    pub api_key_masked: Option<String>,
    pub secret_path: String,
    pub voices: &'static [OmniVoiceOption],
    pub tts_voices: &'static [OmniVoiceOption],
    pub deepseek_voices: &'static [OmniVoiceOption],
    pub openrouter_voices: &'static [OmniVoiceOption],
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kws: Option<beni_kws::KwsEngineStatus>,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct OmniConfigPatch {
    pub api_key: Option<String>,
    pub ws_base_url: Option<String>,
    pub model: Option<String>,
    pub voice_architecture: Option<String>,
    pub tts_provider: Option<String>,
    pub asr_provider: Option<String>,
    pub asr_bailian_mode: Option<String>,
    pub asr_openrouter_base_url: Option<String>,
    pub asr_openrouter_model: Option<String>,
    pub asr_custom_base_url: Option<String>,
    pub asr_custom_api_key: Option<String>,
    pub asr_custom_model: Option<String>,
    pub asr_custom_language: Option<String>,
    pub asr_custom_follow_language: Option<bool>,
    pub deepseek_tts_voice: Option<String>,
    pub deepseek_api_key: Option<String>,
    pub system_tts_voice: Option<String>,
    pub openrouter_base_url: Option<String>,
    pub openrouter_api_key: Option<String>,
    pub openrouter_model: Option<String>,
    pub openrouter_voice: Option<String>,
    pub openrouter_format: Option<String>,
    pub custom_tts_base_url: Option<String>,
    pub custom_tts_api_key: Option<String>,
    pub custom_tts_model: Option<String>,
    pub custom_tts_voice: Option<String>,
    pub custom_tts_format: Option<String>,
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
    pub gatekeeper_enabled: Option<bool>,
    pub gatekeeper_backend: Option<String>,
    pub gatekeeper_model: Option<String>,
    pub gatekeeper_timeout_ms: Option<u64>,
    pub gatekeeper_window_secs: Option<u64>,
    pub gemini_api_key: Option<String>,
    pub mailbox_ttl_secs: Option<u64>,
    pub mailbox_idle_coalesce_ms: Option<u64>,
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
        // Never allow single-char entries (e.g. stray "嗨" in older saved configs) to trigger wake
        if norm.chars().count() < 2 {
            continue;
        }
        if !out.contains(&norm) {
            out.push(norm.clone());
        }
        // Strip leading greeting from a multi-word wake phrase (e.g. "hibeni" -> also match "beni")
        for g in ["hey", "hi", "hei", "hello", "ok", "okay", "嘿", "嗨", "哈喽", "喂", "你好"] {
            if let Some(rest) = norm.strip_prefix(g) {
                if rest.chars().count() >= 2 && !out.contains(&rest.to_string()) {
                    out.push(rest.to_string());
                }
            }
        }
        if ["beni", "benn", "benny", "benni", "班尼", "本尼", "巴尼", "板尼"]
            .iter()
            .any(|k| norm.contains(k))
        {
            has_beni_family = true;
        }
    }

    if has_beni_family {
        for alias in [
            "beni", "benny", "benni", "bennie", "benn", "banni",
            "bunny", "bunn", "barney",
            "heyben", "hiben", "heiben", "helloben", "okben",
            "heypenny", "hipenny",
            "班尼", "本尼", "巴尼", "板尼", "半尼", "搬尼", "班妮", "白米", "斑米",
            // Greeting-prefixed only so plain Mandarin "把你..." / "白你..." never false-triggers wake
            "嘿把你", "嗨把你", "hey把你", "hi把你",
            "嘿白你", "嗨白你", "hey白你", "hi白你",
            "嘿拜你", "嗨拜你", "嘿百你", "嗨百你",
        ] {
            if !out.iter().any(|p| p == alias) {
                out.push(alias.to_string());
            }
        }
    }
    out
}

/// General phonetic normalization for any English wake name:
/// collapses repeated letters (`benny -> beny`, `millo -> milo`, `banny -> bany`),
/// normalizes trailing `-ie/-ey/-ee/-y` -> `-i`, and simplifies `ph -> f`, `ck -> k`.
fn en_phonetic_norm(word: &str) -> String {
    let lower = word.to_ascii_lowercase().replace("ph", "f").replace("ck", "k");
    let mut collapsed = String::with_capacity(lower.len());
    let mut prev: Option<char> = None;
    for ch in lower.chars() {
        if !ch.is_ascii_alphabetic() {
            continue;
        }
        if prev != Some(ch) {
            collapsed.push(ch);
            prev = Some(ch);
        }
    }
    if collapsed.len() >= 3 {
        for suf in ["ie", "ey", "ee", "y"] {
            if let Some(stem) = collapsed.strip_suffix(suf) {
                if stem.len() >= 2 {
                    return format!("{stem}i");
                }
            }
        }
    }
    collapsed
}

fn small_levenshtein(a: &str, b: &str) -> usize {
    let ac: Vec<char> = a.chars().collect();
    let bc: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=bc.len()).collect();
    let mut cur = vec![0usize; bc.len() + 1];
    for (i, &ca) in ac.iter().enumerate() {
        cur[0] = i + 1;
        for (j, &cb) in bc.iter().enumerate() {
            let cost = usize::from(ca != cb);
            cur[j + 1] = (prev[j + 1] + 1).min(cur[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[bc.len()]
}

fn is_greeting_token(tok: &str) -> bool {
    matches!(
        tok,
        "hey"
            | "hi"
            | "hei"
            | "hello"
            | "ok"
            | "okay"
            | "key"
            | "kay"
            | "嘿"
            | "嗨"
            | "黑"
            | "海"
            | "哈喽"
            | "你好"
            | "喂"
    )
}

fn is_common_en_stopword(norm_word: &str) -> bool {
    matches!(
        norm_word,
        "been"
            | "ben"
            | "best"
            | "bend"
            | "bent"
            | "beat"
            | "bone"
            | "born"
            | "bank"
            | "band"
            | "back"
            | "ball"
            | "bill"
            | "bite"
            | "bold"
            | "bowl"
            | "burn"
            | "busi"
            | "bodi"
            | "babi"
            | "mind"
            | "mine"
            | "mile"
            | "milk"
            | "mild"
            | "more"
            | "move"
            | "mode"
            | "most"
            | "note"
            | "none"
            | "nice"
            | "name"
            | "near"
            | "neck"
            | "need"
            | "news"
            | "next"
            | "nine"
            | "non"
            | "nose"
            | "navi"
            | "menu"
            | "mani"
            | "mini"
            | "monei"
            | "moni"
            | "peni"
            | "pani"
            | "poni"
            | "never"
            | "over"
            | "have"
            | "this"
            | "that"
            | "with"
            | "from"
            | "they"
            | "what"
            | "when"
            | "then"
            | "than"
            | "into"
            | "good"
            | "very"
            | "just"
            | "like"
            | "time"
            | "here"
            | "come"
            | "make"
            | "know"
            | "take"
            | "want"
            | "give"
            | "pass"
    )
}

fn is_common_zh_bigram_stopword(s: &str) -> bool {
    matches!(
        s,
        "把你"
            | "帮你"
            | "给你"
            | "被你"
            | "比你"
            | "跟你"
            | "和你"
            | "怕你"
            | "看你"
            | "让你"
            | "叫你"
            | "问你"
            | "找你"
            | "等你"
            | "对你"
            | "向你"
            | "替你"
            | "陪你"
            | "随你"
            | "听你"
            | "懂你"
            | "信你"
            | "想你"
            | "爱你"
            | "为你"
            | "白你"
            | "只要"
            | "自己"
            | "这样"
            | "那个"
            | "这个"
            | "不是"
            | "可以"
            | "因为"
            | "所以"
            | "如果"
            | "但是"
            | "然后"
            | "就是"
            | "没有"
            | "已经"
            | "现在"
            | "时候"
            | "什么"
            | "怎么"
    )
}

fn extract_phonetic_stems(wake_words: &[String]) -> (Vec<String>, Vec<Vec<String>>) {
    use pinyin::ToPinyin;

    let mut en_stems: Vec<String> = Vec::new();
    let mut zh_stems: Vec<Vec<String>> = Vec::new();

    for raw in wake_words {
        let (norm, _) = normalize_for_wake(raw);
        if norm.chars().count() < 2 {
            continue;
        }
        let mut core = norm.as_str();
        for g in ["hey", "hi", "hei", "hello", "ok", "okay", "嘿", "嗨", "哈喽", "喂", "你好"] {
            if let Some(rest) = core.strip_prefix(g) {
                if rest.chars().count() >= 2 {
                    core = rest;
                    break;
                }
            }
        }
        if core.is_ascii() && core.len() >= 3 && core.chars().all(|c| c.is_ascii_alphabetic()) {
            let ph = en_phonetic_norm(core);
            if ph.len() >= 3 && !en_stems.contains(&ph) {
                en_stems.push(ph);
            }
        } else if core.chars().count() >= 2
            && core.chars().all(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))
        {
            let pys: Vec<String> = core
                .chars()
                .filter_map(|c| c.to_pinyin().map(|p| p.plain().to_string()))
                .collect();
            if pys.len() >= 2 && !zh_stems.contains(&pys) {
                zh_stems.push(pys);
            }
        }
    }

    (en_stems, zh_stems)
}

/// General phonetic wake matching for both English names (double-letter collapse, trailing vowel
/// normalization, edit-dist <= 1 with same initial letter + stopword guard) and Mandarin names
/// (toneless pinyin sequence match + common function-bigram guard + bilingual greeting fusion).
fn match_wake_phonetic_end(clean: &str, wake_words: &[String]) -> Option<usize> {
    use pinyin::ToPinyin;

    let (en_stems, zh_stems) = extract_phonetic_stems(wake_words);
    if en_stems.is_empty() && zh_stems.is_empty() {
        return None;
    }

    // 1. Tokenize leading spans (ASCII word runs or individual CJK chars) up to 14 leading tokens.
    #[derive(Clone)]
    struct Tok {
        text: String,
        is_ascii: bool,
        is_cjk: bool,
        start_byte: usize,
        end_byte: usize,
        norm_char_pos: usize,
    }
    let mut toks: Vec<Tok> = Vec::new();
    let mut norm_chars = 0usize;
    let mut idx = 0usize;
    let bytes = clean.as_bytes();
    while idx < bytes.len() && toks.len() < 16 {
        let ch = clean[idx..].chars().next()?;
        let ch_len = ch.len_utf8();
        if is_wake_ignored_char(ch) {
            idx += ch_len;
            continue;
        }
        if ch.is_ascii_alphabetic() {
            let start = idx;
            let start_pos = norm_chars;
            while idx < bytes.len() {
                let c2 = clean[idx..].chars().next()?;
                if c2.is_ascii_alphabetic() {
                    idx += c2.len_utf8();
                    norm_chars += 1;
                } else {
                    break;
                }
            }
            toks.push(Tok {
                text: clean[start..idx].to_ascii_lowercase(),
                is_ascii: true,
                is_cjk: false,
                start_byte: start,
                end_byte: idx,
                norm_char_pos: start_pos,
            });
        } else if ('\u{4e00}'..='\u{9fff}').contains(&ch) {
            let start = idx;
            let start_pos = norm_chars;
            idx += ch_len;
            norm_chars += 1;
            toks.push(Tok {
                text: ch.to_string(),
                is_ascii: false,
                is_cjk: true,
                start_byte: start,
                end_byte: idx,
                norm_char_pos: start_pos,
            });
        } else {
            idx += ch_len;
            norm_chars += 1;
        }
    }

    let mut best_end: Option<usize> = None;
    let mut record = |end: usize| {
        if best_end.is_none_or(|prev| end > prev) {
            best_end = Some(end);
        }
    };

    let check_en_candidate = |cand_raw: &str, after_greeting: bool| -> bool {
        let cand = en_phonetic_norm(cand_raw);
        if cand.len() < 3 {
            return false;
        }
        for stem in &en_stems {
            if cand == *stem {
                return true;
            }
            let dist = small_levenshtein(&cand, stem);
            if dist == 1 && (cand.len() >= 4 || (after_greeting && cand.len() >= 3)) {
                if is_common_en_stopword(&cand) {
                    continue;
                }
                let c0 = cand.as_bytes()[0];
                let s0 = stem.as_bytes()[0];
                let same_init = c0 == s0
                    || (after_greeting
                        && matches!((c0, s0), (b'b', b'p') | (b'p', b'b') | (b'd', b't') | (b't', b'd')));
                if same_init {
                    return true;
                }
            }
        }
        false
    };

    // 2. General English phonetic matching (single word, greeting-fused word like "Heybini",
    //    or greeting + split 2-syllable join like "Kay my lo" -> "mylo" ~ "milo").
    if !en_stems.is_empty() {
        for (i, tok) in toks.iter().enumerate() {
            if tok.norm_char_pos > 8 {
                break;
            }
            if !tok.is_ascii {
                continue;
            }
            let after_greeting = i > 0 && is_greeting_token(&toks[i - 1].text);
            if check_en_candidate(&tok.text, after_greeting) {
                record(tok.end_byte);
            }
            // Handle greeting fused with name without spaces (e.g. "Heybini", "HiMilo")
            for g in ["hey", "hi", "hei", "hello", "ok", "okay"] {
                if let Some(rest) = tok.text.strip_prefix(g) {
                    if rest.len() >= 3 && check_en_candidate(rest, true) {
                        record(tok.end_byte);
                    }
                }
            }
            // Handle greeting + split 2-part English name (e.g. "Kay my lo" -> "mylo" vs "milo")
            if after_greeting && i + 1 < toks.len() && toks[i + 1].is_ascii {
                let joined = format!("{}{}", tok.text, toks[i + 1].text);
                if joined.len() <= 10 && check_en_candidate(&joined, true) {
                    record(toks[i + 1].end_byte);
                }
            }
        }
    }

    // 3. General Mandarin toneless-pinyin sequence matching + mixed greeting+initial+CJK ("Hey b你").
    if !zh_stems.is_empty() {
        for (i, tok) in toks.iter().enumerate() {
            if tok.norm_char_pos > 8 {
                break;
            }
            let after_greeting = i > 0 && is_greeting_token(&toks[i - 1].text);

            // Mixed bilingual form after explicit greeting: e.g. "Hey b你" -> initial "b" + pinyin "ni"
            if after_greeting
                && tok.is_ascii
                && tok.text.len() == 1
                && i + 1 < toks.len()
                && toks[i + 1].is_cjk
            {
                if let Some(py2) = toks[i + 1]
                    .text
                    .chars()
                    .next()
                    .and_then(|c| c.to_pinyin())
                    .map(|p| p.plain())
                {
                    let init_char = tok.text.as_bytes()[0];
                    if zh_stems.iter().any(|st| {
                        st.len() == 2
                            && st[0].as_bytes().first() == Some(&init_char)
                            && st[1] == py2
                    }) {
                        record(toks[i + 1].end_byte);
                    }
                }
            }

            if !tok.is_cjk {
                continue;
            }
            for target_pys in &zh_stems {
                let m = target_pys.len();
                if i + m > toks.len() {
                    continue;
                }
                let slice = &toks[i..i + m];
                if !slice.iter().all(|t| t.is_cjk) {
                    continue;
                }
                // Ensure no huge gap or punctuation split; allow raw consecutive CJK tokens
                let matched_py = slice.iter().zip(target_pys.iter()).all(|(t, tp)| {
                    t.text
                        .chars()
                        .next()
                        .and_then(|c| c.to_pinyin())
                        .is_some_and(|p| p.plain() == tp.as_str())
                });
                if !matched_py {
                    continue;
                }
                if m == 2 && !after_greeting {
                    let bigram = format!("{}{}", slice[0].text, slice[1].text);
                    if is_common_zh_bigram_stopword(&bigram) {
                        continue;
                    }
                }
                let _ = slice[0].start_byte;
                record(slice[m - 1].end_byte);
            }
        }
    }

    best_end
}

/// Dual-engine corroboration when Stage-1A Sherpa-ONNX already spotted a 2-char Chinese bare
/// call-name (e.g. `团子`, `豆包`) AND Stage-2 Apple Speech produced a near-rhyme leading bigram
/// (e.g. `船子往前走。` or `肉包讲个故事`): requires exact 2nd-syllable pinyin match AND shared
/// 1st-syllable Mandarin rhyme final, while still blocking common function-word bigrams.
pub fn corroborate_bare_kws_with_stage2(bare_kw: &str, stage2_text: &str) -> WakeMatch {
    use pinyin::ToPinyin;

    let kw_chars: Vec<char> = bare_kw
        .chars()
        .filter(|c| ('\u{4e00}'..='\u{9fff}').contains(c))
        .collect();
    if kw_chars.len() != 2 {
        return WakeMatch::NoMatch;
    }
    let (Some(kp0), Some(kp1)) = (
        kw_chars[0].to_pinyin().map(|p| p.plain()),
        kw_chars[1].to_pinyin().map(|p| p.plain()),
    ) else {
        return WakeMatch::NoMatch;
    };

    let clean = stage2_text.trim();
    let leading: Vec<(char, usize)> = clean
        .char_indices()
        .filter(|(_, c)| !is_wake_ignored_char(*c))
        .take(4)
        .map(|(idx, c)| (c, idx + c.len_utf8()))
        .collect();
    if leading.len() < 2 {
        return WakeMatch::NoMatch;
    }

    fn strip_init(py: &str) -> &str {
        for init in [
            "zh", "ch", "sh", "b", "p", "m", "f", "d", "t", "n", "l", "g", "k", "h", "j", "q",
            "x", "r", "z", "c", "s", "y", "w",
        ] {
            if let Some(rest) = py.strip_prefix(init) {
                if !rest.is_empty() {
                    return rest;
                }
            }
        }
        py
    }
    let kw_rhyme0 = strip_init(kp0);

    for start in 0..=1usize {
        if start + 2 > leading.len() {
            break;
        }
        let (c0, _) = leading[start];
        let (c1, end_byte) = leading[start + 1];
        if !('\u{4e00}'..='\u{9fff}').contains(&c0) || !('\u{4e00}'..='\u{9fff}').contains(&c1) {
            continue;
        }
        let bigram = format!("{c0}{c1}");
        if is_common_zh_bigram_stopword(&bigram) {
            continue;
        }
        let (Some(cp0), Some(cp1)) = (
            c0.to_pinyin().map(|p| p.plain()),
            c1.to_pinyin().map(|p| p.plain()),
        ) else {
            continue;
        };
        if cp1 == kp1 && strip_init(cp0) == kw_rhyme0 {
            let tail = clean[end_byte..]
                .trim_start_matches(|c: char| {
                    is_wake_ignored_char(c) || matches!(c, '呀' | '啊' | '呐' | '哦' | '呢')
                })
                .trim();
            return if tail.is_empty() {
                WakeMatch::WakeOnly
            } else {
                WakeMatch::WakeWithCommand(tail.to_string())
            };
        }
    }
    WakeMatch::NoMatch
}

/// Match a wake word in Chinese/English ASR output (punctuation/space-insensitive + general
/// bilingual phonetic matching across custom names) and split out any immediate trailing command.
pub fn match_wake_word(transcript: &str, wake_words: &[String]) -> WakeMatch {
    match_wake_word_depth(transcript, wake_words, 0)
}

fn match_wake_word_depth(transcript: &str, wake_words: &[String], depth: u8) -> WakeMatch {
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

    // General bilingual phonetic pass (covers SpeechAnalyzer phonetic variations for ANY custom name
    // like "嗨 Banny。", "Beny奔你。", "Heybini", "Hey Millo站起来", "豆宝讲个故事", etc.)
    if let Some(phonetic_end) = match_wake_phonetic_end(clean, wake_words) {
        if best_orig_end.is_none_or(|prev| phonetic_end > prev) {
            best_orig_end = Some(phonetic_end);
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
    } else if depth < 2 {
        // Handle natural repeated calling ("Beni, Beni", "Beny奔你。", "班尼班尼，站起来") cleanly!
        match match_wake_word_depth(stripped, wake_words, depth + 1) {
            WakeMatch::WakeOnly => WakeMatch::WakeOnly,
            WakeMatch::WakeWithCommand(inner) => WakeMatch::WakeWithCommand(inner),
            WakeMatch::NoMatch => WakeMatch::WakeWithCommand(stripped.to_string()),
        }
    } else {
        WakeMatch::WakeWithCommand(stripped.to_string())
    }
}

struct LiveSession {
    ws: WsConn,
    language: ConversationLanguage,
    model: String,
    pending_calls: HashSet<String>,
    voice: String,
    spoken: bool,
}

struct WarmAsrConn {
    ws: WsConn,
    corpus_key: String,
    language: ConversationLanguage,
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
    reply_language: ConversationLanguage,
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

/// Commands sent from real-time VAD capture loop into an active incremental ASR stream.
enum StreamAsrCmd {
    Append(Vec<u8>),
    Commit(oneshot::Sender<Result<String>>),
    Abort,
}

/// Handle to an active VAD-gated incremental streaming ASR turn (`qwen3-asr-flash-realtime`).
pub struct RealtimeAsrStreamHandle {
    cmd_tx: mpsc::Sender<StreamAsrCmd>,
    delta_rx: Option<mpsc::Receiver<String>>,
}

impl RealtimeAsrStreamHandle {
    pub fn take_delta_rx(&mut self) -> Option<mpsc::Receiver<String>> {
        self.delta_rx.take()
    }

    /// Non-blocking PCM push suitable for 10 ms real-time AEC/VAD loops.
    pub fn try_push_pcm(&self, pcm16k_le: Vec<u8>) -> bool {
        if pcm16k_le.is_empty() {
            return true;
        }
        self.cmd_tx.try_send(StreamAsrCmd::Append(pcm16k_le)).is_ok()
    }

    /// Signal end-of-speech (`input_audio_buffer.commit`) and await the finalized transcript.
    pub async fn commit(self) -> Result<String> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(StreamAsrCmd::Commit(tx))
            .await
            .map_err(|_| anyhow!("Realtime ASR stream task ended before commit"))?;
        tokio::time::timeout(Duration::from_secs(12), rx)
            .await
            .context("Timed out waiting for Realtime ASR commit result")?
            .map_err(|_| anyhow!("Realtime ASR stream closed before returning transcript"))?
    }

    /// Abort an abandoned/discarded utterance cleanly without polluting the warm WS pool.
    pub fn abort(self) {
        let _ = self.cmd_tx.try_send(StreamAsrCmd::Abort);
    }
}

pub struct OmniRealtimeManager {
    config: RwLock<OmniConfig>,
    // Serialize patches without holding the reader lock across a DSH request.
    config_writer: Mutex<()>,
    bridge_token: String,
    live: Mutex<Option<LiveSession>>,
    asr_ws: Mutex<Option<WarmAsrConn>>,
    stream_asr_ws: Mutex<Option<WarmAsrConn>>,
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

/// A validated patch remains private until the selected worker confirms it.
/// Dropping the update (including request cancellation) discards the staged file.
pub(crate) struct PreparedOmniConfig<'a> {
    manager: &'a OmniRealtimeManager,
    _writer: tokio::sync::MutexGuard<'a, ()>,
    candidate: OmniConfig,
    staged: StagedConfigFile,
    reset_caches: bool,
}

struct StagedConfigFile(PathBuf);

impl Drop for StagedConfigFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

impl PreparedOmniConfig<'_> {
    pub(crate) fn candidate(&self) -> &OmniConfig {
        &self.candidate
    }

    pub(crate) async fn commit(self) -> Result<OmniPublicStatus> {
        let mut live = self.manager.config.write().await;
        let mut next = self.candidate;
        // These independent settings may have changed during model confirmation.
        next.language = live.language;
        next.robot_name = live.robot_name.clone();
        // Publish both changes together, with no cancellation point between them.
        std::fs::rename(&self.staged.0, &next.secret_path)?;
        *live = next;
        drop(live);
        if self.reset_caches {
            self.manager.reset_config_caches().await;
        }
        Ok(self.manager.public_status().await)
    }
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
            .unwrap_or_else(|| "asr_worker_tts".into());

        let deepseek_tts_voice = file_cfg
            .as_ref()
            .and_then(|f| f.deepseek_tts_voice.clone())
            .map(|s| s.trim().to_lowercase())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "stella".into());

        let deepseek_api_key = file_cfg
            .as_ref()
            .and_then(|f| f.deepseek_api_key.clone())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        let system_tts_voice = file_cfg
            .as_ref()
            .and_then(|f| f.system_tts_voice.clone())
            .map(|s| s.trim().to_string())
            .unwrap_or_default();

        let openrouter_base_url = file_cfg
            .as_ref()
            .and_then(|f| f.openrouter_base_url.clone())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| DEFAULT_OPENROUTER_TTS_URL.into());

        let openrouter_api_key = file_cfg
            .as_ref()
            .and_then(|f| f.openrouter_api_key.clone())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        let openrouter_model = file_cfg
            .as_ref()
            .and_then(|f| f.openrouter_model.clone())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty() && s != "openai/openai-tts-1")
            .unwrap_or_else(|| DEFAULT_OPENROUTER_TTS_MODEL.into());

        let openrouter_voice = file_cfg
            .as_ref()
            .and_then(|f| f.openrouter_voice.clone())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "alloy".into());

        let openrouter_format = file_cfg
            .as_ref()
            .and_then(|f| f.openrouter_format.clone())
            .map(|s| s.trim().to_lowercase())
            .filter(|s| matches!(s.as_str(), "pcm" | "wav" | "mp3"))
            .unwrap_or_else(|| "pcm".into());

        let custom_tts_base_url = file_cfg
            .as_ref()
            .and_then(|f| f.custom_tts_base_url.clone())
            .map(|s| s.trim().to_string())
            .unwrap_or_default();

        let custom_tts_api_key = file_cfg
            .as_ref()
            .and_then(|f| f.custom_tts_api_key.clone())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        let custom_tts_model = file_cfg
            .as_ref()
            .and_then(|f| f.custom_tts_model.clone())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "tts-1".into());

        let custom_tts_voice = file_cfg
            .as_ref()
            .and_then(|f| f.custom_tts_voice.clone())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "alloy".into());

        let custom_tts_format = file_cfg
            .as_ref()
            .and_then(|f| f.custom_tts_format.clone())
            .map(|s| s.trim().to_lowercase())
            .filter(|s| matches!(s.as_str(), "pcm" | "wav" | "mp3"))
            .unwrap_or_else(|| "wav".into());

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

        let has_deepseek_key = resolve_deepseek_api_key_from(deepseek_api_key.as_deref(), &path).is_some();
        let tts_provider = file_cfg
            .as_ref()
            .and_then(|f| f.tts_provider.clone())
            .map(|s| s.trim().to_lowercase())
            .filter(|s| is_valid_tts_provider(s))
            .or_else(|| {
                std::env::var("OHMYBENI_TTS_PROVIDER")
                    .ok()
                    .map(|s| s.trim().to_lowercase())
                    .filter(|s| is_valid_tts_provider(s))
            })
            .unwrap_or_else(|| {
                if has_deepseek_key {
                    "deepseek".into()
                } else if api_key.is_some() {
                    "bailian".into()
                } else {
                    "deepseek".into()
                }
            });

        let explicit_asr_provider = file_cfg
            .as_ref()
            .and_then(|f| f.asr_provider.clone())
            .map(|s| s.trim().to_lowercase())
            .filter(|s| is_valid_asr_provider(s))
            .or_else(|| {
                std::env::var("OHMYBENI_ASR_PROVIDER")
                    .ok()
                    .map(|s| s.trim().to_lowercase())
                    .filter(|s| is_valid_asr_provider(s))
            });
        let asr_provider_explicit = explicit_asr_provider.is_some();
        let asr_provider = explicit_asr_provider.unwrap_or_else(|| {
            if has_deepseek_key {
                "deepseek".into()
            } else if api_key.is_some() {
                "bailian".into()
            } else {
                "deepseek".into()
            }
        });

        let asr_bailian_mode = file_cfg
            .as_ref()
            .and_then(|f| f.asr_bailian_mode.clone())
            .map(|s| s.trim().to_lowercase())
            .filter(|s| is_valid_asr_bailian_mode(s))
            .unwrap_or_else(|| "realtime_stream".into());

        let asr_openrouter_base_url = file_cfg
            .as_ref()
            .and_then(|f| f.asr_openrouter_base_url.clone())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| DEFAULT_OPENROUTER_ASR_URL.into());

        let asr_openrouter_model = file_cfg
            .as_ref()
            .and_then(|f| f.asr_openrouter_model.clone())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| DEFAULT_OPENROUTER_ASR_MODEL.into());

        let asr_custom_base_url = file_cfg
            .as_ref()
            .and_then(|f| f.asr_custom_base_url.clone())
            .map(|s| s.trim().to_string())
            .unwrap_or_default();

        let asr_custom_api_key = file_cfg
            .as_ref()
            .and_then(|f| f.asr_custom_api_key.clone())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        let asr_custom_model = file_cfg
            .as_ref()
            .and_then(|f| f.asr_custom_model.clone())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "whisper-1".into());

        let asr_custom_language = file_cfg
            .as_ref()
            .and_then(|f| f.asr_custom_language.clone())
            .map(|s| s.trim().to_string());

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
            .unwrap_or_else(|| "low".into());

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
            .map(normalize_awake_window)
            .unwrap_or(30);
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

        let gatekeeper_enabled = file_cfg
            .as_ref()
            .and_then(|f| f.gatekeeper_enabled)
            .unwrap_or(true);
        let gatekeeper_backend = file_cfg
            .as_ref()
            .and_then(|f| f.gatekeeper_backend.clone())
            .map(|s| s.trim().to_lowercase())
            .filter(|s| crate::gatekeeper::is_valid_gatekeeper_backend(s))
            .unwrap_or_else(|| "deepseek".into());
        let gatekeeper_model = file_cfg
            .as_ref()
            .and_then(|f| f.gatekeeper_model.clone())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| crate::gatekeeper::DEFAULT_GATEKEEPER_DEEPSEEK_MODEL.into());
        let gatekeeper_timeout_ms = file_cfg
            .as_ref()
            .and_then(|f| f.gatekeeper_timeout_ms)
            .unwrap_or(crate::gatekeeper::DEFAULT_GATEKEEPER_TIMEOUT_MS)
            .clamp(800, 10_000);
        let gatekeeper_window_secs = file_cfg
            .as_ref()
            .and_then(|f| f.gatekeeper_window_secs)
            .unwrap_or(crate::gatekeeper::DEFAULT_GATEKEEPER_WINDOW_SECS)
            .clamp(20, 60);
        let gemini_api_key = file_cfg
            .as_ref()
            .and_then(|f| f.gemini_api_key.clone())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let mailbox_ttl_secs = file_cfg
            .as_ref()
            .and_then(|f| f.mailbox_ttl_secs)
            .unwrap_or(crate::gatekeeper::DEFAULT_MAILBOX_TTL_SECS)
            .clamp(5, 180);
        let mailbox_idle_coalesce_ms = file_cfg
            .as_ref()
            .and_then(|f| f.mailbox_idle_coalesce_ms)
            .unwrap_or(crate::gatekeeper::DEFAULT_MAILBOX_IDLE_COALESCE_MS)
            .clamp(0, 2000);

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

        let language_path = path.with_file_name("conversation-language.json");
        let language = match std::fs::read(&language_path) {
            Ok(bytes) => serde_json::from_slice::<LanguageSetting>(&bytes)
                .map(|settings| Some(settings.language))
                .unwrap_or_else(|err| {
                    warn!("Invalid conversation language setting: {err}");
                    None
                }),
            Err(err) => {
                if err.kind() != std::io::ErrorKind::NotFound {
                    warn!("Could not read conversation language: {err}");
                }
                None
            }
        };
        let mgr = Arc::new(Self {
            config_writer: Mutex::new(()),
            config: RwLock::new(OmniConfig {
                language: language.unwrap_or_default(),
                // Older files wrote default IDs on every unrelated settings save.
                tts_voice_explicit: file_cfg.as_ref().and_then(|f| f.tts_voice_explicit).unwrap_or(false),
                voice_explicit: file_cfg.as_ref().and_then(|f| f.voice_explicit).unwrap_or(false)
                    || std::env::var("OHMYBENI_BAILIAN_VOICE").is_ok_and(|v| !v.trim().is_empty()),
                model,
                voice_architecture,
                tts_provider,
                asr_provider,
                asr_provider_explicit,
                asr_bailian_mode,
                asr_openrouter_base_url,
                asr_openrouter_model,
                asr_custom_base_url,
                asr_custom_api_key,
                asr_custom_model,
                asr_custom_language,
                deepseek_tts_voice,
                deepseek_api_key,
                system_tts_voice,
                openrouter_base_url,
                openrouter_api_key,
                openrouter_model,
                openrouter_voice,
                openrouter_format,
                custom_tts_base_url,
                custom_tts_api_key,
                custom_tts_model,
                custom_tts_voice,
                custom_tts_format,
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
                robot_name: crate::core::DEFAULT_ROBOT_NAME.to_string(),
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
                gatekeeper_enabled,
                gatekeeper_backend,
                gatekeeper_model,
                gatekeeper_timeout_ms,
                gatekeeper_window_secs,
                gemini_api_key,
                mailbox_ttl_secs,
                mailbox_idle_coalesce_ms,
                secret_path: path,
            }),
            bridge_token: format!("omni-{}", uuid::Uuid::new_v4().simple()),
            live: Mutex::new(None),
            asr_ws: Mutex::new(None),
            stream_asr_ws: Mutex::new(None),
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

    pub async fn conversation_language(&self) -> ConversationLanguage {
        self.config.read().await.language
    }

    pub async fn set_conversation_language(&self, language: ConversationLanguage) -> Result<()> {
        let mut cfg = self.config.write().await;
        let path = cfg.secret_path.with_file_name("conversation-language.json");
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            tokio::fs::create_dir_all(parent).await?;
        }
        let tmp = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
        tokio::fs::write(&tmp, serde_json::to_vec(&LanguageSetting { language })?).await?;
        if let Err(err) = tokio::fs::rename(&tmp, &path).await {
            let _ = tokio::fs::remove_file(tmp).await;
            return Err(err.into());
        }
        cfg.language = language;
        Ok(())
    }

    pub fn try_wake_words(&self) -> Vec<String> {
        self.config
            .try_read()
            .map(|c| c.wake_words.clone())
            .unwrap_or_default()
    }

    /// Sync the authoritative user-facing robot call-name from SOUL settings and refresh
    /// warm ASR connections so hotword bias (`corpus.text`) takes effect immediately.
    pub async fn set_robot_name(&self, name: &str) {
        let normalized = crate::core::normalize_robot_name(name);
        {
            let mut cfg = self.config.write().await;
            if cfg.robot_name == normalized {
                return;
            }
            cfg.robot_name = normalized;
        }
        if let Some(mut stale) = self.asr_ws.lock().await.take() {
            let _ = stale.ws.close(None).await;
        }
        if let Some(mut stale) = self.stream_asr_ws.lock().await.take() {
            let _ = stale.ws.close(None).await;
        }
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

    pub async fn has_cloud_asr_configured(&self) -> bool {
        let cfg = self.config.read().await;
        match cfg.asr_provider.as_str() {
            "deepseek" => resolve_deepseek_api_key(&cfg).is_some(),
            "bailian" => cfg.api_key.as_deref().is_some_and(|k| !k.trim().is_empty()),
            "openrouter" => resolve_openrouter_api_key(&cfg).is_some(),
            "custom" => !cfg.asr_custom_base_url.trim().is_empty(),
            _ => false,
        }
    }

    pub async fn can_stream_realtime_asr(&self) -> bool {
        let cfg = self.config.read().await;
        cfg.asr_provider == "bailian"
            && cfg.asr_bailian_mode == "realtime_stream"
            && cfg.api_key.as_deref().is_some_and(|k| !k.trim().is_empty())
    }

    pub async fn public_status(&self) -> OmniPublicStatus {
        let cfg = self.config.read().await;
        let ds_key = resolve_deepseek_api_key(&cfg);
        let or_key = resolve_openrouter_api_key(&cfg);
        let gemini_key = crate::gatekeeper::resolve_gemini_api_key(&cfg);
        let bailian_ok = cfg.api_key.as_deref().is_some_and(|k| !k.trim().is_empty());
        let asr_custom_ok = !cfg.asr_custom_base_url.trim().is_empty();
        let asr_configured = match cfg.asr_provider.as_str() {
            "deepseek" => ds_key.is_some(),
            "system" => true,
            "bailian" => bailian_ok,
            "openrouter" => or_key.is_some(),
            "custom" => asr_custom_ok,
            _ => false,
        };
        OmniPublicStatus {
            configured: bailian_ok,
            provider: "ohmybeni-omni".into(),
            model: cfg.model.clone(),
            voice_architecture: cfg.voice_architecture.clone(),
            tts_provider: cfg.tts_provider.clone(),
            asr_provider: cfg.asr_provider.clone(),
            asr_configured,
            asr_bailian_mode: cfg.asr_bailian_mode.clone(),
            asr_openrouter_base_url: cfg.asr_openrouter_base_url.clone(),
            asr_openrouter_model: cfg.asr_openrouter_model.clone(),
            asr_custom_base_url: cfg.asr_custom_base_url.clone(),
            asr_custom_configured: asr_custom_ok,
            asr_custom_key_masked: cfg.asr_custom_api_key.as_deref().map(mask_key),
            asr_custom_model: cfg.asr_custom_model.clone(),
            asr_custom_language: cfg.custom_asr_language().to_owned(),
            asr_custom_follow_language: cfg.asr_custom_language.is_none(),
            deepseek_tts_voice: cfg.deepseek_tts_voice.clone(),
            deepseek_key_configured: ds_key.is_some(),
            deepseek_key_masked: ds_key.as_ref().map(|(k, _)| mask_key(k)),
            deepseek_key_source: ds_key.as_ref().map(|(_, src)| (*src).to_string()),
            system_tts_voice: cfg.system_tts_voice.clone(),
            openrouter_base_url: cfg.openrouter_base_url.clone(),
            openrouter_configured: or_key.is_some(),
            openrouter_key_masked: or_key.as_ref().map(|(k, _)| mask_key(k)),
            openrouter_key_source: or_key.as_ref().map(|(_, src)| (*src).to_string()),
            openrouter_model: cfg.openrouter_model.clone(),
            openrouter_voice: cfg.openrouter_voice.clone(),
            openrouter_format: cfg.openrouter_format.clone(),
            custom_tts_base_url: cfg.custom_tts_base_url.clone(),
            custom_tts_configured: !cfg.custom_tts_base_url.trim().is_empty(),
            custom_tts_key_masked: cfg.custom_tts_api_key.as_deref().map(mask_key),
            custom_tts_model: cfg.custom_tts_model.clone(),
            custom_tts_voice: cfg.custom_tts_voice.clone(),
            custom_tts_format: cfg.custom_tts_format.clone(),
            tts_model: cfg.tts_model.clone(),
            tts_voice: cfg.effective_voice(&cfg.tts_model).to_owned(),
            worker_provider: cfg.worker_provider.clone(),
            worker_model: cfg.worker_model.clone(),
            worker_reasoning_effort: cfg.worker_reasoning_effort.clone(),
            ws_base_url: cfg.ws_base_url.clone(),
            voice: cfg.effective_voice("qwen3.8-omni-flash-realtime").to_owned(),
            speak_to_beni: cfg.speak_to_beni,
            speaker_volume: cfg.speaker_volume,
            wake_mode: cfg.wake_mode.clone(),
            wake_words: cfg.wake_words.clone(),
            robot_name: cfg.robot_name.clone(),
            awake_window_secs: cfg.awake_window_secs,
            wake_reply_text: cfg.wake_reply_text.clone(),
            vad_threshold: cfg.vad_threshold,
            vad_silence_ms: cfg.vad_silence_ms,
            mute_while_speaking: cfg.mute_while_speaking,
            barge_in_mode: cfg.barge_in_mode.clone(),
            gatekeeper_enabled: cfg.gatekeeper_enabled,
            gatekeeper_backend: cfg.gatekeeper_backend.clone(),
            gatekeeper_model: cfg.gatekeeper_model.clone(),
            gatekeeper_timeout_ms: cfg.gatekeeper_timeout_ms,
            gatekeeper_window_secs: cfg.gatekeeper_window_secs,
            gemini_key_configured: gemini_key.is_some(),
            gemini_key_masked: gemini_key.as_deref().map(mask_key),
            bailian_token_plan: is_token_plan_url(&cfg.ws_base_url),
            mailbox_ttl_secs: cfg.mailbox_ttl_secs,
            mailbox_idle_coalesce_ms: cfg.mailbox_idle_coalesce_ms,
            api_key_masked: cfg.api_key.as_deref().map(mask_key),
            secret_path: cfg.secret_path.display().to_string(),
            voices: OMNI_VOICES,
            tts_voices: if is_token_plan_url(&cfg.ws_base_url) {
                AUDIO30_PLUS_VOICES
            } else {
                AUDIO31_VOICES
            },
            deepseek_voices: DEEPSEEK_VOICES,
            openrouter_voices: OPENROUTER_VOICE_PRESETS,
            kws: None,
        }
    }

    pub async fn update_config(&self, patch: OmniConfigPatch) -> Result<OmniPublicStatus> {
        self.prepare_config_update(patch).await?.commit().await
    }

    pub(crate) async fn prepare_config_update(
        &self,
        patch: OmniConfigPatch,
    ) -> Result<PreparedOmniConfig<'_>> {
        if patch
            .barge_in_mode
            .as_deref()
            .is_some_and(|m| !matches!(m, "on" | "shadow" | "off"))
        {
            anyhow::bail!("Unknown barge_in_mode");
        }
        if let Some(ref p) = patch.tts_provider {
            let norm = p.trim().to_lowercase();
            if !is_valid_tts_provider(&norm) {
                anyhow::bail!("Unsupported tts_provider: {p} (expected deepseek | system | bailian | openrouter | custom)");
            }
        }
        if let Some(ref p) = patch.asr_provider {
            let norm = p.trim().to_lowercase();
            if !is_valid_asr_provider(&norm) {
                anyhow::bail!("Unsupported asr_provider: {p} (expected deepseek | system | bailian | openrouter | custom)");
            }
        }
        if let Some(ref m) = patch.asr_bailian_mode {
            let norm = m.trim().to_lowercase();
            if !is_valid_asr_bailian_mode(&norm) {
                anyhow::bail!("Unsupported asr_bailian_mode: {m} (expected realtime_stream | http_batch)");
            }
        }
        if let Some(ref f) = patch.openrouter_format {
            let norm = f.trim().to_lowercase();
            if !matches!(norm.as_str(), "pcm" | "wav" | "mp3") {
                anyhow::bail!("Unsupported openrouter_format: {f}");
            }
        }
        if let Some(ref f) = patch.custom_tts_format {
            let norm = f.trim().to_lowercase();
            if !matches!(norm.as_str(), "pcm" | "wav" | "mp3") {
                anyhow::bail!("Unsupported custom_tts_format: {f}");
            }
        }
        if let Some(ref b) = patch.gatekeeper_backend {
            let norm = b.trim().to_lowercase();
            if !crate::gatekeeper::is_valid_gatekeeper_backend(&norm) {
                anyhow::bail!(
                    "Unsupported gatekeeper_backend: {b} (expected deepseek | gemini_audio | deterministic_only)"
                );
            }
        }
        let should_reset_caches = patch.api_key.is_some()
            || patch.ws_base_url.is_some()
            || patch.model.is_some()
            || patch.voice_architecture.is_some()
            || patch.tts_provider.is_some()
            || patch.asr_provider.is_some()
            || patch.asr_bailian_mode.is_some()
            || patch.asr_openrouter_base_url.is_some()
            || patch.asr_openrouter_model.is_some()
            || patch.asr_custom_base_url.is_some()
            || patch.asr_custom_api_key.is_some()
            || patch.asr_custom_model.is_some()
            || patch.asr_custom_language.is_some()
            || patch.asr_custom_follow_language == Some(true)
            || patch.deepseek_tts_voice.is_some()
            || patch.deepseek_api_key.is_some()
            || patch.system_tts_voice.is_some()
            || patch.openrouter_base_url.is_some()
            || patch.openrouter_api_key.is_some()
            || patch.openrouter_model.is_some()
            || patch.openrouter_voice.is_some()
            || patch.openrouter_format.is_some()
            || patch.custom_tts_base_url.is_some()
            || patch.custom_tts_api_key.is_some()
            || patch.custom_tts_model.is_some()
            || patch.custom_tts_voice.is_some()
            || patch.custom_tts_format.is_some()
            || patch.tts_model.is_some()
            || patch.tts_voice.is_some()
            || patch.voice.is_some()
            || patch.wake_words.is_some()
            || patch.wake_reply_text.is_some();
        let writer = self.config_writer.lock().await;
        let mut cfg = self.snapshot_config().await;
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
        let explicit_model = patch
            .model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .is_some();
        if let Some(m) = patch.model {
            let trimmed = m.trim();
            if !trimmed.is_empty() {
                cfg.model = trimmed.to_string();
            }
        }
        if let Some(arch) = patch.voice_architecture {
            if matches!(arch.as_str(), "layered" | "asr_worker_tts" | "omni_direct") {
                // `qwen-audio-3.1-realtime-flash` is audio-only (blind to camera frames).
                // Auto-upgrade to full-modality `qwen3.8-omni-flash-realtime` when switching to `omni_direct`
                // unless the caller explicitly selected a specific realtime model in the same request.
                if arch == "omni_direct" && !explicit_model && is_audio31_model(&cfg.model) {
                    cfg.model = "qwen3.8-omni-flash-realtime".into();
                }
                cfg.voice_architecture = arch;
            }
        }
        if let Some(p) = patch.tts_provider {
            let norm = p.trim().to_lowercase();
            if is_valid_tts_provider(&norm) {
                cfg.tts_provider = norm;
            }
        }
        if let Some(p) = patch.asr_provider {
            let norm = p.trim().to_lowercase();
            if is_valid_asr_provider(&norm) {
                cfg.asr_provider = norm;
                cfg.asr_provider_explicit = true;
            }
        }
        if let Some(m) = patch.asr_bailian_mode {
            let norm = m.trim().to_lowercase();
            if is_valid_asr_bailian_mode(&norm) {
                cfg.asr_bailian_mode = norm;
            }
        }
        if let Some(u) = patch.asr_openrouter_base_url {
            let trimmed = u.trim();
            cfg.asr_openrouter_base_url = if trimmed.is_empty() {
                DEFAULT_OPENROUTER_ASR_URL.into()
            } else {
                trimmed.to_string()
            };
        }
        if let Some(m) = patch.asr_openrouter_model {
            let trimmed = m.trim();
            if !trimmed.is_empty() {
                cfg.asr_openrouter_model = trimmed.to_string();
            }
        }
        if let Some(u) = patch.asr_custom_base_url {
            cfg.asr_custom_base_url = u.trim().to_string();
        }
        if let Some(k) = patch.asr_custom_api_key {
            let trimmed = k.trim().to_string();
            cfg.asr_custom_api_key = if trimmed.is_empty() { None } else { Some(trimmed) };
        }
        if let Some(m) = patch.asr_custom_model {
            let trimmed = m.trim();
            if !trimmed.is_empty() {
                cfg.asr_custom_model = trimmed.to_string();
            }
        }
        if patch.asr_custom_follow_language == Some(true) {
            cfg.asr_custom_language = None;
        } else if let Some(lang) = patch.asr_custom_language {
            cfg.asr_custom_language = Some(lang.trim().to_string());
        }
        if let Some(dv) = patch.deepseek_tts_voice {
            let trimmed = dv.trim().to_lowercase();
            if !trimmed.is_empty() {
                cfg.deepseek_tts_voice = trimmed;
            }
        }
        if let Some(dk) = patch.deepseek_api_key {
            let trimmed = dk.trim().to_string();
            cfg.deepseek_api_key = if trimmed.is_empty() { None } else { Some(trimmed) };
        }
        if let Some(sv) = patch.system_tts_voice {
            cfg.system_tts_voice = sv.trim().to_string();
        }
        if let Some(u) = patch.openrouter_base_url {
            let trimmed = u.trim();
            cfg.openrouter_base_url = if trimmed.is_empty() {
                DEFAULT_OPENROUTER_TTS_URL.into()
            } else {
                trimmed.to_string()
            };
        }
        if let Some(k) = patch.openrouter_api_key {
            let trimmed = k.trim().to_string();
            cfg.openrouter_api_key = if trimmed.is_empty() { None } else { Some(trimmed) };
        }
        if let Some(m) = patch.openrouter_model {
            let trimmed = m.trim();
            if !trimmed.is_empty() {
                cfg.openrouter_model = trimmed.to_string();
            }
        }
        if let Some(v) = patch.openrouter_voice {
            let trimmed = v.trim();
            if !trimmed.is_empty() {
                cfg.openrouter_voice = trimmed.to_string();
            }
        }
        if let Some(f) = patch.openrouter_format {
            let norm = f.trim().to_lowercase();
            if matches!(norm.as_str(), "pcm" | "wav" | "mp3") {
                cfg.openrouter_format = norm;
            }
        }
        if let Some(u) = patch.custom_tts_base_url {
            cfg.custom_tts_base_url = u.trim().to_string();
        }
        if let Some(k) = patch.custom_tts_api_key {
            let trimmed = k.trim().to_string();
            cfg.custom_tts_api_key = if trimmed.is_empty() { None } else { Some(trimmed) };
        }
        if let Some(m) = patch.custom_tts_model {
            cfg.custom_tts_model = m.trim().to_string();
        }
        if let Some(v) = patch.custom_tts_voice {
            cfg.custom_tts_voice = v.trim().to_string();
        }
        if let Some(f) = patch.custom_tts_format {
            let norm = f.trim().to_lowercase();
            if matches!(norm.as_str(), "pcm" | "wav" | "mp3") {
                cfg.custom_tts_format = norm;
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
                cfg.tts_voice_explicit = true;
            } else {
                cfg.tts_voice = "longanwen_v3.1".into();
                cfg.tts_voice_explicit = false;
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
                cfg.voice_explicit = true;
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
            cfg.awake_window_secs = normalize_awake_window(secs);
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
        if let Some(en) = patch.gatekeeper_enabled {
            cfg.gatekeeper_enabled = en;
        }
        if let Some(bk) = patch.gatekeeper_backend {
            let norm = bk.trim().to_lowercase();
            if crate::gatekeeper::is_valid_gatekeeper_backend(&norm) {
                cfg.gatekeeper_backend = norm;
            }
        }
        if let Some(gm) = patch.gatekeeper_model {
            let trimmed = gm.trim();
            if !trimmed.is_empty() {
                cfg.gatekeeper_model = trimmed.to_string();
            }
        }
        if let Some(to) = patch.gatekeeper_timeout_ms {
            cfg.gatekeeper_timeout_ms = to.clamp(800, 10_000);
        }
        if let Some(ws) = patch.gatekeeper_window_secs {
            cfg.gatekeeper_window_secs = ws.clamp(20, 60);
        }
        if let Some(gk) = patch.gemini_api_key {
            let trimmed = gk.trim().to_string();
            cfg.gemini_api_key = if trimmed.is_empty() { None } else { Some(trimmed) };
        }
        if let Some(ttl) = patch.mailbox_ttl_secs {
            cfg.mailbox_ttl_secs = ttl.clamp(5, 180);
        }
        if let Some(coal) = patch.mailbox_idle_coalesce_ms {
            cfg.mailbox_idle_coalesce_ms = coal.clamp(0, 2000);
        }

        // Persist with strict 0600 permissions inside gitignored secrets/
        if let Some(parent) = cfg.secret_path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        let persisted = SecretFile {
            provider: Some("bailian-realtime".into()),
            model: Some(cfg.model.clone()),
            voice_architecture: Some(cfg.voice_architecture.clone()),
            tts_provider: Some(cfg.tts_provider.clone()),
            // Keep automatic routing (including BENI_ASR_URL) across unrelated saves.
            asr_provider: cfg.asr_provider_explicit.then(|| cfg.asr_provider.clone()),
            asr_bailian_mode: Some(cfg.asr_bailian_mode.clone()),
            asr_openrouter_base_url: Some(cfg.asr_openrouter_base_url.clone()),
            asr_openrouter_model: Some(cfg.asr_openrouter_model.clone()),
            asr_custom_base_url: Some(cfg.asr_custom_base_url.clone()),
            asr_custom_api_key: cfg.asr_custom_api_key.clone(),
            asr_custom_model: Some(cfg.asr_custom_model.clone()),
            asr_custom_language: cfg.asr_custom_language.clone(),
            deepseek_tts_voice: Some(cfg.deepseek_tts_voice.clone()),
            deepseek_api_key: cfg.deepseek_api_key.clone(),
            system_tts_voice: Some(cfg.system_tts_voice.clone()),
            openrouter_base_url: Some(cfg.openrouter_base_url.clone()),
            openrouter_api_key: cfg.openrouter_api_key.clone(),
            openrouter_model: Some(cfg.openrouter_model.clone()),
            openrouter_voice: Some(cfg.openrouter_voice.clone()),
            openrouter_format: Some(cfg.openrouter_format.clone()),
            custom_tts_base_url: Some(cfg.custom_tts_base_url.clone()),
            custom_tts_api_key: cfg.custom_tts_api_key.clone(),
            custom_tts_model: Some(cfg.custom_tts_model.clone()),
            custom_tts_voice: Some(cfg.custom_tts_voice.clone()),
            custom_tts_format: Some(cfg.custom_tts_format.clone()),
            tts_model: Some(cfg.tts_model.clone()),
            tts_voice: Some(cfg.tts_voice.clone()),
            tts_voice_explicit: Some(cfg.tts_voice_explicit),
            voice_explicit: Some(cfg.voice_explicit),
            worker_provider: Some(cfg.worker_provider.clone()),
            worker_model: Some(cfg.worker_model.clone()),
            worker_reasoning_effort: Some(cfg.worker_reasoning_effort.clone()),
            host: None,
            http_base_url: None,
            ws_base_url: Some(cfg.ws_base_url.clone()),
            api_key: cfg.api_key.clone(),
            voice: Some(cfg.voice.clone()),
            speak_to_beni: Some(cfg.speak_to_beni),
            speaker_volume: Some(cfg.speaker_volume),
            wake_mode: Some(cfg.wake_mode.clone()),
            wake_words: Some(cfg.wake_words.clone()),
            awake_window_secs: Some(cfg.awake_window_secs),
            wake_reply_text: Some(cfg.wake_reply_text.clone()),
            vad_threshold: Some(cfg.vad_threshold),
            vad_silence_ms: Some(cfg.vad_silence_ms),
            mute_while_speaking: Some(cfg.mute_while_speaking),
            barge_in_mode: Some(cfg.barge_in_mode.clone()),
            gatekeeper_enabled: Some(cfg.gatekeeper_enabled),
            gatekeeper_backend: Some(cfg.gatekeeper_backend.clone()),
            gatekeeper_model: Some(cfg.gatekeeper_model.clone()),
            gatekeeper_timeout_ms: Some(cfg.gatekeeper_timeout_ms),
            gatekeeper_window_secs: Some(cfg.gatekeeper_window_secs),
            gemini_api_key: cfg.gemini_api_key.clone(),
            mailbox_ttl_secs: Some(cfg.mailbox_ttl_secs),
            mailbox_idle_coalesce_ms: Some(cfg.mailbox_idle_coalesce_ms),
        };
        let body = serde_json::to_vec_pretty(&persisted)?;
        let path = cfg.secret_path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
        let mut options = tokio::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        options.mode(0o600);
        let mut file = options.open(&path).await?;
        let staged = StagedConfigFile(path);
        use tokio::io::AsyncWriteExt;
        file.write_all(&body).await?;
        file.flush().await?;
        Ok(PreparedOmniConfig {
            manager: self,
            _writer: writer,
            candidate: cfg,
            staged,
            reset_caches: should_reset_caches,
        })
    }

    async fn reset_config_caches(&self) {
        self.clear_live().await;
        if let Some(mut old_asr) = self.asr_ws.lock().await.take() {
            let _ = old_asr.ws.close(None).await;
        }
        if let Some(mut old_stream_asr) = self.stream_asr_ws.lock().await.take() {
            let _ = old_stream_asr.ws.close(None).await;
        }
        if let Some(mut old_sb) = self.standby_ws.lock().await.take() {
            let _ = old_sb.ws.close(None).await;
        }
        *self.wake_ack_cache.lock().await = None;
    }

    /// Resolve which voice parameter matches a given Realtime model (`_v3.1` voices for Qwen Audio 3.1,
    /// Omni voice IDs for Qwen3.8 Omni Realtime).
    fn resolve_realtime_voice(cfg: &OmniConfig, target_model: &str) -> String {
        cfg.effective_voice(target_model).to_owned()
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
    /// once per `(provider, voice, text)` so subsequent wakes play in < 15 ms with zero cloud wait!
    pub async fn cached_wake_ack_pcm24k(&self, text: &str) -> Result<Vec<u8>> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Ok(Vec::new());
        }
        let cfg = self.config.read().await.clone();
        if cfg.tts_provider == "system" {
            return Ok(Vec::new());
        }
        let active_voice = match cfg.tts_provider.as_str() {
            "deepseek" => cfg.deepseek_tts_voice.clone(),
            "openrouter" => cfg.openrouter_voice.clone(),
            "custom" => cfg.custom_tts_voice.clone(),
            _ => {
                let model = if cfg.voice_architecture == "asr_worker_tts" { &cfg.tts_model } else { &cfg.model };
                Self::resolve_realtime_voice(&cfg, model)
            }
        };
        let cache_key = format!("{}:{}:{}", cfg.tts_provider, active_voice, cfg.language.code());
        {
            let guard = self.wake_ack_cache.lock().await;
            if let Some((ref k, ref t, ref pcm)) = *guard {
                if k == &cache_key && t == trimmed && !pcm.is_empty() {
                    return Ok(pcm.clone());
                }
            }
        }
        let pcm = match self.synthesize_provider_tts(trimmed, None, Some(&active_voice)).await? {
            SynthesizedTts::Pcm24k { bytes, .. } => bytes,
            SynthesizedTts::Pcm48k { samples, .. } => {
                // Simple 2x decimation for short wake-ack cache (48 kHz -> 24 kHz s16le)
                let mut out = Vec::with_capacity(samples.len());
                for s in samples.iter().step_by(2) {
                    out.extend_from_slice(&s.to_le_bytes());
                }
                out
            }
            SynthesizedTts::UseSystem { .. } => Vec::new(),
        };
        if !pcm.is_empty() {
            *self.wake_ack_cache.lock().await = Some((cache_key, trimmed.to_string(), pcm.clone()));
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
    pub async fn set_heard_audio(
        &self,
        prompt_hint: String,
        pcm_16k: Vec<u8>,
        reply_language: ConversationLanguage,
    ) {
        *self.heard.lock().await = Some(HeardAudio {
            prompt_hint,
            pcm_16k,
            reply_language,
            captured_at: Instant::now(),
        });
    }

    pub async fn clear_live(&self) {
        if let Some(mut live) = self.live.lock().await.take() {
            let _ = live.ws.close(None).await;
        }
    }

    /// Synthesize text via DeepSeek `/v1/tools/tts` HTTP endpoint with `format: "pcm"`
    /// (raw 24 kHz mono s16le PCM — avoids streaming WAV `0xFFFFFFFF` header quirks).
    pub async fn deepseek_tts_http_pcm24k(
        &self,
        text: &str,
        voice_override: Option<&str>,
    ) -> Result<(Vec<u8>, String)> {
        let clean = strip_markdown_for_tts(text);
        if clean.is_empty() {
            return Ok((Vec::new(), String::new()));
        }
        let cfg = self.config.read().await.clone();
        let Some((api_key, _src)) = resolve_deepseek_api_key(&cfg) else {
            bail!("未检测到 DeepSeek API Key，请先在「Agent 与大模型」或本页配置 DeepSeek 密钥");
        };
        let voice = voice_override
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_lowercase)
            .unwrap_or_else(|| cfg.deepseek_tts_voice.clone());
        let resp = self
            .http_client
            .post(DEFAULT_DEEPSEEK_TTS_HTTP_URL)
            .bearer_auth(&api_key)
            .json(&json!({
                "text": clean,
                "voice_id": voice,
                "format": "pcm",
                "filter_markdown": true
            }))
            .send()
            .await
            .context("DeepSeek TTS HTTP 请求失败")?;
        let status = resp.status();
        if !status.is_success() {
            let err_body = resp.text().await.unwrap_or_default();
            let snippet: String = err_body.trim().chars().take(200).collect();
            bail!("DeepSeek TTS HTTP {status}: {snippet}");
        }
        let pcm = resp.bytes().await.context("读取 DeepSeek TTS PCM 响应失败")?.to_vec();
        if pcm.len() < 2 {
            bail!("DeepSeek TTS 返回空音频");
        }
        Ok((pcm, format!("deepseek-tts({voice})")))
    }

    /// Stream text via DeepSeek `/v1/tools/tts` WebSocket (`wss://api.deepseek.com/v1/tools/tts`),
    /// forwarding raw 24 kHz mono s16le PCM binary frames to `AudioEngine::start_realtime_pcm24k_playback_at`
    /// in real time. Automatically falls back to HTTP `POST /v1/tools/tts` (`format: "pcm"`) if the
    /// WebSocket handshake fails before any audio chunk arrives.
    pub async fn stream_deepseek_tts_to_audio(
        &self,
        engine: &Arc<AudioEngine>,
        session: &Arc<BeniClientSession>,
        text: &str,
        voice_override: Option<&str>,
        epoch: u64,
    ) -> Result<bool> {
        let clean = strip_markdown_for_tts(text);
        if clean.is_empty() {
            return Ok(true);
        }
        let cfg = self.config.read().await.clone();
        let Some((api_key, _src)) = resolve_deepseek_api_key(&cfg) else {
            bail!("未检测到 DeepSeek API Key");
        };
        let voice = voice_override
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_lowercase)
            .unwrap_or_else(|| cfg.deepseek_tts_voice.clone());
        let label = format!("deepseek-tts({voice})");

        let mut ws_url = reqwest::Url::parse(DEFAULT_DEEPSEEK_TTS_WS_URL)
            .context("Invalid DeepSeek TTS WebSocket URL")?;
        ws_url
            .query_pairs_mut()
            .append_pair("voice_id", &voice)
            .append_pair("format", "pcm")
            .append_pair("filter_markdown", "true");

        let ws_attempt: Result<Option<bool>> = async {
            let mut req = ws_url
                .as_str()
                .into_client_request()
                .context("Failed to build DeepSeek TTS WebSocket request")?;
            let auth_val = HeaderValue::from_str(&format!("Bearer {api_key}"))
                .context("Invalid characters in DeepSeek API key")?;
            req.headers_mut().insert(AUTHORIZATION, auth_val);

            let (mut ws, _resp) = tokio::time::timeout(
                Duration::from_secs(12),
                tokio_tungstenite::connect_async(req),
            )
            .await
            .context("Timed out connecting to DeepSeek TTS WebSocket")?
            .context("Failed to connect to DeepSeek TTS WebSocket")?;

            send_ws_json(&mut ws, &json!({ "event": "text", "text": clean })).await?;
            send_ws_json(&mut ws, &json!({ "event": "finish_text" })).await?;

            let mut player: Option<RealtimePcmStreamHandle> = None;
            let mut total_bytes = 0usize;
            let mut ws_err: Option<anyhow::Error> = None;

            loop {
                if engine.epoch() != epoch {
                    let _ = ws.close(None).await;
                    if let Some(p) = player.take() {
                        drop(p.tx);
                        let _ = p.done.await;
                    }
                    return Ok(Some(false));
                }
                let next = tokio::time::timeout(Duration::from_secs(20), ws.next()).await;
                match next {
                    Ok(Some(Ok(WsMessage::Binary(bin)))) => {
                        if !bin.is_empty() {
                            total_bytes += bin.len();
                            if player.is_none() {
                                player = Some(engine.start_realtime_pcm24k_playback_at(
                                    session.clone(),
                                    label.clone(),
                                    epoch,
                                ));
                            }
                            if let Some(ref p) = player {
                                if p.tx.send(bin.to_vec()).is_err() {
                                    break;
                                }
                            }
                        }
                    }
                    Ok(Some(Ok(WsMessage::Text(txt)))) => {
                        if let Ok(v) = serde_json::from_str::<Value>(txt.as_ref()) {
                            let ev = v.get("event").and_then(Value::as_str).unwrap_or("");
                            if ev == "finish" {
                                let code = v.get("code").and_then(Value::as_str).unwrap_or("success");
                                if !code.is_empty() && code != "success" {
                                    let msg = v
                                        .get("message")
                                        .and_then(Value::as_str)
                                        .unwrap_or("DeepSeek TTS finish error");
                                    ws_err = Some(anyhow!("DeepSeek TTS WS finish ({code}): {msg}"));
                                }
                                break;
                            } else if ev == "error" {
                                let msg = v
                                    .get("message")
                                    .and_then(Value::as_str)
                                    .unwrap_or("DeepSeek TTS error");
                                ws_err = Some(anyhow!("DeepSeek TTS WS error: {msg}"));
                                break;
                            }
                        }
                    }
                    Ok(Some(Ok(WsMessage::Ping(p)))) => {
                        let _ = ws.send(WsMessage::Pong(p)).await;
                    }
                    Ok(Some(Ok(WsMessage::Pong(_)))) => {}
                    Ok(Some(Ok(WsMessage::Close(_)))) | Ok(None) => break,
                    Ok(Some(Ok(WsMessage::Frame(_)))) => {}
                    Ok(Some(Err(e))) => {
                        ws_err = Some(anyhow!("DeepSeek TTS WS read error: {e}"));
                        break;
                    }
                    Err(_) => {
                        ws_err = Some(anyhow!("DeepSeek TTS WS timed out waiting for audio"));
                        break;
                    }
                }
            }
            let _ = ws.close(None).await;

            if let Some(p) = player.take() {
                drop(p.tx);
                let _ = p.done.await;
                if engine.epoch() == epoch {
                    engine.note_stream_transcript(&clean).await;
                    return Ok(Some(true));
                }
                return Ok(Some(false));
            }
            if let Some(err) = ws_err {
                return Err(err);
            }
            if total_bytes == 0 {
                return Ok(None);
            }
            Ok(Some(true))
        }
        .await;

        match ws_attempt {
            Ok(Some(done)) => Ok(done),
            Ok(None) => {
                debug!("DeepSeek TTS WebSocket returned 0 bytes, falling back to HTTP POST /v1/tools/tts");
                let (pcm24, http_label) = self.deepseek_tts_http_pcm24k(&clean, Some(&voice)).await?;
                engine.play_pcm24k_at(session, &pcm24, &clean, &http_label, epoch).await
            }
            Err(e) => {
                warn!("DeepSeek TTS WebSocket failed ({e:#}), falling back to HTTP POST /v1/tools/tts");
                let (pcm24, http_label) = self.deepseek_tts_http_pcm24k(&clean, Some(&voice)).await?;
                engine.play_pcm24k_at(session, &pcm24, &clean, &http_label, epoch).await
            }
        }
    }

    /// Synthesize text via DeepSeek `/v1/tools/tts` returning raw 24 kHz mono s16le PCM bytes.
    pub async fn deepseek_tts_pcm24k(
        &self,
        text: &str,
        voice_override: Option<&str>,
    ) -> Result<(Vec<u8>, String)> {
        self.deepseek_tts_http_pcm24k(text, voice_override).await
    }

    /// Synthesize text via an OpenAI-compatible `/v1/audio/speech` or custom HTTP TTS endpoint
    /// (used by both the OpenRouter template and Custom Endpoint provider).
    async fn synthesize_openai_compat_tts(
        &self,
        endpoint_raw: &str,
        api_key: Option<&str>,
        model: &str,
        voice: &str,
        format: &str,
        text: &str,
        provider_tag: &str,
    ) -> Result<SynthesizedTts> {
        let clean = strip_markdown_for_tts(text);
        if clean.is_empty() {
            return Ok(SynthesizedTts::Pcm24k {
                bytes: Vec::new(),
                label: String::new(),
            });
        }
        let endpoint = normalize_openai_speech_url(endpoint_raw)?;
        // OpenRouter native audio-output models (e.g. `openai/gpt-audio-mini`, `openai/gpt-audio`)
        // synthesize via `POST /api/v1/chat/completions` (`modalities: ["text", "audio"]`, SSE stream).
        let model_lower = model.trim().to_lowercase();
        let use_openrouter_chat_audio = endpoint.contains("openrouter.ai")
            && (endpoint.contains("/chat/completions") || model_lower.contains("gpt-audio"));
        if use_openrouter_chat_audio {
            return self
                .synthesize_openrouter_chat_audio_tts(
                    if endpoint.contains("/chat/completions") {
                        &endpoint
                    } else {
                        DEFAULT_OPENROUTER_TTS_URL
                    },
                    api_key,
                    if model.trim().is_empty() {
                        DEFAULT_OPENROUTER_TTS_MODEL
                    } else {
                        model.trim()
                    },
                    if voice.trim().is_empty() {
                        "alloy"
                    } else {
                        voice.trim()
                    },
                    &clean,
                )
                .await;
        }

        let fmt = match format.trim().to_lowercase().as_str() {
            "pcm" => "pcm",
            "mp3" => "mp3",
            _ => "wav",
        };
        let mut payload = serde_json::Map::new();
        if !model.trim().is_empty() {
            payload.insert("model".into(), json!(model.trim()));
        }
        if !voice.trim().is_empty() {
            payload.insert("voice".into(), json!(voice.trim()));
        }
        payload.insert("input".into(), json!(clean));
        payload.insert("response_format".into(), json!(fmt));

        let mut req = self.http_client.post(&endpoint).json(&Value::Object(payload));
        if let Some(key) = api_key.map(str::trim).filter(|s| !s.is_empty()) {
            req = req.bearer_auth(key);
        }
        if endpoint.contains("openrouter.ai") {
            req = req
                .header("HTTP-Referer", "https://github.com/NJU-SOARLAB/OhMyBeni")
                .header("X-Title", "OhMyBeni");
        }

        let resp = req
            .send()
            .await
            .with_context(|| format!("{provider_tag} TTS 请求失败 ({endpoint})"))?;
        let status = resp.status();
        let content_type = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_lowercase();
        let raw_bytes = resp
            .bytes()
            .await
            .with_context(|| format!("读取 {provider_tag} TTS 响应失败"))?;
        if !status.is_success() {
            let snippet: String = String::from_utf8_lossy(&raw_bytes)
                .trim()
                .chars()
                .take(200)
                .collect();
            bail!("{provider_tag} TTS HTTP {status}: {snippet}");
        }

        // Some custom JSON TTS gateways return `{ audio: "<base64>" }` or `{ url: "..." }` / `{ output: { audio: { url } } }`.
        let audio_bytes: Vec<u8> = if content_type.contains("application/json")
            || raw_bytes.first() == Some(&b'{')
        {
            let val: Value = serde_json::from_slice(&raw_bytes)
                .with_context(|| format!("{provider_tag} 返回了无法解析的 JSON 响应"))?;
            if let Some(b64) = val
                .get("audio")
                .and_then(Value::as_str)
                .or_else(|| val.get("data").and_then(Value::as_str))
                .or_else(|| val.pointer("/output/audio/data").and_then(Value::as_str))
            {
                let clean_b64 = b64.split_once(";base64,").map(|(_, s)| s).unwrap_or(b64);
                base64::engine::general_purpose::STANDARD
                    .decode(clean_b64.trim())
                    .context("Base64 音频解码失败")?
            } else if let Some(url) = val
                .pointer("/output/audio/url")
                .and_then(Value::as_str)
                .or_else(|| val.get("url").and_then(Value::as_str))
            {
                let secure = url
                    .strip_prefix("http://")
                    .map(|r| format!("https://{r}"))
                    .unwrap_or_else(|| url.to_string());
                self.http_client
                    .get(&secure)
                    .send()
                    .await
                    .context("下载 TTS 音频 URL 失败")?
                    .error_for_status()?
                    .bytes()
                    .await?
                    .to_vec()
            } else {
                bail!("{provider_tag} JSON 响应缺少 audio/url 字段");
            }
        } else {
            raw_bytes.to_vec()
        };

        if audio_bytes.len() < 2 {
            bail!("{provider_tag} TTS 返回空音频");
        }
        let label = if voice.trim().is_empty() {
            format!("{provider_tag}-tts")
        } else {
            format!("{provider_tag}-tts({})", voice.trim())
        };
        let is_wav = audio_bytes.len() >= 12 && &audio_bytes[0..4] == b"RIFF" && &audio_bytes[8..12] == b"WAVE";
        if fmt == "pcm" && !is_wav {
            Ok(SynthesizedTts::Pcm24k {
                bytes: audio_bytes,
                label,
            })
        } else {
            let pcm48 = transcode_bytes_to_pcm48k(&audio_bytes).await?;
            Ok(SynthesizedTts::Pcm48k {
                samples: pcm48,
                label,
            })
        }
    }

    /// Synthesize 24 kHz s16le PCM via OpenRouter's live chat-audio streaming endpoint
    /// (`openai/gpt-audio-mini` / `openai/gpt-audio` with `modalities: ["text", "audio"]`, `format: "pcm16"`).
    async fn synthesize_openrouter_chat_audio_tts(
        &self,
        endpoint: &str,
        api_key: Option<&str>,
        model: &str,
        voice: &str,
        clean: &str,
    ) -> Result<SynthesizedTts> {
        let instructions = match self.conversation_language().await {
            ConversationLanguage::En => "Read the supplied text aloud naturally in English, exactly as written.",
            ConversationLanguage::Zh => "你是一个语音朗读器。请原样、自然流畅地朗读用户提供的文字，不要添加或删减任何内容。",
        };
        let mut req = self.http_client.post(endpoint).json(&json!({
            "model": model,
            "modalities": ["text", "audio"],
            "audio": { "voice": voice, "format": "pcm16" },
            "stream": true,
            "messages": [
                {
                    "role": "system",
                    "content": instructions
                },
                { "role": "user", "content": clean }
            ]
        }));
        if let Some(key) = api_key.map(str::trim).filter(|s| !s.is_empty()) {
            req = req.bearer_auth(key);
        }
        req = req
            .header("HTTP-Referer", "https://github.com/NJU-SOARLAB/OhMyBeni")
            .header("X-Title", "OhMyBeni");

        let resp = req
            .send()
            .await
            .with_context(|| format!("OpenRouter chat-audio TTS 请求失败 ({endpoint})"))?;
        let status = resp.status();
        let body = resp
            .text()
            .await
            .context("读取 OpenRouter chat-audio TTS 响应失败")?;
        if !status.is_success() {
            let snippet: String = body.trim().chars().take(200).collect();
            bail!("OpenRouter TTS HTTP {status}: {snippet}");
        }

        let mut b64_all = String::new();
        for line in body.lines() {
            let trimmed = line.trim();
            let Some(data) = trimmed.strip_prefix("data:") else {
                continue;
            };
            let data = data.trim();
            if data.is_empty() || data == "[DONE]" {
                continue;
            }
            if let Ok(val) = serde_json::from_str::<Value>(data) {
                if let Some(chunk) = val
                    .pointer("/choices/0/delta/audio/data")
                    .and_then(Value::as_str)
                    .or_else(|| {
                        val.pointer("/choices/0/message/audio/data")
                            .and_then(Value::as_str)
                    })
                {
                    b64_all.push_str(chunk.trim());
                }
            }
        }
        // Also handle non-SSE single JSON responses gracefully
        if b64_all.is_empty() && body.trim_start().starts_with('{') {
            if let Ok(val) = serde_json::from_str::<Value>(&body) {
                if let Some(chunk) = val
                    .pointer("/choices/0/message/audio/data")
                    .and_then(Value::as_str)
                {
                    b64_all.push_str(chunk.trim());
                }
            }
        }
        let pcm = base64::engine::general_purpose::STANDARD
            .decode(b64_all.as_bytes())
            .context("OpenRouter chat-audio PCM Base64 解码失败")?;
        if pcm.len() < 2 {
            bail!("OpenRouter chat-audio TTS 返回空音频");
        }
        Ok(SynthesizedTts::Pcm24k {
            bytes: pcm,
            label: format!("openrouter:{model}({voice})"),
        })
    }

    /// Unified Provider-first TTS router supporting `deepseek`, `system`, `bailian`, `openrouter`, and `custom`.
    pub async fn synthesize_provider_tts(
        &self,
        text: &str,
        provider_override: Option<&str>,
        voice_override: Option<&str>,
    ) -> Result<SynthesizedTts> {
        let cfg = self.config.read().await.clone();
        let effective = match provider_override.map(str::trim).filter(|s| !s.is_empty()) {
            None | Some("auto") => cfg.tts_provider.as_str(),
            Some("qwen_realtime") => "bailian",
            Some(p) => p,
        };
        match effective {
            "system" => {
                let hint = voice_override
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .or_else(|| {
                        let s = cfg.system_tts_voice.trim();
                        if s.is_empty() { None } else { Some(s.to_string()) }
                    });
                Ok(SynthesizedTts::UseSystem { voice_hint: hint })
            }
            "deepseek" => {
                let (bytes, label) = self.deepseek_tts_pcm24k(text, voice_override).await?;
                Ok(SynthesizedTts::Pcm24k { bytes, label })
            }
            "bailian" => {
                let (bytes, label) = self.synthesize_best_pcm24k(text, voice_override).await?;
                Ok(SynthesizedTts::Pcm24k { bytes, label })
            }
            "openrouter" => {
                let Some((api_key, _)) = resolve_openrouter_api_key(&cfg) else {
                    bail!("OpenRouter API Key 未配置，请先在「语音合成 → 进阶设置 → OpenRouter 模板」填写密钥");
                };
                let voice = voice_override
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&cfg.openrouter_voice);
                self.synthesize_openai_compat_tts(
                    &cfg.openrouter_base_url,
                    Some(&api_key),
                    &cfg.openrouter_model,
                    voice,
                    &cfg.openrouter_format,
                    text,
                    "openrouter",
                )
                .await
            }
            "custom" => {
                if cfg.custom_tts_base_url.trim().is_empty() {
                    bail!("自定义 TTS 端点 Base URL 未填写，请先在「语音合成 → 进阶设置 → 自定义端点」配置");
                }
                let voice = voice_override
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&cfg.custom_tts_voice);
                self.synthesize_openai_compat_tts(
                    &cfg.custom_tts_base_url,
                    cfg.custom_tts_api_key.as_deref(),
                    &cfg.custom_tts_model,
                    voice,
                    &cfg.custom_tts_format,
                    text,
                    "custom",
                )
                .await
            }
            other => bail!("不支持的 TTS Provider: {other}"),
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
        let Some(api_key) = cfg.api_key.as_deref().filter(|k| !k.trim().is_empty()) else {
            bail!("Bailian Realtime API key not configured");
        };
        let voice = voice_override
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| cfg.effective_voice(&cfg.tts_model))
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
            match self.tts_31_pcm24k(text, explicit).await {
                Ok(res) if res.0.len() >= 2 => Ok(res),
                Err(e) => {
                    warn!("qwen-audio-3.1-tts-flash failed ({e:#}), falling back to Realtime say_pcm24k");
                    self.say_pcm24k_with_voice(text, None).await
                }
                Ok(_) => self.say_pcm24k_with_voice(text, None).await,
            }
        } else {
            self.say_pcm24k_with_voice(text, explicit).await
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
        reply_language: Option<ConversationLanguage>,
        on_delegate: F,
    ) -> Result<LayeredTurnResult>
    where
        F: FnOnce(String) + Send + 'static,
    {
        let mut cfg = self.config.read().await.clone();
        if let Some(language) = reply_language {
            cfg.language = language;
        }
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

        let soul_view = core.read_soul_settings().await;
        let soul_block = if soul_view.content.trim().is_empty() {
            String::new()
        } else {
            format!("\n【人设与相处默契（SOUL.md）】\n{}\n", soul_view.content.trim())
        };

        let mut instructions = format!(
            "主人对你的称呼是「{}」。你是这台轮足陪伴机器人的纯语音前台，**你没有任何电机、轮子、云台、灯环或摄像头控制权**。\n\
             当前真实硬件状态：mode={:?}, paused={is_paused}, 姿态={posture}, 电量={soc}, companion_mode={companion_on}。{soul_block}{facts_block}\n\
             【核心分工规则（必须严格遵守）】\n\
             1. 严格遵循上方 `SOUL.md` 中的说话语气、人设与汇报风格。\n\
             2. 纯打招呼、闲聊、安慰聊天：直接用 1～2 句自然口语回答，不调用工具。\n\
             3. 凡涉及任何实际动作、移动、位置变更或查询——包括往前/往后/往某处去、左转/右转/转圈/转身、站立/趴下/坐下/蹲低/跳、点头/摇头/云台转动、开关灯、看摄像头画面、视觉追踪/跟随、拍照、查时间、查电量、调音量或音色、联网搜索——**必须立刻调用 `delegate_to_worker` 工具**把完整任务交给后台执行大脑（DeepSeek-V4.1-Flash）！\n\
             4. 调用 `delegate_to_worker` 时只需一句极简自然收到确认（如「好，过去了」「嗯，这就转」），不要提前播报未执行的结果。\n\
             5. **绝对禁止**：严禁编造或宣称「我已经转好了」「我已经走到……」「我看到……」，严禁输出「(后台执行结果)」字样！你无法自己执行动作，必须等后台 DeepSeek 执行完后再播报真实结果。",
            soul_view.robot_name,
            body_st.mode,
        );

        instructions.push('\n');
        instructions.push_str(cfg.language.reply_instruction());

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
                                            core.set_led_auto_preset("speaking_wave").await;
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
                    core_led.set_led_auto_preset("thinking_amber").await;
                } else if let Some(prev) = prev_led {
                    if core_led.body_state().await
                        .digest
                        .get("led_preset")
                        .and_then(Value::as_str)
                        == Some("speaking_wave")
                    {
                        core_led
                            .set_led_auto_preset(if prev == "alert_red" { "idle_breath" } else { &prev })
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
        let Some(api_key) = cfg.api_key.as_deref().filter(|k| !k.trim().is_empty()) else {
            bail!("Bailian Realtime API key not configured");
        };
        let target_model = if is_audio31_model(&cfg.model) {
            "qwen3.8-omni-flash-realtime"
        } else {
            cfg.model.as_str()
        };
        let voice = voice_override
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| cfg.effective_voice(target_model))
            .to_string();
        if is_audio31_voice(&voice) {
            return self.tts_31_pcm24k(text, Some(&voice)).await;
        }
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

        let prompt = match cfg.language {
            ConversationLanguage::Zh => format!("请说下面引号里的话（只说这句话，原样，不加别的）：\n「{}」", text.trim()),
            ConversationLanguage::En => format!("Read this text aloud in English, exactly as written:\n{}", text.trim()),
        };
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

    /// Unified Provider-first batch ASR for 16 kHz mono s16le PCM:
    /// - `deepseek`: `POST https://api.deepseek.com/v1/tools/asr` (single DSH key, multipart WAV)
    /// - `bailian`: `http_batch` (`qwen3-asr-flash`, `enable_itn: false` + wake-word context) or
    ///   `realtime_stream` (`qwen3-asr-flash-realtime` warm WS)
    /// - `openrouter`: `POST https://openrouter.ai/api/v1/audio/transcriptions` (JSON `input_audio`)
    /// - `custom`: OpenAI-compatible `POST .../v1/audio/transcriptions` (`multipart/form-data`)
    /// - `system`: handled by `AudioEngine::transcribe_system_asr` in callers (`voice_ws.rs` / `http_api.rs`).
    pub async fn transcribe_pcm16k(&self, pcm_16k: &[u8]) -> Result<String> {
        if pcm_16k.len() < 1600 {
            bail!("录音太短，请至少说话 0.2 秒");
        }
        let cfg = self.config.read().await.clone();
        match cfg.asr_provider.as_str() {
            "deepseek" => self.transcribe_deepseek_pcm16k(&cfg, pcm_16k).await,
            "bailian" => {
                // Token Plan has no HTTP batch ASR; always use the hosted Realtime transcription.
                if cfg.asr_bailian_mode == "http_batch" && !is_token_plan_url(&cfg.ws_base_url) {
                    self.transcribe_bailian_http_pcm16k(&cfg, pcm_16k).await
                } else {
                    self.transcribe_bailian_ws_pcm16k(&cfg, pcm_16k).await
                }
            }
            "openrouter" => self.transcribe_openrouter_pcm16k(&cfg, pcm_16k).await,
            "custom" => self.transcribe_custom_pcm16k(&cfg, pcm_16k).await,
            "system" => bail!("当前已选择系统离线语音识别（Apple SpeechTranscriber），请在原生客户端执行或切换云端 ASR"),
            other => bail!("不支持的 ASR Provider: {other}"),
        }
    }

    async fn transcribe_deepseek_pcm16k(&self, cfg: &OmniConfig, pcm_16k: &[u8]) -> Result<String> {
        let Some((api_key, _src)) = resolve_deepseek_api_key(cfg) else {
            bail!("未配置 DeepSeek API Key，请先在设置中配置单 Key 或切换系统离线语音识别");
        };
        let normalized = normalize_pcm16k_for_asr(pcm_16k);
        let wav_bytes = pcm16k_to_wav_bytes(&normalized);
        let part = reqwest::multipart::Part::bytes(wav_bytes)
            .file_name("utterance.wav")
            .mime_str("audio/wav")?;
        let form = reqwest::multipart::Form::new().part("file", part);
        let resp = self
            .http_client
            .post(DEFAULT_DEEPSEEK_ASR_URL)
            .bearer_auth(&api_key)
            .multipart(form)
            .send()
            .await
            .context("DeepSeek ASR 请求失败")?;
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            let preview: String = body.chars().take(200).collect();
            bail!("DeepSeek ASR HTTP {status}: {preview}");
        }
        let val: Value = serde_json::from_str(&body).context("DeepSeek ASR 返回非 JSON")?;
        let clean = val
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if clean.is_empty() {
            bail!("未识别到有效语音内容");
        }
        Ok(clean)
    }

    async fn transcribe_bailian_http_pcm16k(&self, cfg: &OmniConfig, pcm_16k: &[u8]) -> Result<String> {
        let Some(api_key) = cfg.api_key.as_deref().filter(|k| !k.trim().is_empty()) else {
            bail!("阿里云百炼 API Key 未配置");
        };
        let normalized = normalize_pcm16k_for_asr(pcm_16k);
        let wav_bytes = pcm16k_to_wav_bytes(&normalized);
        let b64 = base64::engine::general_purpose::STANDARD.encode(&wav_bytes);
        let data_uri = format!("data:audio/wav;base64,{b64}");
        let corpus_text = build_asr_corpus(&cfg.robot_name, &cfg.wake_words);
        let url = bailian_compatible_chat_url(&cfg.ws_base_url)?;

        let payload = json!({
            "model": "qwen3-asr-flash",
            "messages": [
                {
                    "role": "system",
                    "content": [{ "type": "text", "text": corpus_text }]
                },
                {
                    "role": "user",
                    "content": [{
                        "type": "input_audio",
                        "input_audio": { "data": data_uri }
                    }]
                }
            ],
            "stream": false,
            "asr_options": { "enable_itn": false, "language": cfg.language.code() }
        });

        let resp = self
            .http_client
            .post(&url)
            .bearer_auth(api_key)
            .json(&payload)
            .send()
            .await
            .context("百炼 qwen3-asr-flash HTTP 请求失败")?;
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            let preview: String = body.chars().take(200).collect();
            bail!("百炼 qwen3-asr-flash HTTP {status}: {preview}");
        }
        let val: Value = serde_json::from_str(&body).context("百炼 qwen3-asr-flash 返回非 JSON")?;
        let text = val
            .pointer("/choices/0/message/content")
            .and_then(|c| {
                if let Some(s) = c.as_str() {
                    Some(s.to_string())
                } else if let Some(arr) = c.as_array() {
                    Some(
                        arr.iter()
                            .filter_map(|item| item.get("text").and_then(Value::as_str))
                            .collect::<String>(),
                    )
                } else {
                    None
                }
            })
            .unwrap_or_default();
        let clean = text.trim().to_string();
        if clean.is_empty() {
            bail!("未识别到有效语音内容");
        }
        if is_asr_corpus_hallucination(&clean, &corpus_text) {
            warn!(transcript = %clean, "Filtered Qwen3-ASR HTTP corpus prompt hallucination");
            bail!("未识别到有效语音内容");
        }
        Ok(clean)
    }

    /// Direct fallback to gain-normalized `qwen3-asr-flash` HTTP (0% CER) when live
    /// `qwen3-asr-flash-realtime` streaming drops or returns empty on quiet AEC barge-in audio.
    pub async fn transcribe_bailian_http_fallback(&self, pcm_16k: &[u8]) -> Result<String> {
        if pcm_16k.len() < 1600 {
            bail!("录音太短，请至少说话 0.2 秒");
        }
        let cfg = self.config.read().await.clone();
        if is_token_plan_url(&cfg.ws_base_url) {
            // No HTTP batch ASR on Token Plan: retry over a fresh hosted Realtime session instead.
            return self.transcribe_bailian_ws_pcm16k(&cfg, pcm_16k).await;
        }
        self.transcribe_bailian_http_pcm16k(&cfg, pcm_16k).await
    }

    async fn transcribe_openrouter_pcm16k(&self, cfg: &OmniConfig, pcm_16k: &[u8]) -> Result<String> {
        let Some((api_key, _src)) = resolve_openrouter_api_key(cfg) else {
            bail!("未配置 OpenRouter API Key，请在设置中填写或配置 DSH OpenRouter 凭据");
        };
        let mut url = normalize_openai_transcription_url(&cfg.asr_openrouter_base_url)?;
        let model = if cfg.asr_openrouter_model.trim().is_empty() {
            DEFAULT_OPENROUTER_ASR_MODEL
        } else {
            cfg.asr_openrouter_model.trim()
        };
        // Auto-align OpenRouter endpoint path with model family so users can switch between
        // multimodal chat-audio models (`google/gemini-3.8-flash`, `openai/gpt-audio-mini`)
        // and dedicated transcription models (`openai/whisper-large-v3`) without manual URL edits.
        if url.contains("openrouter.ai") {
            let ml = model.to_lowercase();
            let is_transcribe_model = ml.contains("whisper") || ml.contains("transcribe");
            if is_transcribe_model && url.contains("/chat/completions") {
                url = "https://openrouter.ai/api/v1/audio/transcriptions".to_string();
            } else if !is_transcribe_model && url.contains("/audio/transcriptions") {
                url = "https://openrouter.ai/api/v1/chat/completions".to_string();
            }
        }
        let normalized = normalize_pcm16k_for_asr(pcm_16k);
        let wav_bytes = pcm16k_to_wav_bytes(&normalized);
        let b64 = base64::engine::general_purpose::STANDARD.encode(&wav_bytes);

        let corpus_text = build_asr_corpus(&cfg.robot_name, &cfg.wake_words);
        let payload = if url.contains("/chat/completions") {
            let prompt = match cfg.language {
                ConversationLanguage::Zh => format!("请准确转写中文语音，只输出原话。常见称呼词：{corpus_text}。"),
                ConversationLanguage::En => format!("Transcribe the English speech verbatim. Output only the transcript. Names you may hear: {corpus_text}."),
            };
            json!({
                "model": model,
                "temperature": 0,
                "messages": [{
                    "role": "user",
                    "content": [
                        { "type": "text", "text": prompt },
                        { "type": "input_audio", "input_audio": { "data": b64, "format": "wav" } }
                    ]
                }]
            })
        } else {
            json!({
                "model": model,
                "language": cfg.language.code(),
                "input_audio": {
                    "data": b64,
                    "format": "wav"
                }
            })
        };

        let resp = self
            .http_client
            .post(&url)
            .bearer_auth(&api_key)
            .header("HTTP-Referer", "https://github.com/NJU-SOARLAB/oh-my-beni")
            .header("X-Title", "OhMyBeni")
            .json(&payload)
            .send()
            .await
            .context("OpenRouter ASR 请求失败")?;
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            let preview: String = body.chars().take(200).collect();
            bail!("OpenRouter ASR HTTP {status}: {preview}");
        }
        let val: Value = serde_json::from_str(&body).context("OpenRouter ASR 返回非 JSON")?;
        let text = val
            .get("text")
            .and_then(Value::as_str)
            .or_else(|| val.pointer("/choices/0/message/content").and_then(Value::as_str))
            .unwrap_or("")
            .trim()
            .to_string();
        if text.is_empty() {
            bail!("未识别到有效语音内容");
        }
        Ok(text)
    }

    async fn transcribe_custom_pcm16k(&self, cfg: &OmniConfig, pcm_16k: &[u8]) -> Result<String> {
        let url = normalize_openai_transcription_url(&cfg.asr_custom_base_url)?;
        let normalized = normalize_pcm16k_for_asr(pcm_16k);
        let wav_bytes = pcm16k_to_wav_bytes(&normalized);
        let part = reqwest::multipart::Part::bytes(wav_bytes)
            .file_name("utterance.wav")
            .mime_str("audio/wav")?;
        let model = if cfg.asr_custom_model.trim().is_empty() {
            "whisper-1"
        } else {
            cfg.asr_custom_model.trim()
        };
        let corpus_text = build_asr_corpus(&cfg.robot_name, &cfg.wake_words);
        let mut form = reqwest::multipart::Form::new()
            .part("file", part)
            .text("model", model.to_string());
        if !corpus_text.is_empty() {
            form = form.text("prompt", corpus_text);
        }
        let language = cfg.custom_asr_language();
        if !language.is_empty() {
            form = form.text("language", language.to_owned());
        }
        let mut req = self.http_client.post(&url).multipart(form);
        if let Some(key) = cfg.asr_custom_api_key.as_deref().filter(|k| !k.trim().is_empty()) {
            req = req.bearer_auth(key);
        }
        let resp = req.send().await.context("自定义 ASR 端点请求失败")?;
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            let preview: String = body.chars().take(200).collect();
            bail!("自定义 ASR HTTP {status}: {preview}");
        }
        let val: Value = serde_json::from_str(&body).context("自定义 ASR 返回非 JSON")?;
        let text = val
            .get("text")
            .and_then(Value::as_str)
            .or_else(|| val.pointer("/choices/0/message/content").and_then(Value::as_str))
            .unwrap_or("")
            .trim()
            .to_string();
        if text.is_empty() {
            bail!("未识别到有效语音内容");
        }
        Ok(text)
    }

    /// Start a true VAD-gated incremental streaming session against standalone
    /// `qwen3-asr-flash-realtime` WebSocket: immediately flushes the 250 ms pre-roll,
    /// streams incremental 16 kHz PCM chunks while the user speaks, emits live partial
    /// subtitles (`text + stash`) over `delta_rx`, and finalizes on `commit()`.
    pub fn start_realtime_asr_stream(
        self: &Arc<Self>,
        pre_roll_pcm16k: Vec<u8>,
    ) -> RealtimeAsrStreamHandle {
        let (cmd_tx, mut cmd_rx) = mpsc::channel::<StreamAsrCmd>(128);
        let (delta_tx, delta_rx) = mpsc::channel::<String>(32);
        let mgr = self.clone();

        tokio::spawn(async move {
            let cfg = mgr.config.read().await.clone();
            let Some(api_key) = cfg.api_key.clone().filter(|k| !k.trim().is_empty()) else {
                drain_stream_cmds_with_err(&mut cmd_rx, "阿里云百炼 API Key 未配置").await;
                return;
            };
            let corpus_text = build_asr_corpus(&cfg.robot_name, &cfg.wake_words);

            // Reuse warm standalone `qwen3-asr-flash-realtime` socket if fresh (<35s idle & same corpus).
            // Verify liveness with `input_audio_buffer.clear` and seamlessly reconnect if stale!
            let warm_opt = {
                let mut guard = mgr.stream_asr_ws.lock().await;
                match guard.take() {
                    Some(c) if c.language == cfg.language && c.corpus_key == corpus_text && c.last_used.elapsed().as_secs() < 35 => {
                        Some(c.ws)
                    }
                    Some(mut stale) => {
                        let _ = stale.ws.close(None).await;
                        None
                    }
                    None => None,
                }
            };

            let mut ready_warm: Option<WsConn> = None;
            if let Some(mut w) = warm_opt {
                if send_ws_json(&mut w, &json!({ "type": "input_audio_buffer.clear" }))
                    .await
                    .is_ok()
                {
                    ready_warm = Some(w);
                } else {
                    let _ = w.close(None).await;
                }
            }

            let ws_res: Result<WsConn> = match ready_warm {
                Some(ws) => Ok(ws),
                None => async {
                    // Token Plan has no standalone ASR socket: host the transcription on its
                    // Realtime model instead (same event stream from then on).
                    let token_plan = is_token_plan_url(&cfg.ws_base_url);
                    let (host_model, asr_model) = bailian_hosted_asr_models(&cfg.ws_base_url);
                    let mut fresh = open_ws_with_headers(
                        &cfg.ws_base_url,
                        if token_plan { host_model } else { "qwen3-asr-flash-realtime" },
                        &api_key,
                        &[("OpenAI-Beta", "realtime=v1")],
                    )
                    .await?;
                    wait_for_event(&mut fresh, "session.created").await?;
                    let session_update = if token_plan {
                        hosted_asr_session_update(asr_model, &corpus_text, cfg.language)
                    } else {
                        json!({
                            "type": "session.update",
                            "session": {
                                "input_audio_format": "pcm",
                                "sample_rate": 16000,
                                "input_audio_transcription": {
                                    "language": cfg.language.code(),
                                    "corpus": { "text": corpus_text }
                                },
                                "turn_detection": null
                            }
                        })
                    };
                    send_ws_json(&mut fresh, &session_update).await?;
                    wait_for_event(&mut fresh, "session.updated").await?;
                    Ok(fresh)
                }
                .await,
            };

            let mut ws = match ws_res {
                Ok(w) => w,
                Err(e) => {
                    drain_stream_cmds_with_err(&mut cmd_rx, &format!("百炼实时流建连失败: {e:#}")).await;
                    return;
                }
            };

            // Flush initial 250 ms pre-roll immediately
            if !pre_roll_pcm16k.is_empty() {
                for chunk in pre_roll_pcm16k.chunks(16_000) {
                    let b64 = base64::engine::general_purpose::STANDARD.encode(chunk);
                    if let Err(e) = send_ws_json(
                        &mut ws,
                        &json!({ "type": "input_audio_buffer.append", "audio": b64 }),
                    )
                    .await
                    {
                        let _ = ws.close(None).await;
                        drain_stream_cmds_with_err(&mut cmd_rx, &format!("百炼实时流预录推流失败: {e:#}")).await;
                        return;
                    }
                }
            }

            let mut delta_accum = String::new();
            let mut last_emitted = String::new();
            let mut early_completed: Option<String> = None;
            let mut commit_reply: Option<oneshot::Sender<Result<String>>> = None;
            let mut stream_err: Option<String> = None;

            // Phase 1: Concurrent live streaming (push PCM chunks + forward live partial deltas)
            loop {
                tokio::select! {
                    cmd = cmd_rx.recv() => {
                        match cmd {
                            Some(StreamAsrCmd::Append(pcm)) => {
                                for chunk in pcm.chunks(16_000) {
                                    let b64 = base64::engine::general_purpose::STANDARD.encode(chunk);
                                    if let Err(e) = send_ws_json(
                                        &mut ws,
                                        &json!({ "type": "input_audio_buffer.append", "audio": b64 }),
                                    ).await {
                                        stream_err = Some(format!("百炼实时流推流中断: {e:#}"));
                                        break;
                                    }
                                }
                                if stream_err.is_some() {
                                    break;
                                }
                            }
                            Some(StreamAsrCmd::Commit(reply_tx)) => {
                                commit_reply = Some(reply_tx);
                                break;
                            }
                            Some(StreamAsrCmd::Abort) | None => {
                                let _ = ws.close(None).await;
                                return;
                            }
                        }
                    }
                    ws_msg = ws.next() => {
                        match handle_stream_ws_frame(&mut ws, ws_msg, &mut delta_accum, &mut last_emitted, &corpus_text, &delta_tx).await {
                            StreamFrameOutcome::Continue => {}
                            StreamFrameOutcome::Completed(t) => {
                                let trimmed = t.trim().to_string();
                                if !trimmed.is_empty() {
                                    early_completed = Some(trimmed);
                                }
                            }
                            StreamFrameOutcome::Error(err) => {
                                stream_err = Some(err);
                                break;
                            }
                        }
                    }
                }
            }

            if let Some(err_msg) = stream_err {
                let _ = ws.close(None).await;
                if let Some(tx) = commit_reply {
                    let _ = tx.send(Err(anyhow!(err_msg)));
                } else {
                    drain_stream_cmds_with_err(&mut cmd_rx, &err_msg).await;
                }
                return;
            }

            let Some(reply_tx) = commit_reply else {
                let _ = ws.close(None).await;
                return;
            };

            let final_res: Result<String> = if let Some(done_text) = early_completed {
                Ok(done_text)
            } else {
                // Phase 2: Send `input_audio_buffer.commit` and wait for finalized transcript (~200-430 ms)
                if let Err(e) = send_ws_json(&mut ws, &json!({ "type": "input_audio_buffer.commit" })).await {
                    let _ = ws.close(None).await;
                    let _ = reply_tx.send(Err(anyhow!("百炼实时流提交失败: {e:#}")));
                    return;
                }

                let deadline = Instant::now() + Duration::from_secs(10);
                loop {
                    let Some(rem) = deadline.checked_duration_since(Instant::now()) else {
                        break Err(anyhow!("等待百炼实时流终稿超时"));
                    };
                    let next_msg = match tokio::time::timeout(rem, ws.next()).await {
                        Ok(m) => m,
                        Err(_) => break Err(anyhow!("等待百炼实时流终稿超时")),
                    };
                    match handle_stream_ws_frame(&mut ws, next_msg, &mut delta_accum, &mut last_emitted, &corpus_text, &delta_tx).await {
                        StreamFrameOutcome::Continue => {}
                        StreamFrameOutcome::Completed(t) => break Ok(t),
                        StreamFrameOutcome::Error(err) => break Err(anyhow!(err)),
                    }
                }
            };

            match final_res {
                Ok(text) => {
                    // Return healthy standalone socket to warm pool for next speech_start (0ms handshake)
                    let mut guard = mgr.stream_asr_ws.lock().await;
                    if let Some(mut prev) = guard.replace(WarmAsrConn {
                        ws,
                        corpus_key: corpus_text.clone(),
                        language: cfg.language,
                        last_used: Instant::now(),
                    }) {
                        let _ = prev.ws.close(None).await;
                    }
                    let clean = text.trim().to_string();
                    if clean.is_empty() {
                        let _ = reply_tx.send(Err(anyhow!("未识别到有效语音内容")));
                    } else if is_asr_corpus_hallucination(&clean, &corpus_text) {
                        warn!(transcript = %clean, "Filtered Qwen3-ASR stream corpus prompt hallucination");
                        let _ = reply_tx.send(Err(anyhow!("未识别到有效语音内容")));
                    } else {
                        let _ = reply_tx.send(Ok(clean));
                    }
                }
                Err(e) => {
                    let _ = ws.close(None).await;
                    let _ = reply_tx.send(Err(e));
                }
            }
        });

        RealtimeAsrStreamHandle {
            cmd_tx,
            delta_rx: Some(delta_rx),
        }
    }

    /// Transcribe 16 kHz mono s16le PCM using `qwen3-asr-flash-realtime` in VibeWand's fast
    /// `listening = true` mode (NO `response.create` LLM turn!), biased by `corpus.text` hotwords,
    /// soft room-distance PCM gain normalization, and a warm reusable ASR WebSocket!
    async fn transcribe_bailian_ws_pcm16k(&self, cfg: &OmniConfig, pcm_16k: &[u8]) -> Result<String> {
        let Some(api_key) = cfg.api_key.clone().filter(|k| !k.trim().is_empty()) else {
            bail!("Bailian Realtime API key not configured");
        };

        let normalized = normalize_pcm16k_for_asr(pcm_16k);
        let corpus_text = build_asr_corpus(&cfg.robot_name, &cfg.wake_words);

        // Attempt warm ASR socket first (saves ~450-600ms TLS+WS handshake), transparently
        // falling back once to a brand-new connection if the cached socket expired or closed.
        for attempt in 0..2 {
            let mut ws_opt = if attempt == 0 {
                let mut guard = self.asr_ws.lock().await;
                match guard.take() {
                    Some(c) if c.language == cfg.language && c.corpus_key == corpus_text && c.last_used.elapsed().as_secs() < 50 => {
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
                    // Always host the ASR model + `corpus.text` on a Realtime model
                    // (proven ~300ms warm ASR regardless of which model is picked for speaking).
                    let (host_model, asr_model) = bailian_hosted_asr_models(&cfg.ws_base_url);
                    let mut fresh = open_ws(&cfg.ws_base_url, host_model, &api_key).await?;
                    wait_for_event(&mut fresh, "session.created").await?;
                    send_ws_json(&mut fresh, &hosted_asr_session_update(asr_model, &corpus_text, cfg.language)).await?;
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
                        language: cfg.language,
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
    /// Loopback OpenAI-compatible passthrough for the one-key base-provider brain routes
    /// (`bailian`, which also covers Token Plan hosts, and `openrouter`). DSH only holds the per-boot bridge token;
    /// the real provider key is injected here, so switching provider or key needs no DSH restart.
    pub async fn handle_brain_proxy(
        self: Arc<Self>,
        route: String,
        headers: HeaderMap,
        body: bytes::Bytes,
    ) -> Response {
        let err = |status: StatusCode, kind: &str, msg: String| {
            (
                status,
                axum::Json(json!({ "error": { "message": msg, "type": kind } })),
            )
                .into_response()
        };
        let auth = headers
            .get(axum::http::header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        if auth != format!("Bearer {}", self.bridge_token) {
            return err(
                StatusCode::UNAUTHORIZED,
                "authentication_error",
                "Invalid brain bridge token".into(),
            );
        }
        let cfg = self.config.read().await.clone();
        let Some((url, key)) = brain_upstream(&cfg, &route) else {
            return err(
                StatusCode::NOT_FOUND,
                "invalid_request_error",
                format!("Unknown brain route: {route}"),
            );
        };
        let Some(key) = key else {
            return err(
                StatusCode::SERVICE_UNAVAILABLE,
                "configuration_error",
                format!("尚未配置 {route} 的 API Key，请在 OhMyBeni 设置或新手引导中填写"),
            );
        };

        static BRAIN_HTTP: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
        // No total timeout: long streamed completions must not be cut off mid-answer.
        let client = BRAIN_HTTP.get_or_init(|| {
            reqwest::Client::builder()
                .connect_timeout(Duration::from_secs(15))
                .read_timeout(Duration::from_secs(120))
                .build()
                .unwrap_or_else(|_| reqwest::Client::new())
        });
        let mut upstream = match client
            .post(&url)
            .bearer_auth(key)
            .header(axum::http::header::CONTENT_TYPE, "application/json")
            .body(body)
            .send()
            .await
        {
            Ok(r) => r,
            Err(e) => {
                warn!(route = %route, "brain proxy upstream request failed: {e}");
                return err(
                    StatusCode::BAD_GATEWAY,
                    "upstream_error",
                    format!("无法连接 {route} 上游: {e}"),
                );
            }
        };
        let status =
            StatusCode::from_u16(upstream.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
        let content_type = upstream
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("application/json")
            .to_string();
        let (tx, rx) = mpsc::unbounded_channel::<std::result::Result<bytes::Bytes, std::io::Error>>();
        tokio::spawn(async move {
            loop {
                match upstream.chunk().await {
                    Ok(Some(chunk)) => {
                        if tx.send(Ok(chunk)).is_err() {
                            break;
                        }
                    }
                    Ok(None) => break,
                    Err(e) => {
                        let _ = tx.send(Err(std::io::Error::other(e)));
                        break;
                    }
                }
            }
        });
        Response::builder()
            .status(status)
            .header(axum::http::header::CONTENT_TYPE, content_type)
            .header(axum::http::header::CACHE_CONTROL, "no-cache")
            .body(Body::from_stream(UnboundedReceiverStream::new(rx)))
            .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
    }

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

        let mut cfg = self.config.read().await.clone();
        let Some(api_key) = cfg.api_key.clone().filter(|k| !k.trim().is_empty()) else {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                axum::Json(json!({ "error": { "message": "Bailian Realtime API key is not configured in secrets/bailian_realtime.json", "type": "configuration_error" } })),
            )
                .into_response();
        };

        let stream = body.get("stream").and_then(Value::as_bool).unwrap_or(true);
        let raw_req_model = body
            .get("model")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&cfg.model)
            .to_string();
        let mut exchange = ModelExchange::parse(&body);
        if let Some(last) = exchange.lines.iter().rev().find(|line| !line.from_model) {
            if let Some(heard) = self.heard.lock().await.as_ref().filter(|h| {
                h.captured_at.elapsed().as_secs() <= HEARD_TTL_SECS
                    && !h.prompt_hint.is_empty() && last.text.contains(&h.prompt_hint)
            }) {
                cfg.language = heard.reply_language;
            }
        }
        exchange.instructions.push('\n');
        exchange.instructions.push_str(cfg.language.reply_instruction());
        let has_images = !exchange.latest_images.is_empty()
            || exchange.results.iter().any(|r| !r.images.is_empty());
        // Never send camera/vision images to `qwen-audio-3.1-realtime-flash` (which is audio-only and
        // silently returns "纯黑色的背景" / hallucinates); transparently route multimodal turns to
        // vision-capable `qwen3.8-omni-flash-realtime`.
        let req_model = if has_images && is_audio31_model(&raw_req_model) {
            info!(
                requested = %raw_req_model,
                upgraded = "qwen3.8-omni-flash-realtime",
                "Upgraded multimodal Omni Direct turn from audio-only 3.1 model to vision-capable Qwen3.8 Omni"
            );
            "qwen3.8-omni-flash-realtime".to_string()
        } else {
            raw_req_model
        };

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
            let obs_desc = if obs > 0 && obs < 65535 {
                format!("{obs}cm (MEASURED close obstacle)")
            } else {
                "none_in_close_range (raw 0 = NO close obstacle, NOT 0 cm)".into()
            };
            let lens_h_cm = body_st
                .digest
                .get("camera_lens_height_cm")
                .and_then(Value::as_f64)
                .unwrap_or(if is_locked == 0 { 18.0 } else { 12.0 });
            let zoom_x = body_st
                .digest
                .get("camera_zoom_x")
                .and_then(Value::as_f64)
                .unwrap_or(1.0);
            let eis_on = body_st
                .digest
                .get("camera_eis_status")
                .and_then(Value::as_i64)
                .map(|v| v > 0)
                .unwrap_or(true);
            let track_str = body_st
                .digest
                .get("tracking_distance_cm")
                .and_then(Value::as_u64)
                .map(|cm| format!(", tracking_distance={cm}cm"))
                .unwrap_or_default();
            let posture = if is_locked == 0 {
                "standing (islock=0)"
            } else {
                "sitting/folded (islock=1; call beni_stand_sit(stand:true) before walking)"
            };
            let live_banner = format!(
                "\n\n[LIVE ROBOT HARDWARE STATE NOW — AUTHORITATIVE OVER EARLIER TURNS]\n\
                 connected={connected}, mode={:?}, paused={}, posture={posture}, battery={soc}, \
                 companion_mode={companion_on}, obstacle={obs_desc}{track_str}, \
                 camera_lens_height={lens_h_cm:.1}cm, camera_zoom={zoom_x:.1}x, camera_eis={eis_on}, has_depth_map=false.\n\
                 RULE: Earlier turns may have happened while Beni was PAUSED. Trust ONLY the LIVE state above. \
                 When mode=Ready and paused=false, Beni is UNLOCKED and ready to stand (`beni_stand_sit`) and move (`beni_move_twist`) — NEVER claim it is locked without calling a tool!\n\
                 CAMERA NOTE: Main camera is a low-mounted (~{lens_h_cm:.1} cm off ground, EIS-cropped, {zoom_x:.1}x) monocular RGB lens without a depth map, so people/objects naturally look large from a low angle — rely on measured `obstacle`/tracking sensors when present and do NOT assume 'very close' merely from apparent size in frame.",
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
                cfg.language,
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
        // 1. Reuse live WebSocket session if this request carries the exact tool results it is waiting for
        //    AND the held session is not an audio-only model being handed camera images!
        let incoming_ids: HashSet<String> = exchange.results.iter().map(|r| r.call.clone()).collect();
        let incoming_has_images = exchange.results.iter().any(|r| !r.images.is_empty());
        if !incoming_ids.is_empty() {
            if let Some(mut held) = self.live.lock().await.take() {
                let model_compatible = !(incoming_has_images && is_audio31_model(&held.model));
                if model_compatible && held.language == cfg.language && !held.pending_calls.is_empty() && incoming_ids == held.pending_calls {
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
            // Ground the committed multimodal frame with an explicit trailing text prompt so
            // Qwen3.8 Omni inspects the attached image instead of hallucinating from chat text.
            send_ws_json(
                &mut ws,
                &json!({
                    "type": "conversation.item.create",
                    "item": {
                        "type": "message",
                        "role": "user",
                        "content": [{
                            "type": "input_text",
                            "text": "以上是机器人主摄像头刚拍到的实时单目RGB画面（无深度图，镜头离地较低且开启EIS裁切），请严格依据真实画面简短回答，切勿编造画面里没有的物体，也不要仅凭低视角下人物在画面里显大就武断认为离得很近。"
                        }]
                    }
                }),
            )
            .await?;
            info!(
                model = %model,
                images = exchange.latest_images.len(),
                "Injected latest image(s) into fresh Qwen Omni Realtime session"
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
        language: ConversationLanguage,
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
                                                if core.audio.is_speaking() {
                                                    core.trigger_led_cue(crate::core::LedCueKind::BargeIn).await;
                                                }
                                                core.set_led_auto_preset("speaking_wave").await;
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
                            .set_led_auto_preset(if prev == "alert_red" { "idle_breath" } else { &prev })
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
                        language,
                        model,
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
        let in_allowed_tmp = p.starts_with("/tmp/ohmybeni-") || {
            let candidate = std::path::Path::new(p);
            let tmp_root = std::env::temp_dir();
            candidate.starts_with(&tmp_root)
                && candidate
                    .strip_prefix(&tmp_root)
                    .ok()
                    .and_then(|rel| rel.components().next())
                    .and_then(|c| c.as_os_str().to_str())
                    .is_some_and(|name| name.starts_with("ohmybeni-"))
        };
        if !is_real || !in_allowed_tmp || p.contains("..") {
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
fn build_asr_corpus(robot_name: &str, wake_words: &[String]) -> String {
    crate::core::expand_robot_name_terms(robot_name, wake_words, 8).join(", ")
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
        // Token Plan's 3.0-plus voices use the same HTTP synthesizer endpoint.
        || AUDIO30_PLUS_VOICES.iter().any(|v| v.id.eq_ignore_ascii_case(voice))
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
    open_ws_with_headers(ws_base_url, model, api_key, &[]).await
}

async fn open_ws_with_headers(
    ws_base_url: &str,
    model: &str,
    api_key: &str,
    extra_headers: &[(&str, &str)],
) -> Result<WsConn> {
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
    for &(k, v) in extra_headers {
        if let (Ok(name), Ok(val)) = (HeaderName::from_bytes(k.as_bytes()), HeaderValue::from_str(v))
        {
            req.headers_mut().insert(name, val);
        }
    }

    let (ws, _resp) = tokio::time::timeout(
        Duration::from_secs(15),
        tokio_tungstenite::connect_async(req),
    )
    .await
    .context("Timed out connecting to Bailian Qwen Realtime WebSocket")?
    .context("Failed to connect to Bailian Qwen Realtime WebSocket")?;
    Ok(ws)
}

enum StreamFrameOutcome {
    Continue,
    Completed(String),
    Error(String),
}

async fn drain_stream_cmds_with_err(cmd_rx: &mut mpsc::Receiver<StreamAsrCmd>, err_msg: &str) {
    while let Some(cmd) = cmd_rx.recv().await {
        match cmd {
            StreamAsrCmd::Commit(tx) => {
                let _ = tx.send(Err(anyhow!("{err_msg}")));
                return;
            }
            StreamAsrCmd::Abort => return,
            StreamAsrCmd::Append(_) => {}
        }
    }
}

async fn handle_stream_ws_frame(
    ws: &mut WsConn,
    frame: Option<std::result::Result<WsMessage, tokio_tungstenite::tungstenite::Error>>,
    delta_accum: &mut String,
    last_emitted: &mut String,
    corpus_text: &str,
    delta_tx: &mpsc::Sender<String>,
) -> StreamFrameOutcome {
    let val: Value = match frame {
        Some(Ok(WsMessage::Text(txt))) => match serde_json::from_str(txt.as_ref()) {
            Ok(v) => v,
            Err(_) => return StreamFrameOutcome::Continue,
        },
        Some(Ok(WsMessage::Binary(bin))) => match serde_json::from_slice(&bin) {
            Ok(v) => v,
            Err(_) => return StreamFrameOutcome::Continue,
        },
        Some(Ok(WsMessage::Ping(p))) => {
            let _ = ws.send(WsMessage::Pong(p)).await;
            return StreamFrameOutcome::Continue;
        }
        Some(Ok(WsMessage::Pong(_))) | Some(Ok(WsMessage::Frame(_))) => {
            return StreamFrameOutcome::Continue;
        }
        Some(Ok(WsMessage::Close(c))) => {
            return StreamFrameOutcome::Error(format!("Bailian ASR WS closed: {c:?}"));
        }
        Some(Err(e)) => {
            return StreamFrameOutcome::Error(format!("Bailian ASR WS read error: {e}"));
        }
        None => {
            return StreamFrameOutcome::Error("Bailian ASR WS stream ended".into());
        }
    };

    match val.get("type").and_then(Value::as_str).unwrap_or("") {
        "conversation.item.input_audio_transcription.text"
        | "conversation.item.input_audio_transcription.delta" => {
            let combined = if let Some(text) = val.get("text").and_then(Value::as_str) {
                let stash = val.get("stash").and_then(Value::as_str).unwrap_or("");
                format!("{text}{stash}")
            } else if let Some(d) = val.get("delta").and_then(Value::as_str) {
                delta_accum.push_str(d);
                delta_accum.clone()
            } else {
                String::new()
            };
            let trimmed = combined.trim().to_string();
            if !trimmed.is_empty()
                && trimmed != *last_emitted
                && !is_asr_corpus_hallucination(&trimmed, corpus_text)
            {
                *last_emitted = trimmed.clone();
                let _ = delta_tx.try_send(trimmed);
            }
            StreamFrameOutcome::Continue
        }
        "conversation.item.input_audio_transcription.completed" => {
            let final_t = val
                .get("transcript")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| last_emitted.clone());
            StreamFrameOutcome::Completed(final_t)
        }
        "conversation.item.input_audio_transcription.failed" => {
            StreamFrameOutcome::Completed(String::new())
        }
        "error" => StreamFrameOutcome::Error(format!(
            "Qwen ASR stream error: {}",
            summarize_provider_error(&val)
        )),
        _ => StreamFrameOutcome::Continue,
    }
}

fn pcm16k_to_wav_bytes(pcm16k_le: &[u8]) -> Vec<u8> {
    let data_len = pcm16k_le.len() as u32;
    let riff_len = 36u32.saturating_add(data_len);
    let mut wav = Vec::with_capacity(44 + pcm16k_le.len());
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&riff_len.to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&1u16.to_le_bytes()); // mono
    wav.extend_from_slice(&16_000u32.to_le_bytes());
    wav.extend_from_slice(&32_000u32.to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_len.to_le_bytes());
    wav.extend_from_slice(pcm16k_le);
    wav
}

/// Bailian Token Plan is served from dedicated `token-plan.*` hosts with its own model names
/// (`qwen-audio-3.0-*`); everything else about the account behaves like standard Bailian, so it
/// reuses the Bailian key slot and is told apart by the configured host.
pub(crate) fn is_token_plan_url(ws_base_url: &str) -> bool {
    reqwest::Url::parse(ws_base_url)
        .ok()
        .and_then(|u| u.host_str().map(|h| h.starts_with("token-plan.")))
        .unwrap_or(false)
}

/// `(realtime host model, transcription model)` for ASR sessions hosted on a Realtime socket.
/// Token Plan only transcribes through `qwen-audio-3.0-realtime-plus` (no HTTP batch endpoint and
/// no standalone ASR socket), verified against the live endpoint on 2026-12-03.
fn bailian_hosted_asr_models(ws_base_url: &str) -> (&'static str, &'static str) {
    if is_token_plan_url(ws_base_url) {
        ("qwen-audio-3.0-realtime-plus", "qwen-audio-3.0-asr-flash")
    } else {
        ("qwen3.8-omni-flash-realtime", "qwen3-asr-flash-realtime")
    }
}

/// `session.update` for a transcription-only session hosted on a Realtime model.
fn hosted_asr_session_update(asr_model: &str, corpus_text: &str, language: ConversationLanguage) -> Value {
    json!({
        "type": "session.update",
        "session": {
            "modalities": ["text"],
            "turn_detection": null,
            "instructions": "",
            "input_audio_transcription": {
                "model": asr_model,
                "language": language.code(),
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
    })
}

const OPENROUTER_CHAT_URL: &str = "https://openrouter.ai/api/v1/chat/completions";

/// Resolve `(chat completions URL, API key)` for a base-provider brain route; `None` = unknown route.
pub(crate) fn brain_upstream(cfg: &OmniConfig, route: &str) -> Option<(String, Option<String>)> {
    let clean = |k: &Option<String>| k.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    match route {
        "bailian" => Some((
            bailian_compatible_chat_url(&cfg.ws_base_url)
                .unwrap_or_else(|_| "https://dashscope.aliyuncs.com/compatible-mode/v1/chat/completions".into()),
            clean(&cfg.api_key),
        )),
        "openrouter" => Some((
            OPENROUTER_CHAT_URL.into(),
            resolve_openrouter_api_key(cfg).map(|(k, _)| k),
        )),
        _ => None,
    }
}

pub fn bailian_compatible_chat_url(ws_base_url: &str) -> Result<String> {
    let parsed = reqwest::Url::parse(ws_base_url)
        .with_context(|| format!("Invalid Bailian Realtime URL: {ws_base_url}"))?;
    let host = parsed
        .host_str()
        .ok_or_else(|| anyhow!("Missing host in Bailian URL: {ws_base_url}"))?;
    let scheme = if parsed.scheme() == "ws" { "http" } else { "https" };
    let port_part = parsed.port().map(|p| format!(":{p}")).unwrap_or_default();
    Ok(format!("{scheme}://{host}{port_part}/compatible-mode/v1/chat/completions"))
}

/// Normalize an OpenAI-compatible ASR endpoint URL:
/// - Appends `/audio/transcriptions` when the user entered a bare base URL ending in `/v1` or `/api/v1`
/// - Preserves explicit paths (e.g. `https://openrouter.ai/api/v1/audio/transcriptions` or custom `/asr`).
pub fn normalize_openai_transcription_url(raw: &str) -> Result<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        bail!("ASR 端点 URL 不能为空");
    }
    if !trimmed.starts_with("http://") && !trimmed.starts_with("https://") {
        bail!("ASR 端点 URL 必须以 http:// 或 https:// 开头");
    }
    let mut url = reqwest::Url::parse(trimmed)
        .with_context(|| format!("无效的 ASR 端点 URL: {trimmed}"))?;
    let path = url.path().trim_end_matches('/');
    if path.is_empty() {
        url.set_path("/v1/audio/transcriptions");
    } else if path.ends_with("/v1") || path.ends_with("/api/v1") {
        url.set_path(&format!("{path}/audio/transcriptions"));
    }
    Ok(url.to_string())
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

/// Normalize an OpenAI-compatible TTS endpoint URL:
/// - Appends `/audio/speech` when the user entered a bare base URL ending in `/v1` or `/api/v1`
/// - Preserves explicit paths (e.g. `https://openrouter.ai/api/v1/audio/speech` or custom `/tts`).
pub fn normalize_openai_speech_url(raw: &str) -> Result<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        bail!("TTS 端点 URL 不能为空");
    }
    if !trimmed.starts_with("http://") && !trimmed.starts_with("https://") {
        bail!("TTS 端点 URL 必须以 http:// 或 https:// 开头");
    }
    let mut url = reqwest::Url::parse(trimmed)
        .with_context(|| format!("无效的 TTS 端点 URL: {trimmed}"))?;
    let path = url.path().trim_end_matches('/');
    if path.is_empty() {
        url.set_path("/v1/audio/speech");
    } else if path.ends_with("/v1") || path.ends_with("/api/v1") {
        url.set_path(&format!("{path}/audio/speech"));
    }
    Ok(url.to_string())
}

/// Parse a named ref key from DSH's `.credentials.yaml` (`refs:` mapping) without logging secrets.
pub(crate) fn parse_dsh_credentials_yaml_ref(yaml: &str, key_names: &[&str]) -> Option<String> {
    let mut in_refs = false;
    let mut refs_indent: Option<usize> = None;
    for raw_line in yaml.lines() {
        let stripped_cr = raw_line.trim_end_matches('\r');
        let trimmed = stripped_cr.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let indent = stripped_cr.len() - stripped_cr.trim_start_matches(' ').len();
        if !in_refs {
            if indent == 0 && (trimmed == "refs:" || trimmed.starts_with("refs: ")) {
                in_refs = true;
                refs_indent = None;
            }
            continue;
        }
        if indent == 0 {
            // Left the `refs:` top-level section
            break;
        }
        let target_indent = *refs_indent.get_or_insert(indent);
        if indent != target_indent {
            continue;
        }
        let Some((k, rest)) = trimmed.split_once(':') else {
            continue;
        };
        let key_clean = k.trim().trim_matches(|c| c == '"' || c == '\'');
        if !key_names.iter().any(|wanted| *wanted == key_clean) {
            continue;
        }
        let mut val = rest.trim();
        if val.is_empty() || val == "null" || val == "~" {
            continue;
        }
        // Strip inline comments only for unquoted YAML scalars
        if let Some(quoted) = val.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
            val = quoted;
        } else if let Some(quoted) = val.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')) {
            val = quoted;
        } else if let Some((before_comment, _)) = val.split_once(" #") {
            val = before_comment.trim();
        }
        let clean = val.trim();
        if !clean.is_empty() {
            return Some(clean.to_string());
        }
    }
    None
}

fn candidate_dsh_credentials_paths(secret_path: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(dsh_home) = std::env::var("DSH_HOME") {
        let trimmed = dsh_home.trim();
        if !trimmed.is_empty() {
            out.push(PathBuf::from(trimmed).join(".credentials.yaml"));
        }
    }
    // Embedded macOS/iOS app layout: `<data_dir>/secrets/bailian_realtime.json` -> `<data_dir>/dsh-home/.credentials.yaml`
    if let Some(data_dir) = secret_path.parent().and_then(Path::parent) {
        out.push(data_dir.join("dsh-home").join(".credentials.yaml"));
    }
    if let Ok(home) = std::env::var("HOME") {
        let trimmed = home.trim();
        if !trimmed.is_empty() {
            out.push(PathBuf::from(trimmed).join(".dsh").join(".credentials.yaml"));
        }
    }
    out
}

fn read_app_deepseek_secret_json(secret_path: &Path) -> Option<String> {
    let sibling = secret_path.parent()?.join("deepseek_api_key.json");
    let raw = std::fs::read_to_string(&sibling).ok()?;
    let val: Value = serde_json::from_str(&raw).ok()?;
    val.get("deepseek_api_key")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// Resolve the single DeepSeek API key silently across:
/// 1) Explicit TTS override (`cfg.deepseek_api_key`)
/// 2) `DEEPSEEK_API_KEY` env var (set by shell, iOS KeychainStore, or macOS MacKeychainStore)
/// 3) Sibling `secrets/deepseek_api_key.json` (macOS native 0600 secret store)
/// 4) DSH `.credentials.yaml` (`$DSH_HOME`, embedded `dsh-home`, or `~/.dsh`).
fn resolve_deepseek_api_key_from(
    explicit: Option<&str>,
    secret_path: &Path,
) -> Option<(String, &'static str)> {
    if let Some(k) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        return Some((k.to_string(), "custom"));
    }
    if let Ok(env_k) = std::env::var("DEEPSEEK_API_KEY") {
        let trimmed = env_k.trim();
        if !trimmed.is_empty() {
            return Some((trimmed.to_string(), "env"));
        }
    }
    if let Some(app_k) = read_app_deepseek_secret_json(secret_path) {
        return Some((app_k, "app_secret"));
    }
    for path in candidate_dsh_credentials_paths(secret_path) {
        if let Ok(yaml) = std::fs::read_to_string(&path) {
            if let Some(k) = parse_dsh_credentials_yaml_ref(&yaml, &["DEEPSEEK_API_KEY"]) {
                return Some((k, "dsh_credentials"));
            }
        }
    }
    None
}

pub(crate) fn resolve_deepseek_api_key(cfg: &OmniConfig) -> Option<(String, &'static str)> {
    resolve_deepseek_api_key_from(cfg.deepseek_api_key.as_deref(), &cfg.secret_path)
}

pub(crate) fn resolve_openrouter_api_key(cfg: &OmniConfig) -> Option<(String, &'static str)> {
    if let Some(k) = cfg.openrouter_api_key.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        return Some((k.to_string(), "custom"));
    }
    if let Ok(env_k) = std::env::var("OPENROUTER_API_KEY") {
        let trimmed = env_k.trim();
        if !trimmed.is_empty() {
            return Some((trimmed.to_string(), "env"));
        }
    }
    for path in candidate_dsh_credentials_paths(&cfg.secret_path) {
        if let Ok(yaml) = std::fs::read_to_string(&path) {
            if let Some(k) = parse_dsh_credentials_yaml_ref(
                &yaml,
                &["OPENROUTER_API_KEY", "OPENROUTER_API_KEY_MAIN"],
            ) {
                return Some((k, "dsh_credentials"));
            }
        }
    }
    None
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
        assert!(is_audio31_voice("longanlingxin"));
        assert!(is_token_plan_url("wss://token-plan.cn-beijing.maas.aliyuncs.com/api-ws/v1/realtime"));
        assert!(!is_token_plan_url("wss://dashscope.aliyuncs.com/api-ws/v1/realtime"));
        assert_eq!(
            bailian_hosted_asr_models("wss://token-plan.cn-beijing.maas.aliyuncs.com/api-ws/v1/realtime"),
            ("qwen-audio-3.0-realtime-plus", "qwen-audio-3.0-asr-flash")
        );

        let cfg = OmniConfig {
            language: ConversationLanguage::Zh,
            tts_voice_explicit: false,
            voice_explicit: false,
            model: "qwen-audio-3.1-realtime-flash".into(),
            voice_architecture: "layered".into(),
            tts_provider: "deepseek".into(),
            asr_provider: "deepseek".into(),
            asr_provider_explicit: false,
            asr_bailian_mode: "realtime_stream".into(),
            asr_openrouter_base_url: DEFAULT_OPENROUTER_ASR_URL.into(),
            asr_openrouter_model: DEFAULT_OPENROUTER_ASR_MODEL.into(),
            asr_custom_base_url: String::new(),
            asr_custom_api_key: None,
            asr_custom_model: "whisper-1".into(),
            asr_custom_language: None,
            deepseek_tts_voice: "stella".into(),
            deepseek_api_key: None,
            system_tts_voice: String::new(),
            openrouter_base_url: DEFAULT_OPENROUTER_TTS_URL.into(),
            openrouter_api_key: None,
            openrouter_model: DEFAULT_OPENROUTER_TTS_MODEL.into(),
            openrouter_voice: "alloy".into(),
            openrouter_format: "pcm".into(),
            custom_tts_base_url: String::new(),
            custom_tts_api_key: None,
            custom_tts_model: "tts-1".into(),
            custom_tts_voice: "alloy".into(),
            custom_tts_format: "wav".into(),
            tts_model: "qwen-audio-3.1-tts-flash".into(),
            tts_voice: "longanwen_v3.1".into(),
            worker_provider: "deepseek-official".into(),
            worker_model: "deepseek-flash".into(),
            worker_reasoning_effort: "low".into(),
            ws_base_url: "wss://dashscope.aliyuncs.com/api-ws/v1/realtime".into(),
            api_key: None,
            voice: "Serena".into(),
            speak_to_beni: true,
            speaker_volume: 100,
            wake_mode: "wake_word".into(),
            wake_words: default_wake_words(),
            robot_name: crate::core::DEFAULT_ROBOT_NAME.to_string(),
            awake_window_secs: 30,
            wake_reply_text: "在".into(),
            vad_threshold: 0.012,
            vad_silence_ms: 500,
            mute_while_speaking: true,
            barge_in_mode: "on".into(),
            gatekeeper_enabled: true,
            gatekeeper_backend: "deepseek".into(),
            gatekeeper_model: "deepseek-chat".into(),
            gatekeeper_timeout_ms: 2500,
            gatekeeper_window_secs: 45,
            gemini_api_key: None,
            mailbox_ttl_secs: 35,
            mailbox_idle_coalesce_ms: 400,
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
        let corpus = build_asr_corpus("Beni", &default_wake_words());
        assert!(!corpus.contains("停下"), "corpus must never include fast-stop words");
        assert!(!corpus.contains("别动"), "corpus must never include fast-stop words");
        let custom_corpus = build_asr_corpus("团子", &default_wake_words());
        assert!(custom_corpus.contains("团子"), "custom robot_name must enter ASR corpus");
        assert!(!custom_corpus.contains("Hey Beni"), "legacy default Beni should not crowd custom name corpus");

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

    #[test]
    fn parses_dsh_credentials_yaml_refs_and_normalizes_openai_speech_urls() {
        let sample_yaml = r#"
version: 1
refs:
  OPENROUTER_API_KEY_MAIN: "sk-or-test-1234567890"
  DEEPSEEK_API_KEY: 'sk-ds-test-abcdef123456'
  OTHER_KEY: plain-val-999 # inline comment
records:
  deepseek-account-platform/default:
    kind: oauth
"#;
        assert_eq!(
            parse_dsh_credentials_yaml_ref(sample_yaml, &["DEEPSEEK_API_KEY"]).as_deref(),
            Some("sk-ds-test-abcdef123456")
        );
        assert_eq!(
            parse_dsh_credentials_yaml_ref(
                sample_yaml,
                &["OPENROUTER_API_KEY", "OPENROUTER_API_KEY_MAIN"]
            )
            .as_deref(),
            Some("sk-or-test-1234567890")
        );
        assert_eq!(
            parse_dsh_credentials_yaml_ref(sample_yaml, &["OTHER_KEY"]).as_deref(),
            Some("plain-val-999")
        );
        assert_eq!(
            parse_dsh_credentials_yaml_ref(sample_yaml, &["MISSING_KEY"]),
            None
        );

        assert_eq!(
            normalize_openai_speech_url("https://openrouter.ai/api/v1").unwrap(),
            "https://openrouter.ai/api/v1/audio/speech"
        );
        assert_eq!(
            normalize_openai_speech_url("https://openrouter.ai/api/v1/audio/speech").unwrap(),
            "https://openrouter.ai/api/v1/audio/speech"
        );
        assert_eq!(
            normalize_openai_speech_url("https://tts.example.com/v1/").unwrap(),
            "https://tts.example.com/v1/audio/speech"
        );
        assert_eq!(
            normalize_openai_speech_url("https://tts.example.com/custom/tts").unwrap(),
            "https://tts.example.com/custom/tts"
        );
        assert!(normalize_openai_speech_url("ftp://bad.example.com").is_err());
    }

    #[tokio::test]
    async fn conversation_language_survives_restart_and_selects_asr_locale() {
        let dir = std::env::temp_dir().join(format!("beni-language-{}", uuid::Uuid::new_v4()));
        let voice_config = dir.join("voice.json");
        let manager = OmniRealtimeManager::load(&voice_config);
        assert_eq!(manager.conversation_language().await, ConversationLanguage::Zh);
        manager.set_conversation_language(ConversationLanguage::En).await.unwrap();
        let restarted = OmniRealtimeManager::load(&voice_config);
        assert_eq!(restarted.public_status().await.asr_custom_language, "en");
        let selected = restarted.conversation_language().await;
        assert_eq!(selected, ConversationLanguage::En);
        assert_eq!(selected.bailian_voice("qwen-audio-3.1-tts-flash", "longanwen_v3.1"), "emily_v3.1");
        assert_eq!(selected.bailian_voice("qwen-audio-3.0-tts-plus", "longanlingxin"), "longanlingxin");
        assert_eq!(selected.bailian_voice("qwen3.8-omni-flash-realtime", "Serena"), "Jennifer");
        assert_eq!(selected.bailian_voice("qwen3.8-omni-flash-realtime", "Maia"), "Maia");
        let session = hosted_asr_session_update("asr", "Beni", selected);
        assert_eq!(session["session"]["input_audio_transcription"]["language"], "en");
        assert!(!voice_config.exists(), "switching language must preserve provider configuration");
        assert!(serde_json::from_value::<LanguageSetting>(json!({"language":"fr"})).is_err());
        std::fs::remove_file(dir.join("conversation-language.json")).unwrap();
        std::fs::write(&voice_config, r#"{"asr_custom_language":"fr"}"#).unwrap();
        let legacy = OmniRealtimeManager::load(&voice_config);
        assert_eq!(legacy.public_status().await.asr_custom_language, "fr");
        legacy.set_conversation_language(ConversationLanguage::Zh).await.unwrap();
        assert_eq!(legacy.public_status().await.asr_custom_language, "fr");
        legacy.update_config(OmniConfigPatch {
            asr_custom_language: Some(String::new()), ..Default::default()
        }).await.unwrap();
        legacy.set_conversation_language(ConversationLanguage::En).await.unwrap();
        let reloaded = OmniRealtimeManager::load(&voice_config);
        let auto = reloaded.public_status().await;
        assert!(!auto.asr_custom_follow_language);
        assert_eq!(auto.asr_custom_language, "");
        let follow = reloaded.update_config(OmniConfigPatch {
            asr_custom_follow_language: Some(true), ..Default::default()
        }).await.unwrap();
        assert!(follow.asr_custom_follow_language);
        assert_eq!(follow.asr_custom_language, "en");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn reported_voices_match_synthesis_and_respect_explicit_default_ids() {
        let dir = std::env::temp_dir().join(format!("beni-voice-{}", uuid::Uuid::new_v4()));
        let path = dir.join("voice.json");
        let mgr = OmniRealtimeManager::load(&path);
        mgr.set_conversation_language(ConversationLanguage::En).await.unwrap();
        let status = mgr.public_status().await;
        let cfg = mgr.snapshot_config().await;
        assert_eq!(status.tts_voice, "emily_v3.1");
        assert_eq!(status.tts_voice, cfg.effective_voice(&cfg.tts_model));
        assert_eq!(status.voice, OmniRealtimeManager::resolve_realtime_voice(&cfg, "qwen3.8-omni-flash-realtime"));
        mgr.update_config(OmniConfigPatch {
            tts_voice: Some("longanwen_v3.1".into()), voice: Some("Serena".into()), ..Default::default()
        }).await.unwrap();
        let reloaded = OmniRealtimeManager::load(&path);
        let selected = reloaded.public_status().await;
        assert_eq!(selected.tts_voice, "longanwen_v3.1");
        if std::env::var("OHMYBENI_BAILIAN_VOICE").unwrap_or_default().trim().is_empty() {
            assert_eq!(selected.voice, "Serena");
        }
        let defaults = reloaded.update_config(OmniConfigPatch {
            tts_voice: Some(String::new()), ..Default::default()
        }).await.unwrap();
        assert_eq!(defaults.tts_voice, "emily_v3.1");
        reloaded.set_conversation_language(ConversationLanguage::Zh).await.unwrap();
        assert_eq!(reloaded.public_status().await.tts_voice, "longanwen_v3.1");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn pending_model_change_is_private_and_does_not_revert_the_language() {
        let root = std::env::temp_dir().join(format!("beni-stage-{}", uuid::Uuid::new_v4()));
        let path = root.join("config.json");
        let manager = OmniRealtimeManager::load(&path);
        let patch = OmniConfigPatch {
            worker_provider: Some("openai".into()),
            worker_model: Some("gpt-test".into()),
            ..Default::default()
        };
        let pending = manager.prepare_config_update(patch.clone()).await.unwrap();
        assert_eq!(pending.candidate().worker_provider, "openai");
        assert_eq!(manager.public_status().await.worker_provider, "deepseek-official");
        assert!(!path.exists());
        drop(pending);
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 0);

        let pending = manager.prepare_config_update(patch).await.unwrap();
        manager.set_conversation_language(ConversationLanguage::En).await.unwrap();
        manager.set_robot_name("Milo").await;
        let saved = pending.commit().await.unwrap();
        assert_eq!(saved.worker_provider, "openai");
        assert_eq!(saved.robot_name, "Milo");
        assert_eq!(manager.conversation_language().await, ConversationLanguage::En);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn persists_and_validates_provider_first_tts_config() {
        let tmp_dir = std::env::temp_dir().join(format!("ohmybeni-tts-test-{}", uuid::Uuid::new_v4()));
        let secret_path = tmp_dir.join("secrets/bailian_realtime.json");
        std::fs::create_dir_all(secret_path.parent().unwrap()).unwrap();
        // Legacy file with no `tts_provider` field must deserialize cleanly
        std::fs::write(
            &secret_path,
            r#"{"model":"qwen-audio-3.1-realtime-flash","tts_voice":"longanwen_v3.1","speaker_volume":85}"#,
        )
        .unwrap();

        let mgr = OmniRealtimeManager::load(&secret_path);
        let init = mgr.public_status().await;
        assert_eq!(init.tts_provider, "deepseek");
        assert_eq!(init.deepseek_tts_voice, "stella");
        assert_eq!(init.speaker_volume, 85);
        assert_eq!(init.deepseek_voices.len(), 2);

        // Update to system, then openrouter, then custom
        let st = mgr
            .update_config(OmniConfigPatch {
                tts_provider: Some("system".into()),
                system_tts_voice: Some("Linfei".into()),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(st.tts_provider, "system");
        assert_eq!(st.system_tts_voice, "Linfei");

        // Reject invalid provider
        assert!(mgr
            .update_config(OmniConfigPatch {
                tts_provider: Some("kokoro_local".into()),
                ..Default::default()
            })
            .await
            .is_err());

        // Reload from disk and verify persistence
        let reloaded = OmniRealtimeManager::load(&secret_path);
        let st2 = reloaded.public_status().await;
        assert_eq!(st2.tts_provider, "system");
        assert_eq!(st2.system_tts_voice, "Linfei");

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn matches_expanded_beni_asr_phonetic_wake_aliases_without_false_positives() {
        let ww = default_wake_words();
        assert_eq!(
            match_wake_word("嘿，bunny, 往前走半米，然后向左转90°。", &ww),
            WakeMatch::WakeWithCommand("往前走半米，然后向左转90°。".into())
        );
        assert_eq!(
            match_wake_word("嘿Bunn往前走半米", &ww),
            WakeMatch::WakeWithCommand("往前走半米".into())
        );
        assert_eq!(
            match_wake_word("Hey Barney，看看前面有什么。", &ww),
            WakeMatch::WakeWithCommand("看看前面有什么。".into())
        );
        assert_eq!(
            match_wake_word("嘿，白米，往前走半米", &ww),
            WakeMatch::WakeWithCommand("往前走半米".into())
        );
        assert_eq!(
            match_wake_word("嘿，斑米，坐下", &ww),
            WakeMatch::WakeWithCommand("坐下".into())
        );
        assert_eq!(
            match_wake_word("班妮帮我把语音模型切到 DeepSeek", &ww),
            WakeMatch::WakeWithCommand("帮我把语音模型切到 DeepSeek".into())
        );
        assert_eq!(
            match_wake_word("嘿把你往前走半米", &ww),
            WakeMatch::WakeWithCommand("往前走半米".into())
        );
        assert_eq!(match_wake_word("嗨，白你。", &ww), WakeMatch::WakeOnly);
        assert_eq!(
            match_wake_word("嗨，白你，说点啥", &ww),
            WakeMatch::WakeWithCommand("说点啥".into())
        );
        // Plain Mandarin "把你"/"白你" WITHOUT a leading greeting must NEVER trigger wake!
        assert_eq!(match_wake_word("把你手机递给我一下", &ww), WakeMatch::NoMatch);
        assert_eq!(match_wake_word("白你一眼", &ww), WakeMatch::NoMatch);
        assert_eq!(match_wake_word("今天天气不错呀", &ww), WakeMatch::NoMatch);
    }

    #[test]
    fn general_phonetic_wake_matcher_covers_real_asr_custom_names_and_rejects_negatives() {
        // 1. Default Beni family (including stray 1-char "嗨" in old configs which must be ignored!)
        let mut ww = default_wake_words();
        ww.push("嗨".into());
        assert_eq!(match_wake_word("嗨", &ww), WakeMatch::NoMatch);
        assert_eq!(match_wake_word("嗨，今天吃什么", &ww), WakeMatch::NoMatch);

        // Real Apple SpeechAnalyzer transcripts on diverse speakers & real user recordings
        assert_eq!(match_wake_word("嗨 Banny。", &ww), WakeMatch::WakeOnly);
        assert_eq!(match_wake_word("Beny奔你。", &ww), WakeMatch::WakeOnly);
        assert_eq!(
            match_wake_word("班尼站起来", &ww),
            WakeMatch::WakeWithCommand("站起来".into())
        );
        assert_eq!(match_wake_word("Heybini", &ww), WakeMatch::WakeOnly);
        assert_eq!(match_wake_word("Key Benny", &ww), WakeMatch::WakeOnly);
        assert_eq!(match_wake_word("Hey b你", &ww), WakeMatch::WakeOnly);
        assert_eq!(match_wake_word("Bunny", &ww), WakeMatch::WakeOnly);
        assert_eq!(
            match_wake_word("Beni, Beni, 站起来", &ww),
            WakeMatch::WakeWithCommand("站起来".into())
        );

        // Hard negatives must NEVER false-trigger
        assert_eq!(
            match_wake_word("把你手机递给我一下，谢谢。", &ww),
            WakeMatch::NoMatch
        );
        assert_eq!(
            match_wake_word("Can you pass me the pany on the table？", &ww),
            WakeMatch::NoMatch
        );
        assert_eq!(
            match_wake_word("Can you pass me the penny on the table?", &ww),
            WakeMatch::NoMatch
        );
        assert_eq!(
            match_wake_word("Penny for your thoughts", &ww),
            WakeMatch::NoMatch
        );
        assert_eq!(
            match_wake_word("Been there done that", &ww),
            WakeMatch::NoMatch
        );
        assert_eq!(
            match_wake_word("今天天气还不错，我们出去走走吧。", &ww),
            WakeMatch::NoMatch
        );
        assert_eq!(
            match_wake_word("The wether is reall nice today.", &ww),
            WakeMatch::NoMatch
        );

        // 2. Generalization to arbitrary custom Chinese names (zero overfitting to Beni!)
        let tuanzi = vec!["团子".into(), "嘿团子".into(), "你好团子".into()];
        assert_eq!(match_wake_word("团子", &tuanzi), WakeMatch::WakeOnly);
        assert_eq!(
            match_wake_word("黑团子站起来。", &tuanzi),
            WakeMatch::WakeWithCommand("站起来。".into())
        );
        assert_eq!(
            match_wake_word("团字往前走", &tuanzi),
            WakeMatch::WakeWithCommand("往前走".into())
        );
        assert_eq!(match_wake_word("团子团子", &tuanzi), WakeMatch::WakeOnly);
        assert_eq!(match_wake_word("今天吃什么", &tuanzi), WakeMatch::NoMatch);

        let doubao = vec!["豆包".into(), "嘿豆包".into()];
        assert_eq!(
            match_wake_word("豆宝，讲个故事", &doubao),
            WakeMatch::WakeWithCommand("讲个故事".into())
        );
        assert_eq!(match_wake_word("把你手机给我", &doubao), WakeMatch::NoMatch);

        // 3. Generalization to arbitrary custom English names
        let milo = vec!["Milo".into(), "Hey Milo".into(), "Hi Milo".into()];
        assert_eq!(
            match_wake_word("Hey Millo站起来", &milo),
            WakeMatch::WakeWithCommand("站起来".into())
        );
        assert_eq!(match_wake_word("Kay my lo", &milo), WakeMatch::WakeOnly);
        assert_eq!(match_wake_word("Mind your step", &milo), WakeMatch::NoMatch);
        assert_eq!(match_wake_word("Miles away from home", &milo), WakeMatch::NoMatch);

        // 4. Dual-engine Stage-1A + Stage-2 rhyme corroboration for custom 2-char Chinese names
        assert_eq!(
            corroborate_bare_kws_with_stage2("团子", "船子往前走。"),
            WakeMatch::WakeWithCommand("往前走。".into())
        );
        assert_eq!(
            corroborate_bare_kws_with_stage2("豆包", "肉包讲个故事"),
            WakeMatch::WakeWithCommand("讲个故事".into())
        );
        // Must still reject function-word bigrams and unrelated English sentences!
        assert_eq!(
            corroborate_bare_kws_with_stage2("班尼", "把你手机递给我一下"),
            WakeMatch::NoMatch
        );
        assert_eq!(
            corroborate_bare_kws_with_stage2("班尼", "Can you pass me the pany on the table？"),
            WakeMatch::NoMatch
        );
    }

    #[tokio::test]
    async fn persists_and_validates_provider_first_asr_config_and_urls() {
        assert_eq!(
            normalize_openai_transcription_url("https://openrouter.ai/api/v1").unwrap(),
            "https://openrouter.ai/api/v1/audio/transcriptions"
        );
        assert_eq!(
            normalize_openai_transcription_url("https://asr.local:8080/v1/").unwrap(),
            "https://asr.local:8080/v1/audio/transcriptions"
        );
        assert_eq!(
            normalize_openai_transcription_url("https://asr.local/custom/stt").unwrap(),
            "https://asr.local/custom/stt"
        );
        assert!(normalize_openai_transcription_url("ftp://bad").is_err());
        assert_eq!(
            bailian_compatible_chat_url(
                "wss://ws-ti1x6kpmds87lygs.cn-beijing.maas.aliyuncs.com/api-ws/v1/realtime"
            )
            .unwrap(),
            "https://ws-ti1x6kpmds87lygs.cn-beijing.maas.aliyuncs.com/compatible-mode/v1/chat/completions"
        );

        let tmp_dir = std::env::temp_dir().join(format!("ohmybeni-asr-test-{}", uuid::Uuid::new_v4()));
        let secret_path = tmp_dir.join("secrets/bailian_realtime.json");
        std::fs::create_dir_all(secret_path.parent().unwrap()).unwrap();
        std::fs::write(&secret_path, r#"{"speaker_volume":90}"#).unwrap();

        let mgr = OmniRealtimeManager::load(&secret_path);
        let init = mgr.public_status().await;
        assert_eq!(init.asr_provider, "deepseek");
        assert_eq!(init.asr_bailian_mode, "realtime_stream");
        assert_eq!(init.asr_openrouter_model, DEFAULT_OPENROUTER_ASR_MODEL);

        let st = mgr
            .update_config(OmniConfigPatch {
                asr_provider: Some("bailian".into()),
                asr_bailian_mode: Some("http_batch".into()),
                asr_openrouter_model: Some("openai/whisper-large-v3-turbo".into()),
                asr_custom_base_url: Some("https://asr.local/v1".into()),
                asr_custom_model: Some("sensevoice".into()),
                asr_custom_language: Some("zh".into()),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(st.asr_provider, "bailian");
        assert_eq!(st.asr_bailian_mode, "http_batch");
        assert_eq!(st.asr_openrouter_model, "openai/whisper-large-v3-turbo");
        assert!(st.asr_custom_configured);

        assert!(mgr
            .update_config(OmniConfigPatch {
                asr_provider: Some("unknown_asr".into()),
                ..Default::default()
            })
            .await
            .is_err());
        assert!(mgr
            .update_config(OmniConfigPatch {
                asr_bailian_mode: Some("invalid_mode".into()),
                ..Default::default()
            })
            .await
            .is_err());

        let reloaded = OmniRealtimeManager::load(&secret_path);
        let st2 = reloaded.public_status().await;
        assert_eq!(st2.asr_provider, "bailian");
        assert_eq!(st2.asr_bailian_mode, "http_batch");
        assert_eq!(st2.asr_custom_base_url, "https://asr.local/v1");
        assert_eq!(st2.asr_custom_model, "sensevoice");

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[tokio::test]
    async fn one_command_wake_persists_without_reopening_a_followup_window() {
        let root = std::env::temp_dir().join(format!("beni-wake-{}", uuid::Uuid::new_v4()));
        let path = root.join("omni.json");
        let mgr = OmniRealtimeManager::load(&path);
        mgr.update_config(OmniConfigPatch {
            wake_mode: Some("wake_word".into()),
            awake_window_secs: Some(0),
            vad_silence_ms: Some(2000),
            ..Default::default()
        }).await.unwrap();
        let cfg = OmniRealtimeManager::load(path).snapshot_config().await;
        assert!(cfg.single_command_wake());
        assert_eq!(cfg.vad_silence_ms, 2000);
        assert_eq!(normalize_awake_window(1), 5);
        assert_eq!(normalize_awake_window(30), 30);
        assert_eq!(normalize_awake_window(300), 120);
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn persists_and_validates_gatekeeper_and_mailbox_config() {
        let tmp_dir = std::env::temp_dir().join(format!("ohmybeni-gk-cfg-{}", uuid::Uuid::new_v4()));
        let secret_path = tmp_dir.join("secrets/bailian_realtime.json");
        std::fs::create_dir_all(secret_path.parent().unwrap()).unwrap();
        std::fs::write(&secret_path, r#"{"wake_mode":"continuous"}"#).unwrap();

        let mgr = OmniRealtimeManager::load(&secret_path);
        let init = mgr.public_status().await;
        assert!(init.gatekeeper_enabled);
        assert_eq!(init.gatekeeper_backend, "deepseek");
        assert_eq!(init.gatekeeper_model, "deepseek-chat");
        assert_eq!(init.gatekeeper_timeout_ms, 2500);
        assert_eq!(init.gatekeeper_window_secs, 45);
        assert_eq!(init.mailbox_ttl_secs, 35);
        assert_eq!(init.mailbox_idle_coalesce_ms, 400);

        let st = mgr
            .update_config(OmniConfigPatch {
                gatekeeper_enabled: Some(true),
                gatekeeper_backend: Some("gemini_audio".into()),
                gatekeeper_model: Some("google/gemini-3.8-flash".into()),
                gatekeeper_timeout_ms: Some(4000),
                gatekeeper_window_secs: Some(55),
                mailbox_ttl_secs: Some(45),
                mailbox_idle_coalesce_ms: Some(350),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(st.gatekeeper_backend, "gemini_audio");
        assert_eq!(st.gatekeeper_model, "google/gemini-3.8-flash");
        assert_eq!(st.gatekeeper_timeout_ms, 4000);
        assert_eq!(st.gatekeeper_window_secs, 55);
        assert_eq!(st.mailbox_ttl_secs, 45);
        assert_eq!(st.mailbox_idle_coalesce_ms, 350);

        // Invalid backend rejected cleanly
        assert!(mgr
            .update_config(OmniConfigPatch {
                gatekeeper_backend: Some("invalid_backend".into()),
                ..Default::default()
            })
            .await
            .is_err());

        let reloaded = OmniRealtimeManager::load(&secret_path);
        let st2 = reloaded.public_status().await;
        assert_eq!(st2.gatekeeper_backend, "gemini_audio");
        assert_eq!(st2.gatekeeper_window_secs, 55);
        assert_eq!(st2.mailbox_ttl_secs, 45);
        assert_eq!(st2.mailbox_idle_coalesce_ms, 350);

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }
}
