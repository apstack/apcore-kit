//! Runtime metadata and the governed approval gate use the registered binding.

use std::{collections::HashMap, sync::Arc};

use apcore::{
    AllowAllAuthorizer, ErrorCode, Executor, GovernedConfig, InMemoryAuditSink, Registry,
};
use apcore_kit::toolkit::{BindingLoader, TypedBindingHandler};
use serde_json::json;

const BINDING: &str = r#"
spec_version: "1.0"
bindings:
  - module_id: executor.orders.delete
    target: orders:delete
    description: Delete an order
    documentation: Deletes the selected order permanently.
    version: "2.3.0"
    tags: [orders, dangerous]
    input_schema: {type: object}
    output_schema: {type: object}
    annotations: {requires_approval: true, destructive: true}
    resources: {timeout_ms: 500}
    examples:
      - title: Delete one order
        inputs: {id: 7}
        output: {id: 7}
    display: {mcp: {title: Delete order}}
"#;

#[tokio::test]
async fn binding_declarations_reach_descriptor_and_governed_gate() {
    let registry = Arc::new(Registry::new());
    let handlers = HashMap::from([(
        "orders:delete".to_string(),
        TypedBindingHandler {
            handler: Arc::new(|value, _| Box::pin(async move { Ok(value) })),
            input_schema: None,
            output_schema: None,
        },
    )]);
    let registered = BindingLoader::new()
        .register_yaml_into(BINDING, &registry, &handlers, None)
        .unwrap();
    assert_eq!(registered, ["executor.orders.delete"]);
    let descriptor = registry
        .get_definition("executor.orders.delete")
        .unwrap()
        .unwrap();
    assert_eq!(descriptor.description, "Delete an order");
    assert_eq!(
        descriptor.documentation.as_deref(),
        Some("Deletes the selected order permanently.")
    );
    assert_eq!(descriptor.version, "2.3.0");
    assert_eq!(descriptor.tags, ["orders", "dangerous"]);
    assert_eq!(descriptor.examples[0].title, "Delete one order");
    assert_eq!(
        descriptor.metadata["display"],
        json!({"mcp":{"title":"Delete order"}})
    );
    assert_eq!(
        descriptor.metadata["apcore.display"],
        descriptor.metadata["display"]
    );
    let annotations = descriptor.annotations.unwrap();
    assert!(annotations.requires_approval && annotations.destructive);
    assert_eq!(annotations.extra["resources"], json!({"timeout_ms": 500}));
    assert_eq!(
        registry
            .get("executor.orders.delete")
            .unwrap()
            .unwrap()
            .description(),
        "Delete an order"
    );

    let mut governed = GovernedConfig::default();
    governed.authorizer = Some(Arc::new(AllowAllAuthorizer));
    governed.audit_sink = Some(Arc::new(InMemoryAuditSink::default()));
    let executor = Executor::in_memory_governed(Arc::clone(&registry), governed.clone());
    let error = executor
        .call("executor.orders.delete", json!({"id":7}), None, None)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::ApprovalDenied);

    governed.approval_handler = Some(Arc::new(apcore::InMemoryApprovalHandler::new("approved")));
    let executor = Executor::in_memory_governed(registry, governed);
    assert_eq!(
        executor
            .call("executor.orders.delete", json!({"id":7}), None, None)
            .await
            .unwrap(),
        json!({"id":7})
    );
}

#[test]
fn configured_binding_limits_apply_to_scanning_and_registration() {
    let config = apcore_kit::config::Config::from_value(json!({
        "validation": {"binding": {
            "description_max_length": 2,
            "documentation_max_length": 3,
            "tags_pattern": "^safe$",
            "version_require_semver": true
        }}
    }));
    let loader = BindingLoader::with_config(&config).unwrap();
    let accepted = json!({"bindings": [{
        "module_id": "demo.echo", "target": "demo:echo", "description": "\u{4f60}\u{597d}",
        "documentation": "abc", "tags": ["safe"], "version": "1.2.3-rc.1+build.5",
        "input_schema": {"type":"object"}, "output_schema": {"type":"object"}
    }]});
    let handlers = HashMap::from([(
        "demo:echo".to_string(),
        TypedBindingHandler {
            handler: Arc::new(|value, _| Box::pin(async move { Ok(value) })),
            input_schema: None,
            output_schema: None,
        },
    )]);
    let yaml = |document: &serde_json::Value| serde_yaml_ng::to_string(document).unwrap();
    assert_eq!(loader.load_data(&accepted, true).unwrap().len(), 1);
    assert_eq!(
        loader
            .register_yaml_into(&yaml(&accepted), &Registry::new(), &handlers, None)
            .unwrap(),
        ["demo.echo"]
    );

    for (field, value, key) in [
        (
            "description",
            json!("\u{4f60}\u{597d}\u{554a}"),
            "description_max_length",
        ),
        ("documentation", json!("abcd"), "documentation_max_length"),
        ("tags", json!(["unsafe"]), "tags_pattern"),
        ("version", json!("1.2"), "version_require_semver"),
    ] {
        let mut invalid = accepted.clone();
        invalid["bindings"][0][field] = value;
        assert!(loader
            .load_data(&invalid, true)
            .unwrap_err()
            .to_string()
            .contains(key));
        let registry = Registry::new();
        let error = loader
            .register_yaml_into(&yaml(&invalid), &registry, &handlers, None)
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::official("BINDING_FILE_INVALID"));
        assert!(error.message.contains(key));
        assert!(registry.module_ids().is_empty());
    }
}

#[test]
fn an_invalid_configured_tag_pattern_fails_during_assembly() {
    let config = apcore_kit::config::Config::from_value(json!({
        "validation": {"binding": {"tags_pattern": "["}}
    }));
    let error = BindingLoader::with_config(&config).unwrap_err();
    assert_eq!(error.code, ErrorCode::official("BINDING_FILE_INVALID"));
    assert!(error.message.contains("validation.binding.tags_pattern"));
}
