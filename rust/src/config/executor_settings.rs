use std::sync::Arc;

use apcore::executor::ExecutorSettings;
use apcore::ModuleError;

use super::{compile_redaction_config, Config};

pub(crate) const EXECUTOR_SETTING_KEYS: &[&str] = &[
    "executor.default_timeout",
    "executor.global_timeout",
    "executor.max_call_depth",
    "executor.max_module_repeat",
    "stream.max_merge_depth",
];

/// Compile the host's settings for the in-memory executor.
pub fn compile_executor_settings(config: &Config) -> Result<ExecutorSettings, ModuleError> {
    let mut settings = ExecutorSettings {
        redaction: Arc::new(compile_redaction_config(config)?),
        ..ExecutorSettings::default()
    };
    for &key in EXECUTOR_SETTING_KEYS {
        if let Some(value) = config.get(key) {
            settings.apply(key, value)?;
        }
    }
    Ok(settings)
}

#[cfg(test)]
mod tests {
    use super::compile_executor_settings;
    use crate::config::Config;
    use apcore::executor::ExecutorSettings;
    use apcore::ErrorCode;
    use serde_json::json;

    #[test]
    fn host_settings_apply_all_execution_limits() {
        let config = Config::from_value(json!({
            "executor": {"default_timeout": 41, "global_timeout": 50, "max_call_depth": 9, "max_module_repeat": 4},
            "stream": {"max_merge_depth": 6}
        }));
        let settings = compile_executor_settings(&config).unwrap();
        assert_eq!(settings.default_timeout, 41);
        assert_eq!(settings.global_timeout, 50);
        assert_eq!(settings.max_call_depth, 9);
        assert_eq!(settings.max_module_repeat, 4);
        assert_eq!(settings.max_merge_depth, 6);

        let defaults = compile_executor_settings(&Config::default()).unwrap();
        assert_eq!(
            defaults.max_merge_depth,
            ExecutorSettings::default().max_merge_depth
        );
    }

    #[test]
    fn an_invalid_limit_is_rejected_before_executor_creation() {
        let config = Config::from_value(json!({"executor": {"default_timeout": "fast"}}));
        let error = compile_executor_settings(&config).unwrap_err();
        assert_eq!(error.code, ErrorCode::official("CONFIG_INVALID"));
        assert!(error.message.contains("executor.default_timeout"));
    }
}
