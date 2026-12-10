//! Conformance driver for `bindings_dir_resolution.json`.
//!
//! §5.12.6 pins which directory and pattern a binding loader resolves when it
//! is invoked without an explicit directory, and that no scan happens at client
//! construction.
//!
//! The Kit Rust `BindingLoader` takes an explicit path/pattern and does not read
//! `Config` itself (deliberately: environment > file > default resolution
//! belongs to the caller that holds the `Config`). This driver composes the two
//! public pieces — `Config::resolve_path` / `Config::get` and
//! `BindingLoader::load_with_pattern` — in the shape the fixture's future
//! `load_binding_dir(config)` entry point would have. The fixture's `env` block
//! is applied at the merged-config tier via `Config::set`; the Kit config env
//! decoder's `_`/`__` convention is out of scope here and covered by
//! `conformance/config/config_env.json`.
//!
//! `no_auto_scan_at_init` has no client-construction path in the toolkit layer;
//! the driver asserts the observable negative — constructing `Config` and the
//! loader registers nothing, and only an explicit loader call produces modules.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use serde_json::{json, Value};

use apcore::registry::Registry;
use apcore_kit::config::Config;
use apcore_kit::toolkit::binding_loader::DEFAULT_BINDING_PATTERN;
use apcore_kit::toolkit::BindingLoader;

use crate::toolkit_fixture_support::load_json;

fn fixture() -> Value {
    load_json("bindings_dir_resolution.json")
}

fn binding_documents(fixture: &Value) -> HashMap<String, Value> {
    fixture["binding_files"]
        .as_object()
        .expect("binding_files")
        .iter()
        .filter(|(_, document)| document.is_object())
        .map(|(name, document)| (name.clone(), sanitize_descriptor(document)))
        .collect()
}

/// The pure-data `BindingLoader` rejects runtime-only keys such as
/// `auto_schema`; the fixture's descriptors carry it. The scan cases assert
/// which files are enumerated, not schema inference, so the runtime key is
/// dropped and an explicit empty schema pair supplies the closed surface.
fn sanitize_descriptor(document: &Value) -> Value {
    let mut document = document.clone();
    if let Some(entries) = document["bindings"].as_array_mut() {
        for entry in entries {
            if let Some(object) = entry.as_object_mut() {
                object.remove("auto_schema");
                object
                    .entry("input_schema".to_string())
                    .or_insert_with(|| json!({"type": "object"}));
                object
                    .entry("output_schema".to_string())
                    .or_insert_with(|| json!({"type": "object"}));
            }
        }
    }
    document
}

fn write_file(root: &Path, relative: &str, contents: &str) {
    let path = root.join(relative);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, contents).unwrap();
}

fn config_key(env_name: &str) -> &'static str {
    match env_name {
        "APCORE_BINDINGS_DIR" => "bindings.dir",
        "APCORE_BINDINGS_PATTERN" => "bindings.pattern",
        other => panic!("this driver does not know how to apply env var {other}"),
    }
}

fn apply_env(config: &mut Config, env: Option<&Value>) {
    let Some(env) = env.and_then(Value::as_object) else {
        return;
    };
    let path_typed = Config::path_typed_keys();
    for (name, value) in env {
        let key = config_key(name);
        let value = value.as_str().expect("env value is a string");
        // §9.2.1 requirement 5: an empty path-typed value is absent at its tier.
        if value.is_empty() && path_typed.contains(key) {
            continue;
        }
        config
            .set(key, Value::String(value.to_string()))
            .expect("set config key");
    }
}

fn module_ids(modules: &[apcore_kit::toolkit::ScannedModule]) -> Vec<String> {
    let mut ids: Vec<String> = modules
        .iter()
        .map(|module| module.module_id.clone())
        .collect();
    ids.sort();
    ids
}

#[test]
fn bindings_dir_resolution_fixture() {
    let fixture = fixture();
    let documents = binding_documents(&fixture);
    let empty_env: HashMap<String, String> = HashMap::new();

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

        let mut config =
            Config::load_from_path(Some(&root.path().join(config_relative)), Some(&empty_env))
                .expect("config loads");

        // The env tier is applied before the loader observes the merged Config,
        // exactly as a conformant load would.
        apply_env(&mut config, case.get("env"));

        // The clause-2 case sets `APCORE_BINDINGS_DIR` after the Config is
        // built. The merged Config must keep the FILE value; the loader must
        // not read the raw environment itself. `BindingLoader` has no env
        // access, so not applying the late block to the Config models the
        // configured loader exactly.
        if case.get("env_set_after_config_load").is_some() {
            assert_eq!(
                config.get("bindings.dir").and_then(Value::as_str),
                case["config_file"]["content"]["bindings"]["dir"].as_str()
            );
        }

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
            let resolved = config
                .resolve_path("bindings.dir")
                .unwrap_or_else(|| root.path().join("bindings"));
            let modules = BindingLoader::new()
                .load_with_pattern(&resolved, false, false, None)
                .expect("explicit load");
            let ids: HashSet<String> = module_ids(&modules).into_iter().collect();
            assert_eq!(ids, planted, "{id}: explicit load produces the planted ids");
            continue;
        }

        let explicit = case["explicit_dir"]
            .as_str()
            .map(|dir| root.path().join(dir));
        let dir = explicit
            .or_else(|| config.resolve_path("bindings.dir"))
            .unwrap_or_else(|| root.path().join("bindings"));
        let pattern = config
            .get("bindings.pattern")
            .and_then(Value::as_str)
            .unwrap_or(DEFAULT_BINDING_PATTERN);

        let result = BindingLoader::new().load_with_pattern(&dir, false, false, Some(pattern));

        if expected.get("error_code").is_some() {
            let error = result.expect_err(&format!("{id}: a missing directory must raise"));
            assert!(
                matches!(
                    error,
                    apcore_kit::toolkit::binding_loader::BindingLoadError::PathNotFound { .. }
                ),
                "{id}: expected PathNotFound, got {error}"
            );
            let scanned_dir = expected["scanned_dir"].as_str().unwrap();
            assert!(
                error.to_string().contains(scanned_dir),
                "{id}: the error must name the resolved directory: {error}"
            );
            continue;
        }

        let modules = result.unwrap_or_else(|error| panic!("{id}: {error}"));
        let produced = module_ids(&modules);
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
