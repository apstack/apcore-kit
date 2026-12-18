//! Drive A14 through both public on-disk document loaders.

use apcore_kit::config::Config;
#[cfg(feature = "toolkit")]
use apcore_kit::toolkit::SchemaLoader;
use serde_json::{json, Value};
use std::fs;

use crate::config_fixture_common;

#[test]
fn document_version_negotiation() {
    let fixture = config_fixture_common::load_fixture("document_version_negotiation.json");
    for case in fixture["test_cases"].as_array().unwrap() {
        if case["format"] != "config" {
            continue;
        }
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("apcore.yaml");
        let mut document = json!({"apcore": {"project": {"name": "conformance"}}});
        if let Some(version) = case.get("version") {
            document["apcore"]["version"] = version.clone();
        }
        fs::write(&path, serde_json::to_vec(&document).unwrap()).unwrap();
        let result = Config::load_from_path(Some(&path), None);
        let actual = result.err().map_or(Value::Null, |error| json!(error.code));
        assert_eq!(actual, case["expected"]["error_code"], "{}", case["id"]);
    }
}

#[cfg(feature = "toolkit")]
#[test]
fn schema_document_version_negotiation() {
    let fixture = config_fixture_common::load_fixture("document_version_negotiation.json");
    for case in fixture["test_cases"].as_array().unwrap() {
        if case["format"] != "schema" {
            continue;
        }
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("example.schema.yaml");
        let mut document = json!({
            "module_id": "example",
            "description": "Conformance example",
            "input_schema": {"type": "object"},
            "output_schema": {"type": "object"}
        });
        if let Some(version) = case.get("version") {
            document["version"] = version.clone();
        }
        fs::write(&path, serde_json::to_vec(&document).unwrap()).unwrap();
        let result = SchemaLoader::new()
            .with_schemas_dir(root.path())
            .load("example");
        let actual = result.err().map_or(Value::Null, |error| json!(error.code));
        assert_eq!(actual, case["expected"]["error_code"], "{}", case["id"]);
    }
}
