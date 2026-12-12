// D-28 alignment: ContextLogger MUST emit lowercase level names, nest
// caller-supplied extras under an `extra` key, and the obs-logging middleware
// MUST use module_id (not module) and inputs (not input) to match Python+TS.

use apcore_kit::ops::{ContextLogger, LogFormat};
use serde_json::json;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// A ContextLogger wired to write into an in-memory buffer rather than stderr,
/// so we can inspect the produced JSON record.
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

fn parse_record(buf: &[u8]) -> serde_json::Value {
    let s = String::from_utf8_lossy(buf);
    let line = s.lines().next().unwrap_or_default();
    serde_json::from_str(line).expect("logger output must be valid JSON")
}

#[test]
fn level_is_lowercase() {
    let buf = Arc::new(Mutex::new(Vec::new()));
    let mut logger = ContextLogger::named("test");
    logger.set_format(LogFormat::Json);
    logger.set_writer(Box::new(CapturingWriter(buf.clone())));
    logger.emit("info", "hi", None);
    let rec = parse_record(&buf.lock().unwrap());
    assert_eq!(
        rec.get("level").and_then(|v| v.as_str()),
        Some("info"),
        "level must be lowercase"
    );
}

#[test]
fn extras_are_nested_under_extra_key() {
    let buf = Arc::new(Mutex::new(Vec::new()));
    let mut logger = ContextLogger::named("test");
    logger.set_format(LogFormat::Json);
    logger.set_writer(Box::new(CapturingWriter(buf.clone())));

    let mut extra = HashMap::new();
    extra.insert("k".to_string(), serde_json::json!("v"));
    logger.emit("info", "hello", Some(&extra));

    let rec = parse_record(&buf.lock().unwrap());
    let nested = rec
        .get("extra")
        .expect("extras must be nested under `extra` key");
    assert_eq!(nested.get("k").and_then(|v| v.as_str()), Some("v"));
    // Top-level MUST NOT contain the user-supplied keys.
    assert!(
        rec.get("k").is_none(),
        "user extras must not be flattened to top-level"
    );
}

#[test]
fn middleware_extras_use_module_id_and_inputs() {
    use apcore::context::{Context, Identity};
    use apcore::middleware::base::Middleware;
    use apcore_kit::ops::ObsLoggingMiddleware;

    let buf = Arc::new(Mutex::new(Vec::new()));
    let mut logger = ContextLogger::named("test");
    logger.set_format(LogFormat::Json);
    logger.set_writer(Box::new(CapturingWriter(buf.clone())));

    let mw = ObsLoggingMiddleware::new(logger);
    let mut ctx = Context::<serde_json::Value>::new(Identity::new(
        "@caller".to_string(),
        "user".to_string(),
        Vec::new(),
        HashMap::new(),
    ));

    ctx.redacted_inputs = Some(HashMap::from([("x".to_owned(), json!(1))]));

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let _ = mw
            .before("executor.m", json!({"x": 1}), &ctx)
            .await
            .unwrap();
    });

    let rec = parse_record(&buf.lock().unwrap());
    let extra = rec.get("extra").expect("extras nested");
    assert!(
        extra.get("module_id").is_some(),
        "middleware extra must use 'module_id', not 'module'"
    );
    assert!(
        extra.get("module").is_none(),
        "middleware extra must not emit legacy 'module' field"
    );
    assert!(
        extra.get("inputs").is_some(),
        "middleware extra must use 'inputs', not 'input'"
    );
    assert!(
        extra.get("input").is_none(),
        "middleware extra must not emit legacy 'input' field"
    );
}

#[test]
fn context_logger_applies_the_default_redaction_rules() {
    let capture = Arc::new(Mutex::new(Vec::new()));
    let mut logger = ContextLogger::named("probe");
    logger.set_writer(Box::new(CapturingWriter(capture.clone())));
    let mut extra = HashMap::new();
    extra.insert("password".to_string(), json!("hunter2"));
    extra.insert("nested".to_string(), json!({"api_key": "k-123", "ok": 1}));
    extra.insert("trace_id".to_string(), json!("abc"));
    logger.emit("info", "hello", Some(&extra));

    let out = String::from_utf8(capture.lock().unwrap().clone()).unwrap();
    assert!(!out.contains("hunter2"), "password leaked: {out}");
    assert!(!out.contains("k-123"), "nested api_key leaked: {out}");
    assert!(out.contains("\"trace_id\":\"abc\""), "{out}");
    assert!(out.contains("\"ok\":1"), "{out}");
}

#[test]
fn context_logger_applies_a_configured_redaction_config() {
    use apcore::utils::redaction::RedactionConfig;

    let capture = Arc::new(Mutex::new(Vec::new()));
    let mut logger = ContextLogger::named("probe");
    logger.set_writer(Box::new(CapturingWriter(capture.clone())));
    logger.set_redaction_config(
        RedactionConfig::builder()
            .sensitive_keys(["customer"])
            .value_patterns([r"sk-[0-9]+"])
            .build(),
    );
    let mut extra = HashMap::new();
    extra.insert("customer_name".to_string(), json!("Ada"));
    extra.insert("note".to_string(), json!("SK-999"));
    logger.emit("info", "hello", Some(&extra));

    let out = String::from_utf8(capture.lock().unwrap().clone()).unwrap();
    assert!(!out.contains("Ada"), "{out}");
    assert!(!out.contains("SK-999"), "{out}");
}
