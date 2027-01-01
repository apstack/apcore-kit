//! Control-plane & introspection system modules for `apcore_kit::ops`.
//!
//! Pure in-memory; zero disk overrides, zero retired dependency-graph magic,
//! and zero `toolkit` imports.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use async_trait::async_trait;
use chrono::Utc;
use serde_json::{json, Value};

use crate::ops::usage::UsageCollector;
use crate::ops::usage_modules::{UsageModule, UsageSummaryModule};
use apcore::authorizer::Authorizer;
use apcore::context::Context;
use apcore::errors::{ErrorCode, ModuleError};
use apcore::lifecycle::DrainAbortReason;
use apcore::module::{Module, ModuleAnnotations};
use apcore::registry::{ModuleDescriptor, Registry};

use crate::ops::audit::{AuditEntry, AuditStore};
use crate::ops::errors::system_module_registration_error;
use crate::ops::identity::{audit_payload_extras, extract_actor_id};
use crate::ops::metrics::MetricsCollector;
use crate::ops::toggle::{OpsEventCallback, ToggleFeatureModule, ToggleState};
use crate::ops::update_config::UpdateConfigModule;

/// Glob-dialect A25 matcher: `*` and `?` only; brackets and other chars are literals.
fn match_glob_a25(pattern: &str, target: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = target.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star: Option<usize> = None;
    let mut matched = 0usize;
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            matched = ti;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            matched += 1;
            ti = matched;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

fn descriptor_for(id: &str, module: &dyn Module) -> ModuleDescriptor {
    ModuleDescriptor {
        module_id: id.to_string(),
        name: Some(id.to_string()),
        description: module.description().to_string(),
        documentation: None,
        input_schema: module.input_schema(),
        output_schema: module.output_schema(),
        version: "1.0.0".to_string(),
        tags: vec!["system".to_string()],
        annotations: Some(module.annotations()),
        examples: Vec::new(),
        metadata: HashMap::new(),
        display: None,
        sunset_date: None,
        dependencies: Vec::new(),
        enabled: true,
    }
}

/// Optional host-supplied reload callback so `ops` stays decoupled from `runtime`.
#[async_trait]
pub trait OpsReloadHandler: Send + Sync {
    async fn reload(&self, module_id: &str, timeout_ms: Option<i64>) -> Result<(), String>;

    async fn reload_with_version(
        &self,
        module_id: &str,
        timeout_ms: Option<i64>,
    ) -> Result<Option<String>, String> {
        self.reload(module_id, timeout_ms).await?;
        Ok(None)
    }

    async fn reload_lifecycle(
        &self,
        module_id: &str,
        options: &OpsLifecycleReloadOptions,
    ) -> Result<OpsLifecycleReloadResult, ModuleError> {
        let version_slot = self
            .reload_with_version(module_id, Some(options.timeout_ms))
            .await
            .map_err(|reason| ModuleError::new(ErrorCode::ReloadFailed, reason))?;
        Ok(OpsLifecycleReloadResult {
            reloaded: true,
            version_slot,
            ..Default::default()
        })
    }
}

pub struct OpsLifecycleReloadOptions {
    pub timeout_ms: i64,
    pub continue_waiting: bool,
    pub operation_id: String,
}

#[derive(Default)]
pub struct OpsLifecycleReloadResult {
    pub reloaded: bool,
    pub version_slot: Option<String>,
    pub drain_timed_out: bool,
    pub previous_ready: Option<bool>,
    pub abort_reason: Option<DrainAbortReason>,
    pub error: Option<(ErrorCode, &'static str)>,
}

pub struct HealthModule {
    registry: Arc<Registry>,
    metrics: Option<Arc<MetricsCollector>>,
}

impl std::fmt::Debug for HealthModule {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HealthModule").finish_non_exhaustive()
    }
}

impl HealthModule {
    #[must_use]
    pub fn new(
        registry: Arc<Registry>,
        metrics: Option<Arc<MetricsCollector>>,
        _toggle_state: Option<Arc<ToggleState>>,
    ) -> Self {
        Self { registry, metrics }
    }

    fn compute_health(
        &self,
        module_id: &str,
        healthy_threshold: f64,
    ) -> Result<Value, ModuleError> {
        if self.registry.get(module_id)?.is_none() {
            return Err(ModuleError::new(
                ErrorCode::ModuleNotFound,
                format!("Module '{module_id}' not found"),
            ));
        }
        let (total, errors) = self
            .metrics
            .as_ref()
            .map_or((0, 0), |m| m.get_call_counts(module_id));
        let avg_lat = self
            .metrics
            .as_ref()
            .map_or(0.0, |m| m.get_avg_latency_ms(module_id));
        #[allow(clippy::cast_precision_loss)]
        let error_rate = if total > 0 {
            errors as f64 / total as f64
        } else {
            0.0
        };
        let status = if total == 0 {
            "unknown"
        } else if error_rate >= ERROR_THRESHOLD {
            "error"
        } else if error_rate > 0.0 && error_rate >= healthy_threshold {
            "degraded"
        } else {
            "healthy"
        };
        Ok(json!({
            "module_id": module_id,
            "status": status,
            "error_rate": error_rate,
            "total_calls": total,
            "error_count": errors,
            "avg_latency_ms": avg_lat,
        }))
    }
}

const DEFAULT_HEALTHY_THRESHOLD: f64 = 0.01;
const ERROR_THRESHOLD: f64 = 0.10;

#[async_trait]
impl Module for HealthModule {
    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["module_id"],
            "additionalProperties": false,
            "properties": { "module_id": { "type": "string", "minLength": 1 } }
        })
    }

    fn output_schema(&self) -> Value {
        serde_json::from_str(include_str!(concat!(
            env!("APCORE_KIT_FIXTURE_ROOT"),
            "/schemas/sys-health-module.schema.json"
        )))
        .expect("valid embedded health schema")
    }

    fn description(&self) -> &'static str {
        "Inspect health metrics and error rate for a single registered module."
    }

    fn annotations(&self) -> ModuleAnnotations {
        ModuleAnnotations {
            readonly: true,
            idempotent: true,
            open_world: false,
            ..Default::default()
        }
    }

    async fn execute(&self, inputs: Value, _ctx: &Context<Value>) -> Result<Value, ModuleError> {
        let Some(mid) = inputs.get("module_id").and_then(Value::as_str) else {
            return Err(ModuleError::invalid_input(
                "module_id must be a non-empty string",
            ));
        };
        if mid.is_empty() {
            return Err(ModuleError::invalid_input(
                "module_id must be a non-empty string",
            ));
        }
        self.compute_health(mid, DEFAULT_HEALTHY_THRESHOLD)
    }
}

pub struct HealthSummaryModule {
    health: Arc<HealthModule>,
    registry: Arc<Registry>,
    project_name: String,
    project_version: Option<String>,
}

impl std::fmt::Debug for HealthSummaryModule {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HealthSummaryModule")
            .finish_non_exhaustive()
    }
}

impl HealthSummaryModule {
    #[must_use]
    pub fn new(health: Arc<HealthModule>, registry: Arc<Registry>) -> Self {
        Self {
            health,
            registry,
            project_name: "apcore".to_string(),
            project_version: None,
        }
    }

    #[must_use]
    pub fn with_project_version(mut self, version: Option<String>) -> Self {
        self.project_version = version;
        self
    }

    #[must_use]
    pub fn with_project_name(mut self, name: impl Into<String>) -> Self {
        let name = name.into();
        if !name.is_empty() {
            self.project_name = name;
        }
        self
    }
}

#[async_trait]
impl Module for HealthSummaryModule {
    fn input_schema(&self) -> Value {
        json!({ "type": "object", "additionalProperties": false, "properties": {
            "error_rate_threshold": { "type": "number", "minimum": 0, "maximum": 1 },
            "include_healthy": { "type": "boolean" },
        } })
    }

    fn output_schema(&self) -> Value {
        serde_json::from_str(include_str!(concat!(
            env!("APCORE_KIT_FIXTURE_ROOT"),
            "/schemas/sys-health-summary.schema.json"
        )))
        .expect("valid embedded health schema")
    }

    fn description(&self) -> &'static str {
        "Return aggregated health status across all registered modules."
    }

    fn annotations(&self) -> ModuleAnnotations {
        ModuleAnnotations {
            readonly: true,
            idempotent: true,
            open_world: false,
            ..Default::default()
        }
    }

    async fn execute(&self, inputs: Value, _ctx: &Context<Value>) -> Result<Value, ModuleError> {
        let mut ids = self.registry.list(None, None, None);
        ids.sort();
        let threshold = inputs["error_rate_threshold"]
            .as_f64()
            .unwrap_or(DEFAULT_HEALTHY_THRESHOLD);
        let include_healthy = inputs["include_healthy"].as_bool().unwrap_or(true);
        let (mut healthy, mut degraded, mut error, mut unknown) = (0usize, 0usize, 0usize, 0usize);
        let mut modules = Vec::with_capacity(ids.len());
        for mid in &ids {
            let info = self.health.compute_health(mid, threshold)?;
            match info.get("status").and_then(Value::as_str) {
                Some("unknown") => unknown += 1,
                Some("error") => error += 1,
                Some("degraded") => degraded += 1,
                _ => healthy += 1,
            }
            if include_healthy || info["status"] != "healthy" {
                modules.push(json!({
                    "module_id": mid, "status": info["status"], "error_rate": info["error_rate"]
                }));
            }
        }
        Ok(json!({
            "project": { "name": self.project_name, "version": self.project_version },
            "summary": {
                "total_modules": ids.len(), "healthy": healthy, "degraded": degraded,
                "error": error, "unknown": unknown
            },
            "modules": modules,
        }))
    }
}

fn check_module_visibility(
    authorizer: Option<&Arc<dyn Authorizer>>,
    module_id: &str,
    desc: &ModuleDescriptor,
    ctx: &Context<Value>,
) -> Option<&'static str> {
    let Some(auth) = authorizer else {
        return Some("allowed");
    };
    let decision = auth.check_visibility(module_id, desc, ctx).ok()?;
    if !decision.visible {
        return None;
    }
    match decision.access_hint.as_str() {
        "allowed" => Some("allowed"),
        "requires_approval" => Some("requires_approval"),
        "conditional" => Some("conditional"),
        _ => None,
    }
}

fn descriptor_to_value(desc: &ModuleDescriptor) -> Value {
    json!({
        "module_id": desc.module_id,
        "description": desc.description,
        "documentation": desc.documentation,
        "source_path": Value::Null,
        "input_schema": desc.input_schema,
        "output_schema": desc.output_schema,
        "annotations": desc.annotations,
        "tags": desc.tags,
        "dependencies": desc.dependencies,
        "metadata": if desc.metadata.is_empty() { Value::Null } else { json!(desc.metadata) },
    })
}

fn descriptor_json_visible(
    registry: &Registry,
    authorizer: Option<&Arc<dyn Authorizer>>,
    module_id: &str,
    ctx: &Context<Value>,
) -> Result<Value, ModuleError> {
    let (module, desc, _) = registry.resolve_slot_snapshot(module_id, None)?;
    if check_module_visibility(authorizer, module_id, &desc, ctx).is_none() {
        return Err(ModuleError::new(
            ErrorCode::ModuleNotFound,
            format!("Module '{module_id}' not found"),
        ));
    }
    let mut entry = descriptor_to_value(&desc);
    if let Some(governance) =
        ModuleAnnotations::governance_union(Some(&module.annotations()), desc.annotations.as_ref())
    {
        if entry["annotations"].is_null() {
            entry["annotations"] = json!({});
        }
        entry["annotations"]["requires_approval"] = json!(governance.requires_approval);
        entry["annotations"]["destructive"] = json!(governance.destructive);
    }
    Ok(entry)
}

#[derive(Debug)]
pub struct ManifestModule {
    registry: Arc<Registry>,
    authorizer: Option<Arc<dyn Authorizer>>,
}

impl ManifestModule {
    #[must_use]
    pub fn new(registry: Arc<Registry>) -> Self {
        Self {
            registry,
            authorizer: None,
        }
    }

    #[must_use]
    pub fn with_authorizer(mut self, authorizer: Option<Arc<dyn Authorizer>>) -> Self {
        self.authorizer = authorizer;
        self
    }
}

#[async_trait]
impl Module for ManifestModule {
    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["module_id"],
            "additionalProperties": false,
            "properties": { "module_id": { "type": "string", "minLength": 1 } }
        })
    }
    fn output_schema(&self) -> Value {
        json!({ "type": "object", "required": ["module_id", "description"] })
    }
    fn description(&self) -> &'static str {
        "Return manifest descriptor metadata for a single module."
    }
    fn annotations(&self) -> ModuleAnnotations {
        ModuleAnnotations {
            readonly: true,
            idempotent: true,
            open_world: false,
            ..Default::default()
        }
    }
    async fn execute(&self, inputs: Value, ctx: &Context<Value>) -> Result<Value, ModuleError> {
        let Some(mid) = inputs.get("module_id").and_then(Value::as_str) else {
            return Err(ModuleError::invalid_input(
                "module_id must be a non-empty string",
            ));
        };
        descriptor_json_visible(&self.registry, self.authorizer.as_ref(), mid, ctx)
    }
}

#[derive(Debug)]
pub struct ManifestFullModule {
    registry: Arc<Registry>,
    authorizer: Option<Arc<dyn Authorizer>>,
    project_name: String,
}

impl ManifestFullModule {
    #[must_use]
    pub fn new(registry: Arc<Registry>) -> Self {
        Self {
            registry,
            authorizer: None,
            project_name: "apcore".to_string(),
        }
    }

    #[must_use]
    pub fn with_authorizer(mut self, authorizer: Option<Arc<dyn Authorizer>>) -> Self {
        self.authorizer = authorizer;
        self
    }

    #[must_use]
    pub fn with_project_name(mut self, name: impl Into<String>) -> Self {
        let n = name.into();
        if !n.is_empty() {
            self.project_name = n;
        }
        self
    }
}

#[async_trait]
impl Module for ManifestFullModule {
    fn input_schema(&self) -> Value {
        json!({ "type": "object", "additionalProperties": false, "properties": {
            "prefix": { "type": ["string", "null"] },
            "tags": { "type": ["array", "null"], "items": { "type": "string" } },
            "include_schemas": { "type": "boolean" },
            "include_source_paths": { "type": "boolean" },
        } })
    }
    fn output_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["project_name", "module_count", "modules"],
            "additionalProperties": false,
            "properties": {
                "project_name": { "type": "string" },
                "module_count": { "type": "integer" },
                "modules": { "type": "array", "items": { "type": "object" } }
            }
        })
    }
    fn description(&self) -> &'static str {
        "Return descriptors for all registered modules visible to the caller."
    }
    fn annotations(&self) -> ModuleAnnotations {
        ModuleAnnotations {
            readonly: true,
            idempotent: true,
            open_world: false,
            ..Default::default()
        }
    }
    async fn execute(&self, inputs: Value, ctx: &Context<Value>) -> Result<Value, ModuleError> {
        let tags = inputs["tags"]
            .as_array()
            .map(|values| values.iter().filter_map(Value::as_str).collect::<Vec<_>>());
        let mut ids = self
            .registry
            .list(tags.as_deref(), inputs["prefix"].as_str(), None);
        ids.sort();
        let mut modules = Vec::with_capacity(ids.len());
        for mid in &ids {
            if let Ok(mut entry) =
                descriptor_json_visible(&self.registry, self.authorizer.as_ref(), mid, ctx)
            {
                if inputs["include_schemas"] == false {
                    entry["input_schema"] = Value::Null;
                    entry["output_schema"] = Value::Null;
                }
                if inputs["include_source_paths"] == false {
                    entry["source_path"] = Value::Null;
                }
                modules.push(entry);
            }
        }
        Ok(json!({
            "project_name": self.project_name,
            "module_count": modules.len(),
            "modules": modules,
        }))
    }
}

#[derive(Debug)]
pub struct ManifestSearchModule {
    registry: Arc<Registry>,
    authorizer: Option<Arc<dyn Authorizer>>,
}

impl ManifestSearchModule {
    #[must_use]
    pub fn new(registry: Arc<Registry>) -> Self {
        Self {
            registry,
            authorizer: None,
        }
    }

    #[must_use]
    pub fn with_authorizer(mut self, authorizer: Option<Arc<dyn Authorizer>>) -> Self {
        self.authorizer = authorizer;
        self
    }
}

#[async_trait]
impl Module for ManifestSearchModule {
    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "query": { "type": "string" },
                "tag": { "type": "string" },
                "prefix": { "type": "string" }
            }
        })
    }
    fn output_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["items", "next_cursor"],
            "additionalProperties": false,
            "properties": {
                "items": { "type": "array", "items": { "type": "object" } },
                "next_cursor": { "type": ["string", "null"] }
            }
        })
    }
    fn description(&self) -> &'static str {
        "Search registered modules visible to the caller by query, tag, or prefix."
    }
    fn annotations(&self) -> ModuleAnnotations {
        ModuleAnnotations {
            readonly: true,
            idempotent: true,
            open_world: false,
            ..Default::default()
        }
    }
    async fn execute(&self, inputs: Value, ctx: &Context<Value>) -> Result<Value, ModuleError> {
        let query = inputs
            .get("query")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_lowercase();
        let tag = inputs.get("tag").and_then(Value::as_str).unwrap_or("");
        let prefix = inputs.get("prefix").and_then(Value::as_str).unwrap_or("");

        let mut ids = self.registry.list(None, None, None);
        ids.sort();
        let mut items = Vec::new();
        for mid in &ids {
            if !prefix.is_empty() && !mid.starts_with(prefix) {
                continue;
            }
            let Ok(Some(desc)) = self.registry.get_definition(mid) else {
                continue;
            };
            let Some(access_hint) =
                check_module_visibility(self.authorizer.as_ref(), mid, &desc, ctx)
            else {
                continue;
            };
            if access_hint == "conditional" {
                continue;
            }
            if !tag.is_empty() && !desc.tags.iter().any(|t| t == tag) {
                continue;
            }
            if !query.is_empty() {
                let hay = format!("{mid} {}", desc.description).to_lowercase();
                if !hay.contains(&query) {
                    continue;
                }
            }
            let readonly = desc.annotations.as_ref().is_some_and(|a| a.readonly);
            items.push(json!({
                "module_id": desc.module_id,
                "version": desc.version,
                "description": desc.description,
                "tags": desc.tags,
                "readonly": readonly,
                "access_hint": access_hint,
            }));
        }
        Ok(json!({ "items": items, "next_cursor": Value::Null }))
    }
}

const ALLOWED_RELOAD_KEYS: &[&str] = &[
    "module_id",
    "path_filter",
    "reason",
    "timeout_ms",
    "lifecycle",
];
const RELOAD_MODULE_ID: &str = "system.control.reload_module";

#[derive(Clone)]
pub struct ReloadModule {
    registry: Arc<Registry>,
    reloader: Option<Arc<dyn OpsReloadHandler>>,
    audit_store: Option<Arc<dyn AuditStore>>,
    event_cb: Option<OpsEventCallback>,
}

impl std::fmt::Debug for ReloadModule {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReloadModule").finish_non_exhaustive()
    }
}

impl ReloadModule {
    #[must_use]
    pub fn new(
        registry: Arc<Registry>,
        reloader: Option<Arc<dyn OpsReloadHandler>>,
        audit_store: Option<Arc<dyn AuditStore>>,
        event_cb: Option<OpsEventCallback>,
    ) -> Self {
        Self {
            registry,
            reloader,
            audit_store,
            event_cb,
        }
    }

    fn reject_self_reload(&self, target: &str) -> Result<(), ModuleError> {
        if target == RELOAD_MODULE_ID && self.registry.get(target)?.is_some() {
            return Err(ModuleError::new(
                ErrorCode::ReloadFailed,
                "The reload control module cannot reload itself",
            ));
        }
        Ok(())
    }
}

#[async_trait]
impl Module for ReloadModule {
    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "module_id": { "type": "string", "minLength": 1 },
                "path_filter": { "type": "string", "minLength": 1 },
                "reason": { "type": "string" },
                "timeout_ms": { "type": "integer", "minimum": 0 },
                "lifecycle": { "type": "object", "additionalProperties": false, "properties": {
                    "drain_timeout_ms": { "type": "integer", "minimum": 0, "maximum": i32::MAX },
                    "on_drain_timeout": { "enum": ["abort_reload", "continue_waiting"] }
                } }
            }
        })
    }
    fn output_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["success", "module_id"],
            "additionalProperties": false,
            "properties": {
                "success": { "type": "boolean" },
                "module_id": { "type": ["string", "null"] },
                "previous_version": { "type": "string" },
                "new_version": { "type": "string" },
                "reload_duration_ms": { "type": "number" },
                "reloaded_modules": { "type": "array", "items": { "type": "string" } },
                "lifecycle_report": { "type": "object" }
            }
        })
    }
    fn description(&self) -> &'static str {
        "Reload one module or modules matching a glob path_filter."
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
        let Some(obj) = inputs.as_object() else {
            return Err(ModuleError::invalid_input("reload input must be an object"));
        };
        let mut unknown: Vec<&str> = obj
            .keys()
            .map(String::as_str)
            .filter(|k| !ALLOWED_RELOAD_KEYS.contains(k))
            .collect();
        if !unknown.is_empty() {
            unknown.sort_unstable();
            return Err(ModuleError::new(
                ErrorCode::SchemaValidationError,
                format!("Unknown reload input field(s): {unknown:?}"),
            ));
        }

        let module_id = obj.get("module_id");
        let path_filter = obj.get("path_filter");
        let reason = obj.get("reason").and_then(Value::as_str).unwrap_or("");
        let timeout_ms = obj.get("timeout_ms").and_then(Value::as_i64);
        let lifecycle = obj
            .get("lifecycle")
            .map(|value| {
                let options = value.as_object().ok_or_else(|| {
                    ModuleError::invalid_input("Invalid lifecycle reload options")
                })?;
                if options
                    .keys()
                    .any(|key| key != "drain_timeout_ms" && key != "on_drain_timeout")
                {
                    return Err(ModuleError::invalid_input(
                        "Invalid lifecycle reload options",
                    ));
                }
                let timeout = options
                    .get("drain_timeout_ms")
                    .map_or(Some(5_000), Value::as_i64);
                let policy = options
                    .get("on_drain_timeout")
                    .map_or(Some("abort_reload"), Value::as_str);
                let Some(timeout) = timeout.filter(|ms| (0..=i64::from(i32::MAX)).contains(ms))
                else {
                    return Err(ModuleError::invalid_input(
                        "Invalid lifecycle reload options",
                    ));
                };
                let continue_waiting = match policy {
                    Some("abort_reload") => false,
                    Some("continue_waiting") => true,
                    _ => {
                        return Err(ModuleError::invalid_input(
                            "Invalid lifecycle reload options",
                        ))
                    }
                };
                if timeout_ms.is_some() {
                    return Err(ModuleError::invalid_input(
                        "timeout_ms and lifecycle are mutually exclusive",
                    ));
                }
                Ok(OpsLifecycleReloadOptions {
                    timeout_ms: timeout,
                    continue_waiting,
                    operation_id: format!("rld-{}", uuid::Uuid::new_v4().simple()),
                })
            })
            .transpose()?;

        if module_id.is_some() && path_filter.is_some() {
            return Err(ModuleError::new(
                ErrorCode::ModuleReloadConflict,
                "module_id and path_filter are mutually exclusive",
            ));
        }
        if module_id.is_none() && path_filter.is_none() {
            return Err(ModuleError::invalid_input(
                "Either module_id or path_filter must be provided",
            ));
        }

        let (targets, mut correlation_id) = if let Some(mid_val) = module_id {
            let Some(mid) = mid_val.as_str() else {
                return Err(ModuleError::invalid_input(
                    "module_id must be a non-empty string",
                ));
            };
            if mid.is_empty() {
                return Err(ModuleError::invalid_input(
                    "module_id must be a non-empty string",
                ));
            }
            self.reject_self_reload(mid)?;
            if mid.starts_with("system.") {
                return Err(ModuleError::invalid_input(format!(
                    "System module '{mid}' cannot be reloaded via reload_module"
                )));
            }
            if self.registry.get(mid)?.is_none() {
                return Err(ModuleError::new(
                    ErrorCode::ModuleNotFound,
                    format!("Module '{mid}' not found"),
                ));
            }
            (vec![mid.to_string()], String::new())
        } else {
            let Some(pat) = path_filter.and_then(Value::as_str) else {
                return Err(ModuleError::invalid_input(
                    "path_filter must be a non-empty string",
                ));
            };
            if pat.is_empty() {
                return Err(ModuleError::invalid_input(
                    "path_filter must be a non-empty string",
                ));
            }
            if match_glob_a25(pat, RELOAD_MODULE_ID) {
                self.reject_self_reload(RELOAD_MODULE_ID)?;
            }
            let mut matched: Vec<String> = self
                .registry
                .list(None, None, None)
                .into_iter()
                .filter(|mid| !mid.starts_with("system.") && match_glob_a25(pat, mid))
                .collect();
            matched.sort();
            let cid = if matched.is_empty() {
                String::new()
            } else {
                format!("rld-{}", &uuid::Uuid::new_v4().simple().to_string()[..12])
            };
            (matched, cid)
        };

        if self.reloader.is_none() && (lifecycle.is_none() || !targets.is_empty()) {
            return Err(ModuleError::new(
                ErrorCode::ReloadFailed,
                "No reloader is configured for system.control.reload_module",
            ));
        }
        if let Some(lifecycle) = lifecycle.as_ref() {
            correlation_id.clone_from(&lifecycle.operation_id);
        }

        let managed = lifecycle.is_some();
        let owner = self.clone();
        let ctx = ctx.clone();
        let module_id = module_id.and_then(Value::as_str).map(str::to_owned);
        let path_filter = path_filter.and_then(Value::as_str).map(str::to_owned);
        let reason = reason.to_owned();
        let operation = async move {
            let started = Instant::now();
            let target_count = targets.len();
            let mut reloaded = Vec::new();
            let mut rows = Vec::new();
            let mut version_slot = None;
            for target in targets {
                let rel = owner
                    .reloader
                    .as_ref()
                    .expect("selected modules require a reloader");
                if let Some(options) = &lifecycle {
                    let outcome = match rel.reload_lifecycle(&target, options).await {
                        Ok(result) => result,
                        Err(error) => {
                            rows.push(json!({ "module_id": target, "phase": "done",
                            "outcome": if error.code == ErrorCode::ModuleNotFound { "absent" } else { "failed" },
                            "error": { "code": error.code, "phase": "pending" },
                        }));
                            continue;
                        }
                    };
                    let mut row = json!({ "module_id": target, "phase": "done",
                        "outcome": if outcome.reloaded { "reloaded" } else { "failed" },
                        "drain_timed_out": outcome.drain_timed_out,
                    });
                    let ready = outcome.previous_ready.unwrap_or(false);
                    if let Some(reason) = outcome.abort_reason {
                        row["abort_reason"] = json!(reason);
                        row["outcome"] = json!(if ready {
                            "retained_ready"
                        } else {
                            "retained_unavailable"
                        });
                    } else if !outcome.reloaded {
                        row["compensation"] = json!(if ready { "restored" } else { "failed" });
                    }
                    if let Some((code, phase)) = outcome.error {
                        row["error"] = json!({ "code": code, "phase": phase });
                    }
                    rows.push(row);
                    if !outcome.reloaded {
                        continue;
                    }
                    version_slot = outcome.version_slot;
                } else {
                    version_slot =
                        rel.reload_with_version(&target, timeout_ms)
                            .await
                            .map_err(|err| {
                                ModuleError::new(
                                    ErrorCode::ReloadFailed,
                                    format!("Reload aborted for module '{target}': {err}"),
                                )
                            })?;
                }
                reloaded.push(target.clone());

                if let Some(store) = &owner.audit_store {
                    store.append(AuditEntry {
                        timestamp: Utc::now().to_rfc3339(),
                        action: "reload_module".to_string(),
                        target_module_id: target.clone(),
                        actor_id: extract_actor_id(Some(&ctx)),
                        actor_type: ctx.identity.as_ref().map_or_else(
                            || "unknown".to_string(),
                            |i| i.identity_type().to_string(),
                        ),
                        trace_id: ctx.trace_id.clone(),
                        change: json!({
                            "reason": reason,
                            "path_filter": path_filter,
                        }),
                        correlation_id: correlation_id.clone(),
                    });
                }

                if let Some(cb) = &owner.event_cb {
                    let mut payload = audit_payload_extras(Some(&ctx));
                    payload.insert("module_id".into(), json!(target));
                    payload.insert("reason".into(), json!(reason));
                    if !correlation_id.is_empty() {
                        payload.insert("correlation_id".into(), json!(correlation_id));
                    }
                    if let Some(lifecycle) = lifecycle.as_ref() {
                        payload.insert("operation_id".into(), json!(lifecycle.operation_id));
                    }
                    cb(
                        "apcore.module.reloaded",
                        Some(&target),
                        Value::Object(payload),
                    );
                }
            }

            let duration_ms = started.elapsed().as_secs_f64() * 1000.0;
            let success = reloaded.len() == target_count;
            let mut result = json!({
                "success": success,
                "module_id": module_id,
                "reload_duration_ms": duration_ms,
            });
            if module_id.is_none() {
                result["reloaded_modules"] = json!(reloaded);
            } else if let Some(version_slot) = version_slot {
                result["previous_version"] = json!(version_slot);
                result["new_version"] = json!(version_slot);
            }
            if let Some(lifecycle) = lifecycle {
                result["lifecycle_report"] = json!({ "operation_id": lifecycle.operation_id,
                    "kind": "reload", "modules": rows, "event_flush": "not_applicable",
                    "status": if success { "completed" } else { "failed" },
                });
            }
            Ok(result)
        };
        if managed {
            // Retain ownership of the batch when its caller stops waiting.
            tokio::spawn(operation).await.map_err(|_| {
                ModuleError::new(
                    ErrorCode::GeneralInternalError,
                    "Managed reload operation failed",
                )
            })?
        } else {
            operation.await
        }
    }
}

#[derive(Default)]
pub struct RegisterSysModulesOptions {
    pub initial_config: HashMap<String, Value>,
    pub project_name: Option<String>,
    pub sensitive_keys: Vec<String>,
    pub toggle_state: Option<Arc<ToggleState>>,
    pub metrics_collector: Option<Arc<MetricsCollector>>,
    pub usage_collector: Option<Arc<UsageCollector>>,
    pub reloader: Option<Arc<dyn OpsReloadHandler>>,
    pub authorizer: Option<Arc<dyn Authorizer>>,
    pub audit_store: Option<Arc<dyn AuditStore>>,
    pub event_cb: Option<OpsEventCallback>,
    pub settings_cb: Option<crate::ops::update_config::SettingsUpdateCallback>,
    pub include_control: Option<bool>,
    pub fail_on_error: bool,
}

/// Register all `apcore_kit::ops` system modules into `registry` via Core's `register_internal`.
pub fn register_sys_modules(
    registry: &Arc<Registry>,
    options: RegisterSysModulesOptions,
) -> Result<Vec<String>, ModuleError> {
    let state = options
        .toggle_state
        .unwrap_or_else(|| Arc::new(ToggleState::new()));
    let project_name = options
        .project_name
        .or_else(|| {
            options
                .initial_config
                .get("project.name")
                .and_then(Value::as_str)
                .map(ToString::to_string)
        })
        .unwrap_or_else(|| "apcore".to_string());
    let project_version = options
        .initial_config
        .get("project.version")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let health_for_summary = Arc::new(HealthModule::new(
        Arc::clone(registry),
        options.metrics_collector.clone(),
        Some(Arc::clone(&state)),
    ));

    let usage_collector = options
        .usage_collector
        .unwrap_or_else(|| Arc::new(UsageCollector::new()));
    let mut entries: Vec<(&str, Box<dyn Module>)> = vec![
        (
            "system.health.module",
            Box::new(HealthModule::new(
                Arc::clone(registry),
                options.metrics_collector,
                Some(Arc::clone(&state)),
            )),
        ),
        (
            "system.health.summary",
            Box::new(
                HealthSummaryModule::new(health_for_summary, Arc::clone(registry))
                    .with_project_name(project_name.clone())
                    .with_project_version(project_version),
            ),
        ),
        (
            "system.manifest.module",
            Box::new(
                ManifestModule::new(Arc::clone(registry))
                    .with_authorizer(options.authorizer.clone()),
            ),
        ),
        (
            "system.manifest.full",
            Box::new(
                ManifestFullModule::new(Arc::clone(registry))
                    .with_authorizer(options.authorizer.clone())
                    .with_project_name(project_name),
            ),
        ),
        (
            "system.manifest.search",
            Box::new(
                ManifestSearchModule::new(Arc::clone(registry)).with_authorizer(options.authorizer),
            ),
        ),
        (
            "system.usage.module",
            Box::new(UsageModule::new(
                Arc::clone(registry),
                (*usage_collector).clone(),
            )),
        ),
        (
            "system.usage.summary",
            Box::new(UsageSummaryModule::new((*usage_collector).clone())),
        ),
    ];

    let mut sensitive_keys = options.sensitive_keys;
    for path in [
        "obs.redaction.sensitive_keys",
        "observability.redaction.sensitive_keys",
        "redaction.sensitive_keys",
        "logging.sensitive_keys",
    ] {
        if let Some(arr) = options.initial_config.get(path).and_then(Value::as_array) {
            for item in arr {
                if let Some(s) = item.as_str().filter(|s| !s.trim().is_empty()) {
                    sensitive_keys.push(s.to_string());
                }
            }
        }
    }

    if options.include_control.unwrap_or(true) {
        entries.push((
            "system.control.toggle_feature",
            Box::new(ToggleFeatureModule::new(
                Arc::clone(registry),
                state,
                options.audit_store.clone(),
                options.event_cb.clone(),
            )),
        ));
        entries.push((
            "system.control.update_config",
            Box::new({
                let module = UpdateConfigModule::new(
                    options.initial_config,
                    options.audit_store.clone(),
                    options.event_cb.clone(),
                )
                .with_sensitive_keys(sensitive_keys);
                match options.settings_cb.clone() {
                    Some(callback) => module.with_settings_callback(callback),
                    None => module,
                }
            }),
        ));
        entries.push((
            RELOAD_MODULE_ID,
            Box::new(ReloadModule::new(
                Arc::clone(registry),
                options.reloader,
                options.audit_store,
                options.event_cb,
            )),
        ));
    }

    let mut registered = Vec::with_capacity(entries.len());
    for (id, module) in entries {
        let desc = descriptor_for(id, module.as_ref());
        match registry.register_internal(id, module, desc) {
            Ok(()) => registered.push(id.to_string()),
            Err(error) if options.fail_on_error => {
                return Err(system_module_registration_error(id, &error)?);
            }
            Err(error) => {
                tracing::error!(module_id = id, %error, "Failed to register system module")
            }
        }
    }
    Ok(registered)
}

pub use register_sys_modules as register_ops_modules;
