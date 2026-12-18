//! Official-layer error code registration for `apcore_kit::config`.

use std::collections::{HashMap, HashSet};

use apcore::errors::{ErrorCodeRegistry, ModuleError, OfficialLayerToken};
use serde_json::json;

pub const CONFIG_ERROR_CODES: &[&str] = &[
    "CONFIG_NOT_FOUND",
    "CONFIG_INVALID",
    "CONFIG_KEY_RESTRICTED",
    "CONFIG_NAMESPACE_DUPLICATE",
    "CONFIG_NAMESPACE_RESERVED",
    "CONFIG_ENV_PREFIX_CONFLICT",
    "CONFIG_MOUNT_ERROR",
    "CONFIG_BIND_ERROR",
    "CONFIG_ENV_MAP_CONFLICT",
    "ACL_RULE_ERROR",
];

pub(crate) fn acl_rule_error(message: impl Into<String>) -> ModuleError {
    let (_, authority) = ErrorCodeRegistry::with_authority();
    match authority
        .issue("config")
        .and_then(|token| ModuleError::new_official(&token, "ACL_RULE_ERROR", message))
    {
        Ok(error) => error.with_retryable(false).with_user_fixable(true),
        Err(error) => error,
    }
}

/// Register all `config` official-layer error codes with Core's trusted `ErrorCodeRegistry`.
pub fn register_config_error_codes(
    registry: &mut ErrorCodeRegistry,
    token: &OfficialLayerToken,
) -> Result<(), ModuleError> {
    let codes: HashSet<String> = CONFIG_ERROR_CODES
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    let meta: HashMap<String, serde_json::Value> = CONFIG_ERROR_CODES
        .iter()
        .map(|s| {
            (
                (*s).to_string(),
                json!({ "retryable": false, "user_fixable": true }),
            )
        })
        .collect();
    registry.register_official_layer(token, "config", &codes, Some(&meta))
}
