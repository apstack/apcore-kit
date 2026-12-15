//! Single source of truth for retired runtime pipeline/middleware config keys.
//!
//! APCore Kit 0.3.0 / Core 0.35 remove the configurable middleware chain and
//! `mcp.pipeline` compiler. The same declared-key check applies to App and MCP
//! startup (see §4.2 of the 0.3.0 layered architecture specification): only a
//! key the host actually declared is retired, and an explicit empty array or
//! `null` is still a declaration.

use apcore::errors::{ErrorCode, ModuleError};

use crate::config::Config;

/// Config keys retired in APCore Kit 0.3.0.
pub const RETIRED_CONFIG_KEYS: &[&str] = &[
    "mcp.pipeline",
    "pipeline",
    "middleware",
    "mcp.middleware",
];

/// Reject any retired config key that the host explicitly declared.
///
/// Uses [`Config::get_declared`] so namespace defaults injected by the SDK do
/// not fail startup, while a declared `null`, empty array, or non-empty value
/// is rejected with `CONFIG_INVALID` naming the retired key.
///
/// # Errors
///
/// Returns `CONFIG_INVALID` naming the first declared retired key.
pub fn reject_retired_config_keys(config: &Config) -> Result<(), ModuleError> {
    for retired_key in RETIRED_CONFIG_KEYS {
        if config.get_declared(retired_key).is_some() {
            return Err(ModuleError::new(
                ErrorCode::official("CONFIG_INVALID"),
                format!(
                    "Config key '{retired_key}' is retired in APCore Kit 0.3.0; configure \
                     AdmissionGuard, ResourceFactory, UnitOfWorkFactory, OutcomeObserver, \
                     CircuitBreakerGuard, or OuterRetryDriver explicitly instead."
                ),
            ));
        }
    }
    Ok(())
}
