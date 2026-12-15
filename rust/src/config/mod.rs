//! APCore Kit `config` layer: Config Bus, Official ACL Authorizer, redaction
//! compilation, and executor settings compilation.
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
mod redaction;
pub mod retired_keys;
mod schemas;

pub use acl::{
    ACLAuthorizer, ACLDecision, ACLEffect, ACLRule, ApprovalRequirement, AuditEntry, AuditLogger,
    GovernanceProjection, ACL, AUDIT_EVENT_NAME, EXTERNAL_CALLER,
};
pub use config::{Config, EnvStyle, NamespaceRegistration};
pub use errors::{register_config_error_codes, CONFIG_ERROR_CODES};
pub use executor_settings::compile_executor_settings;
pub use redaction::compile_redaction_config;
pub use retired_keys::{reject_retired_config_keys, RETIRED_CONFIG_KEYS};
#[doc(hidden)]
pub use schemas::CONSTRAINED_CONFIG_KEYS;
