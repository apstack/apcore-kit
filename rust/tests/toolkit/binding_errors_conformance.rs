//! Conformance driver for `binding_errors.json`.
//!
//! The fixture pins the error code and (for some cases) the message for each
//! binding failure. The Kit Rust surface splits these across two public paths:
//! the metadata scan and trusted registration. The registration tests check
//! wire codes and the error messages defined by the fixture.

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::{json, Value};

use apcore::context::Context;
use apcore::errors::ErrorCode;
use apcore::registry::Registry;
use apcore_kit::toolkit::binding_loader::BindingLoadError;
use apcore_kit::toolkit::{BindingHandlerFn, BindingLoader, TypedBindingHandler};

use crate::toolkit_fixture_support::load_json;

fn case<'a>(fixture: &'a Value, id: &str) -> &'a Value {
    fixture["test_cases"]
        .as_array()
        .expect("test_cases array")
        .iter()
        .find(|case| case["id"].as_str() == Some(id))
        .unwrap_or_else(|| panic!("fixture is missing case {id}"))
}

fn fixture() -> Value {
    load_json("binding_errors.json")
}

fn noop_handler() -> BindingHandlerFn {
    Arc::new(|_inputs: Value, _ctx: &Context<Value>| Box::pin(async move { Ok(json!({})) }))
}

fn typed(target: &str, schemas: bool) -> HashMap<String, TypedBindingHandler> {
    let mut handlers = HashMap::new();
    handlers.insert(
        target.to_string(),
        TypedBindingHandler {
            handler: noop_handler(),
            input_schema: schemas.then(|| json!({"type": "object"})),
            output_schema: schemas.then(|| json!({"type": "object"})),
        },
    );
    handlers
}

#[test]
fn case_binding_file_invalid_missing_bindings_key() {
    let fixture = fixture();
    let case = case(&fixture, "binding_file_invalid_missing_bindings_key");
    assert_eq!(case["error_code"].as_str(), Some("BINDING_FILE_INVALID"));
    let error = BindingLoader::new()
        .load_data(&json!({"spec_version": "1.0"}), false)
        .expect_err("a document without 'bindings' must be rejected");
    assert!(matches!(error, BindingLoadError::InvalidStructure { .. }));
    assert!(
        error.to_string().contains("bindings"),
        "message must identify the missing key: {error}"
    );
    let error = BindingLoader::new()
        .register_yaml_into(
            "spec_version: '1.0'",
            &Registry::new(),
            &HashMap::new(),
            case["input"]["file_path"].as_str(),
        )
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::official("BINDING_FILE_INVALID"));
    assert_eq!(error.message, case["expected_message"].as_str().unwrap());
}

#[test]
fn case_binding_schema_mode_conflict() {
    let fixture = fixture();
    let case = case(&fixture, "binding_schema_mode_conflict");
    let input = &case["input"];
    let module_id = input["module_id"].as_str().unwrap();
    let document = json!({
        "spec_version": "1.0",
        "bindings": [{
            "module_id": module_id,
            "target": "myapp:func",
            "auto_schema": true,
            "input_schema": {"type": "object"},
            "output_schema": {"type": "object"}
        }]
    });
    let yaml = serde_yaml_ng::to_string(&document).unwrap();
    let registry = Registry::default();
    let error = BindingLoader::new()
        .register_yaml_into(
            &yaml,
            &registry,
            &typed("myapp:func", true),
            input["file_path"].as_str(),
        )
        .expect_err("auto_schema plus an explicit schema pair is a conflict");
    assert_eq!(
        error.code,
        ErrorCode::official("BINDING_SCHEMA_MODE_CONFLICT")
    );
    assert_eq!(error.message, case["expected_message"].as_str().unwrap());
}

#[test]
fn case_binding_schema_inference_failed_python() {
    let fixture = fixture();
    let case = case(&fixture, "binding_schema_inference_failed_python");
    let input = &case["input"];
    let module_id = input["module_id"].as_str().unwrap();
    let target = input["target"].as_str().unwrap();
    let document = json!({
        "spec_version": "1.0",
        "bindings": [{
            "module_id": module_id,
            "target": target,
            "auto_schema": true
        }]
    });
    let yaml = serde_yaml_ng::to_string(&document).unwrap();
    let registry = Registry::default();
    let error = BindingLoader::new()
        .register_yaml_into(
            &yaml,
            &registry,
            &typed(target, false),
            input["file_path"].as_str(),
        )
        .expect_err("an untyped target under auto_schema must fail inference");
    assert_eq!(
        error.code,
        ErrorCode::official("BINDING_SCHEMA_INFERENCE_FAILED")
    );
    let message = error.to_string();
    assert!(message.contains(module_id), "{message}");
    assert!(message.contains(target), "{message}");
    for fragment in case["expected_message_contains"].as_array().unwrap() {
        assert!(
            error.message.contains(fragment.as_str().unwrap()),
            "{error}"
        );
    }
    assert_eq!(error.details["file_path"], input["file_path"]);
}

#[cfg(feature = "app")]
#[test]
fn case_pipeline_handler_not_supported_rust() {
    let fixture = fixture();
    let case = case(&fixture, "pipeline_handler_not_supported_rust");
    let cfg = apcore_kit::config::Config::from_value(json!({
        "pipeline": {
            "steps": [{
                "name": case["input"]["step_name"],
                "handler": case["input"]["handler_path"],
                "after": "execute",
            }]
        }
    }));
    let error = apcore_kit::app::AppBuilder::new()
        .with_config(std::sync::Arc::new(cfg))
        .with_sys_modules(false)
        .build()
        .unwrap_err();
    assert_eq!(error.wire_code(), "CONFIG_INVALID");
    assert!(error.message.contains("pipeline"), "{error}");
}

#[test]
fn case_binding_invalid_target_missing_colon() {
    let fixture = fixture();
    let case = case(&fixture, "binding_invalid_target_missing_colon");
    let target = case["input"]["target"].as_str().unwrap();
    let yaml = serde_yaml_ng::to_string(&json!({
        "bindings": [{"module_id":"app.probe", "target": target}]
    }))
    .unwrap();
    let error = BindingLoader::new()
        .register_yaml_into(&yaml, &Registry::new(), &HashMap::new(), None)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::official("BINDING_INVALID_TARGET"));
    assert!(
        error.to_string().contains(target),
        "message must name the target: {error}"
    );
}

#[test]
fn case_binding_module_not_found() {
    let fixture = fixture();
    let case = case(&fixture, "binding_module_not_found");
    let module_path = case["input"]["module_path"].as_str().unwrap();
    let target = format!("{module_path}:func");
    let document = json!({
        "spec_version": "1.0",
        "bindings": [{
            "module_id": "app.thing",
            "target": target
        }]
    });
    let yaml = serde_yaml_ng::to_string(&document).unwrap();
    let registry = Registry::default();
    let error = BindingLoader::new()
        .register_yaml_into(&yaml, &registry, &HashMap::new(), Some("bindings.yaml"))
        .expect_err("a missing handler must fail");
    assert_eq!(error.code, ErrorCode::official("BINDING_MODULE_NOT_FOUND"));
    assert!(
        error.to_string().contains(module_path),
        "message must name the target: {error}"
    );
}

#[test]
fn every_fixture_case_is_accounted_for() {
    let declared: Vec<String> = fixture()["test_cases"]
        .as_array()
        .unwrap()
        .iter()
        .map(|case| case["id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(declared.len(), 6);
}
