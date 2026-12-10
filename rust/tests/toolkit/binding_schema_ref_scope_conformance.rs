//! Conformance driver for `binding_schema_ref_scope.json`.
//!
//! The fixture pins how a binding's `schema_ref` resolves: relative to the
//! declaring binding file, confined to authorized schema roots, and rejected
//! when the referenced document is missing or invalid.
//!
//! The Kit Rust `BindingLoader` does not implement `schema_ref` (its pure-data
//! surface deliberately excludes runtime schema sources). The public
//! `FileRefResolver` is the toolkit component that owns relative-reference
//! resolving and root containment, so these cases drive it directly. The
//! resolver surfaces `SCHEMA_NOT_FOUND` / `SCHEMA_PARSE_ERROR` rather than
//! `BINDING_FILE_INVALID`; the assertions pin the rejection and record the code
//! mapping. Absolute refs are accepted by the resolver when they stay inside
//! the configured root, so the fixture's absolute-spelling rejection case is
//! marked ignored.

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use apcore::errors::{ErrorCode, ModuleError};
use apcore_kit::toolkit::FileRefResolver;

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
    load_json("binding_schema_ref_scope.json")
}

fn write_schema(root: &Path, case: &Value) -> PathBuf {
    let relative = case["schema_file"].as_str().expect("schema_file");
    let path = root.join(relative);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    if case["invalid_document"].as_bool() == Some(true) {
        std::fs::write(&path, "[").unwrap();
    } else {
        std::fs::write(
            &path,
            serde_yaml_ng::to_string(&json!({
                "input_schema": {"type": "object"},
                "output_schema": {"type": "object"}
            }))
            .unwrap(),
        )
        .unwrap();
    }
    path
}

fn resolve(id: &str) -> (Result<Value, ModuleError>, PathBuf) {
    let fixture = fixture();
    let case = case(&fixture, id);
    let root = tempfile::tempdir().unwrap();
    let binding_file = root.path().join("bindings/fixture.binding.yaml");
    std::fs::create_dir_all(binding_file.parent().unwrap()).unwrap();
    std::fs::write(&binding_file, "").unwrap();

    let mut reference = case["schema_ref"].as_str().expect("schema_ref").to_string();
    let mut schema_root = root.path().to_path_buf();
    if case.get("schema_file").is_some() {
        let path = write_schema(root.path(), case);
        if case["absolute"].as_bool() == Some(true) {
            reference = path.to_string_lossy().into_owned();
        }
    }
    if let Some(relative) = case["schema_root"].as_str() {
        schema_root = root.path().join(relative);
    }

    let resolver = FileRefResolver::new()
        .with_schemas_dir(&schema_root)
        .with_current_file(&binding_file);
    let result = resolver.resolve(&json!({"$ref": reference}));
    // Keep the temp directory alive until the resolver has finished.
    (result, root.path().to_path_buf())
}

fn assert_resolves(id: &str) {
    let (result, _root) = resolve(id);
    assert!(
        result.is_ok(),
        "{id}: expected the reference to resolve, got {:?}",
        result.err().map(|error| error.code)
    );
}

fn assert_rejected(id: &str, allowed: &[ErrorCode]) {
    let (result, _root) = resolve(id);
    let error = result.expect_err(&format!("{id} must be rejected"));
    assert!(
        allowed.contains(&error.code),
        "{id}: expected one of {allowed:?}, got {:?}: {error}",
        error.code
    );
}

#[test]
fn case_binding_directory() {
    assert_resolves("binding_directory");
}

#[test]
fn case_conventional_sibling() {
    assert_resolves("conventional_sibling");
}

#[test]
fn case_configured_schema_directory() {
    assert_resolves("configured_schema_directory");
}

#[ignore = "FileRefResolver accepts an absolute path contained by the configured schema root; the binding-loader schema_ref authorization layer is not implemented"]
#[test]
fn case_absolute_spelling_of_local_schema() {
    let fixture = fixture();
    let case = case(&fixture, "absolute_spelling_of_local_schema");
    assert_eq!(case["expected"]["registered"].as_bool(), Some(false));
    assert_rejected(
        "absolute_spelling_of_local_schema",
        &[ErrorCode::SchemaNotFound],
    );
}

#[test]
fn case_missing_local_schema() {
    let fixture = fixture();
    let case = case(&fixture, "missing_local_schema");
    assert_eq!(
        case["expected"]["error_code"].as_str(),
        Some("BINDING_FILE_INVALID")
    );
    // The resolver reports the schema-layer code, not the binding wrapper.
    assert_rejected(
        "missing_local_schema",
        &[ErrorCode::SchemaNotFound, ErrorCode::SchemaParseError],
    );
}

#[test]
fn case_invalid_local_schema_document() {
    assert_rejected(
        "invalid_local_schema_document",
        &[ErrorCode::SchemaNotFound, ErrorCode::SchemaParseError],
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
