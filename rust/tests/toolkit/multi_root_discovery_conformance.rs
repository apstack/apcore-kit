//! Conformance driver for `multi_root_discovery.json`.
//!
//! §9.1.1 `extensions.roots` — multi-root discovery with namespace isolation.
//! Every case builds a real directory tree and a real `apcore.yaml`, loads the
//! document through the Kit `Config`, and drives `DefaultDiscoverer` (the
//! public discovery entry point) rather than calling `scan_multi_root`
//! directly. The two roots derive the SAME unprefixed ID on purpose, so the
//! namespace prefix is observable rather than cosmetic.

use std::sync::Arc;

use serde_json::{json, Value};

use apcore::registry::Discoverer;
use apcore_kit::config::Config;
use apcore_kit::toolkit::{DefaultDiscoverer, DiscoveredFile};

use crate::toolkit_fixture_support::{load_json, probe_module};

fn fixture() -> Value {
    load_json("multi_root_discovery.json")
}

fn case<'a>(fixture: &'a Value, id: &str) -> &'a Value {
    fixture["test_cases"]
        .as_array()
        .expect("test_cases array")
        .iter()
        .find(|case| case["id"].as_str() == Some(id))
        .unwrap_or_else(|| panic!("fixture is missing case {id}"))
}

fn build_tree(root: &std::path::Path) {
    for name in ["alpha", "beta"] {
        let leaf = root.join(name).join("executor").join("svc");
        std::fs::create_dir_all(&leaf).unwrap();
        std::fs::write(leaf.join("mod.rs"), "// discovery probe\n").unwrap();
    }
}

fn resolved(root: &std::path::Path, relative: &str) -> String {
    root.join(relative).to_string_lossy().into_owned()
}

async fn discover(id: &str) -> Result<Vec<String>, apcore::errors::ModuleError> {
    let fixture = fixture();
    let case = case(&fixture, id);
    let extensions = case["input"]["extensions"].clone();

    let root = tempfile::tempdir().unwrap();
    build_tree(root.path());
    std::fs::write(
        root.path().join("apcore.yaml"),
        serde_yaml_ng::to_string(&json!({
            "version": "1.0",
            "project": {"name": "multi-root-probe"},
            "extensions": extensions
        }))
        .unwrap(),
    )
    .unwrap();

    let empty: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    let config = Config::load_from_path(Some(&root.path().join("apcore.yaml")), Some(&empty))
        .expect("config loads");

    let roots: Vec<String> = if let Some(entries) = extensions["roots"].as_array() {
        entries
            .iter()
            .map(|entry| match entry {
                Value::String(path) => resolved(root.path(), path),
                Value::Object(object) => {
                    resolved(root.path(), object["root"].as_str().expect("root path"))
                }
                other => panic!("unknown root entry {other}"),
            })
            .collect()
    } else {
        vec![resolved(
            root.path(),
            extensions["root"].as_str().expect("extensions.root"),
        )]
    };

    let discoverer = DefaultDiscoverer::from_config(&config)
        .with_extensions(&[".rs"])
        .with_factory(Arc::new(|_file: &DiscoveredFile| Ok(Some(probe_module()))));

    let mut names: Vec<String> = discoverer
        .discover(&roots)
        .await?
        .into_iter()
        .map(|module| module.name)
        .collect();
    names.sort();
    Ok(names)
}

#[tokio::test]
async fn case_a_single_root_derives_no_namespace() {
    let result = discover("a_single_root_derives_no_namespace").await;
    assert_eq!(
        result.expect("discovery succeeds"),
        vec!["executor.svc.mod".to_string()]
    );
}

#[tokio::test]
async fn case_string_entries_derive_the_namespace_from_the_last_path_segment() {
    let result = discover("string_entries_derive_the_namespace_from_the_last_path_segment").await;
    assert_eq!(
        result.expect("discovery succeeds"),
        vec![
            "alpha.executor.svc.mod".to_string(),
            "beta.executor.svc.mod".to_string()
        ]
    );
}

#[tokio::test]
async fn case_object_entries_carry_an_explicit_namespace() {
    let result = discover("object_entries_carry_an_explicit_namespace").await;
    assert_eq!(
        result.expect("discovery succeeds"),
        vec![
            "aa.executor.svc.mod".to_string(),
            "bb.executor.svc.mod".to_string()
        ]
    );
}

#[tokio::test]
async fn case_the_two_element_shapes_mix_in_one_list() {
    let result = discover("the_two_element_shapes_mix_in_one_list").await;
    assert_eq!(
        result.expect("discovery succeeds"),
        vec![
            "alpha.executor.svc.mod".to_string(),
            "bb.executor.svc.mod".to_string()
        ]
    );
}

#[tokio::test]
async fn case_a_duplicate_namespace_is_rejected() {
    let fixture = fixture();
    let case = case(&fixture, "a_duplicate_namespace_is_rejected");
    let needle = case["expected"]["error_message_contains"]
        .as_str()
        .expect("error_message_contains");
    let result = discover("a_duplicate_namespace_is_rejected").await;
    let error = result.expect_err("a duplicate namespace must be rejected");
    assert!(
        error.to_string().contains(needle),
        "message must contain {needle:?}: {error}"
    );
}

#[tokio::test]
async fn case_roots_takes_precedence_over_root() {
    let result = discover("roots_takes_precedence_over_root").await;
    assert_eq!(
        result.expect("discovery succeeds"),
        vec!["beta.executor.svc.mod".to_string()]
    );
}

#[test]
fn every_fixture_case_is_accounted_for() {
    assert_eq!(fixture()["test_cases"].as_array().unwrap().len(), 6);
}
