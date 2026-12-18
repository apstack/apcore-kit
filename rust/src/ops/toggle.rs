//! Pure in-memory `ToggleState` and `system.control.toggle_feature` module.
//!
//! Zero disk overrides; per-host-instance isolation (`toggle_state_isolation.json`).

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::Utc;
use serde_json::{json, Value};

use apcore::context::Context;
use apcore::errors::{ErrorCode, ModuleError};
use apcore::module::{Module, ModuleAnnotations};
use apcore::registry::Registry;

use crate::ops::audit::{AuditEntry, AuditStore};
use crate::ops::identity::{audit_payload_extras, extract_actor_id};

/// Lightweight event callback accepted by ops control modules without coupling `ops` to `runtime`.
pub type OpsEventCallback = Arc<dyn Fn(&str, Option<&str>, Value) + Send + Sync>;

#[derive(Debug, Default)]
pub struct ToggleState {
    disabled: Mutex<HashMap<String, String>>,
}

impl ToggleState {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn disable(&self, module_id: impl Into<String>, reason: impl Into<String>) -> bool {
        let mut guard = self
            .disabled
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let id = module_id.into();
        let was_enabled = !guard.contains_key(&id);
        guard.insert(id, reason.into());
        was_enabled
    }

    pub fn enable(&self, module_id: &str) -> bool {
        let mut guard = self
            .disabled
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let was_enabled = !guard.contains_key(module_id);
        guard.remove(module_id);
        was_enabled
    }

    #[must_use]
    pub fn is_disabled(&self, module_id: &str) -> bool {
        self.disabled
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains_key(module_id)
    }

    #[must_use]
    pub fn reason(&self, module_id: &str) -> Option<String> {
        self.disabled
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(module_id)
            .cloned()
    }

    #[must_use]
    pub fn disabled_modules(&self) -> HashSet<String> {
        self.disabled
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .keys()
            .cloned()
            .collect()
    }
}

#[must_use]
pub fn is_module_disabled(module_id: &str, state: &ToggleState) -> bool {
    state.is_disabled(module_id)
}

pub fn check_module_disabled(module_id: &str, state: &ToggleState) -> Result<(), ModuleError> {
    if state.is_disabled(module_id) {
        let reason = state
            .reason(module_id)
            .filter(|r| !r.is_empty())
            .unwrap_or_else(|| "Disabled via system.control.toggle_feature".to_string());
        return Err(ModuleError::new(
            ErrorCode::ModuleDisabled,
            format!("Module '{module_id}' is disabled: {reason}"),
        ));
    }
    Ok(())
}

pub struct ToggleFeatureModule {
    registry: Arc<Registry>,
    state: Arc<ToggleState>,
    audit_store: Option<Arc<dyn AuditStore>>,
    event_cb: Option<OpsEventCallback>,
}

impl std::fmt::Debug for ToggleFeatureModule {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ToggleFeatureModule")
            .finish_non_exhaustive()
    }
}

impl ToggleFeatureModule {
    #[must_use]
    pub fn new(
        registry: Arc<Registry>,
        state: Arc<ToggleState>,
        audit_store: Option<Arc<dyn AuditStore>>,
        event_cb: Option<OpsEventCallback>,
    ) -> Self {
        Self {
            registry,
            state,
            audit_store,
            event_cb,
        }
    }
}

#[async_trait]
impl Module for ToggleFeatureModule {
    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["module_id", "enabled", "reason"],
            "additionalProperties": false,
            "properties": {
                "module_id": { "type": "string", "minLength": 1 },
                "enabled": { "type": "boolean" },
                "reason": { "type": "string", "minLength": 1 }
            }
        })
    }

    fn output_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["success", "module_id", "enabled"],
            "additionalProperties": false,
            "properties": {
                "success": { "type": "boolean" },
                "module_id": { "type": "string" },
                "enabled": { "type": "boolean" }
            }
        })
    }

    fn description(&self) -> &'static str {
        "Enable or disable a registered module in memory without modifying files on disk."
    }

    fn annotations(&self) -> ModuleAnnotations {
        ModuleAnnotations {
            readonly: false,
            destructive: true,
            idempotent: true,
            requires_approval: true,
            open_world: false,
            ..Default::default()
        }
    }

    async fn execute(&self, inputs: Value, ctx: &Context<Value>) -> Result<Value, ModuleError> {
        let Some(target_id) = inputs.get("module_id").and_then(Value::as_str) else {
            return Err(ModuleError::invalid_input(
                "module_id must be a non-empty string",
            ));
        };
        if target_id.is_empty() {
            return Err(ModuleError::invalid_input(
                "module_id must be a non-empty string",
            ));
        }
        let Some(enabled) = inputs.get("enabled").and_then(Value::as_bool) else {
            return Err(ModuleError::invalid_input("enabled must be a boolean"));
        };
        let Some(reason) = inputs.get("reason").and_then(Value::as_str) else {
            return Err(ModuleError::invalid_input(
                "reason must be a non-empty string",
            ));
        };
        if reason.is_empty() {
            return Err(ModuleError::invalid_input(
                "reason must be a non-empty string",
            ));
        }
        if target_id == "system.control.toggle_feature" {
            if !enabled {
                return Err(ModuleError::invalid_input(
                    "The toggle control module cannot disable itself",
                ));
            }
            if self.registry.get(target_id)?.is_some() {
                return Ok(json!({ "success": true, "module_id": target_id, "enabled": true }));
            }
        }
        if self.registry.get(target_id)?.is_none() {
            return Err(ModuleError::new(
                ErrorCode::ModuleNotFound,
                format!("Module '{target_id}' not found"),
            ));
        }

        let prev_enabled = if enabled {
            self.registry.enable_slot(target_id, None)?;
            self.state.enable(target_id)
        } else {
            self.registry.disable_slot(target_id, None)?;
            self.state.disable(target_id, reason)
        };

        if let Some(store) = &self.audit_store {
            store.append(AuditEntry {
                timestamp: Utc::now().to_rfc3339(),
                action: "toggle_feature".to_string(),
                target_module_id: target_id.to_string(),
                actor_id: extract_actor_id(Some(ctx)),
                actor_type: ctx
                    .identity
                    .as_ref()
                    .map_or_else(|| "unknown".to_string(), |i| i.identity_type().to_string()),
                trace_id: ctx.trace_id.clone(),
                change: json!({
                    "before": prev_enabled,
                    "after": enabled,
                    "previous_state": prev_enabled,
                    "new_state": enabled,
                    "reason": reason,
                }),
                correlation_id: String::new(),
            });
        }

        if let Some(cb) = &self.event_cb {
            let mut payload = audit_payload_extras(Some(ctx));
            payload.insert("module_id".into(), json!(target_id));
            payload.insert("enabled".into(), json!(enabled));
            payload.insert("previous_state".into(), json!(prev_enabled));
            payload.insert("new_state".into(), json!(enabled));
            payload.insert("reason".into(), json!(reason));
            cb(
                "apcore.module.toggled",
                Some(target_id),
                Value::Object(payload),
            );
        }

        Ok(json!({
            "success": true,
            "module_id": target_id,
            "enabled": enabled,
        }))
    }
}
