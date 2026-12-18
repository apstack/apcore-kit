//! Binding declarations preserve all annotation fields through registration.
use apcore::{ModuleError, Registry};
use apcore_kit::toolkit::{BindingLoader, TypedBindingHandler};
use serde_json::Value;
use std::{collections::HashMap, sync::Arc};
const FULL_ANNOTATIONS_BINDING: &str = r#"
spec_version: "1.0"
bindings:
  - module_id: executor.dec002.report
    target: "reports:build"
    input_schema: {type: object}
    output_schema: {type: object}
    description: "Build a report"
    annotations:
      readonly: true
      destructive: false
      idempotent: true
      requires_approval: true
      open_world: true
      streaming: false
      cacheable: true
      cache_ttl: 900
      cache_key_fields: ["tenant_id", "period"]
      paginated: true
      pagination_style: "offset"
      discoverable: false
      extra:
        mcp.category: "reports"
"#;

const STREAMING_BINDING: &str = r#"
spec_version: "1.0"
bindings:
  - module_id: executor.dec002.stream_claim
    target: "reports:stream"
    input_schema: {type: object}
    output_schema: {type: object}
    description: "Claims to stream"
    annotations:
      streaming: true
"#;

fn register_binding_doc(
    registry: &Registry,
    file_name: &str,
    yaml: &str,
    target: &str,
) -> Result<Vec<String>, ModuleError> {
    let handlers = HashMap::from([(
        target.to_string(),
        TypedBindingHandler {
            handler: Arc::new(|inputs, _| Box::pin(async move { Ok(inputs) })),
            input_schema: None,
            output_schema: None,
        },
    )]);
    BindingLoader::new().register_yaml_into(yaml, registry, &handlers, Some(file_name))
}

// DEC-002: the hand-rolled `annotations_from_value` matched five of the twelve
// declared keys; every other one — including the literal `extra` key — fell
// into the catch-all and was nested under its own name, violating §4.4.1.
#[test]
fn binding_annotations_round_trip_every_declared_key() {
    let registry = Registry::new();
    register_binding_doc(
        &registry,
        "reports.binding.yaml",
        FULL_ANNOTATIONS_BINDING,
        "reports:build",
    )
    .expect("register binding");

    let descriptor = registry
        .get_definition("executor.dec002.report")
        .expect("get_definition")
        .expect("registered");
    let ann = descriptor
        .annotations
        .as_ref()
        .expect("descriptor carries annotations");

    assert!(ann.readonly, "readonly");
    assert!(!ann.destructive, "destructive");
    assert!(ann.idempotent, "idempotent");
    assert!(ann.requires_approval, "requires_approval");
    assert!(ann.open_world, "open_world");
    assert!(!ann.streaming, "streaming");
    assert!(ann.cacheable, "cacheable");
    assert_eq!(ann.cache_ttl, 900, "cache_ttl");
    assert_eq!(
        ann.cache_key_fields,
        Some(vec!["tenant_id".to_string(), "period".to_string()]),
        "cache_key_fields"
    );
    assert!(ann.paginated, "paginated");
    assert_eq!(ann.pagination_style, "offset", "pagination_style");
    assert!(!ann.discoverable, "discoverable");

    // §4.4.1 rule 1/2: extension data lives in a nested `extra` object, and the
    // literal key `extra` MUST NOT be nested inside itself.
    assert_eq!(
        ann.extra.get("mcp.category").and_then(Value::as_str),
        Some("reports"),
        "extra must be read as the nested extension map, got {:?}",
        ann.extra
    );
    assert!(
        !ann.extra.contains_key("extra"),
        "`extra` must never be nested under its own key: {:?}",
        ann.extra
    );
}

// DEC-002 (sharpest observable): a binding declaring `streaming: true` for a
// handler that cannot stream is rejected at registration by apcore-python and
// apcore-typescript. It registered cleanly here because `streaming` never
// reached the annotations at all.
#[test]
fn binding_streaming_true_without_stream_is_rejected() {
    let registry = Registry::new();
    let err = register_binding_doc(
        &registry,
        "stream.binding.yaml",
        STREAMING_BINDING,
        "reports:stream",
    )
    .expect_err("a streaming: true binding with no stream() MUST be rejected");
    assert_eq!(
        serde_json::to_value(err.code).unwrap().as_str().unwrap(),
        "STREAMING_INTERFACE_MISMATCH",
        "got {}: {}",
        serde_json::to_value(err.code).unwrap().as_str().unwrap(),
        err.message
    );
}
