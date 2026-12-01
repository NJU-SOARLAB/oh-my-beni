//! ClawSpine BodyProtocol 2.1 cross-language wire contract types.

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const BODY_PROTOCOL_VERSION: &str = "2.1";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum BodyMode {
    Ready,
    Hold,
    Paused,
    Fault,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GoalStatus {
    Accepted,
    Running,
    Succeeded,
    Failed,
    Preempted,
    Held,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventLevel {
    Ambient,
    Wake,
    Interrupt,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SupersededByRule {
    GoalEnd,
    NewerSameKey,
    Never,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OnAttentionPolicy {
    Continue,
    Slow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PreemptiblePolicy {
    Anytime,
    AtSafePoint,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OnOwnerDisconnectPolicy {
    Hold,
    Continue,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ClientRole {
    Debug,
    Guardian,
    Agent,
    ChildSurface,
}

impl ClientRole {
    pub fn can_call_raw_topics(&self) -> bool {
        matches!(self, ClientRole::Debug)
    }

    pub fn can_resume_from_pause(&self) -> bool {
        matches!(self, ClientRole::Debug | ClientRole::Guardian)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SignalSpec {
    pub name: String,
    pub unit: String,
    pub hz: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnvelopeEnforcement {
    pub hz: u32,
    pub by: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillSpec {
    pub name: String,
    pub description: String,
    pub params: Value,
    pub resources: Vec<String>,
    pub default_wait_ms: u64,
    pub on_attention: OnAttentionPolicy,
    pub preemptible: PreemptiblePolicy,
    pub stage: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tier: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub roles: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub on_owner_disconnect: Option<OnOwnerDisconnectPolicy>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BodyManifest {
    pub protocol_version: String,
    pub robot_id: String,
    pub embodiment: String,
    pub localization: String,
    pub modalities: Vec<String>,
    pub authorization: String,
    pub envelope_enforcement: EnvelopeEnforcement,
    pub frames: Vec<String>,
    pub cameras: Vec<String>,
    pub signals: Vec<SignalSpec>,
    pub resources: Vec<String>,
    pub skills: Vec<SkillSpec>,
    pub envelope: Value,
    pub supervision: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BodyFaultInfo {
    pub clearable: bool,
    pub reason: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub needs: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BodyPauseInfo {
    pub by: String,
    pub reason: String,
    pub since_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BodyLinkInfo {
    pub connected: bool,
    pub stale_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BodyHealthItem {
    pub code: String,
    pub severity: u8,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BodyGoalSummary {
    pub id: String,
    pub skill: String,
    pub resources: Vec<String>,
    pub epoch: u64,
    pub status: GoalStatus,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BodyGoal {
    pub id: String,
    pub skill: String,
    pub params: Value,
    pub resources: Vec<String>,
    pub epoch: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deadline_ms: Option<u64>,
    pub status: GoalStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BodyState {
    pub mode: BodyMode,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fault: Option<BodyFaultInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pause: Option<BodyPauseInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link: Option<BodyLinkInfo>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub health: Vec<BodyHealthItem>,
    #[serde(default)]
    pub active_goals: Vec<BodyGoalSummary>,
    pub digest: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BodyImageFrameWire {
    pub camera: String,
    pub media_type: String,
    pub data_base64: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub captured_at_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BodyEvent {
    #[serde(rename = "type")]
    pub event_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub goal_id: Option<String>,
    pub epoch: u64,
    pub seq: u64,
    pub t: u64,
    pub level: EventLevel,
    pub superseded_by: SupersededByRule,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coalesce_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_client: Option<String>,
    pub facts: Value,
    pub state: BodyState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image: Option<BodyImageFrameWire>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckPlanResult {
    pub ok: bool,
    pub reachable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_clearance_m: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub estimated_duration_s: Option<f64>,
    pub violations: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WatchSpec {
    pub id: String,
    pub when: String,
    #[serde(default)]
    pub for_ms: Option<u64>,
    #[serde(default)]
    pub once: Option<bool>,
    #[serde(default)]
    pub ttl_ms: Option<u64>,
    #[serde(rename = "do", default)]
    pub reflex: Option<String>,
}
