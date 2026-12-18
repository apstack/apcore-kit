//! Canonical host schema structure assertions moved from Core.
//!
//! Core keeps only `module-schema.schema.json`. Host configuration, ACL,
//! binding, metadata, and system-module schemas are owned here.

use apcore_kit::core::ExecutorSettings;

use crate::config_fixture_common::schemas_root;

fn load(name: &str) -> serde_json::Value {
    let path = schemas_root().join(format!("{name}.schema.json"));
    let raw = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("reading {}: {e}", path.display()));
    serde_json::from_str(&raw).expect("schema parses")
}

fn required(schema: &serde_json::Value) -> Vec<String> {
    schema["required"]
        .as_array()
        .unwrap_or_else(|| panic!("schema has no required array"))
        .iter()
        .map(|value| {
            value
                .as_str()
                .expect("required entries are strings")
                .to_string()
        })
        .collect()
}

#[test]
fn acl_config_schema_structure() {
    let schema = load("acl-config");
    assert!(required(&schema).iter().any(|key| key == "rules"));
    for key in ["rules", "default_effect", "audit"] {
        assert!(
            schema["properties"].get(key).is_some(),
            "acl-config missing {key}"
        );
    }
}

#[test]
fn apcore_config_requires_only_keys_without_defaults() {
    let schema = load("apcore-config");
    assert_eq!(required(&schema), vec!["version", "project"]);
    let defaults = load("defaults");
    for key in required(&schema) {
        assert!(
            defaults["properties"].get(&key).is_none(),
            "apcore-config required key {key} has a canonical default"
        );
    }
}

#[test]
fn binding_schema_structure() {
    let schema = load("binding");
    assert!(required(&schema).iter().any(|key| key == "bindings"));
    let entry = required(&schema["$defs"]["BindingEntry"]);
    assert!(entry.iter().any(|key| key == "module_id"));
    assert!(entry.iter().any(|key| key == "target"));
}

#[test]
fn module_meta_schema_structure() {
    let schema = load("module-meta");
    for key in ["description", "dependencies", "annotations", "version"] {
        assert!(
            schema["properties"].get(key).is_some(),
            "module-meta missing {key}"
        );
    }
}

#[test]
fn defaults_schema_namespaces_and_executor_limits() {
    let schema = load("defaults");
    for namespace in ["extensions", "schema", "acl", "executor", "observability"] {
        assert!(
            schema["properties"].get(namespace).is_some(),
            "defaults missing namespace {namespace}"
        );
    }

    let settings = ExecutorSettings::default();
    if let Some(value) = schema["properties"]["executor"]["properties"]["max_call_depth"]
        .get("default")
        .and_then(serde_json::Value::as_u64)
    {
        assert_eq!(value, u64::from(settings.max_call_depth));
    }
    if let Some(value) = schema["properties"]["executor"]["properties"]["default_timeout"]
        .get("default")
        .and_then(serde_json::Value::as_u64)
    {
        assert_eq!(value, settings.default_timeout);
    }
}

#[test]
fn system_module_output_schema_structure() {
    let cases = [
        (
            "sys-control-update-config",
            vec!["success", "key", "old_value", "new_value"],
        ),
        ("sys-control-reload-module", vec!["success", "module_id"]),
        (
            "sys-control-toggle-feature",
            vec!["success", "module_id", "enabled"],
        ),
        ("sys-health-summary", vec!["project", "summary", "modules"]),
        (
            "sys-health-module",
            vec![
                "module_id",
                "status",
                "total_calls",
                "error_count",
                "error_rate",
            ],
        ),
        ("sys-manifest-module", vec!["module_id", "description"]),
        (
            "sys-manifest-full",
            vec!["project_name", "module_count", "modules"],
        ),
    ];
    for (name, expected) in cases {
        let actual = required(&load(name));
        for key in expected {
            assert!(actual.iter().any(|got| got == key), "{name} missing {key}");
        }
    }
}
