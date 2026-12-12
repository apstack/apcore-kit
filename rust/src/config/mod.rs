//! APCore Kit `config` layer: Config Bus, Official ACL Authorizer, typed `mcp.pipeline`
//! compiler, and host-supplied `MiddlewareFactoryRegistry`.
//!
//! Depends strictly on `apcore` (Core) — zero `runtime`, `ops`, `toolkit`, `packs`,
//! `app`, or caller surface imports.

#![allow(clippy::result_large_err)]

pub mod acl;
pub mod acl_handlers;
mod acl_types;
#[allow(clippy::module_inception)]
pub mod config;
pub mod errors;
pub(crate) mod executor_settings;
pub mod middleware_registry;
pub mod pipeline;
mod redaction;
mod schemas;

pub use acl::{
    ACLAuthorizer, ACLDecision, ACLEffect, ACLRule, ApprovalRequirement,
    AuditEntry, AuditLogger, GovernanceProjection, ACL, AUDIT_EVENT_NAME, EXTERNAL_CALLER,
};
pub use config::{Config, EnvStyle, NamespaceRegistration};
pub use errors::{register_config_error_codes, CONFIG_ERROR_CODES};
pub use middleware_registry::{
    MiddlewareChainConfig, MiddlewareConfig, MiddlewareFactory, MiddlewareFactoryRegistry,
};
pub use executor_settings::compile_executor_settings;
pub use redaction::compile_redaction_config;
pub use pipeline::{
    build_strategy_from_config, compile_host_pipeline_config, compile_pipeline_config, register_step_type, registered_step_types,
    unregister_step_type, PipelineCompileOptions, PipelineCompileResult, PipelineConfigInput,
    StepFactory, PROTECTED_PEP_STEPS,
};
#[doc(hidden)]
pub use schemas::CONSTRAINED_CONFIG_KEYS;
