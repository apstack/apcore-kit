//! Official-layer error code registration for `apcore_kit::ops`.

use std::collections::{HashMap, HashSet};

use apcore::errors::{ErrorCodeRegistry, ModuleError, OfficialLayerToken};
use serde_json::json;

pub const OPS_ERROR_CODES: &[&str] = &["SYS_MODULE_REGISTRATION_FAILED", "SYS_MODULES_DISABLED"];

pub(super) fn system_module_registration_error(
    module_id: &str,
    cause: &ModuleError,
) -> Result<ModuleError, ModuleError> {
    let (_, authority) = ErrorCodeRegistry::with_authority();
    let token = authority.issue("ops")?;
    ModuleError::new_official(
        &token,
        "SYS_MODULE_REGISTRATION_FAILED",
        format!("System module '{module_id}' failed to register: {cause}"),
    )
    .map(|error| error.with_retryable(false).with_user_fixable(false))
}

/// Register all `ops` official-layer error codes with Core's trusted `ErrorCodeRegistry`.
pub fn register_ops_error_codes(
    registry: &mut ErrorCodeRegistry,
    token: &OfficialLayerToken,
) -> Result<(), ModuleError> {
    let codes: HashSet<String> = OPS_ERROR_CODES.iter().map(|s| (*s).to_string()).collect();
    let mut meta: HashMap<String, serde_json::Value> = HashMap::new();
    meta.insert(
        "SYS_MODULE_REGISTRATION_FAILED".to_string(),
        json!({ "retryable": false, "user_fixable": false }),
    );
    meta.insert(
        "SYS_MODULES_DISABLED".to_string(),
        json!({ "retryable": false, "user_fixable": true }),
    );
    registry.register_official_layer(token, "ops", &codes, Some(&meta))
}
