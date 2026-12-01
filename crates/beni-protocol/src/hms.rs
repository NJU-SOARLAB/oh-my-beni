use crate::body_protocol::BodyHealthItem;
use crate::registry::TopicRegistry;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::HashMap;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActiveFault {
    pub module_id: u32,
    pub fault_code: u32,
    pub instance_id: u32,
    pub severity: u8,
    pub first_assert_ts: u64,
    pub last_update_ts: u64,
    pub description: String,
}

impl ActiveFault {
    pub fn severity_label(&self) -> &'static str {
        match self.severity {
            0 => "info",
            1 => "warning",
            2 => "error",
            3 => "fatal",
            _ => "unknown",
        }
    }

    pub fn to_health_item(&self) -> BodyHealthItem {
        BodyHealthItem {
            code: format!("0x{:08X}", self.fault_code),
            severity: self.severity,
            text: self.description.clone(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct HmsSyncState {
    registry: TopicRegistry,
    pub faults: HashMap<(u32, u32), ActiveFault>,
    pub daemon_instance_id: Option<u64>,
    pub state_revision: u64,
    pub last_offset: u64,
    pub recovery_state: u8,
    pub synced: bool,
    pub needs_resync: bool,
    pub pending_request_id: Option<u64>,
}

impl Default for HmsSyncState {
    fn default() -> Self {
        Self::new(TopicRegistry::default_global().clone())
    }
}

impl HmsSyncState {
    pub fn new(registry: TopicRegistry) -> Self {
        Self {
            registry,
            faults: HashMap::new(),
            daemon_instance_id: None,
            state_revision: 0,
            last_offset: 0,
            recovery_state: 0,
            synced: false,
            needs_resync: true,
            pending_request_id: None,
        }
    }

    pub fn reset_for_new_session(&mut self) {
        self.faults.clear();
        self.daemon_instance_id = None;
        self.state_revision = 0;
        self.last_offset = 0;
        self.recovery_state = 0;
        self.synced = false;
        self.needs_resync = true;
        self.pending_request_id = None;
    }

    pub fn apply_snapshot(&mut self, data: &Map<String, Value>) -> bool {
        let req_id = data.get("request_id").and_then(Value::as_u64);
        if let Some(expected) = self.pending_request_id {
            if req_id != Some(expected) {
                return false;
            }
        }
        let ret_code = data.get("ret_code").and_then(Value::as_u64).unwrap_or(1);
        let recovery = data.get("recovery_state").and_then(Value::as_u64).unwrap_or(0);
        if ret_code != 0 || recovery != 2 {
            self.needs_resync = true;
            return false;
        }
        let count = data.get("count").and_then(Value::as_u64).unwrap_or(0) as usize;
        if count > 256 {
            self.needs_resync = true;
            return false;
        }
        let get_arr = |k: &str| -> Vec<u64> {
            data.get(k)
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_u64).collect())
                .unwrap_or_default()
        };
        let m_ids = get_arr("module_ids");
        let f_codes = get_arr("fault_codes");
        let i_ids = get_arr("instance_ids");
        let sevs = get_arr("severities");
        let first_ts = get_arr("first_assert_ts");
        let last_ts = get_arr("last_update_ts");
        if [m_ids.len(), f_codes.len(), i_ids.len(), sevs.len(), first_ts.len(), last_ts.len()]
            .iter()
            .any(|&n| n < count)
        {
            self.needs_resync = true;
            return false;
        }

        let mut next_faults = HashMap::with_capacity(count);
        for idx in 0..count {
            if sevs[idx] > 3 || first_ts[idx] > last_ts[idx] {
                self.needs_resync = true;
                return false;
            }
            let code = f_codes[idx] as u32;
            let inst = i_ids[idx] as u32;
            if next_faults.contains_key(&(code, inst)) {
                self.needs_resync = true;
                return false;
            }
            next_faults.insert(
                (code, inst),
                ActiveFault {
                    module_id: m_ids[idx] as u32,
                    fault_code: code,
                    instance_id: inst,
                    severity: sevs[idx] as u8,
                    first_assert_ts: first_ts[idx],
                    last_update_ts: last_ts[idx],
                    description: self.registry.decode_hms_code(code),
                },
            );
        }

        self.faults = next_faults;
        self.daemon_instance_id = Some(data.get("daemon_instance_id").and_then(Value::as_u64).unwrap_or(0));
        self.state_revision = data.get("state_revision").and_then(Value::as_u64).unwrap_or(0);
        self.last_offset = data.get("at_offset").and_then(Value::as_u64).unwrap_or(0);
        self.recovery_state = 2;
        self.synced = true;
        self.needs_resync = false;
        true
    }

    pub fn apply_event(&mut self, data: &Map<String, Value>) -> bool {
        if !self.synced {
            self.needs_resync = true;
            return false;
        }
        let inst_id = data.get("daemon_instance_id").and_then(Value::as_u64).unwrap_or(0);
        let rev = data.get("state_revision").and_then(Value::as_u64).unwrap_or(0);
        let offset = data.get("offset").and_then(Value::as_u64).unwrap_or(0);
        let recovery = data.get("recovery_state").and_then(Value::as_u64).unwrap_or(0);
        if self.daemon_instance_id != Some(inst_id)
            || recovery != 2
            || rev < self.state_revision
            || offset != self.last_offset + 1
        {
            self.needs_resync = true;
            return false;
        }

        let module_id = data.get("module_id").and_then(Value::as_u64).unwrap_or(0) as u32;
        let low = data.get("fault_code").and_then(Value::as_u64).unwrap_or(0) as u32;
        let full_code = (module_id << 16) | (low & 0xFFFF);
        let instance_id = data.get("instance_id").and_then(Value::as_u64).unwrap_or(0) as u32;
        let kind = data.get("kind").and_then(Value::as_u64).unwrap_or(0);
        let severity = data.get("severity").and_then(Value::as_u64).unwrap_or(0) as u8;
        let ts = data.get("timestamp_ms").and_then(Value::as_u64).unwrap_or(0);
        let key = (full_code, instance_id);

        match kind {
            1 => {
                self.faults.insert(
                    key,
                    ActiveFault {
                        module_id,
                        fault_code: full_code,
                        instance_id,
                        severity,
                        first_assert_ts: ts,
                        last_update_ts: ts,
                        description: self.registry.decode_hms_code(full_code),
                    },
                );
            }
            2 => {
                self.faults.remove(&key);
            }
            3 => {
                let first = self
                    .faults
                    .get(&key)
                    .map(|f| f.first_assert_ts)
                    .unwrap_or(ts);
                self.faults.insert(
                    key,
                    ActiveFault {
                        module_id,
                        fault_code: full_code,
                        instance_id,
                        severity,
                        first_assert_ts: first,
                        last_update_ts: ts,
                        description: self.registry.decode_hms_code(full_code),
                    },
                );
            }
            _ => {}
        }
        self.state_revision = rev;
        self.last_offset = offset;
        true
    }

    pub fn max_severity(&self) -> Option<u8> {
        self.faults.values().map(|f| f.severity).max()
    }

    pub fn has_fault(&self, code: u32) -> bool {
        self.faults.values().any(|f| f.fault_code == code)
    }

    pub fn to_health_items(&self) -> Vec<BodyHealthItem> {
        let mut list: Vec<&ActiveFault> = self.faults.values().collect();
        list.sort_by(|a, b| b.severity.cmp(&a.severity).then_with(|| a.fault_code.cmp(&b.fault_code)));
        list.into_iter().map(ActiveFault::to_health_item).collect()
    }
}
