// Retired `mcp.middleware` configuration validation (APCore Kit 0.3.0 §3.2).
//
// Universal middleware chains were removed in APCore 0.35 / Kit 0.3.0. Any
// non-empty `mcp.middleware` entry is rejected with a configuration error
// pointing callers to `AdmissionGuard`, `OuterRetryDriver`, `OutcomeObserver`,
// and `ErrorHistoryObserver`.

use serde_json::Value;

use crate::mcp::apcore_mcp::APCoreMCPError;

/// Validate `mcp.middleware` configuration entries.
///
/// Returns `Ok(())` when `entries` is `None` or an empty array, and rejects
/// any non-empty retired middleware declaration with a clear migration error.
pub fn build_middleware_from_config(entries: Option<&Value>) -> Result<(), APCoreMCPError> {
    match entries {
        None | Some(Value::Null) => Ok(()),
        Some(Value::Array(arr)) if arr.is_empty() => Ok(()),
        Some(_) => Err(APCoreMCPError::Config(
            "CONFIG_INVALID: Config key 'mcp.middleware' is retired in APCore Kit 0.3.0; \
             configure AdmissionGuard, OuterRetryDriver, or OutcomeObserver \
             (LoggingObserver / ErrorHistoryObserver) explicitly instead."
                .to_string(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn empty_or_missing_is_accepted() {
        assert!(build_middleware_from_config(None).is_ok());
        assert!(build_middleware_from_config(Some(&json!([]))).is_ok());
    }

    #[test]
    fn non_empty_retired_middleware_is_rejected() {
        let err = build_middleware_from_config(Some(&json!([{"type": "retry"}]))).unwrap_err();
        assert!(err.to_string().contains("mcp.middleware"));
    }
}
