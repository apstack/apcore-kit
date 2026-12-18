//! Integration tests for BindingLoader with Registry and FunctionModule
//! using the canonical YAML format defined in protocol-spec §5.12.

use apcore::context::Context;
use apcore::errors::{ErrorCode, ModuleError};
use apcore::registry::registry::Registry;
use apcore_kit::toolkit::{BindingHandlerFn, BindingLoader, TypedBindingHandler};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn make_echo_handler() -> TypedBindingHandler {
    opaque_handler(Arc::new(|inputs: Value, _ctx: &Context<Value>| {
        Box::pin(async move { Ok(inputs) })
    }))
}

fn opaque_handler(handler: BindingHandlerFn) -> TypedBindingHandler {
    TypedBindingHandler {
        handler,
        input_schema: None,
        output_schema: None,
    }
}

fn make_error_handler() -> TypedBindingHandler {
    opaque_handler(Arc::new(|_inputs: Value, _ctx: &Context<Value>| {
        Box::pin(async move {
            Err(ModuleError::new(
                ErrorCode::GeneralInternalError,
                "handler intentionally failed".to_string(),
            ))
        })
    }))
}

// ---------------------------------------------------------------------------
// register_into_with_handlers (canonical YAML format)
// ---------------------------------------------------------------------------

#[test]
fn register_single_binding_into_registry() {
    let registry = Registry::new();
    let dir = tempfile::tempdir().unwrap();
    let file_path = dir.path().join("e.binding.yaml");
    std::fs::write(
        &file_path,
        r#"
spec_version: "1.0"
bindings:
  - module_id: test.echo
    target: "test.echo:handler"
    input_schema: {type: object}
    output_schema: {type: object}
"#,
    )
    .unwrap();

    let loader = BindingLoader::new();

    let mut handlers: HashMap<String, TypedBindingHandler> = HashMap::new();
    handlers.insert("test.echo:handler".to_string(), make_echo_handler());

    let count = loader
        .register_into(&file_path, &registry, &handlers, false, None)
        .unwrap();

    assert_eq!(count.len(), 1);
    assert!(registry.get("test.echo").unwrap().is_some());
}

#[test]
fn register_multiple_bindings_into_registry() {
    let registry = Registry::new();
    let dir = tempfile::tempdir().unwrap();
    let file_path = dir.path().join("multi.binding.yaml");
    std::fs::write(
        &file_path,
        r#"
spec_version: "1.0"
bindings:
  - module_id: test.b1
    target: "test.b1:handler"
    input_schema: {type: object}
    output_schema: {type: object}
  - module_id: test.b2
    target: "test.b2:handler"
    input_schema: {type: object}
    output_schema: {type: object}
  - module_id: test.b3
    target: "test.b3:handler"
    input_schema: {type: object}
    output_schema: {type: object}
"#,
    )
    .unwrap();

    let loader = BindingLoader::new();

    let mut handlers: HashMap<String, TypedBindingHandler> = HashMap::new();
    for tgt in ["test.b1:handler", "test.b2:handler", "test.b3:handler"] {
        handlers.insert(tgt.to_string(), make_echo_handler());
    }

    let count = loader
        .register_into(&file_path, &registry, &handlers, false, None)
        .unwrap();
    assert_eq!(count.len(), 3);
    assert!(registry.get("test.b1").unwrap().is_some());
    assert!(registry.get("test.b2").unwrap().is_some());
    assert!(registry.get("test.b3").unwrap().is_some());
}

#[test]
fn register_binding_with_top_level_description() {
    let registry = Registry::new();
    let dir = tempfile::tempdir().unwrap();
    let file_path = dir.path().join("d.binding.yaml");
    std::fs::write(
        &file_path,
        r#"
spec_version: "1.0"
bindings:
  - module_id: test.described
    target: "test.described:handler"
    input_schema: {type: object}
    output_schema: {type: object}
    description: "A well-described module"
    documentation: "Long-form details about this module."
"#,
    )
    .unwrap();

    let loader = BindingLoader::new();

    let mut handlers: HashMap<String, TypedBindingHandler> = HashMap::new();
    handlers.insert("test.described:handler".to_string(), make_echo_handler());

    let count = loader
        .register_into(&file_path, &registry, &handlers, false, None)
        .unwrap();
    assert_eq!(count.len(), 1);
    assert!(registry.get("test.described").unwrap().is_some());
}

#[test]
fn register_fails_when_handler_missing_for_target() {
    let registry = Registry::new();
    let dir = tempfile::tempdir().unwrap();
    let file_path = dir.path().join("nh.binding.yaml");
    std::fs::write(
        &file_path,
        r#"
spec_version: "1.0"
bindings:
  - module_id: test.x
    target: "test.x:needs_handler"
"#,
    )
    .unwrap();

    let loader = BindingLoader::new();

    let result = loader.register_into(&file_path, &registry, &HashMap::new(), false, None);
    assert!(result.is_err());
    let err = result.unwrap_err();
    assert_eq!(err.code, ErrorCode::official("BINDING_MODULE_NOT_FOUND"));
    assert!(err.message.contains("needs_handler"));
}

#[test]
fn registering_an_empty_directory_succeeds() {
    let dir = tempfile::tempdir().unwrap();
    let registry = Registry::new();
    let loader = BindingLoader::new();
    let count = loader
        .register_directory(Some(dir.path()), &registry, &HashMap::new(), false, None)
        .unwrap();
    assert_eq!(count.len(), 0);
}

#[test]
fn json_load_canonical_format() {
    let registry = Registry::new();
    let dir = tempfile::tempdir().unwrap();
    let file_path = dir.path().join("bindings.json");
    let body = json!({
        "spec_version": "1.0",
        "bindings": [
            {"module_id": "test.j", "target": "test.j:handler",
             "input_schema":{"type":"object"}, "output_schema":{"type":"object"}}
        ]
    });
    std::fs::write(&file_path, serde_json::to_string(&body).unwrap()).unwrap();

    let loader = BindingLoader::new();

    let mut handlers: HashMap<String, TypedBindingHandler> = HashMap::new();
    handlers.insert("test.j:handler".to_string(), make_echo_handler());

    let count = loader
        .register_into(&file_path, &registry, &handlers, false, None)
        .unwrap();
    assert_eq!(count.len(), 1);
    assert!(registry.get("test.j").unwrap().is_some());
}

// ---------------------------------------------------------------------------
// End-to-end: load YAML dir, register, execute
// ---------------------------------------------------------------------------

#[tokio::test]
async fn end_to_end_yaml_load_and_registry_execution() {
    let dir = tempfile::tempdir().unwrap();
    let yaml = r#"
spec_version: "1.0"
bindings:
  - module_id: test.yaml_echo
    target: "test.yaml_echo:echo_fn"
    description: Echo inputs back as output
    input_schema: {type: object}
    output_schema: {type: object}
"#;
    std::fs::write(dir.path().join("echo.binding.yaml"), yaml).unwrap();

    let loader = BindingLoader::new();
    assert_eq!(
        loader
            .load_directory(Some(dir.path()), true, false, None)
            .unwrap()
            .len(),
        1
    );

    let registry = Registry::new();
    let mut handlers: HashMap<String, TypedBindingHandler> = HashMap::new();
    handlers.insert("test.yaml_echo:echo_fn".to_string(), make_echo_handler());

    let registered = loader
        .register_directory(Some(dir.path()), &registry, &handlers, false, None)
        .unwrap();
    assert_eq!(registered.len(), 1);

    let module = registry
        .get("test.yaml_echo")
        .unwrap()
        .expect("module should be registered");
    let identity = apcore::context::Identity::new(
        "tester".to_string(),
        "service".to_string(),
        vec![],
        HashMap::new(),
    );
    let ctx: Context<Value> = Context::new(identity);
    let inputs = json!({"key": "value"});
    let output = module.execute(inputs.clone(), &ctx).await.unwrap();
    assert_eq!(output, inputs);
}

#[tokio::test]
async fn registered_handler_propagates_error() {
    let dir = tempfile::tempdir().unwrap();
    let yaml = r#"
spec_version: "1.0"
bindings:
  - module_id: test.failing
    target: "test.failing:fail_fn"
    input_schema: {type: object}
    output_schema: {type: object}
"#;
    std::fs::write(dir.path().join("fail.binding.yaml"), yaml).unwrap();

    let loader = BindingLoader::new();

    let registry = Registry::new();
    let mut handlers: HashMap<String, TypedBindingHandler> = HashMap::new();
    handlers.insert("test.failing:fail_fn".to_string(), make_error_handler());

    loader
        .register_directory(Some(dir.path()), &registry, &handlers, false, None)
        .unwrap();

    let module = registry
        .get("test.failing")
        .unwrap()
        .expect("module should be registered");
    let identity = apcore::context::Identity::new(
        "tester".to_string(),
        "service".to_string(),
        vec![],
        HashMap::new(),
    );
    let ctx: Context<Value> = Context::new(identity);
    let result = module.execute(json!({}), &ctx).await;
    assert!(result.is_err());
    assert!(result
        .unwrap_err()
        .message
        .contains("handler intentionally failed"));
}

#[test]
fn directory_registration_preserves_file_order_and_rejects_duplicates() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["second", "first"] {
        let yaml = format!(
            "spec_version: '1.0'\nbindings:\n  - module_id: dir.{name}\n    target: 'dir:echo'\n    input_schema: {{type: object}}\n    output_schema: {{type: object}}\n"
        );
        std::fs::write(dir.path().join(format!("{name}.binding.yaml")), yaml).unwrap();
    }
    let handlers = HashMap::from([("dir:echo".to_owned(), make_echo_handler())]);
    let registry = Registry::new();
    let loader = BindingLoader::new();
    let register =
        || loader.register_directory(Some(dir.path()), &registry, &handlers, false, None);
    assert_eq!(register().unwrap(), ["dir.first", "dir.second"]);
    assert_eq!(register().unwrap_err().code, ErrorCode::DuplicateModuleId);
    assert_eq!(registry.module_ids().len(), 2);
}
