//! APCore Kit `config` layer: Config Bus, Official ACL Authorizer, typed `mcp.pipeline`
//! compiler, and host-supplied `MiddlewareFactoryRegistry`.
//!
//! Depends strictly on `apcore` (Core) — zero `runtime`, `ops`, `toolkit`, `packs`,
//! `app`, or caller surface imports.

#![allow(clippy::result_large_err)]

pub mod acl;
#[allow(clippy::module_inception)]
pub mod config;
pub mod errors;
pub mod middleware_registry;
pub mod pipeline;

pub use acl::{
    ACLAuthorizer, ACLDecision, ACLEffect, ACLRule, ACLVisibilityResult, ApprovalRequirement,
    AuditEntry, AuditLogger, GovernanceProjection, ACL, EXTERNAL_CALLER,
};
pub use config::{Config, EnvStyle, NamespaceRegistration};
pub use errors::{register_config_error_codes, CONFIG_ERROR_CODES};
pub use middleware_registry::{MiddlewareFactory, MiddlewareFactoryRegistry};
pub use pipeline::{
    build_strategy_from_config, compile_pipeline_config, register_step_type, registered_step_types,
    unregister_step_type, PipelineCompileOptions, PipelineCompileResult, PipelineConfigInput,
    StepFactory, PROTECTED_PEP_STEPS,
};
