//! Driver for `env_prefix_dispatch.json` — namespace-mode environment dispatch
//! (PROTOCOL_SPEC §9.8.2 rules 3 and 4, D-146).
//!
//! Namespace registration and the `APCORE` prefix reservation are process-wide
//! and permanent, so **each case runs in its own child process**. The parent
//! re-executes this test binary with the case id in an environment variable;
//! the child performs one case and exits, leaving the next one a clean
//! registry.

use apcore::config::{Config, EnvStyle, NamespaceRegistration};
use serde_json::{json, Value};

use crate::config_fixture_common::load_fixture;

const CHILD_CASE: &str = "APCORE_KIT_CONFORMANCE_ENV_DISPATCH_CASE";
const TEST_PATH: &str = "config_env_prefix_dispatch::conformance_env_prefix_dispatch";

fn cases(fixture: &Value) -> Vec<Value> {
    fixture["test_cases"]
        .as_array()
        .expect("test_cases")
        .clone()
}

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .expect("string array")
        .iter()
        .map(|entry| entry.as_str().expect("string").to_string())
        .collect()
}

fn run_case(case: &Value) {
    let id = case["id"].as_str().expect("case id");
    let input = &case["input"];
    let expected = &case["expected"];
    let known = ["register_error_code", "values", "absent"];
    for key in expected.as_object().expect("expected").keys() {
        assert!(
            known.contains(&key.as_str()),
            "[{id}] fixture uses expectation `{key}` this driver does not know"
        );
    }

    for (name, _) in std::env::vars().filter(|(name, _)| name.starts_with("APCORE")) {
        std::env::remove_var(name);
    }

    let registrations = input["namespaces"].as_array().expect("namespaces");
    for (index, namespace) in registrations.iter().enumerate() {
        let result = Config::register_namespace(NamespaceRegistration {
            name: namespace["name"].as_str().expect("name").into(),
            env_prefix: Some(namespace["env_prefix"].as_str().expect("env_prefix").into()),
            defaults: None,
            schema: None,
            env_style: EnvStyle::Auto,
            max_depth: 32,
            env_map: None,
        });
        if let Some(code) = expected.get("register_error_code") {
            assert_eq!(
                index,
                registrations.len() - 1,
                "[{id}] the error case must finish on the final registration"
            );
            assert_eq!(
                json!(result.expect_err("reserved prefix").code),
                *code,
                "[{id}] register error code"
            );
            return;
        }
        result.unwrap_or_else(|error| panic!("[{id}] registration {index}: {error}"));
    }

    for (name, value) in input["env"].as_object().expect("env") {
        std::env::set_var(name, value.as_str().expect("env value"));
    }

    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("apcore.yaml");
    std::fs::write(
        &path,
        serde_yaml_ng::to_string(&input["config_file"]).expect("yaml"),
    )
    .expect("write config");
    let config = Config::load(&path).expect("config loads");

    if let Some(values) = expected.get("values") {
        for (path, value) in values.as_object().expect("values") {
            assert_eq!(config.get(path), Some(value.clone()), "[{id}] {path}");
        }
    }
    if let Some(paths) = expected.get("absent") {
        for path in strings(paths) {
            assert!(config.get(&path).is_none(), "[{id}] {path} must be absent");
        }
    }
}

#[test]
fn conformance_env_prefix_dispatch() {
    let fixture = load_fixture("env_prefix_dispatch.json");

    if let Ok(id) = std::env::var(CHILD_CASE) {
        let case = cases(&fixture)
            .into_iter()
            .find(|case| case["id"] == id)
            .unwrap_or_else(|| panic!("unknown case id {id}"));
        run_case(&case);
        return;
    }

    let mut failures = Vec::new();
    for case in cases(&fixture) {
        let id = case["id"].as_str().expect("case id");
        let status = std::process::Command::new(std::env::current_exe().expect("current exe"))
            .args(["--exact", TEST_PATH, "--nocapture"])
            .env(CHILD_CASE, id)
            .status()
            .expect("spawn child");
        if !status.success() {
            failures.push(id.to_string());
        }
    }
    assert!(failures.is_empty(), "failed isolated cases: {failures:?}");
}
