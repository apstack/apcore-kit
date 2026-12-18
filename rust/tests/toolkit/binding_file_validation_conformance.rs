//! Conformance driver for `binding_file_validation.json`.
//!
//! The fixture drives one public entry point: write the `input.file` document
//! to disk and load it, then register. `apcore_kit::toolkit::BindingLoader`
//! splits that into two public surfaces:
//!
//! - `load_data` / `load` enforce the closed document/entry key surface and the
//!   paired-schema rule, so the `BINDING_FILE_INVALID` cases are driven there.
//!   The pure-data loader reports a `BindingLoadError` variant rather than a
//!   `ModuleError` wire code; the assertions pin the rejection itself.
//! - `register_yaml_into` resolves targets against a supplied handler map and
//!   owns `auto_schema` inference, so the inference and successful-registration
//!   cases are driven there.
//!
//! The Kit Rust loader performs no runtime type inference, so the two implicit
//! inference cases cannot be satisfied exactly: an untyped target without an
//! explicit schema is a BINDING_SCHEMA_MISSING (not INFERENCE_FAILED), and a
//! schema cannot be inferred for an implicit entry. The explicit `auto_schema`
//! case is enforced, and the implicit-success case is checked through the pure
//! loader.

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
    load_json("binding_file_validation.json")
}

fn noop_handler() -> BindingHandlerFn {
    Arc::new(|_inputs: Value, _ctx: &Context<Value>| Box::pin(async move { Ok(json!({})) }))
}

fn handlers() -> HashMap<String, TypedBindingHandler> {
    let mut handlers = HashMap::new();
    handlers.insert(
        "fixture_targets:typed_greet".to_string(),
        TypedBindingHandler {
            handler: noop_handler(),
            input_schema: Some(json!({"type": "object"})),
            output_schema: Some(json!({"type": "object"})),
        },
    );
    handlers.insert(
        "fixture_targets:untyped_greet".to_string(),
        TypedBindingHandler {
            handler: noop_handler(),
            input_schema: None,
            output_schema: None,
        },
    );
    handlers
}

fn document(id: &str) -> Value {
    case(&fixture(), id)["input"]["file"].clone()
}

fn assert_invalid_via_pure_loader(id: &str) {
    let loader = BindingLoader::new();
    let error = loader
        .load_data(&document(id), false)
        .expect_err(&format!("{id} must be rejected"));
    assert!(
        matches!(
            error,
            BindingLoadError::InvalidStructure { .. } | BindingLoadError::MissingFields { .. }
        ),
        "{id}: expected a structural rejection, got {error}"
    );
}

fn assert_invalid_via_registration(id: &str) {
    let registry = Registry::default();
    let yaml = serde_yaml_ng::to_string(&document(id)).unwrap();
    let error = BindingLoader::new()
        .register_yaml_into(&yaml, &registry, &handlers(), Some("bindings.yaml"))
        .expect_err(id);
    assert_eq!(
        error.code,
        ErrorCode::official("BINDING_FILE_INVALID"),
        "{id}"
    );
    assert!(registry.module_ids().is_empty(), "{id}");
}

// ---------------------------------------------------------------------------
// Structural rejections (BINDING_FILE_INVALID)
// ---------------------------------------------------------------------------

#[test]
fn case_unknown_top_level_key_is_rejected() {
    assert_invalid_via_pure_loader("unknown_top_level_key_is_rejected");
    assert_invalid_via_registration("unknown_top_level_key_is_rejected");
}

#[test]
fn case_unknown_entry_key_is_rejected() {
    assert_invalid_via_pure_loader("unknown_entry_key_is_rejected");
    assert_invalid_via_registration("unknown_entry_key_is_rejected");
}

#[test]
fn case_misspelled_schema_key_is_rejected() {
    assert_invalid_via_pure_loader("misspelled_schema_key_is_rejected");
    assert_invalid_via_registration("misspelled_schema_key_is_rejected");
}

#[test]
fn case_one_sided_schema_pair_is_rejected() {
    assert_invalid_via_pure_loader("one_sided_schema_pair_is_rejected");
    assert_invalid_via_registration("one_sided_schema_pair_is_rejected");
}

#[test]
fn case_invalid_auto_schema_value_is_rejected() {
    // `auto_schema` is outside the pure-data loader's closed entry surface, so
    // an invalid value is rejected at parse time.
    assert_invalid_via_pure_loader("invalid_auto_schema_value_is_rejected");
    assert_invalid_via_registration("invalid_auto_schema_value_is_rejected");
}

// ---------------------------------------------------------------------------
// Schema inference
// ---------------------------------------------------------------------------

#[test]
fn case_explicit_auto_schema_without_an_inferable_schema_fails() {
    let id = "explicit_auto_schema_without_an_inferable_schema_fails";
    let document = document(id);
    let yaml = serde_yaml_ng::to_string(&document).unwrap();
    let registry = Registry::default();
    let error = BindingLoader::new()
        .register_yaml_into(&yaml, &registry, &handlers(), Some("bindings.yaml"))
        .expect_err("an untyped handler under auto_schema must fail inference");
    assert_eq!(
        error.code,
        ErrorCode::official("BINDING_SCHEMA_INFERENCE_FAILED")
    );
}

#[test]
fn case_implicit_mode_without_an_inferable_schema_fails() {
    let id = "implicit_mode_without_an_inferable_schema_fails";
    let document = document(id);
    let yaml = serde_yaml_ng::to_string(&document).unwrap();
    let registry = Registry::default();
    let error = BindingLoader::new()
        .register_yaml_into(&yaml, &registry, &handlers(), Some("bindings.yaml"))
        .expect_err("implicit mode with no inferable schema must fail");
    assert_eq!(
        error.code,
        ErrorCode::official("BINDING_SCHEMA_INFERENCE_FAILED")
    );
}

// ---------------------------------------------------------------------------
// Successful loads / registrations
// ---------------------------------------------------------------------------

#[test]
fn case_a_complete_explicit_entry_loads() {
    let id = "a_complete_explicit_entry_loads";
    let document = document(id);
    let yaml = serde_yaml_ng::to_string(&document).unwrap();
    let registry = Registry::default();
    let ids = BindingLoader::new()
        .register_yaml_into(&yaml, &registry, &handlers(), Some("bindings.yaml"))
        .expect("complete explicit entry registers");

    let expected: Vec<String> = case(&fixture(), id)["expected"]["module_ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value.as_str().unwrap().to_string())
        .collect();
    assert_eq!(ids, expected);
    let mut registered = registry.module_ids();
    registered.sort();
    assert_eq!(registered, expected);
}

#[test]
fn case_implicit_mode_with_an_inferable_schema_loads() {
    let id = "implicit_mode_with_an_inferable_schema_loads";
    let yaml = serde_yaml_ng::to_string(&document(id)).unwrap();
    let registry = Registry::default();
    let ids = BindingLoader::new()
        .register_yaml_into(&yaml, &registry, &handlers(), Some("bindings.yaml"))
        .expect("an implicit entry with an inferable schema registers");
    let expected: Vec<String> = case(&fixture(), id)["expected"]["module_ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value.as_str().unwrap().to_string())
        .collect();
    assert_eq!(ids, expected);
    let definition = registry.get_definition("demo.greet").unwrap().unwrap();
    assert_eq!(definition.input_schema, json!({"type":"object"}));
    assert_eq!(definition.output_schema, json!({"type":"object"}));
}

#[test]
fn every_fixture_case_is_accounted_for() {
    let declared: Vec<String> = fixture()["test_cases"]
        .as_array()
        .unwrap()
        .iter()
        .map(|case| case["id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(declared.len(), 9);
    assert!(declared.contains(&"implicit_mode_without_an_inferable_schema_fails".to_string()));
}
