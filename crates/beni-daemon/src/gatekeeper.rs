//! BENI-28 Independent Addressed-To-Beni Gatekeeper Listener.
//!
//! Keeps non-addressed human-to-human side conversation completely isolated from the main
//! DeepSeek Harness (DSH) brain context via a fast-slow dual track:
//! - 0 ms deterministic fast-track: emergency fast-stop, explicit speech-stop, vocative wake-word
//!   (with 3rd-person mention guard so "班尼刚才充了一会儿…" between parents is NOT mistaken for wake).
//! - Independent lightweight tool-less Gatekeeper LLM call maintaining a read-only 20–60 s sliding
//!   auditory context window (recent 1–2 main-brain turns + live Beni physical/speech state + last 5
//!   ambient utterances with BENI-27 speaker names + new utterance).
//! - Two backends:
//!   1. `deepseek` (default single-key: `deepseek-chat`, non-thinking, `max_tokens: 120`, JSON mode)
//!   2. `gemini_audio` (optional native audio: direct Gemini API with `thinkingBudget: 0` or OpenRouter
//!      `google/gemini-3.8-flash` `input_audio` WAV base64)
//!   3. `deterministic_only` (0 ms local rules only, zero cloud LLM calls)
//! - 4-way structured decision: `IGNORE` | `BACKCHANNEL` | `INTERRUPT_AND_DISPATCH` | `DISPATCH`.

use crate::audio::encode_pcm16_wav;
use crate::omni_realtime::{
    resolve_deepseek_api_key, resolve_openrouter_api_key, OmniConfig,
};
use anyhow::{anyhow, bail, Context, Result};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use tokio::sync::Mutex;
use tracing::{debug, warn};

pub const DEFAULT_DEEPSEEK_CHAT_URL: &str = "https://api.deepseek.com/v1/chat/completions";
pub const DEFAULT_OPENROUTER_CHAT_URL: &str = "https://openrouter.ai/api/v1/chat/completions";
pub const DEFAULT_GATEKEEPER_DEEPSEEK_MODEL: &str = "deepseek-chat";
pub const DEFAULT_GATEKEEPER_GEMINI_MODEL: &str = "google/gemini-3.8-flash";
pub const DEFAULT_GATEKEEPER_DIRECT_GEMINI_MODEL: &str = "gemini-2.5-flash";
pub const DEFAULT_GATEKEEPER_TIMEOUT_MS: u64 = 2500;
pub const DEFAULT_GATEKEEPER_WINDOW_SECS: u64 = 45;
pub const DEFAULT_MAILBOX_TTL_SECS: u64 = 35;
pub const DEFAULT_MAILBOX_IDLE_COALESCE_MS: u64 = 400;

const MAX_MAIN_TURNS: usize = 4;
const MAX_AMBIENT_ITEMS: usize = 8;
const MAX_RECENT_DECISIONS: usize = 30;

pub fn is_valid_gatekeeper_backend(backend: &str) -> bool {
    matches!(backend, "deepseek" | "gemini_audio" | "deterministic_only")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum GatekeeperAction {
    Ignore,
    Backchannel,
    InterruptAndDispatch,
    Dispatch,
}

impl GatekeeperAction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ignore => "IGNORE",
            Self::Backchannel => "BACKCHANNEL",
            Self::InterruptAndDispatch => "INTERRUPT_AND_DISPATCH",
            Self::Dispatch => "DISPATCH",
        }
    }

    pub fn parse_loose(raw: &str) -> Option<Self> {
        let norm = raw
            .trim()
            .to_uppercase()
            .replace(['-', ' '], "_");
        match norm.as_str() {
            "IGNORE" | "DROP" | "SIDE_CHAT" => Some(Self::Ignore),
            "BACKCHANNEL" | "CONTINUE" | "ACK" => Some(Self::Backchannel),
            "INTERRUPT_AND_DISPATCH" | "INTERRUPT" | "PREEMPT" | "OVERRIDE" => {
                Some(Self::InterruptAndDispatch)
            }
            "DISPATCH" | "FORWARD" | "ACCEPT" => Some(Self::Dispatch),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GatekeeperDecision {
    pub action: GatekeeperAction,
    pub tone: String,
    pub confidence: f32,
    pub reason: String,
    pub backend: String,
    pub model: String,
    pub latency_ms: u64,
    pub fast_track: bool,
    pub fallback: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transcript_override: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct GatekeeperDecisionRecord {
    pub id: String,
    pub ts_ms: u64,
    pub speaker: Option<String>,
    pub speaker_role: Option<String>,
    pub utterance: String,
    pub action: GatekeeperAction,
    pub tone: String,
    pub confidence: f32,
    pub reason: String,
    pub backend: String,
    pub model: String,
    pub latency_ms: u64,
    pub fast_track: bool,
    pub fallback: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct GatekeeperCounters {
    pub ignored: u64,
    pub backchannel: u64,
    pub dispatched: u64,
    pub interrupted: u64,
    pub fast_track: u64,
    pub fallback: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct GatekeeperAmbientEntry {
    pub ts_ms: u64,
    pub speaker: Option<String>,
    pub speaker_role: Option<String>,
    pub text: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct GatekeeperMainTurn {
    pub ts_ms: u64,
    pub role: String, // "user" | "beni"
    pub speaker: Option<String>,
    pub text: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct GatekeeperSnapshot {
    pub enabled: bool,
    pub backend: String,
    pub model: String,
    pub timeout_ms: u64,
    pub window_secs: u64,
    pub mailbox_ttl_secs: u64,
    pub mailbox_idle_coalesce_ms: u64,
    pub counters: GatekeeperCounters,
    pub ambient_count: usize,
    pub main_turn_count: usize,
    pub recent_decisions: Vec<GatekeeperDecisionRecord>,
    pub ambient_window: Vec<GatekeeperAmbientEntry>,
}

#[derive(Debug, Clone)]
pub struct GatekeeperEvalInput<'a> {
    pub utterance: &'a str,
    pub speaker_name: Option<&'a str>,
    pub speaker_role: Option<&'a str>,
    pub wake_mode: &'a str,
    pub effective_awake: bool,
    pub beni_speaking: bool,
    pub speaking_snippet: Option<&'a str>,
    pub active_goals: Vec<String>,
    pub dsh_running: bool,
    pub extra_main_turns: Vec<GatekeeperMainTurn>,
    pub pcm16k: Option<&'a [u8]>,
}

const GATEKEEPER_SYSTEM_PROMPT: &str = r#"你是轮足陪伴机器人的听觉守门员（Gatekeeper），机器人的当前称呼见输入中的「机器人称呼」。
你的唯一任务：根据「对话状态」「最近主脑对话」和机器人当前状态，判断「新话语」是不是在对机器人说话，并输出严格 JSON。

决策枚举（action，必须四选一）：
1. "IGNORE"：高度确信不是对机器人说话——例如明确唤其他家人（宝宝/老公/老婆/妈妈/爸爸/阿姨）、接打电话（喂，放门口就行）、两位明确不同的家人闲聊无关话题、或第三人称议论机器人（“班尼刚才充了一会儿，别管它了”）。
2. "BACKCHANNEL"：仅在机器人正在播报/讲故事时，听众发出的简短附和、夸奖或催继续（如“嗯嗯”“讲得真好”“真有意思”“继续讲”），不需要打断播报，也无需进入主脑。
3. "INTERRUPT_AND_DISPATCH"：对机器人说话，且要求立刻打断当前播报/切换话题/否定或覆盖正在执行的动作（如播报时问新问题、移动时说“算了别走了，坐下吧”、催促立刻转过来）。
4. "DISPATCH"：对机器人的指令、提问、顺承机器人刚说的话/问题的追问、反问或回答；或机器人正在移动时追加非紧急后续指令。

核心判定原则（接话优先，严防误杀主人）：
- **正在连续对话中时，默认偏向 DISPATCH**：若「对话状态」显示已唤醒或机器人刚在 35 秒内回复过，用户接话时通常不会重复喊称呼。只要新话语可能是顺承追问、反问（如“什么意思”“你说的…是什么”“为什么”“怎么了”“展开说说”“听见了吗”）或语义模糊，一律判 DISPATCH；只有明确转头对其他人说话/打电话时才判 IGNORE！
- **务必容忍中文 ASR 同音错字**：语音识别常把同音字听错（如把“电量”听成“天亮”、“一直”听成“预知/你这”、“班尼”听成“白你/白米/把你”）。请对照「最近主脑对话」中机器人刚说过的词按读音相似性理解，绝不要把同音错字误当成陌生人名！
- **禁止把单人重复追问脑补成多人聊天**：若「近期未送入主脑的话语」中说话人都是“未识别”且内容相近，极可能是同一位用户被误拦截后在重复追问机器人，绝不要据此判为“家人间互相追问”！
- 若机器人未在说话且未在执行动作，不要输出 BACKCHANNEL。

严格仅输出一行 JSON，无其他文字：
{"action":"IGNORE|BACKCHANNEL|INTERRUPT_AND_DISPATCH|DISPATCH","tone":"平静|开心|好奇|催促|严肃|低落","confidence":0.0,"reason":"<=15字中文原因"}"#;

/// Detect strong direct-to-Beni follow-up cues during an active conversation (e.g. user asking
/// "你说的...是什么意思？" / "为什么我的话被隔离了？" right after Beni replied).
pub fn looks_like_active_followup_question(text: &str) -> bool {
    let clean = text.trim();
    if clean.is_empty() {
        return false;
    }
    // If the speaker explicitly calls another household member or answers a delivery/phone call,
    // do NOT treat it as a follow-up to Beni.
    const OTHER_ADDRESSEE: &[&str] = &[
        "宝宝", "宝贝", "老公", "老婆", "妈妈", "爸爸", "爷爷", "奶奶", "外公", "外婆",
        "阿姨", "叔叔", "快递", "外卖", "电话", "喂，", "喂,",
    ];
    if OTHER_ADDRESSEE.iter().any(|k| clean.contains(k)) {
        return false;
    }
    const FOLLOWUP_CUES: &[&str] = &[
        "你说的", "你刚才", "你刚刚", "你说什么", "什么意思", "啥意思", "怎么回事",
        "为什么", "为啥", "听见了吗", "听得到吗", "能听到吗", "怎么不回", "不理我",
        "隔离", "过滤", "展开说说", "详细说说", "具体说说", "再说一遍",
    ];
    FOLLOWUP_CUES.iter().any(|k| clean.contains(k))
}

/// Guard against mistaking 3rd-person narrative mentions of the robot (e.g. "班尼刚才充了一会儿，你先别管它了")
/// for a vocative wake-word command ("班尼，往前走" / "Hey Beni, look").
pub fn is_third_person_beni_mention(transcript: &str) -> bool {
    is_third_person_robot_mention(transcript, crate::core::DEFAULT_ROBOT_NAME)
}

pub fn is_third_person_robot_mention(transcript: &str, robot_name: &str) -> bool {
    let trimmed = transcript.trim();
    if trimmed.is_empty() {
        return false;
    }
    // Explicit greeting prefix ("嘿班尼", "嗨，班尼", "Hey Beni") is always vocative!
    let lower = trimmed.to_lowercase();
    for g in ["hey", "hi", "hei", "hello", "ok", "okay", "嘿", "嗨", "哈喽", "喂", "你好"] {
        if lower.starts_with(g) {
            return false;
        }
    }
    let mut names: Vec<String> = vec![
        "班尼".into(),
        "本尼".into(),
        "巴尼".into(),
        "beni".into(),
        "benny".into(),
    ];
    let custom = robot_name.trim().to_lowercase();
    if !custom.is_empty() && !names.iter().any(|n| n == &custom) {
        names.insert(0, custom);
    }
    // Check if it starts directly with bare robot name WITHOUT vocative punctuation
    for name in &names {
        if let Some(rest) = lower.strip_prefix(name.as_str()) {
            // Vocative comma/exclamation/question/space+imperative -> vocative!
            if rest.starts_with(|c: char| matches!(c, '，' | ',' | '！' | '!' | '？' | '?' | '：' | ':' | '、' | '呀' | '啊' | '呐')) {
                return false;
            }
            // Immediate 3rd-person discourse markers right after robot name without comma
            let rest_clean = rest.trim_start();
            const THIRD_PERSON_HEADS: &[&str] = &[
                "刚才", "刚刚", "刚刚才", "之前", "昨天", "今天", "每天", "平时", "一直",
                "它", "他", "她", "这", "那", "的", "是", "在", "已经", "还没", "好像",
                "应该", "可能", "大概", "充", "没电", "有电", "坏了", "好可爱", "真可爱",
                "很可爱", "不错", "挺好", "会", "不会", "能", "不能", "是不是",
            ];
            if THIRD_PERSON_HEADS.iter().any(|m| rest_clean.starts_with(m)) {
                return true;
            }
            // Explicit 3rd-person pronoun later in the same sentence ("班尼...别管它了")
            if rest_clean.contains('它') || rest_clean.contains("这台") || rest_clean.contains("这个机器人") {
                return true;
            }
        }
    }
    false
}

const DIRECT_EN: &[&str] = &[
    "stand up", "sit down", "move forward", "walk forward", "turn left", "turn right",
    "follow me", "what time is it", "battery level", "rainbow light",
];

/// Select the spoken reply language using only the accepted, wake-stripped transcript.
/// Numbers, names and abbreviations alone give no evidence for English.
pub(crate) fn voice_reply_language(command: &str) -> crate::omni_realtime::ConversationLanguage {
    use crate::omni_realtime::ConversationLanguage::{En, Zh};

    fn latin_letter(c: char) -> bool {
        c.is_alphabetic() && matches!(c as u32, 0x41..=0x7a | 0xc0..=0x24f | 0x1e00..=0x1eff)
    }
    fn english_number(word: &str) -> bool {
        matches!(word, "zero" | "one" | "two" | "three" | "four" | "five" | "six" | "seven" | "eight" | "nine" | "ten"
            | "eleven" | "twelve" | "thirteen" | "fourteen" | "fifteen" | "sixteen" | "seventeen" | "eighteen" | "nineteen"
            | "twenty" | "thirty" | "forty" | "fifty" | "sixty" | "seventy" | "eighty" | "ninety" | "hundred" | "thousand" | "million")
    }
    fn english_command(word: &str) -> bool {
        matches!(word, "again" | "continue" | "repeat" | "stop" | "halt" | "freeze" | "wait" | "pause"
            | "resume" | "sit" | "stand" | "walk" | "run" | "move" | "turn" | "follow" | "look" | "jump"
            | "dance" | "wave" | "nod" | "spin" | "go" | "forward" | "backward" | "left" | "right"
            | "wiggle" | "shake" | "tilt" | "bow" | "crouch" | "stow" | "dock" | "return" | "roll"
            | "lie" | "wake" | "sleep" | "smile" | "bark" | "talk" | "listen" | "watch" | "bring" | "fetch"
            | "faster" | "slower" | "louder" | "quieter" | "please" | "help" | "read" | "tell" | "say"
            | "speak" | "sing" | "play" | "count" | "show" | "find" | "draw" | "write" | "make" | "give"
            | "explain" | "describe" | "calculate" | "translate" | "define" | "spell" | "summarize" | "compare"
            | "recommend" | "teach" | "name" | "list" | "open" | "close" | "switch" | "set" | "check" | "take")
    }

    let normalized = command.trim().to_lowercase().replace('’', "'").replace(['-', '‐', '‑'], " ");
    let text = normalized.trim_start_matches(|c: char| !c.is_alphabetic() && !c.is_numeric());
    // A greeting may be in a different language from the actual request.
    let body = after_greeting(text);
    let body = if body.is_empty() { text } else { body };
    let words: Vec<&str> = body.split(|c: char| !latin_letter(c) && c != '\'')
        .map(|s| s.trim_matches('\'')).filter(|s| !s.is_empty()).collect();
    let Some(&first) = words.first() else { return Zh };
    let count = words.len();
    let english_frame = english_command(first) || matches!(first,
        "what" | "what's" | "when" | "where" | "where's" | "which" | "who" | "who's" | "whose" | "why" | "how" | "how's"
        | "are" | "were" | "does" | "did" | "should" | "would" | "could" | "i'm" | "i'd" | "i'll" | "let's"
        | "it's" | "that's" | "i've" | "you're" | "we're" | "we" | "they" | "she" | "these" | "those" | "this" | "it" | "you" | "my" | "your"
        | "more" | "another" | "good" | "nice")
        || starts_with_phrase(body, &[
            "can you", "can i", "can we", "do you", "do we", "do the", "will you", "will it", "let me", "let us",
            "i want", "i need", "i feel", "i like", "i love", "i have", "i am", "i agree", "i see", "i did", "i know",
            "i understand", "i don't", "i wish",
            "is it", "is there", "is the", "is that", "is this", "is your", "is my", "was it", "was the", "was that", "was there",
            "come here", "come back", "come closer", "come with", "come to", "come on", "high five", "a story", "a joke",
            "a song", "be careful", "all done", "thank you", "sounds good", "well done", "great job",
        ]);

    if let Some((end, _)) = body.char_indices().find(|(_, c)| c.is_alphabetic() && !latin_letter(*c)) {
        // English requests can name a Chinese subject. Chinese requests often name an English
        // product or phrase. Inspect the request frame before the first script change.
        let english_head = body[..end].trim();
        let head_words = english_head.split(|c: char| !latin_letter(c)).filter(|s| !s.is_empty()).count();
        return if english_frame && (head_words >= 2 || (head_words == 1 && matches!(first,
            "translate" | "describe" | "explain" | "read" | "say" | "spell" | "define"))) { En } else { Zh };
    }

    if words.iter().any(|word| english_number(word)) && words.iter().all(|word| english_number(word) || *word == "and") { return En; }
    if body.chars().any(char::is_numeric) && words.iter().all(|word| matches!(*word,
        "plus" | "minus" | "times" | "multiplied" | "divided" | "by" | "over" | "equals")) { return En; }
    if count == 1 {
        let familiar = english_command(first) || matches!(first, "hello" | "hi" | "hey" | "bye" | "goodbye" | "thanks"
            | "yes" | "no" | "okay" | "ok" | "sure" | "what" | "what's" | "how" | "why" | "when" | "where" | "who"
            | "come" | "red" | "blue" | "green" | "yellow" | "joke" | "story" | "music" | "time" | "weather");
        return if familiar { En } else { Zh };
    }
    let english_verb = matches!(first, "i" | "he") && words.get(1).is_some_and(|verb|
        english_command(verb) || verb.ends_with("ed") || verb.ends_with("ing"));
    if english_frame || english_verb { return En; }
    // Short, familiar requests are too brief for statistical identification.
    // Check whole words after mixed-script handling so quoted terms in Chinese stay Chinese.
    if starts_with_phrase(body, DIRECT_EN) || starts_with_phrase(body, &["back up", "slow down"]) {
        return En;
    }
    if count < 3 { return Zh; }

    // Statistical identification becomes useful for longer, open-ended sentences. Avoid treating
    // a list of people's or product names as an English sentence just because its script is Latin.
    if command.split(|c: char| !latin_letter(c)).filter(|s| !s.is_empty())
        .all(|word| word.starts_with(char::is_uppercase) || matches!(word, "and" | "of" | "de" | "van")) { return Zh; }
    let markers = words.iter().filter(|word| matches!(**word, "the" | "this" | "that" | "these" | "those"
        | "there" | "my" | "your" | "with" | "from" | "and" | "of" | "we" | "they" | "she" | "he" | "you"
        | "i" | "is" | "was" | "are" | "were" | "have" | "has" | "would" | "could" | "should" | "it" | "me")).count();
    if markers >= 2 { return En; }
    if whatlang::detect(body).is_some_and(|info| info.lang() == whatlang::Lang::Eng && (markers > 0 || info.confidence() >= 0.5)) { En } else { Zh }
}

// Keep the word boundaries: “Beni” is a name, “benefit” is not. Mandarin words
// need no separating space. All matching is on a view; callers keep the original transcript.
fn spoken_prefix<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    if prefix.is_empty() { return None; }
    let rest = text.strip_prefix(prefix)?;
    let joined = prefix.ends_with(|c: char| c.is_ascii_alphanumeric())
        && rest.starts_with(|c: char| c.is_ascii_alphanumeric());
    (!joined).then_some(rest)
}

fn starts_with_phrase(text: &str, choices: &[&str]) -> bool {
    choices.iter().any(|word| spoken_prefix(text, word).is_some())
}

fn address_separator(c: char) -> bool {
    c.is_whitespace() || matches!(c, ',' | '，' | '、' | ':' | '：' | '.' | '。' | '!' | '！' | '?' | '？' | '—')
}

fn after_greeting(text: &str) -> &str {
    ["hey", "hello", "hi", "okay", "ok", "excuse me", "你好", "嘿", "嗨", "哈喽"]
        .iter().find_map(|g| spoken_prefix(text, g))
        .map_or(text, |rest| rest.trim_start_matches(address_separator))
}

fn addresses_someone_else(text: &str) -> bool {
    let text = after_greeting(text);
    let family = ["mom", "mommy", "mum", "mother", "dad", "daddy", "father", "grandma", "grandpa",
        "honey", "sweetheart", "alexa", "siri", "妈妈", "妈咪", "爸爸", "爹地", "爷爷", "奶奶", "姥姥", "姥爷",
        "外公", "外婆", "老公", "老婆", "宝宝", "宝贝", "姐姐", "哥哥", "妹妹", "弟弟", "爸", "妈", "小爱同学"];
    for name in family {
        let Some(rest) = spoken_prefix(text, name) else { continue };
        let rest = rest.trim_start();
        if rest.is_empty() || rest.starts_with([',', '，', '!', '！', ':', '：', '、'])
            || starts_with_phrase(rest, &["can you", "could you", "would you", "will you", "you", "please", "pass", "come",
                "take", "look", "get", "turn", "go", "bring", "快", "你", "我们", "咱们", "let's", "请", "帮我", "给我", "把", "来", "别", "去", "看一下"]) {
            return true;
        }
    }
    if let Some((name, next)) = text.split_once([',', '，', ':', '：']) {
        let name = name.trim();
        let named = (name.len() >= 2 && name.bytes().all(|c| c.is_ascii_alphabetic()) && !name.ends_with("ly")
            && !["first", "next", "now", "tomorrow", "today", "well", "wait", "okay", "ok", "yes", "no", "please", "then", "so", "sure", "thanks"].contains(&name))
            || (name.starts_with('小') && (2..=3).contains(&name.chars().count()));
        if named && starts_with_phrase(next.trim_start(), &["can you", "could you", "would you", "please", "pass", "bring", "come here", "turn", "你", "帮我", "快来", "把"]) {
            return true;
        }
    }
    starts_with_phrase(text, &["hello operator", "喂，您好", "喂，快递", "放门口就行", "leave it at the door"])
}

/// A local check for whom the speaker is addressing. A wake detection enables listening;
/// it never turns a report about the robot or a command addressed to a family member into a robot request.
pub(crate) fn is_robot_directed(original: &str, command: &str, robot_name: &str, wake_words: &[String], wake_evidence: bool) -> bool {
    let original = original.trim().to_lowercase().replace('’', "'");
    let command = command.trim().to_lowercase().replace('’', "'");
    let original = original.trim_matches(address_separator);
    let command = command.trim_matches(address_separator);
    if command.is_empty() || original.is_empty() { return false; }

    let names = crate::core::effective_wake_words(robot_name, wake_words);
    let head = after_greeting(original);
    let aliases: &[&str] = if crate::core::is_beni_family_name(robot_name) {
        &["benny", "benni", "bennie", "banni", "banny", "巴尼", "板尼", "班妮"]
    } else { &[] };
    let named_tail = names.iter().map(String::as_str).chain(aliases.iter().copied())
        .filter_map(|name| spoken_prefix(head, &name.to_lowercase())).min_by_key(|tail| tail.len());
    let literal_vocative = named_tail.is_some();
    if let Some(tail) = named_tail {
        let bare = tail.trim_start();
        let first_clause = bare.split([',', '，', '。', '.', ';', '；']).next().unwrap_or(bare);
        // ASR often omits the comma after a name, so exempt natural address questions such as
        // “Beni is it raining?” and “班尼能帮我吗”. A possessive or a narrative verb signals a subject.
        if bare.starts_with("'s") || bare.starts_with(['的', '它', '他', '她']) || starts_with_phrase(bare, &["was", "were", "has", "had", "did", "is", "can", "will",
            "just", "needs", "wants", "looks", "said", "told", "went", "能", "会", "昨天", "刚才", "刚刚", "已经", "好像", "没电", "正在充"])
            && !starts_with_phrase(bare, &["is it", "is there", "is this", "is that", "was it", "were you", "has anyone",
                "has it", "have you", "did you", "did i", "can you", "can i", "will you", "will it", "just tell", "just do"])
            && !first_clause.contains(['吗', '么'])
            && !starts_with_phrase(first_clause, &["能帮我", "能不能", "会不会", "刚才你", "刚刚你", "昨天你", "能给我"]) {
            return false;
        }
    } else if command != original {
        // The wake matcher tolerates ASR variants. Accept a standalone phonetic call-name, but
        // never discard other words before it (e.g. “I told Beni, …” or “我跟班尼说…”).
        let Some(prefix) = original.strip_suffix(command) else { return false };
        let call = after_greeting(prefix.trim_matches(address_separator));
        let one_name = !call.is_empty() && call.chars().all(char::is_alphanumeric)
            && if call.is_ascii() { call.len() <= 15 } else { call.chars().count() <= 3 };
        if !wake_evidence || !one_name || !matches!(crate::omni_realtime::match_wake_word(call, &names), crate::omni_realtime::WakeMatch::WakeOnly) {
            return false;
        }
    }
    let tail = named_tail.map(|s| s.trim_matches(address_separator));
    let text = if command == original { tail.unwrap_or(command) } else { command };
    if !text.chars().any(char::is_alphanumeric) || matches!(text, "uh" | "um" | "hmm" | "erm" | "嗯" | "啊" | "呃") {
        return false;
    }
    if addresses_someone_else(text) || tail.is_some_and(addresses_someone_else) { return false; }
    let reports = ["i told", "i asked", "he said", "she said", "they said", "mom said", "dad said", "the robot said",
        "i was telling", "he told", "she told", "他说", "她说", "我让班尼", "我跟班尼说", "妈妈说", "爸爸说"];
    if starts_with_phrase(original, &reports) || starts_with_phrase(text, &reports) || tail.is_some_and(|t| starts_with_phrase(t, &reports)) {
        return false;
    }
    if literal_vocative || command != original { return true; }

    // With a separate acoustic wake (or a manual mic), retain questions about arbitrary topics,
    // common imperatives, and conversational turns. An unrelated declarative is ambiguous.
    let request = starts_with_phrase(text, &["you", "your", "what", "which", "when", "where", "who", "whose", "why", "how",
        "can you", "could you", "would you", "will you", "can i", "is it", "is there", "are you", "do you", "do i", "did you",
        "please", "tell", "show", "explain", "describe", "count", "calculate", "translate", "spell", "define", "say", "sing",
        "play", "look", "help", "find", "read", "summarize", "continue", "repeat", "remember", "write", "draw", "come", "go", "turn", "move",
        "dance", "sit", "stand", "jump", "walk", "follow", "light", "wave", "nod", "take a picture", "i want to hear", "i'd like", "thank you", "thanks",
        "你", "请", "帮我", "帮", "告诉我", "给我", "给", "我想", "我要听", "我要看", "我想听", "能不能", "可不可以", "会不会", "讲", "说", "算", "唱", "读", "查", "播放",
        "找", "找下", "找一下", "寻找", "去", "来", "过来", "过去", "带", "跟", "追", "避开", "绕", "绕开", "离", "回", "拍", "拿", "叫", "陪", "玩", "聊", "画", "写", "记", "看", "听", "试", "换", "调", "开", "关", "放", "点", "摇", "歪", "逛", "巡逻", "探索", "扫描",
        "站起来", "起立", "趴下", "坐下", "蹲下", "左转", "右转", "前进", "后退", "点头", "抬头", "低头", "摇头", "跟着我", "回充", "转圈", "打开", "关掉", "关上", "看看", "看一下", "跳", "转", "走", "往", "向", "继续", "解释", "翻译", "再来", "谢谢", "别", "不要", "先", "再", "把", "让", "快", "慢", "站", "坐", "趴", "蹲", "起", "停"])
        || ["什么", "为什么", "怎么", "多少", "几点", "哪里", "在哪", "哪儿", "哪边", "哪个", "几岁", "等于几", "有没有", "是不是", "能不能", "可以吗", "好不好", "行不行", "对不对"].iter().any(|cue| text.contains(cue))
        || text.ends_with(['吗', '呢']);
    let numeric = |c: char| c.is_numeric() || "零一二三四五六七八九十百千万".contains(c);
    let number_or_math = text.chars().any(numeric)
        && text.chars().all(|c| numeric(c) || c.is_whitespace() || "+-−*/×÷%=^().,加减乘除等于".contains(c));
    request || number_or_math || matches!(text, "hello" | "hi" | "你好") || (wake_evidence && (starts_with_phrase(text, &["i feel", "i'm feeling", "i like", "i love", "i need", "my favorite", "我有点", "我觉得", "我喜欢"])
        || matches!(text, "yes" | "no" | "okay" | "sure" | "是" | "好" | "好的" | "不" | "对")))
}

/// Lightweight deterministic detector for unmistakable direct robot commands/questions used as
/// a safe fallback in `deterministic_only` or continuous-mode cloud-outage fallback.
pub fn looks_like_direct_robot_command(text: &str) -> bool {
    let clean = text.trim();
    if clean.is_empty() {
        return false;
    }
    let lower = clean.to_lowercase();
    const DIRECT_ZH: &[&str] = &[
        "站起来", "起立", "趴下", "坐下", "蹲下", "往前走", "向前走", "往后退", "后退",
        "左转", "右转", "向左转", "向右转", "转个圈", "转一圈", "转过来", "掉头",
        "抬头", "低头", "点头", "摇头", "歪头", "彩虹灯", "呼吸灯", "眼灯", "换音色",
        "跟着我", "追踪我", "回充", "现在几点", "还有多少电", "电量多少", "讲个故事",
    ];
    if DIRECT_ZH.iter().any(|k| clean.contains(k)) {
        return true;
    }
    DIRECT_EN.iter().any(|k| lower.contains(k))
}

/// Deterministic fast check for explicit motion/speech override wording when Beni is actively busy.
pub fn looks_like_override_interrupt(text: &str, beni_speaking: bool, busy_moving: bool) -> bool {
    if !beni_speaking && !busy_moving {
        return false;
    }
    let clean = text.trim();
    const OVERRIDE_CUES: &[&str] = &[
        "算了别", "算了不", "别走了", "别转了", "不要走了", "换一个", "换个",
        "快点转", "立刻", "马上", "先别", "停下来", "直接坐下", "直接停",
    ];
    OVERRIDE_CUES.iter().any(|k| clean.contains(k))
}

/// Deterministic fast check for appreciative backchannel reactions while Beni is speaking.
pub fn looks_like_speaking_backchannel(text: &str, beni_speaking: bool) -> bool {
    if !beni_speaking {
        return false;
    }
    let clean: String = text
        .chars()
        .filter(|c| c.is_alphanumeric() || ('\u{4e00}'..='\u{9fff}').contains(c))
        .collect::<String>()
        .to_lowercase();
    if clean.is_empty() || clean.chars().count() > 12 {
        return false;
    }
    const BACKCHANNELS: &[&str] = &[
        "讲得真好", "讲得挺好", "讲得不错", "说得真好", "说得对", "真有意思", "挺有意思",
        "挺有意思的", "嗯嗯挺有意思的", "哇讲得真好继续讲", "继续讲", "继续说", "你继续",
        "然后呢", "后来呢", "太棒了", "真厉害", "好厉害", "真好玩", "不错不错", "很好很好",
        "nice", "cool", "awesome", "go on", "keep going", "interesting",
    ];
    BACKCHANNELS.iter().any(|b| clean == *b)
}

fn now_ms() -> u64 {
    chrono::Utc::now().timestamp_millis().max(0) as u64
}

fn format_rel_secs(now: u64, ts: u64) -> String {
    let diff_s = now.saturating_sub(ts) / 1000;
    if diff_s == 0 {
        "-0s".into()
    } else {
        format!("-{diff_s}s")
    }
}

struct GatekeeperInner {
    main_turns: VecDeque<GatekeeperMainTurn>,
    ambient: VecDeque<GatekeeperAmbientEntry>,
    recent_decisions: VecDeque<GatekeeperDecisionRecord>,
}

pub struct GatekeeperManager {
    inner: Mutex<GatekeeperInner>,
    http_client: reqwest::Client,
    deepseek_url: String,
    openrouter_url: String,
    ignored_count: AtomicU64,
    backchannel_count: AtomicU64,
    dispatched_count: AtomicU64,
    interrupted_count: AtomicU64,
    fast_track_count: AtomicU64,
    fallback_count: AtomicU64,
}

impl GatekeeperManager {
    pub fn new() -> std::sync::Arc<Self> {
        Self::with_endpoints(
            DEFAULT_DEEPSEEK_CHAT_URL.to_string(),
            DEFAULT_OPENROUTER_CHAT_URL.to_string(),
        )
    }

    pub fn with_endpoints(deepseek_url: String, openrouter_url: String) -> std::sync::Arc<Self> {
        std::sync::Arc::new(Self {
            inner: Mutex::new(GatekeeperInner {
                main_turns: VecDeque::with_capacity(MAX_MAIN_TURNS + 2),
                ambient: VecDeque::with_capacity(MAX_AMBIENT_ITEMS + 2),
                recent_decisions: VecDeque::with_capacity(MAX_RECENT_DECISIONS + 2),
            }),
            http_client: reqwest::Client::builder()
                .pool_idle_timeout(Duration::from_secs(60))
                .timeout(Duration::from_secs(12))
                .build()
                .unwrap_or_else(|_| reqwest::Client::new()),
            deepseek_url,
            openrouter_url,
            ignored_count: AtomicU64::new(0),
            backchannel_count: AtomicU64::new(0),
            dispatched_count: AtomicU64::new(0),
            interrupted_count: AtomicU64::new(0),
            fast_track_count: AtomicU64::new(0),
            fallback_count: AtomicU64::new(0),
        })
    }

    /// Record a compact read-only summary of a main-brain turn (user or Beni assistant reply)
    /// so follow-up answers without repeating the wake word are recognized as addressed to Beni.
    pub async fn note_main_turn(&self, role: &str, speaker: Option<&str>, text: &str) {
        let compact: String = text
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(240)
            .collect();
        if compact.is_empty() {
            return;
        }
        let mut guard = self.inner.lock().await;
        // Deduplicate identical consecutive turn text within 2s (e.g. spoken + worker summary)
        let now = now_ms();
        if let Some(last) = guard.main_turns.back() {
            if last.role == role && last.text == compact && now.saturating_sub(last.ts_ms) < 2_500 {
                return;
            }
        }
        guard.main_turns.push_back(GatekeeperMainTurn {
            ts_ms: now,
            role: role.to_string(),
            speaker: speaker.map(str::trim).filter(|s| !s.is_empty()).map(str::to_string),
            text: compact,
        });
        while guard.main_turns.len() > MAX_MAIN_TURNS {
            guard.main_turns.pop_front();
        }
    }

    /// Append a non-addressed / ambient utterance strictly into the Gatekeeper's own sliding window
    /// (NEVER enters main DSH session context!).
    pub async fn note_ambient_utterance(
        &self,
        speaker: Option<&str>,
        speaker_role: Option<&str>,
        text: &str,
        window_secs: u64,
    ) {
        let compact: String = text.trim().chars().take(160).collect();
        if compact.is_empty() {
            return;
        }
        let now = now_ms();
        let mut guard = self.inner.lock().await;
        Self::prune_window_locked(&mut guard, now, window_secs);
        guard.ambient.push_back(GatekeeperAmbientEntry {
            ts_ms: now,
            speaker: speaker.map(str::trim).filter(|s| !s.is_empty()).map(str::to_string),
            speaker_role: speaker_role
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
            text: compact,
        });
        while guard.ambient.len() > MAX_AMBIENT_ITEMS {
            guard.ambient.pop_front();
        }
    }

    pub async fn clear_history(&self) {
        let mut guard = self.inner.lock().await;
        guard.ambient.clear();
        guard.recent_decisions.clear();
    }

    pub async fn record_decision(
        &self,
        utterance: &str,
        speaker: Option<&str>,
        speaker_role: Option<&str>,
        decision: &GatekeeperDecision,
        window_secs: u64,
    ) -> GatekeeperDecisionRecord {
        match decision.action {
            GatekeeperAction::Ignore => {
                self.ignored_count.fetch_add(1, Ordering::Relaxed);
            }
            GatekeeperAction::Backchannel => {
                self.backchannel_count.fetch_add(1, Ordering::Relaxed);
            }
            GatekeeperAction::Dispatch => {
                self.dispatched_count.fetch_add(1, Ordering::Relaxed);
            }
            GatekeeperAction::InterruptAndDispatch => {
                self.interrupted_count.fetch_add(1, Ordering::Relaxed);
            }
        }
        if decision.fast_track {
            self.fast_track_count.fetch_add(1, Ordering::Relaxed);
        }
        if decision.fallback {
            self.fallback_count.fetch_add(1, Ordering::Relaxed);
        }

        let now = now_ms();
        let rec = GatekeeperDecisionRecord {
            id: format!("gk-{}", uuid::Uuid::new_v4().simple()),
            ts_ms: now,
            speaker: speaker.map(str::trim).filter(|s| !s.is_empty()).map(str::to_string),
            speaker_role: speaker_role
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
            utterance: utterance.trim().chars().take(160).collect(),
            action: decision.action,
            tone: decision.tone.clone(),
            confidence: decision.confidence,
            reason: decision.reason.clone(),
            backend: decision.backend.clone(),
            model: decision.model.clone(),
            latency_ms: decision.latency_ms,
            fast_track: decision.fast_track,
            fallback: decision.fallback,
        };

        let mut guard = self.inner.lock().await;
        Self::prune_window_locked(&mut guard, now, window_secs);
        // Only IGNORE and BACKCHANNEL stay strictly in Gatekeeper's ambient buffer
        if !rec.utterance.is_empty() && matches!(
            decision.action,
            GatekeeperAction::Ignore | GatekeeperAction::Backchannel
        ) {
            guard.ambient.push_back(GatekeeperAmbientEntry {
                ts_ms: now,
                speaker: rec.speaker.clone(),
                speaker_role: rec.speaker_role.clone(),
                text: rec.utterance.clone(),
            });
            while guard.ambient.len() > MAX_AMBIENT_ITEMS {
                guard.ambient.pop_front();
            }
        }
        guard.recent_decisions.push_front(rec.clone());
        while guard.recent_decisions.len() > MAX_RECENT_DECISIONS {
            guard.recent_decisions.pop_back();
        }
        rec
    }

    pub async fn snapshot(&self, cfg: &OmniConfig) -> GatekeeperSnapshot {
        let now = now_ms();
        let mut guard = self.inner.lock().await;
        Self::prune_window_locked(&mut guard, now, cfg.gatekeeper_window_secs);
        GatekeeperSnapshot {
            enabled: cfg.gatekeeper_enabled,
            backend: cfg.gatekeeper_backend.clone(),
            model: cfg.gatekeeper_model.clone(),
            timeout_ms: cfg.gatekeeper_timeout_ms,
            window_secs: cfg.gatekeeper_window_secs,
            mailbox_ttl_secs: cfg.mailbox_ttl_secs,
            mailbox_idle_coalesce_ms: cfg.mailbox_idle_coalesce_ms,
            counters: GatekeeperCounters {
                ignored: self.ignored_count.load(Ordering::Relaxed),
                backchannel: self.backchannel_count.load(Ordering::Relaxed),
                dispatched: self.dispatched_count.load(Ordering::Relaxed),
                interrupted: self.interrupted_count.load(Ordering::Relaxed),
                fast_track: self.fast_track_count.load(Ordering::Relaxed),
                fallback: self.fallback_count.load(Ordering::Relaxed),
            },
            ambient_count: guard.ambient.len(),
            main_turn_count: guard.main_turns.len(),
            recent_decisions: guard.recent_decisions.iter().cloned().collect(),
            ambient_window: guard.ambient.iter().cloned().collect(),
        }
    }

    fn prune_window_locked(guard: &mut GatekeeperInner, now: u64, window_secs: u64) {
        let ttl_ms = window_secs.clamp(20, 60).saturating_mul(1000);
        while let Some(front) = guard.ambient.front() {
            if now.saturating_sub(front.ts_ms) > ttl_ms {
                guard.ambient.pop_front();
            } else {
                break;
            }
        }
        // Keep main turns slightly longer (2x window, max 120s) for natural follow-up replies
        let main_ttl_ms = (ttl_ms * 2).min(120_000);
        while let Some(front) = guard.main_turns.front() {
            if now.saturating_sub(front.ts_ms) > main_ttl_ms {
                guard.main_turns.pop_front();
            } else {
                break;
            }
        }
    }

    async fn build_context_prompt(
        &self,
        input: &GatekeeperEvalInput<'_>,
        robot_name: &str,
        window_secs: u64,
    ) -> (String, Option<u64>) {
        let now = now_ms();
        let (main_turns, ambient) = {
            let mut guard = self.inner.lock().await;
            Self::prune_window_locked(&mut guard, now, window_secs);
            (
                guard.main_turns.iter().cloned().collect::<Vec<_>>(),
                guard.ambient.iter().cloned().collect::<Vec<_>>(),
            )
        };

        let mut merged_turns = main_turns;
        for extra in &input.extra_main_turns {
            if now.saturating_sub(extra.ts_ms) <= 120_000
                && !merged_turns
                    .iter()
                    .any(|t| t.role == extra.role && t.text == extra.text)
            {
                merged_turns.push(extra.clone());
            }
        }
        merged_turns.sort_by_key(|t| t.ts_ms);
        if merged_turns.len() > 4 {
            merged_turns = merged_turns.split_off(merged_turns.len() - 4);
        }

        let secs_since_last_beni = merged_turns
            .iter()
            .rev()
            .find(|t| t.role == "beni")
            .map(|t| now.saturating_sub(t.ts_ms) / 1000);
        let secs_since_last_turn = merged_turns
            .last()
            .map(|t| now.saturating_sub(t.ts_ms) / 1000);

        let dialogue_state = if input.effective_awake
            || secs_since_last_beni.is_some_and(|s| s <= 35)
            || secs_since_last_turn.is_some_and(|s| s <= 30)
        {
            let recency = match secs_since_last_beni {
                Some(s) => format!("距{robot_name}上次回复 {s}s 前"),
                None => match secs_since_last_turn {
                    Some(s) => format!("距上次主脑对话 {s}s 前"),
                    None => "刚被唤醒".to_string(),
                },
            };
            format!("正在连续对话中（模式={}，{}，默认偏向接话放行）", input.wake_mode, recency)
        } else {
            format!("空闲监听中（模式={}，无近期对话）", input.wake_mode)
        };

        let beni_state = if input.beni_speaking {
            let snip: String = input
                .speaking_snippet
                .unwrap_or("")
                .trim()
                .chars()
                .take(80)
                .collect();
            if snip.is_empty() {
                "speaking".to_string()
            } else {
                format!("speaking(\"{snip}\")")
            }
        } else if !input.active_goals.is_empty() || input.dsh_running {
            format!(
                "moving(active_goals=[{}], dsh_running={})",
                input.active_goals.join(","),
                input.dsh_running
            )
        } else {
            "idle".to_string()
        };

        let turns_block = if merged_turns.is_empty() {
            "(无)".to_string()
        } else {
            merged_turns
                .iter()
                .map(|t| {
                    let who = if t.role == "beni" {
                        "班尼"
                    } else {
                        t.speaker.as_deref().unwrap_or("用户")
                    };
                    format!("[{} {}] {}", format_rel_secs(now, t.ts_ms), who, t.text)
                })
                .collect::<Vec<_>>()
                .join("\n")
        };

        // Keep at most 3 recent ambient items so an accidental IGNORE cannot snowball into
        // a fake "family side-chat" echo chamber.
        let ambient_block = if ambient.is_empty() {
            "(无)".to_string()
        } else {
            ambient
                .iter()
                .rev()
                .take(3)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .map(|a| {
                    let who = a.speaker.as_deref().unwrap_or("未识别");
                    format!("[{} {}] {}", format_rel_secs(now, a.ts_ms), who, a.text)
                })
                .collect::<Vec<_>>()
                .join("\n")
        };

        let sp_desc = match (input.speaker_name, input.speaker_role) {
            (Some(name), Some(role)) if !role.is_empty() => format!("{name}（{role}）"),
            (Some(name), _) => name.to_string(),
            _ => "未识别".to_string(),
        };

        let prompt = format!(
            "机器人称呼：{robot_name}\n对话状态：{dialogue_state}\n机器人状态：{beni_state}\n最近主脑对话：\n{turns_block}\n近期未送入主脑的话语：\n{ambient_block}\n新话语（说话人：{sp_desc}）：{}",
            input.utterance.trim()
        );
        (prompt, secs_since_last_beni.or(secs_since_last_turn))
    }

    /// Evaluate a new utterance using the independent tool-less Gatekeeper listener.
    pub async fn evaluate(&self, cfg: &OmniConfig, input: GatekeeperEvalInput<'_>) -> GatekeeperDecision {
        let t0 = Instant::now();

        // 0 ms deterministic backchannel check while speaking (catches expressive phrases like "讲得真好")
        if looks_like_speaking_backchannel(input.utterance, input.beni_speaking) {
            return GatekeeperDecision {
                action: GatekeeperAction::Backchannel,
                tone: "开心".into(),
                confidence: 0.96,
                reason: "播报中附和继续".into(),
                backend: "fast_track".into(),
                model: "deterministic".into(),
                latency_ms: t0.elapsed().as_millis() as u64,
                fast_track: true,
                fallback: false,
                transcript_override: None,
            };
        }

        // Pure deterministic mode (zero cloud LLM calls)
        if cfg.gatekeeper_backend == "deterministic_only" {
            return self.deterministic_fallback(&input, "deterministic_only", t0);
        }

        let (user_prompt, secs_since_main) = self
            .build_context_prompt(&input, &cfg.robot_name, cfg.gatekeeper_window_secs)
            .await;
        let active_dialogue = !cfg.single_command_wake() && (input.effective_awake
            || secs_since_main.is_some_and(|s| s <= 35));

        let res = match cfg.gatekeeper_backend.as_str() {
            "gemini_audio" => {
                self.evaluate_gemini_audio(cfg, &user_prompt, input.pcm16k, &input)
                    .await
            }
            _ => self.evaluate_deepseek(cfg, &user_prompt).await,
        };

        match res {
            Ok(mut decision) => {
                // Safety guard 1: never output BACKCHANNEL when Beni is idle (not speaking)
                if decision.action == GatekeeperAction::Backchannel && !input.beni_speaking && !cfg.single_command_wake() {
                    decision.action = if active_dialogue {
                        GatekeeperAction::Dispatch
                    } else {
                        GatekeeperAction::Ignore
                    };
                }
                // Safety guard 2 (anti-false-rejection during active conversation):
                // When the user is actively conversing with Beni (awake window or Beni replied <=25s ago),
                // require high confidence (>=0.92) to drop an utterance as IGNORE, and never drop
                // explicit follow-up questions ("你说的...什么意思", "为什么...", etc.).
                if decision.action == GatekeeperAction::Ignore && active_dialogue {
                    if looks_like_active_followup_question(input.utterance)
                        || decision.confidence < 0.92
                    {
                        decision.action = if input.beni_speaking {
                            GatekeeperAction::InterruptAndDispatch
                        } else {
                            GatekeeperAction::Dispatch
                        };
                        decision.reason = format!("接话保护放行（原判：{}）", decision.reason);
                    }
                }
                decision.latency_ms = t0.elapsed().as_millis() as u64;
                debug!(
                    action = decision.action.as_str(),
                    tone = %decision.tone,
                    confidence = decision.confidence,
                    latency_ms = decision.latency_ms,
                    backend = %decision.backend,
                    reason = %decision.reason,
                    "Gatekeeper evaluated utterance"
                );
                decision
            }
            Err(err) => {
                warn!(
                    backend = %cfg.gatekeeper_backend,
                    wake_mode = input.wake_mode,
                    effective_awake = input.effective_awake,
                    error = %err,
                    "Gatekeeper LLM call failed or timed out; applying deterministic fail-safe fallback"
                );
                self.deterministic_fallback(&input, &format!("fallback: {err}"), t0)
            }
        }
    }

    fn deterministic_fallback(
        &self,
        input: &GatekeeperEvalInput<'_>,
        reason_tag: &str,
        t0: Instant,
    ) -> GatekeeperDecision {
        let busy_moving = !input.active_goals.is_empty() || input.dsh_running;
        let is_override =
            looks_like_override_interrupt(input.utterance, input.beni_speaking, busy_moving);
        let action = if input.wake_mode == "continuous" {
            if is_override {
                GatekeeperAction::InterruptAndDispatch
            } else if looks_like_direct_robot_command(input.utterance) {
                GatekeeperAction::Dispatch
            } else {
                // Continuous room listening fails CLOSED on timeout/outage so living-room chatter
                // never floods the main brain!
                GatekeeperAction::Ignore
            }
        } else if input.effective_awake {
            // Explicitly awake conversation fails OPEN so user follow-ups never drop!
            if is_override {
                GatekeeperAction::InterruptAndDispatch
            } else {
                GatekeeperAction::Dispatch
            }
        } else {
            GatekeeperAction::Ignore
        };
        let short_reason: String = reason_tag.chars().take(48).collect();
        GatekeeperDecision {
            action,
            tone: if is_override { "催促".into() } else { "平静".into() },
            confidence: 0.6,
            reason: short_reason,
            backend: "fallback".into(),
            model: "deterministic".into(),
            latency_ms: t0.elapsed().as_millis() as u64,
            fast_track: false,
            fallback: true,
            transcript_override: None,
        }
    }

    async fn evaluate_deepseek(&self, cfg: &OmniConfig, user_prompt: &str) -> Result<GatekeeperDecision> {
        let Some((api_key, _src)) = resolve_deepseek_api_key(cfg) else {
            bail!("未检测到 DeepSeek API Key");
        };
        let model = if cfg.gatekeeper_model.trim().is_empty()
            || cfg.gatekeeper_model.contains('/')
            || cfg.gatekeeper_model.contains("gemini")
        {
            DEFAULT_GATEKEEPER_DEEPSEEK_MODEL.to_string()
        } else {
            cfg.gatekeeper_model.trim().to_string()
        };

        let mut payload = json!({
            "model": model,
            "messages": [
                { "role": "system", "content": GATEKEEPER_SYSTEM_PROMPT },
                { "role": "user", "content": user_prompt }
            ],
            "max_tokens": 120,
            "temperature": 0.0,
            "response_format": { "type": "json_object" }
        });
        // DeepSeek V4.1-Flash / reasoner models default to thinking enabled unless explicitly disabled;
        // turning thinking off prevents `reasoning_content` from truncating `max_tokens: 120`!
        let model_lower = model.to_lowercase();
        if model_lower.contains("flash") || model_lower.contains("reasoner") {
            payload["thinking"] = json!({ "type": "disabled" });
        }

        let timeout = Duration::from_millis(cfg.gatekeeper_timeout_ms.clamp(800, 10_000));
        let resp = tokio::time::timeout(
            timeout,
            self.http_client
                .post(&self.deepseek_url)
                .bearer_auth(&api_key)
                .json(&payload)
                .send(),
        )
        .await
        .map_err(|_| anyhow!("DeepSeek Gatekeeper 超时 ({}ms)", timeout.as_millis()))?
        .context("DeepSeek Gatekeeper HTTP 请求失败")?;

        let status = resp.status();
        let body_text = tokio::time::timeout(timeout, resp.text())
            .await
            .map_err(|_| anyhow!("DeepSeek Gatekeeper 读取超时"))?
            .context("读取 DeepSeek Gatekeeper 响应失败")?;
        if !status.is_success() {
            let snip: String = body_text.trim().chars().take(160).collect();
            bail!("DeepSeek Gatekeeper HTTP {status}: {snip}");
        }

        let parsed: Value = serde_json::from_str(&body_text).context("DeepSeek JSON 解析失败")?;
        let content = parsed
            .pointer("/choices/0/message/content")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("DeepSeek Gatekeeper 空响应"))?;
        parse_gatekeeper_json(content, "deepseek", &model)
    }

    async fn evaluate_gemini_audio(
        &self,
        cfg: &OmniConfig,
        user_prompt: &str,
        pcm16k: Option<&[u8]>,
        _input: &GatekeeperEvalInput<'_>,
    ) -> Result<GatekeeperDecision> {
        let wav_b64 = pcm16k
            .filter(|bytes| bytes.len() >= 1600)
            .map(|pcm_le| {
                let samples: Vec<i16> = pcm_le
                    .chunks_exact(2)
                    .map(|c| i16::from_le_bytes([c[0], c[1]]))
                    .collect();
                let wav = encode_pcm16_wav(&samples, 16_000);
                base64::engine::general_purpose::STANDARD.encode(wav)
            });

        // Priority 1: Direct Google Gemini API when `gemini_api_key` or `GEMINI_API_KEY` is configured
        // (supports `thinkingConfig: { thinkingBudget: 0 }` for sub-second native audio latency!)
        let direct_gemini_key = resolve_gemini_api_key(cfg);
        if let Some(gemini_key) = direct_gemini_key {
            let direct_model = if cfg.gatekeeper_model.trim().is_empty()
                || cfg.gatekeeper_model.contains('/')
                || cfg.gatekeeper_model.starts_with("deepseek")
            {
                DEFAULT_GATEKEEPER_DIRECT_GEMINI_MODEL.to_string()
            } else {
                cfg.gatekeeper_model.trim().to_string()
            };
            let url = format!(
                "https://generativelanguage.googleapis.com/v1beta/models/{direct_model}:generateContent"
            );
            let mut parts = vec![json!({
                "text": format!("{user_prompt}\n结合音频语调与距离判断；可附带 \"transcript\" 字段。")
            })];
            if let Some(ref b64) = wav_b64 {
                parts.push(json!({
                    "inline_data": {
                        "mime_type": "audio/wav",
                        "data": b64
                    }
                }));
            }
            let payload = json!({
                "system_instruction": {
                    "parts": [{ "text": GATEKEEPER_SYSTEM_PROMPT }]
                },
                "contents": [{ "role": "user", "parts": parts }],
                "generationConfig": {
                    "temperature": 0.0,
                    "maxOutputTokens": 256,
                    "responseMimeType": "application/json",
                    "thinkingConfig": { "thinkingBudget": 0 }
                }
            });
            let timeout = Duration::from_millis(cfg.gatekeeper_timeout_ms.max(4500).clamp(1000, 12_000));
            let resp = tokio::time::timeout(
                timeout,
                self.http_client
                    .post(&url)
                    .header("x-goog-api-key", gemini_key)
                    .json(&payload)
                    .send(),
            )
            .await
            .map_err(|_| anyhow!("Gemini Native Audio 超时 ({}ms)", timeout.as_millis()))?
            .context("Gemini Native Audio HTTP 请求失败")?;
            let status = resp.status();
            let body_text = tokio::time::timeout(timeout, resp.text())
                .await
                .map_err(|_| anyhow!("Gemini Native Audio 读取超时"))?
                .context("读取 Gemini Native Audio 响应失败")?;
            if !status.is_success() {
                let snip: String = body_text.trim().chars().take(160).collect();
                bail!("Gemini Native Audio HTTP {status}: {snip}");
            }
            let parsed: Value = serde_json::from_str(&body_text).context("Gemini JSON 解析失败")?;
            let content = parsed
                .pointer("/candidates/0/content/parts/0/text")
                .and_then(Value::as_str)
                .ok_or_else(|| anyhow!("Gemini Native Audio 空响应"))?;
            return parse_gatekeeper_json(content, "gemini_audio", &direct_model);
        }

        // Priority 2: OpenRouter native `input_audio` (`google/gemini-3.8-flash`)
        let Some((or_key, _src)) = resolve_openrouter_api_key(cfg) else {
            // Gracefully fall back to single-key DeepSeek if user selected gemini_audio without OpenRouter/Gemini key
            if resolve_deepseek_api_key(cfg).is_some() {
                return self.evaluate_deepseek(cfg, user_prompt).await;
            }
            bail!("未配置 OpenRouter 或 Gemini API Key");
        };
        let model = if cfg.gatekeeper_model.trim().is_empty()
            || cfg.gatekeeper_model.starts_with("deepseek")
        {
            DEFAULT_GATEKEEPER_GEMINI_MODEL.to_string()
        } else {
            cfg.gatekeeper_model.trim().to_string()
        };
        let mut user_content = vec![json!({
            "type": "text",
            "text": format!("{user_prompt}\n结合音频语调、音量距离与上下文判断：")
        })];
        if let Some(ref b64) = wav_b64 {
            user_content.push(json!({
                "type": "input_audio",
                "input_audio": { "data": b64, "format": "wav" }
            }));
        }
        let payload = json!({
            "model": model,
            "messages": [
                {
                    "role": "system",
                    "content": format!("{GATEKEEPER_SYSTEM_PROMPT}\n同时可附带 \"transcript\":\"听到的原话\"。")
                },
                { "role": "user", "content": user_content }
            ],
            "max_tokens": 512,
            "temperature": 0.0
        });
        let timeout = Duration::from_millis(cfg.gatekeeper_timeout_ms.max(6000).clamp(1500, 15_000));
        let resp = tokio::time::timeout(
            timeout,
            self.http_client
                .post(&self.openrouter_url)
                .bearer_auth(&or_key)
                .json(&payload)
                .send(),
        )
        .await
        .map_err(|_| anyhow!("OpenRouter Gemini Audio 超时 ({}ms)", timeout.as_millis()))?
        .context("OpenRouter Gemini Audio HTTP 请求失败")?;
        let status = resp.status();
        let body_text = tokio::time::timeout(timeout, resp.text())
            .await
            .map_err(|_| anyhow!("OpenRouter Gemini Audio 读取超时"))?
            .context("读取 OpenRouter Gemini Audio 响应失败")?;
        if !status.is_success() {
            let snip: String = body_text.trim().chars().take(160).collect();
            bail!("OpenRouter Gemini Audio HTTP {status}: {snip}");
        }
        let parsed: Value = serde_json::from_str(&body_text).context("OpenRouter JSON 解析失败")?;
        let content = parsed
            .pointer("/choices/0/message/content")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("OpenRouter Gemini Audio 空响应"))?;
        parse_gatekeeper_json(content, "gemini_audio", &model)
    }
}

pub(crate) fn resolve_gemini_api_key(cfg: &OmniConfig) -> Option<String> {
    if let Some(k) = cfg
        .gemini_api_key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(k.to_string());
    }
    std::env::var("GEMINI_API_KEY")
        .ok()
        .or_else(|| std::env::var("GOOGLE_API_KEY").ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

pub fn parse_gatekeeper_json(
    raw_content: &str,
    backend: &str,
    model: &str,
) -> Result<GatekeeperDecision> {
    let trimmed = raw_content.trim();
    let json_slice = if let (Some(start), Some(end)) = (trimmed.find('{'), trimmed.rfind('}')) {
        if end >= start {
            &trimmed[start..=end]
        } else {
            trimmed
        }
    } else {
        trimmed
    };
    let val: Value = serde_json::from_str(json_slice)
        .with_context(|| format!("Gatekeeper JSON 格式错误: {}", json_slice.chars().take(120).collect::<String>()))?;
    let action_str = val
        .get("action")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("Gatekeeper JSON 缺少 action 字段"))?;
    let action = GatekeeperAction::parse_loose(action_str)
        .ok_or_else(|| anyhow!("未知 Gatekeeper action: {action_str}"))?;
    let tone = val
        .get("tone")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("平静")
        .chars()
        .take(16)
        .collect();
    let confidence = val
        .get("confidence")
        .and_then(Value::as_f64)
        .unwrap_or(0.85)
        .clamp(0.0, 1.0) as f32;
    let reason = val
        .get("reason")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .chars()
        .take(60)
        .collect();
    let transcript_override = val
        .get("transcript")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(200).collect());

    Ok(GatekeeperDecision {
        action,
        tone,
        confidence,
        reason,
        backend: backend.to_string(),
        model: model.to_string(),
        latency_ms: 0,
        fast_track: false,
        fallback: false,
        transcript_override,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::omni_realtime::OmniRealtimeManager;
    use axum::{routing::post, Json, Router};
    use tokio::net::TcpListener;

    async fn mock_llm_server(reply: Value, delay_ms: u64) -> (String, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new().route(
            "/v1/chat/completions",
            post(move |_body: Json<Value>| {
                let r = reply.clone();
                async move {
                    if delay_ms > 0 {
                        tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                    }
                    Json(r)
                }
            }),
        );
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (format!("http://{addr}/v1/chat/completions"), handle)
    }

    #[test]
    fn guards_third_person_beni_mentions_while_preserving_vocative_wake_words() {
        // 3rd-person mentions between family members -> NOT vocative wake!
        assert!(is_third_person_beni_mention("班尼刚才充了一会儿，应该够玩一晚上，你先别管它了。"));
        assert!(is_third_person_beni_mention("班尼的电量还有多少来着"));
        assert!(is_third_person_beni_mention("班尼它是不是已经睡着了"));

        // Direct vocative wake commands -> MUST remain 0ms fast-track!
        assert!(!is_third_person_beni_mention("班尼，往前走半米"));
        assert!(!is_third_person_beni_mention("Hey Beni, look ahead"));
        assert!(!is_third_person_beni_mention("嘿班尼，现在几点了"));
        assert!(!is_third_person_beni_mention("班尼往前走一点"));
    }

    #[test]
    fn voice_reply_language_understands_short_and_open_english_requests() {
        use crate::omni_realtime::ConversationLanguage::En;
        for command in ["Stop!", "HELLO.", "Go", "Tell me a story", "What’s 2+2?", "2 plus 2", "42 divided by 6",
            "Turn the LED blue.", "Can you read Huck Finn?", "Why?", "What is Schrödinger's equation?",
            "Shake your head", "Wiggle", "Crouch.", "Return to dock", "Lie down", "Well done!", "Weather?",
            "Good morning", "nice job", "more please", "another one", "a story", "high five", "thank you", "what?", "who?",
            "one", "thirteen", "twenty-one", "one hundred and two", "I agree", "I'm happy", "It's cold", "It worked", "He smiled", "You rock", "I dance", "We won", "My turn", "High-five!",
            "The sky looks almost purple tonight.", "We saw two giraffes at the zoo yesterday.", "Please explain photosynthesis."] {
            assert_eq!(voice_reply_language(command), En, "{command}");
        }
    }

    #[test]
    fn short_commands_use_the_same_language_as_longer_requests() {
        use crate::omni_realtime::ConversationLanguage::{En, Zh};
        for text in DIRECT_EN.iter().copied().chain(["back up", "slow down", "Hey, battery level?", "RAINBOW LIGHT!"]) {
            assert_eq!(voice_reply_language(text), En, "{text}");
        }
        for text in ["42", "Taylor Swift", "battery level 是什么意思？", "打开 rainbow light"] {
            assert_eq!(voice_reply_language(text), Zh, "{text}");
        }
    }

    #[test]
    fn voice_reply_language_follows_the_request_in_mixed_transcripts() {
        use crate::omni_realtime::ConversationLanguage::{En, Zh};
        for (command, expected) in [("tell me about 熊猫", En), ("How do you pronounce 你好?", En), ("Translate 西瓜", En),
            ("你好，please explain photosynthesis", En), ("Can you tell me what 心想事成 means?", En),
            ("帮我把 LED 调到 20%", Zh), ("打开 Wi-Fi", Zh), ("Hello，帮我开灯。", Zh), ("3 加 5 等于几？", Zh),
            ("我想听 Taylor Swift 的歌", Zh), ("OpenAI 是什么？", Zh), ("what 这个词怎么念？", Zh)] {
            assert_eq!(voice_reply_language(command), expected, "{command}");
        }
    }

    #[test]
    fn voice_reply_language_defaults_other_languages_numbers_and_names_to_chinese() {
        use crate::omni_realtime::ConversationLanguage::Zh;
        for command in ["给我讲个故事", "ありがとう", "Привет!", "Bonjour, comment ça va?", "Hola, ¿cómo estás?",
            "No quiero hablar ahora.", "Hallo, wie geht es dir?", "Was ist das?", "Come stai?", "Jack and Jill", "42", "2 + 2", "12.5%", "😊", "", "Beni", "Taylor Swift",
            "LCD", "LED Wi-Fi", "GPT-5", "John Paul Jones", "OpenAI", "Washington DC"] {
            assert_eq!(voice_reply_language(command), Zh, "{command}");
        }
    }

    #[test]
    fn addressee_check_accepts_requests_and_conversation_without_changing_the_transcript() {
        for (original, command, wake) in [
            ("Hey Beni, tell Mom a story about 3 dragons!", "tell Mom a story about 3 dragons!", true),
            ("Beni, I had a tough day.", "I had a tough day.", true),
            ("Beni, what's 2.5 × 4?", "what's 2.5 × 4?", true),
            ("班尼今天的天气怎么样", "今天的天气怎么样", true), ("Beni, is it raining?", "is it raining?", true),
            ("班尼，给妈妈讲个故事吧。", "给妈妈讲个故事吧。", true),
            ("班尼能帮我把 LED 调到 20% 吗", "能帮我把 LED 调到 20% 吗", true),
            ("Benny, tell me what she said.", "tell me what she said.", true),
            ("帮我把音量调低", "帮我把音量调低", false),
            ("我要听霸王龙的", "我要听霸王龙的", false),
            ("Can you count to 12 in 中文?", "Can you count to 12 in 中文?", false),
            ("42", "42", true), ("三加五", "三加五", false), ("8 / 2?", "8 / 2?", false),
            ("Mom在哪里?", "Mom在哪里?", true), ("I feel sad", "I feel sad", true),
            ("Hi Banny, play some music", "play some music", true),
            ("找下我在哪，我穿着黑色的衣服坐在电脑前面", "找下我在哪，我穿着黑色的衣服坐在电脑前面", false),
            ("去那边看看", "去那边看看", false),
            ("过来一下", "过来一下", false),
            ("我在哪儿", "我在哪儿", false),
        ] {
            assert!(is_robot_directed(original, command, "Beni", &[], wake), "{original}");
        }
        assert!(is_robot_directed("豆豆，我今天有点累。", "我今天有点累。", "豆豆", &[], true));
        assert!(is_robot_directed("Hey Milo, I had a tough day", "I had a tough day", "Milo", &[], true));
    }

    #[test]
    fn addressee_check_rejects_reported_and_redirected_commands_and_ambient_statements() {
        for (original, command) in [
            ("I told Beni to turn left", "to turn left"), ("Tell Beni, turn left", "turn left"),
            ("I told Beni to turn left", "I told Beni to turn left"),
            ("I asked Beni to stand up", "stand up"), ("我跟班尼说，往前走", "往前走"),
            ("Beni was charging.", "was charging."), ("Beni's on the floor", "'s on the floor"),
            ("班尼的电量还有多少", "的电量还有多少"), ("班尼刚才充了一会儿", "刚才充了一会儿"),
            ("班尼刚才充了一会儿，应该够玩一晚上，你先别管它了。", "刚才充了一会儿，应该够玩一晚上，你先别管它了。"),
            ("Benny is very cute", "is very cute"), ("Beni, Mom, can you pass the salt?", "Mom, can you pass the salt?"),
            ("Beni, Dad, can you pass me the salt?", "Dad, can you pass me the salt?"),
            ("Mom can you come here?", "Mom can you come here?"), ("爸爸帮我开门", "爸爸帮我开门"),
            ("Alex, can you book dinner?", "Alex, can you book dinner?"),
            ("我昨天买了牛奶。", "我昨天买了牛奶。"), ("The train was late.", "The train was late."),
            ("Bennett dances well", "dances well"), ("", ""), ("Hmm", "Hmm"),
        ] {
            for wake in [true, false] {
                assert!(!is_robot_directed(original, command, "Beni", &[], wake), "{original} wake={wake}");
            }
        }
    }

    #[test]
    fn parses_structured_gatekeeper_json_with_fences_and_aliases() {
        let d = parse_gatekeeper_json(
            "```json\n{\"action\":\"INTERRUPT_AND_DISPATCH\",\"tone\":\"催促\",\"confidence\":0.97,\"reason\":\"覆盖旧指令\"}\n```",
            "deepseek",
            "deepseek-chat",
        )
        .unwrap();
        assert_eq!(d.action, GatekeeperAction::InterruptAndDispatch);
        assert_eq!(d.tone, "催促");
        assert!(d.confidence > 0.95);
        assert_eq!(d.reason, "覆盖旧指令");
    }

    #[tokio::test]
    async fn evaluates_four_way_routing_sliding_window_and_timeout_fallback() {
        let tmp = std::env::temp_dir().join(format!("beni-gk-test-{}", uuid::Uuid::new_v4()));
        let secret_path = tmp.join("secrets/bailian_realtime.json");
        let omni = OmniRealtimeManager::load(&secret_path);
        omni.update_config(crate::omni_realtime::OmniConfigPatch {
            deepseek_api_key: Some("sk-test-local-mock".into()),
            wake_mode: Some("continuous".into()),
            gatekeeper_enabled: Some(true),
            gatekeeper_backend: Some("deepseek".into()),
            gatekeeper_model: Some("deepseek-chat".into()),
            gatekeeper_timeout_ms: Some(1200),
            gatekeeper_window_secs: Some(30),
            ..Default::default()
        })
        .await
        .unwrap();
        let cfg = omni.snapshot_config().await;

        // 1. IGNORE decision stays strictly isolated in ambient buffer
        let (ignore_url, h1) = mock_llm_server(
            json!({
                "choices": [{
                    "message": {
                        "content": "{\"action\":\"IGNORE\",\"tone\":\"平静\",\"confidence\":0.98,\"reason\":\"父母商量晚饭\"}"
                    }
                }]
            }),
            0,
        )
        .await;
        let gk = GatekeeperManager::with_endpoints(ignore_url, DEFAULT_OPENROUTER_CHAT_URL.into());
        gk.note_main_turn("beni", None, "你想听恐龙故事吗？").await;
        gk.note_ambient_utterance(Some("妈妈"), Some("家长"), "今晚吃红烧肉还是番茄炒蛋？", 30)
            .await;

        let dec = gk
            .evaluate(
                &cfg,
                GatekeeperEvalInput {
                    utterance: "番茄炒蛋吧，顺便热个汤。",
                    speaker_name: Some("爸爸"),
                    speaker_role: Some("家长"),
                    wake_mode: "continuous",
                    effective_awake: false,
                    beni_speaking: false,
                    speaking_snippet: None,
                    active_goals: vec![],
                    dsh_running: false,
                    extra_main_turns: vec![],
                    pcm16k: None,
                },
            )
            .await;
        assert_eq!(dec.action, GatekeeperAction::Ignore);
        assert!(!dec.fallback);
        gk.record_decision("番茄炒蛋吧，顺便热个汤。", Some("爸爸"), Some("家长"), &dec, 30)
            .await;
        let snap = gk.snapshot(&cfg).await;
        assert_eq!(snap.counters.ignored, 1);
        assert_eq!(snap.ambient_count, 2);
        gk.record_decision("", None, None, &dec, 30).await;
        let redacted = gk.snapshot(&cfg).await;
        assert_eq!(redacted.counters.ignored, 2);
        assert_eq!(redacted.ambient_count, 2);
        h1.abort();

        // 2. Deterministic fast-track BACKCHANNEL while speaking (0 ms, no LLM needed!)
        let bc = gk
            .evaluate(
                &cfg,
                GatekeeperEvalInput {
                    utterance: "讲得真好！",
                    speaker_name: Some("小明"),
                    speaker_role: Some("孩子"),
                    wake_mode: "continuous",
                    effective_awake: true,
                    beni_speaking: true,
                    speaking_snippet: Some("从前有一只小恐龙…"),
                    active_goals: vec![],
                    dsh_running: false,
                    extra_main_turns: vec![],
                    pcm16k: None,
                },
            )
            .await;
        assert_eq!(bc.action, GatekeeperAction::Backchannel);
        assert!(bc.fast_track);

        // 3. Timeout fallback: continuous -> fail-closed IGNORE; wake_word+awake -> fail-open DISPATCH
        let (slow_url, h2) = mock_llm_server(json!({}), 2500).await;
        let gk_slow = GatekeeperManager::with_endpoints(slow_url, DEFAULT_OPENROUTER_CHAT_URL.into());
        let mut fast_timeout_cfg = cfg.clone();
        fast_timeout_cfg.gatekeeper_timeout_ms = 800;

        let cont_fb = gk_slow
            .evaluate(
                &fast_timeout_cfg,
                GatekeeperEvalInput {
                    utterance: "明天去超市买点牛奶吧",
                    speaker_name: Some("妈妈"),
                    speaker_role: Some("家长"),
                    wake_mode: "continuous",
                    effective_awake: false,
                    beni_speaking: false,
                    speaking_snippet: None,
                    active_goals: vec![],
                    dsh_running: false,
                    extra_main_turns: vec![],
                    pcm16k: None,
                },
            )
            .await;
        assert!(cont_fb.fallback);
        assert_eq!(cont_fb.action, GatekeeperAction::Ignore);

        let awake_fb = gk_slow
            .evaluate(
                &fast_timeout_cfg,
                GatekeeperEvalInput {
                    utterance: "我想听小恐龙的",
                    speaker_name: Some("小明"),
                    speaker_role: Some("孩子"),
                    wake_mode: "wake_word",
                    effective_awake: true,
                    beni_speaking: false,
                    speaking_snippet: None,
                    active_goals: vec![],
                    dsh_running: false,
                    extra_main_turns: vec![],
                    pcm16k: None,
                },
            )
            .await;
        assert!(awake_fb.fallback);
        assert_eq!(awake_fb.action, GatekeeperAction::Dispatch);

        // 4. Sliding window decay drops entries older than window_secs
        {
            let mut inner = gk.inner.lock().await;
            inner.ambient.push_front(GatekeeperAmbientEntry {
                ts_ms: now_ms().saturating_sub(90_000),
                speaker: Some("爸爸".into()),
                speaker_role: None,
                text: "90秒前的旧旁白".into(),
            });
        }
        let decayed = gk.snapshot(&cfg).await;
        assert!(decayed.ambient_window.iter().all(|e| e.text != "90秒前的旧旁白"));

        // 5. Active-dialogue follow-up protection: never drop ASR-garbled follow-up questions
        // right after Beni replied, while still respecting high-confidence other-person side-chat!
        let (over_ignore_url, h3) = mock_llm_server(
            json!({
                "choices": [{
                    "message": {
                        "content": "{\"action\":\"IGNORE\",\"tone\":\"好奇\",\"confidence\":0.90,\"reason\":\"误判家人追问\"}"
                    }
                }]
            }),
            0,
        )
        .await;
        let gk_fu = GatekeeperManager::with_endpoints(over_ignore_url, DEFAULT_OPENROUTER_CHAT_URL.into());
        gk_fu
            .note_main_turn("beni", None, "我现在电量一直不高，一会儿得充个电。")
            .await;
        gk_fu
            .note_ambient_utterance(None, None, "之前一句旁白", 30)
            .await;

        let fu = gk_fu
            .evaluate(
                &cfg,
                GatekeeperEvalInput {
                    utterance: "你说的天亮一直不高是什么意思？",
                    speaker_name: None,
                    speaker_role: None,
                    wake_mode: "wake_word",
                    effective_awake: true,
                    beni_speaking: false,
                    speaking_snippet: None,
                    active_goals: vec![],
                    dsh_running: false,
                    extra_main_turns: vec![],
                    pcm16k: None,
                },
            )
            .await;
        assert_eq!(fu.action, GatekeeperAction::Dispatch);
        assert!(fu.reason.contains("接话保护放行"));
        gk_fu
            .record_decision("你说的天亮一直不高是什么意思？", None, None, &fu, 30)
            .await;
        // Dispatched follow-ups must NOT be appended into the ambient buffer
        assert_eq!(gk_fu.snapshot(&cfg).await.ambient_count, 1);

        // Explicit call to another family member with high confidence (>=0.92) STILL stays IGNORE
        let (side_url, h4) = mock_llm_server(
            json!({
                "choices": [{
                    "message": {
                        "content": "{\"action\":\"IGNORE\",\"tone\":\"平静\",\"confidence\":0.96,\"reason\":\"叫宝宝吃饭\"}"
                    }
                }]
            }),
            0,
        )
        .await;
        let gk_side = GatekeeperManager::with_endpoints(side_url, DEFAULT_OPENROUTER_CHAT_URL.into());
        gk_side
            .note_main_turn("beni", None, "我现在电量一直不高。")
            .await;
        let side_dec = gk_side
            .evaluate(
                &cfg,
                GatekeeperEvalInput {
                    utterance: "宝宝快过来吃饭，别玩了。",
                    speaker_name: Some("妈妈"),
                    speaker_role: Some("家长"),
                    wake_mode: "wake_word",
                    effective_awake: true,
                    beni_speaking: false,
                    speaking_snippet: None,
                    active_goals: vec![],
                    dsh_running: false,
                    extra_main_turns: vec![],
                    pcm16k: None,
                },
            )
            .await;
        assert_eq!(side_dec.action, GatekeeperAction::Ignore);

        // In one-shot mode a previous conversation must never overturn the judge's rejection.
        let mut single = cfg.clone();
        single.wake_mode = "wake_word".into();
        single.awake_window_secs = 0;
        let still_ignored = gk_fu.evaluate(&single, GatekeeperEvalInput {
            utterance: "你说的是什么意思？", speaker_name: None, speaker_role: None, wake_mode: "wake_word",
            effective_awake: true, beni_speaking: false, speaking_snippet: None, active_goals: vec![],
            dsh_running: false, extra_main_turns: vec![], pcm16k: None,
        }).await;
        assert_eq!(still_ignored.action, GatekeeperAction::Ignore);

        h2.abort();
        h3.abort();
        h4.abort();
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
