//! Typed registration diagnostics and strict schema validation.
use apcore::{ErrorCode, Registry};
use apcore_kit::toolkit::{typed_handler, BindingHandlerFn, BindingLoader, TypedBindingHandler};
use serde_json::json;
use std::{collections::HashMap, path::PathBuf};
fn write(dir: &tempfile::TempDir, name: &str, body: &str) -> PathBuf {
    let p = dir.path().join(name);
    std::fs::write(&p, body).unwrap();
    p
}

// ---------------------------------------------------------------------------
// C1 — `auto_schema: strict` must be able to fail
// ---------------------------------------------------------------------------

const STRICT_BINDING: &str = r#"
spec_version: "1.0"
bindings:
  - module_id: executor.demo.strict
    target: "demo:strict_fn"
    description: "strict binding"
    auto_schema: strict
"#;

fn noop_handler() -> BindingHandlerFn {
    std::sync::Arc::new(|_input: serde_json::Value, _ctx: &_| {
        Box::pin(async move { Ok(json!({})) })
            as std::pin::Pin<Box<dyn std::future::Future<Output = _> + Send>>
    })
}

/// Same on the typed path when the handler carries no schemas: the permissive
/// fallback would make `assert_openai_strict_compatible` succeed vacuously.
#[test]
fn c1_auto_schema_strict_with_schemaless_typed_handler_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let p = write(&dir, "strict.binding.yaml", STRICT_BINDING);
    let loader = BindingLoader::new();

    let registry = Registry::new();
    let mut handlers: HashMap<String, TypedBindingHandler> = HashMap::new();
    handlers.insert(
        "demo:strict_fn".to_string(),
        TypedBindingHandler {
            handler: noop_handler(),
            input_schema: None,
            output_schema: None,
        },
    );

    let err = loader
        .register_into(&p, &registry, &handlers, false, None)
        .expect_err("auto_schema: strict must not pass vacuously without a typed schema");
    assert_eq!(
        err.code,
        ErrorCode::official("BINDING_SCHEMA_INFERENCE_FAILED")
    );
}

/// protocol-spec §5.12.8 requires the `{file_path}: ` message prefix
/// and a `file_path` details key. Rust hard-coded `file_path = None` at the
/// only call site, so both were dead code.
#[test]
fn c1_strict_incompatible_error_carries_binding_file_path() {
    #[derive(serde::Deserialize, serde::Serialize, schemars::JsonSchema)]
    struct Ok0 {
        name: String,
    }

    let dir = tempfile::tempdir().unwrap();
    let p = write(&dir, "strict.binding.yaml", STRICT_BINDING);
    let expected_path = p.display().to_string();
    let loader = BindingLoader::new();

    let registry = Registry::new();
    let mut typed = typed_handler::<Ok0, Ok0>(|i: Ok0| Ok(i));
    // Inject an OpenAI-strict-incompatible keyword so the assertion fires.
    typed.input_schema = Some(json!({
        "type": "object",
        "properties": { "tags": { "type": "array", "uniqueItems": true } }
    }));
    let mut handlers: HashMap<String, TypedBindingHandler> = HashMap::new();
    handlers.insert("demo:strict_fn".to_string(), typed);

    let err = loader
        .register_into(&p, &registry, &handlers, false, None)
        .expect_err("uniqueItems is not OpenAI-strict compatible");
    assert_eq!(
        err.code,
        ErrorCode::official("BINDING_STRICT_SCHEMA_INCOMPATIBLE")
    );
    assert!(
        err.message.starts_with(&format!("{expected_path}: ")),
        "message must carry the `{{file_path}}: ` prefix (§7.2): {}",
        err.message
    );
    assert_eq!(
        err.details.get("file_path"),
        Some(&json!(expected_path)),
        "details must carry file_path (§7.2)"
    );
}

/// A strict binding whose typed handler yields a compatible schema still
/// registers — the fix must not reject the happy path.
#[test]
fn c1_auto_schema_strict_with_compatible_typed_handler_registers() {
    #[derive(serde::Deserialize, serde::Serialize, schemars::JsonSchema)]
    struct Payload {
        name: String,
    }

    let dir = tempfile::tempdir().unwrap();
    let p = write(&dir, "strict.binding.yaml", STRICT_BINDING);
    let loader = BindingLoader::new();

    let registry = Registry::new();
    let mut typed = typed_handler::<Payload, Payload>(|i: Payload| Ok(i));
    typed.input_schema = Some(json!({
        "type": "object",
        "properties": { "name": { "type": "string" } }
    }));
    typed.output_schema = Some(json!({
        "type": "object",
        "properties": { "name": { "type": "string" } }
    }));
    let mut handlers: HashMap<String, TypedBindingHandler> = HashMap::new();
    handlers.insert("demo:strict_fn".to_string(), typed);

    let count = loader
        .register_into(&p, &registry, &handlers, false, None)
        .expect("compatible strict binding must register");
    assert_eq!(count.len(), 1);
}
