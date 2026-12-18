//! Official-layer error code registration for `apcore_kit::runtime`.

use std::collections::{HashMap, HashSet};

use apcore::errors::{ErrorCodeRegistry, ModuleError, OfficialLayerToken};
use serde_json::json;

pub const RUNTIME_ERROR_CODES: &[&str] = &[
    "CIRCUIT_OPEN",
    "CIRCUIT_BREAKER_OPEN",
    "TASK_LIMIT_EXCEEDED",
    "TASK_STORE_UNAVAILABLE",
    "REAPER_ALREADY_RUNNING",
];

/// Register all `runtime` official-layer error codes with Core's trusted `ErrorCodeRegistry`.
pub fn register_runtime_error_codes(
    registry: &mut ErrorCodeRegistry,
    token: &OfficialLayerToken,
) -> Result<(), ModuleError> {
    let codes: HashSet<String> = RUNTIME_ERROR_CODES
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    let mut meta: HashMap<String, serde_json::Value> = HashMap::new();
    for code in RUNTIME_ERROR_CODES {
        let retryable = *code != "REAPER_ALREADY_RUNNING";
        meta.insert(
            (*code).to_string(),
            json!({ "retryable": retryable, "user_fixable": false }),
        );
    }
    registry.register_official_layer(token, "runtime", &codes, Some(&meta))
}
