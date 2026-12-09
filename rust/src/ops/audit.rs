//! Audit trail store for `apcore_kit::ops` system control modules.

use std::sync::Mutex;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditEntry {
    pub timestamp: String,
    pub action: String,
    pub target_module_id: String,
    pub actor_id: String,
    pub actor_type: String,
    pub trace_id: String,
    pub change: Value,
    pub correlation_id: String,
}

pub trait AuditStore: Send + Sync + std::fmt::Debug {
    fn append(&self, entry: AuditEntry);
    fn query(
        &self,
        module_id: Option<&str>,
        actor_id: Option<&str>,
        since: Option<&str>,
    ) -> Vec<AuditEntry>;
}

#[derive(Debug, Default)]
pub struct InMemoryAuditStore {
    entries: Mutex<Vec<AuditEntry>>,
}

impl InMemoryAuditStore {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

impl AuditStore for InMemoryAuditStore {
    fn append(&self, entry: AuditEntry) {
        self.entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(entry);
    }

    fn query(
        &self,
        module_id: Option<&str>,
        actor_id: Option<&str>,
        since: Option<&str>,
    ) -> Vec<AuditEntry> {
        let mut out = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if let Some(mid) = module_id {
            out.retain(|e| e.target_module_id == mid);
        }
        if let Some(aid) = actor_id {
            out.retain(|e| e.actor_id == aid);
        }
        if let Some(s) = since {
            if let Ok(since_dt) = s.parse::<DateTime<Utc>>() {
                out.retain(|e| {
                    e.timestamp
                        .parse::<DateTime<Utc>>()
                        .is_ok_and(|dt| dt >= since_dt)
                });
            }
        }
        out
    }
}
