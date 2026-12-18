//! Fixture driver for `packs/fixtures/archive_safety.json`.

use crate::packs::{extract_artifact, ArchiveLimits};
use base64::Engine;
use serde_json::Value;
use std::collections::HashMap;

#[test]
fn archive_safety_fixture() {
    let path = std::path::PathBuf::from(env!("APCORE_KIT_FIXTURE_ROOT"))
        .join("conformance/packs/fixtures/archive_safety.json");
    let fx: Value =
        serde_json::from_str(&std::fs::read_to_string(path).expect("fixture")).expect("parse");
    let source = fx["source_config"].as_object().expect("source_config");
    for case in fx["cases"].as_array().expect("cases") {
        if let Some(platforms) = case.get("platforms").and_then(Value::as_array) {
            let platform = if cfg!(target_os = "windows") {
                "win32"
            } else if cfg!(target_os = "macos") {
                "darwin"
            } else {
                "linux"
            };
            if !platforms
                .iter()
                .any(|value| value.as_str() == Some(platform))
            {
                continue;
            }
        }
        let mut limit_map = case
            .get("limits")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        if let Some(allowed) = case.get("allowed_extensions") {
            limit_map.insert("allowed_extensions".to_string(), allowed.clone());
        }
        if let Some(units) = case
            .get("windows_package_file_path_units")
            .and_then(Value::as_u64)
        {
            let relative = case
                .get("expected_files_utf8")
                .and_then(Value::as_object)
                .and_then(|files| files.keys().next())
                .map_or("readme.txt", String::as_str)
                .replace('/', "\\");
            let root_len = units.saturating_sub(1 + relative.len() as u64) as usize;
            let root = format!("C:\\{}", "a".repeat(root_len.saturating_sub(3)));
            limit_map.insert("package_root".to_string(), Value::String(root));
        }
        let limits = ArchiveLimits::from_options(&limit_map);
        let wire = base64::engine::general_purpose::STANDARD
            .decode(case["wire_base64"].as_str().expect("wire"))
            .expect("base64");
        let mut hooks = HashMap::new();
        let result = extract_artifact(
            case["catalog_json"].as_str().expect("catalog"),
            &wire,
            case.get("source_config")
                .and_then(Value::as_object)
                .unwrap_or(source),
            &limits,
            case.get("decryptor")
                .and_then(|value| value.get("kind"))
                .and_then(Value::as_str),
            case.get("validator").and_then(Value::as_str),
            &mut hooks,
        );
        if let Some(expected_error) = case.get("expected_error").and_then(Value::as_str) {
            match result {
                Ok(_) => panic!("[{}] expected {expected_error}, got success", case["id"]),
                Err(error) => assert_eq!(error.code, expected_error, "[{}]", case["id"]),
            }
            continue;
        }
        match result {
            Ok(files) => {
                let expected = case["expected_files_utf8"]
                    .as_object()
                    .expect("expected files");
                assert_eq!(files.len(), expected.len(), "[{}]", case["id"]);
                for (name, content) in expected {
                    assert_eq!(
                        files.get(name).map(String::as_str),
                        content.as_str(),
                        "[{}] {name}",
                        case["id"]
                    );
                }
                for (hook, count) in case
                    .get("expected_hook_calls")
                    .and_then(Value::as_object)
                    .into_iter()
                    .flatten()
                {
                    assert_eq!(
                        hooks.get(hook).copied(),
                        count.as_u64().map(|v| v as usize),
                        "[{}] {hook}",
                        case["id"]
                    );
                }
            }
            Err(error) => panic!("[{}] unexpected error {}", case["id"], error.code),
        }
    }
}
