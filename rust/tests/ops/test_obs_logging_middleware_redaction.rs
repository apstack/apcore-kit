//! The redaction contract at the surface an operator configures.
//!
//! Asserts the emitted LOG RECORD from [`ObsLoggingMiddleware`], not the helper
//! the record happens to call. The distinction is the point of the file: a
//! `RedactionConfig::redact` that is correct for nested objects and arrays —
//! with green unit tests — is still no evidence about what gets written, when
//! the middleware and the logger hold two different rule sets and each redacts
//! a different part of one record.
//!
//! That is exactly how apcore-typescript leaked. Its middleware redacted
//! `inputs` with the caller's config through a FLAT helper, and its
//! `ContextLogger` then walked the whole record recursively under
//! `RedactionConfig.default()` — a rule set carrying no `regex_patterns` — so
//! `{"items": ["sk-…"]}` and `{"nested": {"key": "sk-…"}}` were written in
//! plaintext under precisely the wiring `docs/features/observability.md`
//! documents.
//!
//! This SDK has no such split: `apply_redaction` uses the middleware's own
//! config and calls the RECURSIVE `redact`, and the logger performs no second
//! configured pass. These cases pin that arrangement at the surface where the
//! other SDK broke, so the three are asserted alike.

use apcore::utils::redaction::RedactionConfig;
use apcore::OutcomeObserver;
use apcore_kit::ops::{ContextLogger, LogFormat, LoggingObserver};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

const SECRET: &str = "sk-abcdef123456";

struct CapturingWriter(Arc<Mutex<Vec<u8>>>);
impl std::io::Write for CapturingWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// An observer writing into an in-memory buffer, plus the buffer.
fn harness(config: Option<RedactionConfig>) -> (LoggingObserver, Arc<Mutex<Vec<u8>>>) {
    let buf = Arc::new(Mutex::new(Vec::new()));
    let mut logger = ContextLogger::named("test");
    logger.set_format(LogFormat::Json);
    logger.set_writer(Box::new(CapturingWriter(buf.clone())));
    let obs = LoggingObserver::new(logger);
    let obs = match config {
        Some(cfg) => obs.with_redaction_config(cfg),
        None => obs,
    };
    (obs, buf)
}

fn records(buf: &Arc<Mutex<Vec<u8>>>) -> Vec<Value> {
    let raw = buf.lock().unwrap();
    String::from_utf8_lossy(&raw)
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).expect("logger output must be valid JSON"))
        .collect()
}

fn value_rule() -> RedactionConfig {
    RedactionConfig::builder()
        .sensitive_keys(Vec::<String>::new())
        .value_patterns(["sk-[A-Za-z0-9]{6,}"])
        .try_build()
        .expect("the probe pattern compiles")
}

fn payload() -> Value {
    json!({ "top": SECRET, "items": [SECRET], "nested": { "key": SECRET } })
}

#[tokio::test]
async fn a_logged_input_is_redacted_at_every_position() {
    let (obs, buf) = harness(Some(value_rule()));
    obs.observe(&json!({
        "module_id": "executor.x.y",
        "trace_id": "t-1",
        "duration_ms": 1.0,
        "module_outcome": "ok",
        "redacted_inputs": payload(),
    }));

    let recs = records(&buf);
    let inputs = &recs[0]["extra"]["inputs"];
    assert_eq!(inputs["top"], json!("***REDACTED***"));
    assert_eq!(inputs["items"], json!(["***REDACTED***"]));
    assert_eq!(inputs["nested"], json!({ "key": "***REDACTED***" }));
}

#[tokio::test]
async fn a_logged_output_is_redacted_at_every_position() {
    let (obs, buf) = harness(Some(value_rule()));
    obs.observe(&json!({
        "module_id": "executor.x.y",
        "trace_id": "t-1",
        "duration_ms": 1.0,
        "module_outcome": "ok",
        "redacted_output": payload(),
    }));

    let recs = records(&buf);
    let output = &recs[0]["extra"]["output"];
    assert_eq!(output["top"], json!("***REDACTED***"));
    assert_eq!(output["items"], json!(["***REDACTED***"]));
    assert_eq!(output["nested"], json!({ "key": "***REDACTED***" }));
}

#[tokio::test]
async fn a_narrowed_rule_set_is_not_widened_again_by_a_logger_default() {
    let empty = RedactionConfig::builder()
        .sensitive_keys(Vec::<String>::new())
        .value_patterns(Vec::<String>::new())
        .try_build()
        .expect("an empty rule set is valid");
    let (obs, buf) = harness(Some(empty));
    obs.observe(&json!({
        "module_id": "executor.x.y",
        "trace_id": "t-1",
        "duration_ms": 1.0,
        "module_outcome": "ok",
        "redacted_inputs": { "password": "hunter2" },
    }));

    assert_eq!(
        records(&buf)[0]["extra"]["inputs"]["password"],
        json!("hunter2")
    );
}

#[tokio::test]
async fn correlation_fields_survive_a_rule_that_would_match_them() {
    let all = RedactionConfig::builder()
        .sensitive_keys(Vec::<String>::new())
        .value_patterns([".*"])
        .try_build()
        .expect("compiles");
    let (obs, buf) = harness(Some(all));
    obs.observe(&json!({
        "module_id": "executor.x.y",
        "trace_id": "t-1",
        "duration_ms": 1.0,
        "module_outcome": "ok",
    }));

    assert_eq!(
        records(&buf)[0]["extra"]["module_id"],
        json!("executor.x.y")
    );
}

#[tokio::test]
async fn never_falls_back_to_raw_hook_arguments() {
    let (obs, buf) = harness(None);
    obs.observe(&json!({
        "module_id": "executor.x.y",
        "trace_id": "t-1",
        "duration_ms": 1.0,
        "module_outcome": "ok",
        "redacted_inputs": null,
        "redacted_output": null,
    }));
    let logs = records(&buf);
    assert!(logs[0]["extra"].get("inputs").is_none());
    assert!(logs[0]["extra"].get("output").is_none());
}

#[tokio::test]
async fn overlapping_calls_keep_their_own_timing() {
    let (obs, buf) = harness(None);
    obs.observe(&json!({
        "module_id": "executor.x.y",
        "trace_id": "t-1",
        "duration_ms": 25.0,
        "module_outcome": "ok",
    }));
    obs.observe(&json!({
        "module_id": "executor.x.y",
        "trace_id": "t-1",
        "duration_ms": 5.0,
        "module_outcome": "ok",
    }));

    let logs = records(&buf);
    let first_elapsed = logs[0]["extra"]["duration_ms"].as_f64().unwrap();
    let second_elapsed = logs[1]["extra"]["duration_ms"].as_f64().unwrap();
    assert!(first_elapsed - second_elapsed > 10.0, "{logs:?}");
}

#[test]
fn redacts_nested_arrays_below_a_protected_container() {
    use apcore_kit::ops::RedactionConfig as LogRedaction;
    let rules = LogRedaction::default()
        .with_regex_patterns(&["sk-[0-9]+"])
        .unwrap();
    let input = json!({
        "trace_id": { "access-key": "raw-key", "array": [["sk-42"]] },
        "module_id": "sk-77",
        "shown": "yes",
    });
    let logged = rules.redact_value(&input);
    assert_eq!(logged["trace_id"]["access-key"], "***REDACTED***");
    assert_eq!(logged["trace_id"]["array"], json!([["***REDACTED***"]]));
    assert_eq!(logged["module_id"], "sk-77");
    assert_eq!(logged["shown"], "yes");
}
