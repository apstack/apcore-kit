//! Official-layer error code registration for `apcore_kit::toolkit`.

use std::collections::{HashMap, HashSet};

use apcore::errors::{ErrorCodeRegistry, ModuleError, OfficialLayerToken};
use serde_json::json;

/// Wire error codes owned by the `toolkit` layer (`BINDING_*`).
pub const TOOLKIT_ERROR_CODES: &[&str] = &[
    "BINDING_INVALID_TARGET",
    "BINDING_MODULE_NOT_FOUND",
    "BINDING_CALLABLE_NOT_FOUND",
    "BINDING_NOT_CALLABLE",
    "BINDING_SCHEMA_MISSING",
    "BINDING_SCHEMA_INFERENCE_FAILED",
    "BINDING_SCHEMA_MODE_CONFLICT",
    "BINDING_STRICT_SCHEMA_INCOMPATIBLE",
    "BINDING_FILE_INVALID",
];

/// Register all `toolkit` official-layer error codes with Core's trusted `ErrorCodeRegistry`.
pub fn register_toolkit_error_codes(
    registry: &mut ErrorCodeRegistry,
    token: &OfficialLayerToken,
) -> Result<(), ModuleError> {
    let codes: HashSet<String> = TOOLKIT_ERROR_CODES
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    let meta: HashMap<String, serde_json::Value> = TOOLKIT_ERROR_CODES
        .iter()
        .map(|s| {
            (
                (*s).to_string(),
                json!({ "retryable": false, "user_fixable": true }),
            )
        })
        .collect();
    registry.register_official_layer(token, "toolkit", &codes, Some(&meta))
}
