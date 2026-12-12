//! APCore Kit `ops` layer: pure in-memory system modules, metrics/Prometheus
//! renderer, structured `ContextLogger`, and `UsageExporter`.
//!
//! Depends strictly on `apcore` (Core) — zero `toolkit`, `prometheus-server`,
//! `packs`, `app`, or caller surface imports, and zero disk overrides.

#![allow(clippy::result_large_err)]

pub mod audit;
pub mod errors;
pub mod identity;
mod jsonl_audit_sink;
pub mod logging;
pub mod metrics;
#[cfg(feature = "runtime")]
pub mod platform_notify;
pub mod sys_modules;
pub mod toggle;
pub mod update_config;
pub mod usage;
pub mod usage_exporter;
pub mod usage_modules;

pub use audit::{AuditEntry, AuditStore, InMemoryAuditStore};
pub use errors::{register_ops_error_codes, OPS_ERROR_CODES};
pub use identity::{audit_payload_extras, extract_caller_id, extract_identity_dict};
pub use jsonl_audit_sink::JsonlAuditSink;
pub use logging::{
    ContextLogger, LogFormat, ObsLoggingMiddleware, RedactionConfig, DEFAULT_SENSITIVE_KEYS,
    PROTECTED_LOG_FIELDS,
};
pub use metrics::{render_prometheus_metrics, MetricsCollector, MetricsMiddleware};
pub use sys_modules::{
    register_ops_modules, register_sys_modules, HealthModule, HealthSummaryModule,
    ManifestFullModule, ManifestModule, ManifestSearchModule, OpsLifecycleReloadOptions,
    OpsLifecycleReloadResult, OpsReloadHandler, RegisterSysModulesOptions, ReloadModule,
};
pub use toggle::{
    check_module_disabled, is_module_disabled, OpsEventCallback, ToggleFeatureModule, ToggleState,
};
pub use update_config::{
    is_restricted_config_key, SettingsUpdateCallback, UpdateConfigModule,
    RESTRICTED_CONFIG_PREFIXES,
};
pub use usage::{UsageCollector, UsageMiddleware, UsageStats};
pub use usage_exporter::{
    ModuleIdsProvider, NoopUsageExporter, PeriodicUsageExporter, UsageExporter,
};
pub use usage_modules::{UsageModule, UsageSummaryModule};
