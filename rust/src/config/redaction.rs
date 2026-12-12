//! Compile host redaction settings into Core's in-memory policy.

use std::sync::atomic::{AtomicBool, Ordering};

use apcore::utils::redaction::DEFAULT_SENSITIVE_KEYS;
use apcore::{ErrorCode, ModuleError, RedactionConfig};
use serde_json::Value;

use super::Config;

const CANONICAL: &str = "obs.redaction";
const LEGACY: &str = "observability.redaction";
static WARNED_LEGACY: AtomicBool = AtomicBool::new(false);

/// Compile redaction from declared Kit configuration. An explicitly empty
/// list replaces the defaults. Malformed rules prevent host startup.
pub fn compile_redaction_config(config: &Config) -> Result<RedactionConfig, ModuleError> {
    let mut obsolete = Vec::new();
    let mut setting = |name: &str| {
        let canonical = format!("{CANONICAL}.{name}");
        if let Some(value) = config
            .get_declared(&canonical)
            .filter(|value| !value.is_null())
        {
            return Some(value);
        }
        let alias = format!("{LEGACY}.{name}");
        let value = config
            .get_declared(&alias)
            .filter(|value| !value.is_null())?;
        obsolete.push(format!("{alias} (use {canonical})"));
        Some(value)
    };
    let keys = match setting("sensitive_keys") {
        Some(value) => strings(value, "obs.redaction.sensitive_keys")?,
        None => DEFAULT_SENSITIVE_KEYS.to_vec(),
    };
    let regexes = match setting("regex_patterns") {
        Some(value) => strings(value, "obs.redaction.regex_patterns")?,
        None => Vec::new(),
    };
    let mut builder = RedactionConfig::builder()
        .sensitive_keys(keys)
        .value_patterns(regexes);
    if let Some(value) = setting("replacement") {
        let replacement = value
            .as_str()
            .ok_or_else(|| invalid("obs.redaction.replacement", "must be a string"))?;
        builder = builder.replacement(replacement);
    }
    let limit_key = "obs.redaction.max_regex_scan_length";
    if let Some(limit) = config
        .get_declared(limit_key)
        .filter(|value| !value.is_null())
    {
        let limit = limit
            .as_u64()
            .filter(|value| *value <= (1_u64 << 53) - 1)
            .ok_or_else(|| invalid(limit_key, "must be a non-negative safe integer"))?;
        builder = builder.max_regex_scan_length(usize::try_from(limit).unwrap_or(usize::MAX));
    }
    let compiled = builder.try_build().map_err(|_| {
        invalid(
            "obs.redaction.regex_patterns",
            "contains an invalid regular expression",
        )
    })?;
    if !obsolete.is_empty() && !WARNED_LEGACY.swap(true, Ordering::Relaxed) {
        tracing::warn!(
            "Deprecated redaction configuration keys: {}",
            obsolete.join(", ")
        );
    }
    Ok(compiled)
}

fn strings<'a>(value: &'a Value, key: &str) -> Result<Vec<&'a str>, ModuleError> {
    value
        .as_array()
        .and_then(|entries| entries.iter().map(Value::as_str).collect())
        .ok_or_else(|| invalid(key, "must be an array of strings"))
}

fn invalid(key: &str, reason: &str) -> ModuleError {
    ModuleError::new(
        ErrorCode::official("CONFIG_INVALID"),
        format!("{key} {reason}"),
    )
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    use serde_json::json;
    use tracing_subscriber::{layer::SubscriberExt, Layer};

    use super::*;

    #[test]
    fn malformed_configured_pattern_is_rejected() {
        let config = Config::from_value(json!({"obs": {"redaction": {"regex_patterns": ["["]}}}));
        let error = compile_redaction_config(&config).expect_err("reject an invalid policy");
        assert_eq!(error.code, ErrorCode::official("CONFIG_INVALID"));
        assert!(error.message.contains("obs.redaction.regex_patterns"));
    }

    #[test]
    fn legacy_redaction_keys_emit_a_one_shot_deprecation_warning() {
        struct WarningCounter(Arc<AtomicUsize>);
        impl<S: tracing::Subscriber> Layer<S> for WarningCounter {
            fn on_event(
                &self,
                event: &tracing::Event<'_>,
                _: tracing_subscriber::layer::Context<'_, S>,
            ) {
                if *event.metadata().level() == tracing::Level::WARN {
                    self.0.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
        let warnings = Arc::new(AtomicUsize::new(0));
        let subscriber = tracing_subscriber::registry().with(WarningCounter(warnings.clone()));
        tracing::subscriber::with_default(subscriber, || {
            let mut config =
                Config::from_value(json!({"obs": {"redaction": {"sensitive_keys": []}}}));
            config
                .set(
                    "observability.redaction.sensitive_keys",
                    json!(["username"]),
                )
                .unwrap();
            let _ = compile_redaction_config(&config).unwrap();
            assert_eq!(
                warnings.load(Ordering::Relaxed),
                0,
                "canonical keys must suppress the warning"
            );

            config
                .set("obs.redaction.sensitive_keys", Value::Null)
                .unwrap();
            for _ in 0..2 {
                let compiled = compile_redaction_config(&config).unwrap();
                let mut payload = json!({"username": "alice", "password": "unchanged"});
                compiled.redact(&mut payload);
                assert_eq!(
                    payload,
                    json!({"username": "***REDACTED***", "password": "unchanged"})
                );
            }
            assert_eq!(warnings.load(Ordering::Relaxed), 1);
        });
    }
}
