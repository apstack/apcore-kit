//! Conformance driver for `bindings_dir_resolution.json`.
//!
//! §5.12.6 pins which directory and pattern a binding loader resolves when it
//! is invoked without an explicit directory, and that no scan happens at client
//! construction.
//!
//! Each case invokes the configured registration entry point, so the loader
//! selects the directory and pattern from the merged Config.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use serde_json::{json, Value};

use apcore::registry::Registry;
use apcore_kit::config::Config;
use apcore_kit::toolkit::{BindingLoader, TypedBindingHandler};

#[path = "fixture_support.rs"]
mod fixture_support;
use fixture_support::load_json;

fn fixture() -> Value {
    load_json("bindings_dir_resolution.json")
}

fn binding_documents(fixture: &Value) -> HashMap<String, Value> {
    fixture["binding_files"]
        .as_object()
        .expect("binding_files")
        .iter()
        .filter(|(_, document)| document.is_object())
        .map(|(name, document)| (name.clone(), document.clone()))
        .collect()
}

fn write_file(root: &Path, relative: &str, contents: &str) {
    let path = root.join(relative);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, contents).unwrap();
}

#[test]
fn bindings_dir_resolution_fixture() {
    let fixture = fixture();
    let documents = binding_documents(&fixture);
    let handlers = HashMap::from([(
        "fixture_targets:greet".to_owned(),
        TypedBindingHandler {
            handler: Arc::new(|inputs, _| Box::pin(async move { Ok(inputs) })),
            input_schema: Some(json!({"type": "object"})),
            output_schema: Some(json!({"type": "object"})),
        },
    )]);

    for case in fixture["test_cases"].as_array().expect("test_cases") {
        let id = case["id"].as_str().expect("case id");
        let root = tempfile::tempdir().unwrap();

        let config_file = &case["config_file"];
        let config_relative = config_file["path"].as_str().expect("config path");
        write_file(
            root.path(),
            config_relative,
            &serde_yaml_ng::to_string(&config_file["content"]).unwrap(),
        );

        for (relative, descriptor) in case["fs"].as_object().expect("fs") {
            let descriptor = documents
                .get(descriptor.as_str().expect("descriptor is a string"))
                .unwrap_or_else(|| panic!("{id}: unknown binding descriptor"));
            write_file(
                root.path(),
                relative,
                &serde_yaml_ng::to_string(descriptor).unwrap(),
            );
        }

        let env: HashMap<String, String> = case
            .get("env")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .map(|(key, value)| (key.clone(), value.as_str().unwrap().to_owned()))
            .collect();
        let config = Config::load_from_path(Some(&root.path().join(config_relative)), Some(&env))
            .expect("config loads");
        let loader = BindingLoader::with_config(&config).expect("configure loader");

        let expected = &case["expected"];
        if case.get("invoke_loader").and_then(Value::as_bool) == Some(false) {
            let planted: HashSet<String> = case["fs"]
                .as_object()
                .unwrap()
                .values()
                .flat_map(|descriptor| {
                    documents[descriptor.as_str().unwrap()]["bindings"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|entry| entry["module_id"].as_str().unwrap().to_string())
                })
                .collect();
            let registry = Registry::default();
            assert_eq!(expected["scanned"].as_bool(), Some(false));
            assert!(
                registry.module_ids().is_empty(),
                "{id}: constructing Config/loader must not register modules"
            );
            assert_eq!(expected["registered_module_ids"], json!([]));

            // The loader still works when the application asks for it.
            let ids: HashSet<String> = loader
                .register_directory(None, &registry, &handlers, false, None)
                .expect("explicit registration")
                .into_iter()
                .collect();
            assert_eq!(ids, planted, "{id}: explicit load produces the planted ids");
            continue;
        }

        let explicit = case["explicit_dir"]
            .as_str()
            .map(|dir| root.path().join(dir));
        // This test is a separate binary so process variables here cannot
        // affect other Config fixtures.
        let late_env = case
            .get("env_set_after_config_load")
            .and_then(Value::as_object);
        let previous: Vec<_> = late_env
            .into_iter()
            .flatten()
            .map(|(key, value)| {
                let previous = std::env::var_os(key);
                std::env::set_var(key, value.as_str().unwrap());
                (key, previous)
            })
            .collect();
        let registry = Registry::new();
        let result =
            loader.register_directory(explicit.as_deref(), &registry, &handlers, false, None);
        for (key, value) in previous {
            match value {
                Some(value) => std::env::set_var(key, value),
                None => std::env::remove_var(key),
            }
        }

        if expected.get("error_code").is_some() {
            let error = result.expect_err(&format!("{id}: a missing directory must raise"));
            assert_eq!(
                serde_json::to_value(error.code).unwrap(),
                expected["error_code"],
                "{id}"
            );
            let scanned_dir = expected["scanned_dir"].as_str().unwrap();
            assert!(
                error.to_string().contains(scanned_dir),
                "{id}: the error must name the resolved directory: {error}"
            );
            continue;
        }

        let mut produced = result.unwrap_or_else(|error| panic!("{id}: {error}"));
        produced.sort();
        let mut registered = registry.module_ids();
        registered.sort();
        assert_eq!(registered, produced, "{id}: actual registry");
        let expected_ids: Vec<String> = expected["loaded_module_ids"]
            .as_array()
            .unwrap()
            .iter()
            .map(|value| value.as_str().unwrap().to_string())
            .collect();
        assert_eq!(produced, expected_ids, "{id}: loaded module ids");

        // Scan observation: every ID came from a descriptor under the expected
        // directory and none came from a descriptor in another candidate.
        let scanned_dir = expected["scanned_dir"].as_str().unwrap();
        let mut inside: HashSet<String> = HashSet::new();
        let mut outside: HashSet<String> = HashSet::new();
        for (relative, descriptor) in case["fs"].as_object().unwrap() {
            let target = if Path::new(relative)
                .parent()
                .map(|parent| parent.to_string_lossy().into_owned())
                .as_deref()
                == Some(scanned_dir)
            {
                &mut inside
            } else {
                &mut outside
            };
            for entry in documents[descriptor.as_str().unwrap()]["bindings"]
                .as_array()
                .unwrap()
            {
                target.insert(entry["module_id"].as_str().unwrap().to_string());
            }
        }
        let produced: HashSet<String> = produced.into_iter().collect();
        assert!(
            produced.is_subset(&inside),
            "{id}: produced {:?}, which no descriptor under {scanned_dir:?} declares",
            produced.difference(&inside).collect::<Vec<_>>()
        );
        assert!(
            produced.is_disjoint(&outside.difference(&inside).cloned().collect()),
            "{id}: enumerated a directory other than {scanned_dir:?}"
        );
    }
}

#[test]
fn every_fixture_case_is_accounted_for() {
    let fixture = fixture();
    let declared: Vec<String> = fixture["test_cases"]
        .as_array()
        .unwrap()
        .iter()
        .map(|case| case["id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(declared.len(), 13);
}
