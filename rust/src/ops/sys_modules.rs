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

use apcore::authorizer::Authorizer;
use apcore::context::Context;
use apcore::errors::{ErrorCode, ModuleError};
use apcore::module::{Module, ModuleAnnotations};
use apcore::perception::UsageCollector;
use apcore::registry::{ModuleDescriptor, Registry};

use crate::ops::audit::{AuditEntry, AuditStore};
use crate::ops::identity::{audit_payload_extras, extract_caller_id};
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
}

pub struct HealthModule {
    registry: Arc<Registry>,
    metrics: Option<Arc<MetricsCollector>>,
    toggle_state: Option<Arc<ToggleState>>,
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
        toggle_state: Option<Arc<ToggleState>>,
    ) -> Self {
        Self {
            registry,
            metrics,
            toggle_state,
        }
    }

    fn compute_health(&self, module_id: &str) -> Result<Value, ModuleError> {
        if self.registry.get(module_id)?.is_none() {
            return Err(ModuleError::new(
                ErrorCode::ModuleNotFound,
                format!("Module '{module_id}' not found"),
            ));
        }
        let disabled = self
            .toggle_state
            .as_ref()
            .is_some_and(|s| s.is_disabled(module_id));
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
        let status = if disabled {
            "disabled"
        } else if error_rate >= 0.5 {
            "error"
        } else if error_rate > 0.0 {
            "degraded"
        } else {
            "healthy"
        };
        Ok(json!({
            "module_id": module_id,
            "status": status,
            "error_rate": error_rate,
            "total_calls": total,
            "error_calls": errors,
            "avg_latency_ms": avg_lat,
        }))
    }
}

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
        json!({
            "type": "object",
            "required": ["module_id", "status", "error_rate", "total_calls", "error_calls"]
        })
    }

    fn description(&self) -> &'static str {
        "Inspect health metrics and error rate for a single registered module."
    }

    fn annotations(&self) -> ModuleAnnotations {
        ModuleAnnotations {
            readonly: true,
            idempotent: true,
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
        self.compute_health(mid)
    }
}

pub struct HealthSummaryModule {
    health: Arc<HealthModule>,
    registry: Arc<Registry>,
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
        Self { health, registry }
    }
}

#[async_trait]
impl Module for HealthSummaryModule {
    fn input_schema(&self) -> Value {
        json!({ "type": "object", "additionalProperties": false, "properties": {} })
    }

    fn output_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["overall_status", "total_modules", "healthy", "degraded", "error", "disabled", "modules"]
        })
    }

    fn description(&self) -> &'static str {
        "Return aggregated health status across all registered modules."
    }

    fn annotations(&self) -> ModuleAnnotations {
        ModuleAnnotations {
            readonly: true,
            idempotent: true,
            ..Default::default()
        }
    }

    async fn execute(&self, _inputs: Value, _ctx: &Context<Value>) -> Result<Value, ModuleError> {
        let mut ids = self.registry.list(None, None, None);
        ids.sort();
        let (mut healthy, mut degraded, mut error, mut disabled) = (0usize, 0usize, 0usize, 0usize);
        let mut modules = Vec::with_capacity(ids.len());
        for mid in &ids {
            let info = self.health.compute_health(mid)?;
            match info.get("status").and_then(Value::as_str) {
                Some("disabled") => disabled += 1,
                Some("error") => error += 1,
                Some("degraded") => degraded += 1,
                _ => healthy += 1,
            }
            modules.push(info);
        }
        let overall = if error > 0 {
            "error"
        } else if degraded > 0 {
            "degraded"
        } else {
            "healthy"
        };
        Ok(json!({
            "overall_status": overall,
            "total_modules": ids.len(),
            "healthy": healthy,
            "degraded": degraded,
            "error": error,
            "disabled": disabled,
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
    let Some(desc) = registry.get_definition(module_id)? else {
        return Err(ModuleError::new(
            ErrorCode::ModuleNotFound,
            format!("Module '{module_id}' not found"),
        ));
    };
    if check_module_visibility(authorizer, module_id, &desc, ctx).is_none() {
        return Err(ModuleError::new(
            ErrorCode::ModuleNotFound,
            format!("Module '{module_id}' not found"),
        ));
    }
    Ok(descriptor_to_value(&desc))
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
        json!({ "type": "object", "additionalProperties": false, "properties": {} })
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
    async fn execute(&self, _inputs: Value, ctx: &Context<Value>) -> Result<Value, ModuleError> {
        let mut ids = self.registry.list(None, None, None);
        ids.sort();
        let mut modules = Vec::with_capacity(ids.len());
        for mid in &ids {
            if let Ok(d) =
                descriptor_json_visible(&self.registry, self.authorizer.as_ref(), mid, ctx)
            {
                modules.push(d);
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

pub struct UsageModule {
    registry: Arc<Registry>,
    usage: Option<Arc<UsageCollector>>,
}

impl std::fmt::Debug for UsageModule {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UsageModule").finish_non_exhaustive()
    }
}

impl UsageModule {
    #[must_use]
    pub fn new(registry: Arc<Registry>, usage: Option<Arc<UsageCollector>>) -> Self {
        Self { registry, usage }
    }
}

#[async_trait]
impl Module for UsageModule {
    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["module_id"],
            "additionalProperties": false,
            "properties": {
                "module_id": { "type": "string", "minLength": 1 },
                "period": { "type": "string" }
            }
        })
    }
    fn output_schema(&self) -> Value {
        json!({ "type": "object", "required": ["module_id", "call_count", "error_count"] })
    }
    fn description(&self) -> &'static str {
        "Return usage summary for a single module."
    }
    fn annotations(&self) -> ModuleAnnotations {
        ModuleAnnotations {
            readonly: true,
            idempotent: true,
            ..Default::default()
        }
    }
    async fn execute(&self, inputs: Value, _ctx: &Context<Value>) -> Result<Value, ModuleError> {
        let Some(mid) = inputs.get("module_id").and_then(Value::as_str) else {
            return Err(ModuleError::invalid_input(
                "module_id must be a non-empty string",
            ));
        };
        if self.registry.get(mid)?.is_none() {
            return Err(ModuleError::new(
                ErrorCode::ModuleNotFound,
                format!("Module '{mid}' not found"),
            ));
        }
        if let Some(u) = &self.usage {
            let s = u.get_stats(mid);
            return Ok(json!({
                "module_id": mid,
                "call_count": s.call_count,
                "error_count": s.error_count,
                "avg_latency_ms": s.avg_duration_ms,
            }));
        }
        Ok(json!({
            "module_id": mid,
            "call_count": 0,
            "error_count": 0,
            "avg_latency_ms": 0.0,
        }))
    }
}

pub struct UsageSummaryModule {
    registry: Arc<Registry>,
    usage: Option<Arc<UsageCollector>>,
}

impl std::fmt::Debug for UsageSummaryModule {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UsageSummaryModule").finish_non_exhaustive()
    }
}

impl UsageSummaryModule {
    #[must_use]
    pub fn new(registry: Arc<Registry>, usage: Option<Arc<UsageCollector>>) -> Self {
        Self { registry, usage }
    }
}

#[async_trait]
impl Module for UsageSummaryModule {
    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "additionalProperties": false,
            "properties": { "period": { "type": "string" } }
        })
    }
    fn output_schema(&self) -> Value {
        json!({ "type": "object", "required": ["total_calls", "total_errors", "modules"] })
    }
    fn description(&self) -> &'static str {
        "Return aggregated usage statistics across all modules."
    }
    fn annotations(&self) -> ModuleAnnotations {
        ModuleAnnotations {
            readonly: true,
            idempotent: true,
            ..Default::default()
        }
    }
    async fn execute(&self, _inputs: Value, ctx: &Context<Value>) -> Result<Value, ModuleError> {
        let single = UsageModule::new(Arc::clone(&self.registry), self.usage.clone());
        let mut ids = self.registry.list(None, None, None);
        ids.sort();
        let mut total_calls = 0u64;
        let mut total_errors = 0u64;
        let mut modules = Vec::with_capacity(ids.len());
        for mid in &ids {
            let info = single.execute(json!({ "module_id": mid }), ctx).await?;
            total_calls += info.get("call_count").and_then(Value::as_u64).unwrap_or(0);
            total_errors += info.get("error_count").and_then(Value::as_u64).unwrap_or(0);
            modules.push(info);
        }
        Ok(json!({
            "total_calls": total_calls,
            "total_errors": total_errors,
            "modules": modules,
        }))
    }
}

const ALLOWED_RELOAD_KEYS: &[&str] = &["module_id", "path_filter", "reason", "timeout_ms"];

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
                "timeout_ms": { "type": "integer", "minimum": 0 }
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
                "reload_duration_ms": { "type": "number" },
                "reloaded_modules": { "type": "array", "items": { "type": "string" } }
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

        let (targets, correlation_id) = if let Some(mid_val) = module_id {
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

        let Some(rel) = &self.reloader else {
            return Err(ModuleError::new(
                ErrorCode::ReloadFailed,
                "No reloader is configured for system.control.reload_module",
            ));
        };

        let started = Instant::now();
        let mut reloaded = Vec::new();
        for target in targets {
            if let Err(err) = rel.reload(&target, timeout_ms).await {
                return Err(ModuleError::new(
                    ErrorCode::ReloadFailed,
                    format!("Reload aborted for module '{target}': {err}"),
                ));
            }
            reloaded.push(target.clone());

            if let Some(store) = &self.audit_store {
                store.append(AuditEntry {
                    timestamp: Utc::now().to_rfc3339(),
                    action: "reload_module".to_string(),
                    target_module_id: target.clone(),
                    actor_id: extract_caller_id(Some(ctx)),
                    actor_type: ctx
                        .identity
                        .as_ref()
                        .map_or_else(|| "unknown".to_string(), |i| i.identity_type().to_string()),
                    trace_id: ctx.trace_id.clone(),
                    change: json!({
                        "reason": reason,
                        "path_filter": path_filter.and_then(Value::as_str),
                    }),
                    correlation_id: correlation_id.clone(),
                });
            }

            if let Some(cb) = &self.event_cb {
                let mut payload = audit_payload_extras(Some(ctx));
                payload.insert("module_id".into(), json!(target));
                payload.insert("reason".into(), json!(reason));
                if !correlation_id.is_empty() {
                    payload.insert("correlation_id".into(), json!(correlation_id));
                }
                cb(
                    "apcore.module.reloaded",
                    Some(&target),
                    Value::Object(payload),
                );
            }
        }

        let duration_ms = started.elapsed().as_secs_f64() * 1000.0;
        if let Some(mid) = module_id.and_then(Value::as_str) {
            return Ok(json!({
                "success": true,
                "module_id": mid,
                "reload_duration_ms": duration_ms,
            }));
        }
        Ok(json!({
            "success": true,
            "module_id": Value::Null,
            "reloaded_modules": reloaded,
            "reload_duration_ms": duration_ms,
        }))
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
    let health_for_summary = Arc::new(HealthModule::new(
        Arc::clone(registry),
        options.metrics_collector.clone(),
        Some(Arc::clone(&state)),
    ));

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
            Box::new(HealthSummaryModule::new(
                health_for_summary,
                Arc::clone(registry),
            )),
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
                options.usage_collector.clone(),
            )),
        ),
        (
            "system.usage.summary",
            Box::new(UsageSummaryModule::new(
                Arc::clone(registry),
                options.usage_collector,
            )),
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
            "system.control.reload_module",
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
        registry.register_internal(id, module, desc).map_err(|e| {
            ModuleError::new(
                ErrorCode::SysModuleRegistrationFailed,
                format!("System module '{id}' failed to register: {e}"),
            )
        })?;
        registered.push(id.to_string());
    }
    Ok(registered)
}

pub use register_sys_modules as register_ops_modules;
