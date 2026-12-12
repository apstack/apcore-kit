//! Drive §9.8.2 prefix reservation and dispatch against an isolated Kit Config.

use apcore_kit::config::{Config, NamespaceRegistration};
use serde_json::{json, Value};

use crate::config_fixture_common::load_fixture;

#[test]
fn conformance_env_prefix_dispatch() {
    let fixture = load_fixture("env_prefix_dispatch.json");
    for case in fixture["test_cases"].as_array().expect("test_cases") {
        run_case(case);
    }
}

fn run_case(case: &Value) {
    let id = case["id"].as_str().expect("case id");
    let input = &case["input"];
    let expected = &case["expected"];
    let known = ["register_error_code", "values", "absent"];
    for key in expected.as_object().expect("expected").keys() {
        assert!(
            known.contains(&key.as_str()),
            "[{id}] unknown expectation {key}"
        );
    }

    let mut config = Config::new();
    let registrations = input["namespaces"].as_array().expect("namespaces");
    for (index, namespace) in registrations.iter().enumerate() {
        let result = config.register_namespace_full(NamespaceRegistration {
            name: namespace["name"].as_str().expect("name").into(),
            env_prefix: Some(namespace["env_prefix"].as_str().expect("env prefix").into()),
            max_depth: 32,
            ..NamespaceRegistration::default()
        });
        if let Some(code) = expected.get("register_error_code") {
            assert_eq!(
                index,
                registrations.len() - 1,
                "[{id}] error must finish registration"
            );
            assert_eq!(
                json!(result.expect_err("reserved prefix").code),
                *code,
                "[{id}]"
            );
            return;
        }
        result.unwrap_or_else(|error| panic!("[{id}] registration {index}: {error}"));
    }

    let env = input["env"]
        .as_object()
        .expect("env")
        .iter()
        .map(|(name, value)| (name.clone(), value.as_str().expect("env value").into()))
        .collect();
    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("apcore.yaml");
    std::fs::write(
        &path,
        serde_yaml_ng::to_string(&input["config_file"]).expect("yaml"),
    )
    .expect("write config");
    let config = config.load(Some(&path), Some(&env)).expect("config loads");
    if let Some(values) = expected.get("values") {
        for (path, value) in values.as_object().expect("values") {
            assert_eq!(config.get(path), Some(value), "[{id}] {path}");
        }
    }
    if let Some(paths) = expected.get("absent") {
        for path in paths.as_array().expect("absent paths") {
            let path = path.as_str().expect("path");
            assert!(config.get(path).is_none(), "[{id}] {path} must be absent");
        }
    }
}
