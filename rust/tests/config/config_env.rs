//! Drive the shared env conversion fixtures against instance-scoped Kit Config.

use std::collections::HashMap;

use apcore_kit::config::{Config, EnvStyle, NamespaceRegistration};
use serde_json::Value;

use crate::config_fixture_common::load_fixture;

#[test]
fn conformance_config_env() {
    let fixture = load_fixture("config_env.json");
    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("apcore.yaml");
    std::fs::write(&path, "apcore:\n  version: '1.0.0'\n").expect("write config");

    for case in fixture["test_cases"].as_array().expect("test_cases") {
        let id = case["id"].as_str().expect("case id");
        let variable = case["env_var"].as_str().expect("env_var");
        let mut config = Config::new();
        for namespace in fixture["namespaces"].as_array().expect("namespaces") {
            let name = namespace["name"].as_str().expect("name");
            let env_map = namespace["env_map"].as_object().map(|map| {
                map.iter()
                    .map(|(key, value)| (key.clone(), value.as_str().expect("mapped path").into()))
                    .collect()
            });
            match name {
                "global" => config
                    .register_env_map(env_map.expect("global map"))
                    .unwrap(),
                // The Core-owned observability keys are already present in Kit's
                // canonical defaults and reached by the APCORE_ fallback.
                "observability" => {}
                _ => {
                    let prefix = namespace["env_prefix"].as_str().expect("env prefix");
                    let style = case["env_style"].as_str().filter(|_| {
                        variable
                            .strip_prefix(prefix)
                            .is_some_and(|suffix| suffix.starts_with('_'))
                    });
                    config
                        .register_namespace_full(NamespaceRegistration {
                            name: name.into(),
                            env_prefix: Some(prefix.into()),
                            env_style: match style {
                                Some("nested") => EnvStyle::Nested,
                                Some("flat") => EnvStyle::Flat,
                                Some("auto") | None => EnvStyle::Auto,
                                Some(other) => panic!("[{id}] unknown style {other}"),
                            },
                            max_depth: usize::try_from(
                                namespace["max_depth"].as_u64().unwrap_or(5),
                            )
                            .unwrap(),
                            env_map,
                            ..NamespaceRegistration::default()
                        })
                        .unwrap();
                }
            }
        }
        let env = HashMap::from([(
            variable.into(),
            case["env_value"].as_str().expect("env_value").into(),
        )]);
        let baseline = config
            .clone()
            .load(Some(&path), None)
            .expect("load baseline");
        let config = config
            .load(Some(&path), Some(&env))
            .expect("load config with env");
        match case["expected_path"].as_str() {
            Some(key) => {
                let actual = config
                    .get(key)
                    .unwrap_or_else(|| panic!("[{id}] missing {key}"));
                let actual = match actual {
                    Value::String(text) => text.clone(),
                    other => other.to_string(),
                };
                assert_eq!(
                    Some(actual.as_str()),
                    case["expected_value"].as_str(),
                    "[{id}] {key}"
                );
            }
            None => assert_eq!(
                config.as_value(),
                baseline.as_value(),
                "[{id}] unexpected override"
            ),
        }
    }
}
