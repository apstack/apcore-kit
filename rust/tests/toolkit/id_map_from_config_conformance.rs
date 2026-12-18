//! Conformance driver for `id_map_from_config.json`.
//!
//! §9.1.1 `id_map.overrides` must reach the ID-map mechanism through the
//! configuration path, not only through a constructor argument. Every case
//! discovers from a real tree with a real `apcore.yaml` and reads the produced
//! module IDs.
//!
//! Two Kit-Rust shapes differ from the fixture's prose and are adapted here:
//!
//! - `DefaultDiscoverer` reads an ID map with an `overrides:` list (or a flat
//!   mapping); the canonical fixture writes a `mappings:` list. The driver
//!   writes the Kit-accepted map shape so the config→mechanism path is exercised;
//!   accepting `mappings` is a missing feature.
//! - The Kit config env decoder is out of scope (see `conformance/config`), so
//!   the fixture's `env` block is applied at the merged-config tier.

use apcore_kit::toolkit::Discoverer;
use std::collections::HashMap;
use std::sync::Arc;

use serde_json::{json, Value};

use apcore_kit::config::Config;
use apcore_kit::toolkit::{DefaultDiscoverer, DiscoveredFile};

use crate::toolkit_fixture_support::{load_json, probe_module};

fn fixture() -> Value {
    load_json("id_map_from_config.json")
}

fn case<'a>(fixture: &'a Value, id: &str) -> &'a Value {
    fixture["test_cases"]
        .as_array()
        .expect("test_cases array")
        .iter()
        .find(|case| case["id"].as_str() == Some(id))
        .unwrap_or_else(|| panic!("fixture is missing case {id}"))
}

fn id_map_document(entries: &[Value]) -> Value {
    let overrides: Vec<Value> = entries
        .iter()
        .map(|entry| {
            json!({
                // The driver contract swaps `.py` for the SDK extension.
                "file": entry["file"].as_str().unwrap().replace(".py", ".rs"),
                "id": entry["id"],
            })
        })
        .collect();
    json!({"overrides": overrides})
}

fn build_tree(root: &std::path::Path) {
    let leaf = root.join("ext").join("executor").join("orig");
    std::fs::create_dir_all(&leaf).unwrap();
    std::fs::write(leaf.join("mod.rs"), "// discovery probe\n").unwrap();
}

async fn resolved_ids(id: &str) -> Result<Vec<String>, apcore::errors::ModuleError> {
    let fixture = fixture();
    let case = case(&fixture, id);
    let input = &case["input"];

    let root = tempfile::tempdir().unwrap();
    build_tree(root.path());

    std::fs::write(
        root.path().join("map.yaml"),
        serde_yaml_ng::to_string(&id_map_document(&[json!({
            "file": "executor/orig/mod.py",
            "id": "executor.renamed.mod"
        })]))
        .unwrap(),
    )
    .unwrap();
    std::fs::write(
        root.path().join("explicit.yaml"),
        serde_yaml_ng::to_string(&id_map_document(&[json!({
            "file": "executor/orig/mod.py",
            "id": "executor.explicit.mod"
        })]))
        .unwrap(),
    )
    .unwrap();
    if let Some(entries) = input["config_map_entries"].as_array() {
        std::fs::write(
            root.path().join("map.yaml"),
            serde_yaml_ng::to_string(&id_map_document(entries)).unwrap(),
        )
        .unwrap();
    }

    let mut document = json!({
        "version": "1.0",
        "project": {"name": "id-map-probe"},
        "extensions": {"root": "./ext"}
    });
    if input["declare_override"].as_bool() == Some(true) {
        document["id_map"] = json!({"overrides": "./map.yaml"});
    }
    std::fs::write(
        root.path().join("apcore.yaml"),
        serde_yaml_ng::to_string(&document).unwrap(),
    )
    .unwrap();

    let empty_env: HashMap<String, String> = HashMap::new();
    let mut config =
        Config::load_from_path(Some(&root.path().join("apcore.yaml")), Some(&empty_env))
            .expect("config loads");

    // Apply the fixture's env block at the merged-config tier (§9.8 key
    // spelling is a config concern, covered by conformance/config).
    if let Some(env) = input.get("env").and_then(Value::as_object) {
        for (name, value) in env {
            assert_eq!(name, "APCORE_ID__MAP_OVERRIDES");
            let value = value.as_str().unwrap();
            if value.is_empty() {
                // §9.2.1 requirement 5: an empty path-typed override is absent.
                continue;
            }
            config
                .set("id_map.overrides", Value::String(value.to_string()))
                .unwrap();
        }
    }

    let explicit_argument = input["explicit_argument"].as_bool() == Some(true);
    let extensions_root = root.path().join(
        config
            .get("extensions.root")
            .and_then(Value::as_str)
            .unwrap(),
    );

    let mut discoverer = DefaultDiscoverer::from_config(&config)
        .with_extensions(&[".rs"])
        .with_factory(Arc::new(|_file: &DiscoveredFile| Ok(Some(probe_module()))));
    if explicit_argument {
        discoverer = discoverer.with_id_map(Some(root.path().join("explicit.yaml")));
    }

    let roots = vec![extensions_root.to_string_lossy().into_owned()];
    discoverer.discover(&roots).await.map(|modules| {
        let mut ids: Vec<String> = modules.into_iter().map(|module| module.name).collect();
        ids.sort();
        ids
    })
}

fn expected(id: &str) -> Vec<String> {
    let fixture = fixture();
    let case = case(&fixture, id);
    case["expected"]["module_ids"]
        .as_array()
        .expect("module_ids")
        .iter()
        .map(|value| value.as_str().unwrap().to_string())
        .collect()
}

#[tokio::test]
async fn case_no_override_key_leaves_the_derived_id() {
    let id = "no_override_key_leaves_the_derived_id";
    assert_eq!(resolved_ids(id).await.expect("discovery"), expected(id));
}

#[tokio::test]
async fn case_the_config_key_reaches_the_id_map() {
    let id = "the_config_key_reaches_the_id_map";
    assert_eq!(resolved_ids(id).await.expect("discovery"), expected(id));
}

#[tokio::test]
async fn case_an_explicit_argument_wins_over_the_config() {
    let id = "an_explicit_argument_wins_over_the_config";
    assert_eq!(resolved_ids(id).await.expect("discovery"), expected(id));
}

#[tokio::test]
async fn case_an_explicit_argument_works_with_no_config_key() {
    let id = "an_explicit_argument_works_with_no_config_key";
    assert_eq!(resolved_ids(id).await.expect("discovery"), expected(id));
}

#[tokio::test]
async fn case_file_is_relative_to_the_extension_root() {
    let id = "file_is_relative_to_the_extension_root";
    assert_eq!(resolved_ids(id).await.expect("discovery"), expected(id));
}

#[tokio::test]
async fn case_an_empty_env_value_falls_through_to_the_file() {
    let id = "an_empty_env_value_falls_through_to_the_file";
    assert_eq!(resolved_ids(id).await.expect("discovery"), expected(id));
}

#[tokio::test]
async fn case_a_non_empty_env_value_still_overrides_the_file() {
    let id = "a_non_empty_env_value_still_overrides_the_file";
    assert_eq!(resolved_ids(id).await.expect("discovery"), expected(id));
}

#[test]
fn every_fixture_case_is_accounted_for() {
    assert_eq!(fixture()["test_cases"].as_array().unwrap().len(), 7);
}
