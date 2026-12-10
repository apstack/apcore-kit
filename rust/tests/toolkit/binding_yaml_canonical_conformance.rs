//! Conformance driver for `binding_yaml_canonical.yaml`.
//!
//! The document must load and register three bindings: an explicit
//! `auto_schema: true` entry, an explicit input/output schema pair, and an
//! `auto_schema: strict` entry. The Kit Rust `BindingLoader::register_yaml_into`
//! owns target resolution and auto-schema inference, so it is the entry point
//! driven here; the fixture's `schema_ref` comment is not present as a field.

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::{json, Value};

use apcore::context::Context;
use apcore::module::ModuleAnnotations;
use apcore::registry::Registry;
use apcore_kit::toolkit::{BindingHandlerFn, BindingLoader, TypedBindingHandler};

use crate::toolkit_fixture_support::load_text;

fn noop_handler() -> BindingHandlerFn {
    Arc::new(|_inputs: Value, _ctx: &Context<Value>| Box::pin(async move { Ok(json!({})) }))
}

fn handlers() -> HashMap<String, TypedBindingHandler> {
    let mut handlers = HashMap::new();
    let compatible_input = json!({
        "type": "object",
        "properties": {"name": {"type": "string"}},
        "required": ["name"]
    });
    let compatible_output = json!({
        "type": "object",
        "properties": {"greeting": {"type": "string"}},
        "required": ["greeting"]
    });
    for target in [
        "conformance_mod:auto_permissive_fn",
        "conformance_mod:strict_fn",
    ] {
        handlers.insert(
            target.to_string(),
            TypedBindingHandler {
                handler: noop_handler(),
                input_schema: Some(compatible_input.clone()),
                output_schema: Some(compatible_output.clone()),
            },
        );
    }
    // The explicit entry carries its own schemas.
    handlers.insert(
        "conformance_mod:explicit_fn".to_string(),
        TypedBindingHandler {
            handler: noop_handler(),
            input_schema: None,
            output_schema: None,
        },
    );
    handlers
}

#[test]
fn binding_yaml_canonical_loads_and_registers() {
    let yaml = load_text("binding_yaml_canonical.yaml");
    let registry = Registry::default();
    let ids = BindingLoader::new()
        .register_yaml_into(
            &yaml,
            &registry,
            &handlers(),
            Some("binding_yaml_canonical.yaml"),
        )
        .expect("the canonical binding document must load");

    assert_eq!(
        ids,
        vec![
            "conformance.auto_permissive".to_string(),
            "conformance.explicit_schema".to_string(),
            "conformance.auto_strict".to_string(),
        ]
    );

    let mut registered = registry.module_ids();
    registered.sort();
    let mut expected = ids.clone();
    expected.sort();
    assert_eq!(registered, expected);

    // Entry 1 preserves the full annotation surface, including `extra`.
    let permissive = registry
        .get_definition("conformance.auto_permissive")
        .expect("definition lookup")
        .expect("definition present");
    let annotations: ModuleAnnotations = permissive.annotations.expect("annotations");
    assert!(annotations.readonly);
    assert!(annotations.idempotent);
    assert!(!annotations.destructive);
    assert!(annotations.requires_approval);
    assert!(!annotations.open_world);
    assert!(annotations.cacheable);
    assert_eq!(annotations.cache_ttl, 300);
    assert_eq!(
        annotations.cache_key_fields.as_deref(),
        Some(["a".to_string(), "b".to_string()].as_slice())
    );
    assert!(annotations.paginated);
    assert_eq!(annotations.pagination_style, "offset");
    assert_eq!(annotations.extra.get("mcp.category"), Some(&json!("email")));
    assert_eq!(
        permissive.tags,
        vec!["conformance".to_string(), "auto_schema".to_string()]
    );
    assert_eq!(permissive.version, "1.0.0");

    // Entry 2 preserves the display block and explicit schemas.
    let explicit = registry
        .get_definition("conformance.explicit_schema")
        .expect("definition lookup")
        .expect("definition present");
    assert_eq!(
        explicit.display,
        Some(json!({"alias": "explicit_test", "cli": {"alias": "explicit-test"}}))
    );
    assert_eq!(explicit.version, "2.0.0");
    assert_eq!(explicit.input_schema["required"], json!(["name"]));

    // Entry 3 carries metadata and a strict-compatible inferred schema.
    let strict = registry
        .get_definition("conformance.auto_strict")
        .expect("definition lookup")
        .expect("definition present");
    assert_eq!(
        strict.metadata.get("owner_team"),
        Some(&json!("conformance"))
    );
}
