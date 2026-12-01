use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;
use std::sync::OnceLock;

pub const DEFAULT_TOPICS_YAML: &str = include_str!("../../../spec/topics.yaml");

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DangerTier {
    T0,
    T1,
    T2,
    T3,
}

impl DangerTier {
    pub fn as_str(&self) -> &'static str {
        match self {
            DangerTier::T0 => "T0",
            DangerTier::T1 => "T1",
            DangerTier::T2 => "T2",
            DangerTier::T3 => "T3",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    AppToDevice,
    DeviceToApp,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FieldSpec {
    pub name: String,
    pub tag: u32,
    #[serde(rename = "type")]
    pub field_type: String,
    #[serde(default)]
    pub raw_type: String,
    #[serde(default)]
    pub repeated: bool,
    #[serde(default)]
    pub max_len: Option<usize>,
    #[serde(default)]
    pub fixed_len: Option<usize>,
    #[serde(default)]
    pub zigzag_candidate: bool,
    #[serde(default)]
    pub description: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TopicSpec {
    pub topic: String,
    pub key: String,
    pub direction: Direction,
    #[serde(default)]
    pub protobuf: String,
    #[serde(default)]
    pub summary: String,
    pub danger_tier: DangerTier,
    #[serde(default)]
    pub omit_header: bool,
    #[serde(default)]
    pub empty_data_12_00: bool,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
    #[serde(default)]
    pub response_topic: Option<String>,
    #[serde(default)]
    pub scrub_fields: Vec<String>,
    #[serde(default)]
    pub user_guide_only: bool,
    #[serde(default)]
    pub fields: Vec<FieldSpec>,
}

#[derive(Debug, Deserialize)]
struct RawTopicsFile {
    composites: HashMap<String, Vec<FieldSpec>>,
    hms_fault_codes: HashMap<String, String>,
    topics: Vec<TopicSpec>,
}

#[derive(Debug, Clone)]
pub struct TopicRegistry {
    pub composites: HashMap<String, Vec<FieldSpec>>,
    pub hms_fault_codes: HashMap<u32, String>,
    pub topics: Vec<TopicSpec>,
    by_topic: HashMap<String, usize>,
    by_key: HashMap<String, usize>,
}

impl TopicRegistry {
    pub fn from_yaml_str(yaml_str: &str) -> Result<Self> {
        let raw: RawTopicsFile =
            serde_yaml::from_str(yaml_str).context("Failed to parse topics.yaml")?;
        let mut hms_fault_codes = HashMap::with_capacity(raw.hms_fault_codes.len());
        for (k, v) in raw.hms_fault_codes {
            let trimmed = k.trim_start_matches("0x").trim_start_matches("0X");
            let code = u32::from_str_radix(trimmed, 16)
                .with_context(|| format!("Invalid HMS hex code: {k}"))?;
            hms_fault_codes.insert(code, v);
        }
        let mut by_topic = HashMap::with_capacity(raw.topics.len());
        let mut by_key = HashMap::with_capacity(raw.topics.len());
        for (idx, t) in raw.topics.iter().enumerate() {
            by_topic.insert(t.topic.clone(), idx);
            by_key.insert(t.key.clone(), idx);
        }
        Ok(Self {
            composites: raw.composites,
            hms_fault_codes,
            topics: raw.topics,
            by_topic,
            by_key,
        })
    }

    pub fn from_file(path: impl AsRef<Path>) -> Result<Self> {
        let content = std::fs::read_to_string(path.as_ref())
            .with_context(|| format!("Failed to read {}", path.as_ref().display()))?;
        Self::from_yaml_str(&content)
    }

    pub fn default_global() -> &'static Self {
        static REGISTRY: OnceLock<TopicRegistry> = OnceLock::new();
        REGISTRY.get_or_init(|| {
            Self::from_yaml_str(DEFAULT_TOPICS_YAML)
                .expect("Embedded spec/topics.yaml must be valid")
        })
    }

    pub fn resolve(&self, topic_or_key: &str) -> Option<&TopicSpec> {
        if let Some(&idx) = self.by_key.get(topic_or_key) {
            return self.topics.get(idx);
        }
        if let Some(&idx) = self.by_topic.get(topic_or_key) {
            return self.topics.get(idx);
        }
        None
    }

    pub fn decode_hms_code(&self, code: u32) -> String {
        self.hms_fault_codes
            .get(&code)
            .cloned()
            .unwrap_or_else(|| format!("未知故障码 (0x{code:08X})"))
    }

    pub fn to_dashboard_json(&self) -> serde_json::Value {
        let hms_map: HashMap<String, &String> = self
            .hms_fault_codes
            .iter()
            .map(|(k, v)| (format!("0x{k:08X}"), v))
            .collect();
        serde_json::json!({
            "topic_count": self.topics.len(),
            "hms_fault_count": self.hms_fault_codes.len(),
            "hms_fault_codes": hms_map,
            "composites": self.composites,
            "topics": self.topics,
        })
    }
}
