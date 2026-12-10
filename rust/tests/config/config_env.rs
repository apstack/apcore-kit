//! Driver for `config_env.json` — environment-variable to Config path mapping
//! (Algorithm A12-NS, PROTOCOL_SPEC §9.8).
//!
//! Adapted from Core's `tests/conformance_test.rs` section 10. The namespace
//! registry is process-global, so this driver owns a dedicated test binary.
//! Per-style cases are re-anchored onto a **shadow** namespace with the same
//! `max_depth` and the same env-var suffix; only the namespace segment
//! differs, so §9.8's suffix algorithm still decides the outcome while the
//! fixture's `mcp` namespace is not re-registered.

use std::collections::HashMap;

use apcore::config::{Config, EnvStyle, NamespaceRegistration};
use serde_json::Value;

use crate::config_fixture_common::load_fixture;

fn env_style_from_fixture(id: &str, style: &str) -> EnvStyle {
    match style {
        "flat" => EnvStyle::Flat,
        "nested" => EnvStyle::Nested,
        "auto" => EnvStyle::Auto,
        other => panic!(
            "FAIL [{id}]: config_env declares env_style {other:?}, which this driver does not \
             know — teach the driver, do not skip it"
        ),
    }
}

/// The fixture namespace whose `env_prefix` owns `env_var` (longest match),
/// as `(name, env_prefix, max_depth)`.
fn owning_namespace(id: &str, fixture: &Value, env_var: &str) -> (String, String, usize) {
    let owner = fixture["namespaces"]
        .as_array()
        .expect("namespaces")
        .iter()
        .filter(|namespace| namespace["name"].as_str() != Some("global"))
        .filter(|namespace| {
            namespace
                .get("env_prefix")
                .and_then(Value::as_str)
                .is_some_and(|prefix| env_var.starts_with(prefix))
        })
        .max_by_key(|namespace| namespace["env_prefix"].as_str().unwrap_or_default().len())
        .unwrap_or_else(|| {
            panic!("FAIL [{id}]: no fixture namespace declares a prefix owning {env_var:?}")
        });
    #[allow(clippy::cast_possible_truncation)] // max_depth from fixtures is a small integer
    let max_depth = owner.get("max_depth").and_then(Value::as_u64).unwrap_or(5) as usize;
    (
        owner["name"].as_str().expect("name").to_string(),
        owner["env_prefix"]
            .as_str()
            .expect("env_prefix")
            .to_string(),
        max_depth,
    )
}

/// Register a per-style shadow of the namespace that owns the case's env var.
fn shadow_namespace_for_style(
    id: &str,
    fixture: &Value,
    env_var: &str,
    style: &str,
) -> (String, String, String, String) {
    let (owner_name, owner_prefix, max_depth) = owning_namespace(id, fixture, env_var);
    let shadow_name = format!("{owner_name}{style}");
    let shadow_prefix = format!("{owner_prefix}{}", style.to_uppercase());
    // Duplicate registration is expected when several cases share a style;
    // the registry rejects it and the first registration stands.
    let _ = Config::register_namespace(NamespaceRegistration {
        name: shadow_name.clone(),
        env_prefix: Some(shadow_prefix.clone()),
        defaults: None,
        schema: None,
        env_style: env_style_from_fixture(id, style),
        max_depth,
        env_map: None,
    });
    (shadow_name, shadow_prefix, owner_name, owner_prefix)
}

#[test]
fn conformance_config_env() {
    let fixture = load_fixture("config_env.json");

    for namespace in fixture["namespaces"].as_array().expect("namespaces") {
        let name = namespace["name"].as_str().expect("name");
        let env_prefix = namespace
            .get("env_prefix")
            .and_then(Value::as_str)
            .map(String::from);
        #[allow(clippy::cast_possible_truncation)]
        let max_depth = namespace
            .get("max_depth")
            .and_then(Value::as_u64)
            .unwrap_or(5) as usize;
        let env_map = namespace
            .get("env_map")
            .and_then(Value::as_object)
            .map(|map| {
                map.iter()
                    .map(|(key, value)| {
                        (key.clone(), value.as_str().unwrap_or_default().to_string())
                    })
                    .collect::<HashMap<String, String>>()
            });

        // `global` carries only the bare-variable env_map; its keys are
        // top-level, not a `global.` namespace.
        if name == "global" {
            if let Some(mapping) = env_map {
                let _ = Config::env_map(mapping);
            }
            continue;
        }

        // A namespace can be registered only once per process; duplicates from
        // the built-in registration stand.
        let _ = Config::register_namespace(NamespaceRegistration {
            name: name.to_string(),
            env_prefix,
            defaults: None,
            schema: None,
            env_style: EnvStyle::Auto,
            max_depth,
            env_map,
        });
    }

    for case in fixture["test_cases"].as_array().expect("test_cases") {
        let id = case["id"].as_str().expect("case id");
        let mut env_var = case["env_var"].as_str().expect("env_var").to_string();
        let env_value = case["env_value"].as_str().expect("env_value");

        let mut expected_path = case
            .get("expected_path")
            .and_then(Value::as_str)
            .map(String::from);
        if let Some(style) = case.get("env_style").and_then(Value::as_str) {
            let (shadow_name, shadow_prefix, owner_name, owner_prefix) =
                shadow_namespace_for_style(id, &fixture, &env_var, style);
            env_var = format!("{shadow_prefix}{}", &env_var[owner_prefix.len()..]);
            expected_path = expected_path.map(|path| {
                path.strip_prefix(&format!("{owner_name}.")).map_or_else(
                    || panic!("FAIL [{id}]: expected_path {path:?} is not under {owner_name:?}"),
                    |rest| format!("{shadow_name}.{rest}"),
                )
            });
        }
        let expected_value = case.get("expected_value").and_then(Value::as_str);

        std::env::set_var(&env_var, env_value);
        let config = {
            let dir = std::env::temp_dir().join("apcore_kit_conformance_config_env");
            std::fs::create_dir_all(&dir).expect("temp dir");
            let yaml_path = dir.join("apcore.yaml");
            std::fs::write(
                &yaml_path,
                "executor:\n  max_call_depth: 32\n  max_module_repeat: 3\napcore:\n  version: \"1.0.0\"\n",
            )
            .expect("write config");
            Config::load(&yaml_path).expect("config loads")
        };
        std::env::remove_var(&env_var);

        if let (Some(path), Some(value)) = (expected_path.as_deref(), expected_value) {
            let actual = config.get(path).unwrap_or_else(|| {
                panic!(
                    "FAIL [{id}]: expected path {path:?} to have a value, got None. \
                     env_var={env_var}, env_value={env_value}"
                )
            });
            let actual = match actual {
                Value::String(text) => text.clone(),
                Value::Bool(flag) => flag.to_string(),
                Value::Number(number) => number.to_string(),
                other => other.to_string(),
            };
            assert_eq!(
                actual, value,
                "FAIL [{id}]: path {path:?} expected {value:?}, got {actual:?}"
            );
        }
    }
}
