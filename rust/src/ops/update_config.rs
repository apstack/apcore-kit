//! Pure in-memory `system.control.update_config` module (zero disk overrides).
//!
//! Conforms to `schemas/sys-control-update-config.schema.json` and
//! `conformance/ops/in_memory_update_config.json`.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::Utc;
use serde_json::{json, Value};

use apcore::context::Context;
use apcore::errors::{ErrorCode, ModuleError};
use apcore::executor::REDACTED_VALUE;
use apcore::module::{Module, ModuleAnnotations};

use crate::ops::audit::{AuditEntry, AuditStore};
use crate::ops::identity::{audit_payload_extras, extract_actor_id};
use crate::ops::toggle::OpsEventCallback;

pub const RESTRICTED_CONFIG_PREFIXES: &[&str] = &[
    "apcore",
    "acl",
    "sys_modules",
    "extensions",
    "version",
    "project",
    "security",
    "audit",
    "toggle",
];

const SENSITIVE_KEY_SUBSTRINGS: &[&str] = &[
    "secret",
    "password",
    "passwd",
    "token",
    "api_key",
    "apikey",
    "private_key",
    "credential",
    "auth",
    "bearer",
    "cookie",
    "session",
];

#[must_use]
pub fn is_restricted_config_key(key: &str) -> bool {
    let normalized = key.trim().to_lowercase();
    if normalized.is_empty() {
        return true;
    }
    let parts: Vec<&str> = normalized.split('.').collect();
    if parts.is_empty() || parts.iter().any(|p| p.is_empty()) {
        return true;
    }
    let first = parts[0];
    let unprefixed = if first == "apcore" && parts.len() > 1 {
        parts[1]
    } else {
        first
    };
    RESTRICTED_CONFIG_PREFIXES.contains(&first) || RESTRICTED_CONFIG_PREFIXES.contains(&unprefixed)
}

fn is_sensitive_key(key: &str) -> bool {
    let lower = key.to_lowercase();
    SENSITIVE_KEY_SUBSTRINGS.iter().any(|s| lower.contains(s))
}

fn redact_config_value(value: &Value, path: &str, sensitive_keys: &HashSet<String>) -> Value {
    let lower_path = path.to_lowercase();
    let leaf = lower_path.rsplit('.').next().unwrap_or(&lower_path);
    if sensitive_keys.contains(&lower_path)
        || is_sensitive_key(&lower_path)
        || is_sensitive_key(leaf)
    {
        return if value.is_null() {
            Value::Null
        } else {
            Value::String(REDACTED_VALUE.to_string())
        };
    }
    match value {
        Value::Object(map) => {
            let mut out = serde_json::Map::with_capacity(map.len());
            for (k, v) in map {
                let child_path = if path.is_empty() {
                    k.clone()
                } else {
                    format!("{path}.{k}")
                };
                out.insert(
                    k.clone(),
                    redact_config_value(v, &child_path, sensitive_keys),
                );
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| redact_config_value(item, path, sensitive_keys))
                .collect(),
        ),
        _ => value.clone(),
    }
}

pub type SettingsUpdateCallback =
    Arc<dyn Fn(&str, &Value) -> Result<(), ModuleError> + Send + Sync>;

pub struct UpdateConfigModule {
    values: Mutex<HashMap<String, Value>>,
    audit_store: Option<Arc<dyn AuditStore>>,
    event_cb: Option<OpsEventCallback>,
    settings_cb: Option<SettingsUpdateCallback>,
    sensitive_keys: HashSet<String>,
}

impl std::fmt::Debug for UpdateConfigModule {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UpdateConfigModule").finish_non_exhaustive()
    }
}

impl UpdateConfigModule {
    #[must_use]
    pub fn new(
        initial: HashMap<String, Value>,
        audit_store: Option<Arc<dyn AuditStore>>,
        event_cb: Option<OpsEventCallback>,
    ) -> Self {
        Self {
            values: Mutex::new(initial),
            audit_store,
            event_cb,
            settings_cb: None,
            sensitive_keys: HashSet::new(),
        }
    }

    #[must_use]
    pub fn with_settings_callback(mut self, callback: SettingsUpdateCallback) -> Self {
        self.settings_cb = Some(callback);
        self
    }

    #[must_use]
    pub fn with_sensitive_keys(mut self, keys: impl IntoIterator<Item = String>) -> Self {
        self.sensitive_keys = keys
            .into_iter()
            .map(|k| k.trim().to_lowercase())
            .filter(|k| !k.is_empty())
            .collect();
        self
    }

    #[must_use]
    pub fn get_value(&self, key: &str) -> Option<Value> {
        self.values
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(key)
            .cloned()
    }
}

#[async_trait]
impl Module for UpdateConfigModule {
    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["key", "value"],
            "additionalProperties": false,
            "properties": {
                "key": { "type": "string", "minLength": 1 },
                "value": { "type": ["string", "number", "boolean", "object", "array", "null"], "x-sensitive": true },
                "reason": { "type": "string" }
            }
        })
    }

    fn output_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["success", "key", "old_value", "new_value"],
            "additionalProperties": false,
            "properties": {
                "success": { "type": "boolean" },
                "key": { "type": "string" },
                "old_value": { "type": ["string", "number", "boolean", "object", "array", "null"] },
                "new_value": { "type": ["string", "number", "boolean", "object", "array", "null"] }
            }
        })
    }

    fn description(&self) -> &'static str {
        "Update a runtime configuration key in memory without mutating files on disk."
    }

    fn annotations(&self) -> ModuleAnnotations {
        ModuleAnnotations {
            readonly: false,
            destructive: false,
            idempotent: true,
            requires_approval: true,
            open_world: false,
            ..Default::default()
        }
    }

    async fn execute(&self, inputs: Value, ctx: &Context<Value>) -> Result<Value, ModuleError> {
        let Some(key) = inputs.get("key").and_then(Value::as_str) else {
            return Err(ModuleError::invalid_input("key must be a non-empty string"));
        };
        if key.trim().is_empty() {
            return Err(ModuleError::invalid_input("key must be a non-empty string"));
        }
        let Some(new_val) = inputs.get("value").cloned() else {
            return Err(ModuleError::invalid_input("value is required"));
        };
        if key == "extensions.root" && new_val.as_str().is_none_or(|path| path.trim().is_empty()) {
            return Err(ModuleError::new(
                ErrorCode::official("CONFIG_INVALID"),
                "extensions.root must be a non-empty path",
            )
            .with_details(HashMap::from([("key".into(), json!(key))])));
        }
        if is_restricted_config_key(key) {
            let mut details = HashMap::new();
            details.insert("key".to_string(), json!(key));
            return Err(ModuleError::new(
                ErrorCode::official("CONFIG_KEY_RESTRICTED"),
                format!("Configuration key '{key}' is restricted from runtime mutation"),
            )
            .with_details(details));
        }

        let reason = inputs
            .get("reason")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();

        // Hold the values lock across validation and commit so a concurrent
        // update cannot be acknowledged in a different order than the map
        // write, and a rejected callback leaves the previous value intact.
        let old_val = {
            let mut guard = self
                .values
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let previous = guard.get(key).cloned().unwrap_or(Value::Null);
            if let Some(callback) = &self.settings_cb {
                callback(key, &new_val)?;
            }
            guard.insert(key.to_string(), new_val.clone());
            previous
        };

        let shown_old = redact_config_value(&old_val, key, &self.sensitive_keys);
        let shown_new = redact_config_value(&new_val, key, &self.sensitive_keys);

        if let Some(store) = &self.audit_store {
            store.append(AuditEntry {
                timestamp: Utc::now().to_rfc3339(),
                action: "update_config".to_string(),
                target_module_id: "system.control.update_config".to_string(),
                actor_id: extract_actor_id(Some(ctx)),
                actor_type: ctx
                    .identity
                    .as_ref()
                    .map_or_else(|| "unknown".to_string(), |i| i.identity_type().to_string()),
                trace_id: ctx.trace_id.clone(),
                change: json!({
                    "key": key,
                    "old_value": shown_old,
                    "new_value": shown_new,
                    "reason": reason,
                }),
                correlation_id: String::new(),
            });
        }

        if let Some(cb) = &self.event_cb {
            let mut payload = audit_payload_extras(Some(ctx));
            payload.insert("key".into(), json!(key));
            payload.insert("old_value".into(), shown_old.clone());
            payload.insert("new_value".into(), shown_new.clone());
            payload.insert("reason".into(), json!(reason));
            cb(
                "apcore.config.updated",
                Some("system.control.update_config"),
                Value::Object(payload),
            );
        }

        Ok(json!({
            "success": true,
            "key": key,
            "old_value": shown_old,
            "new_value": shown_new,
        }))
    }
}

#[cfg(test)]
mod settings_callback_tests {
    use super::*;

    #[tokio::test]
    async fn accepted_update_reaches_the_executor_settings_callback() {
        let seen = Arc::new(Mutex::new(Vec::<(String, Value)>::new()));
        let sink = Arc::clone(&seen);
        let module = UpdateConfigModule::new(HashMap::new(), None, None).with_settings_callback(
            Arc::new(move |key, value| {
                sink.lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push((key.to_string(), value.clone()));
                Ok(())
            }),
        );

        module
            .execute(
                json!({"key": "executor.default_timeout", "value": 42}),
                &Context::anonymous(),
            )
            .await
            .expect("update accepted");

        assert_eq!(
            seen.lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .as_slice(),
            &[("executor.default_timeout".to_string(), json!(42))]
        );
    }
}

#[cfg(test)]
mod settings_callback_failure_tests {
    use super::*;

    #[tokio::test]
    async fn rejected_settings_update_leaves_the_value_unchanged() {
        let module = UpdateConfigModule::new(HashMap::new(), None, None).with_settings_callback(
            Arc::new(|key, _value| {
                Err(ModuleError::new(
                    ErrorCode::official("CONFIG_INVALID"),
                    format!("rejected {key}"),
                ))
            }),
        );
        let error = module
            .execute(
                json!({"key": "executor.default_timeout", "value": 42}),
                &Context::anonymous(),
            )
            .await
            .expect_err("invalid update must fail");
        assert_eq!(error.code, ErrorCode::official("CONFIG_INVALID"));
        assert_eq!(module.get_value("executor.default_timeout"), None);
    }
}
