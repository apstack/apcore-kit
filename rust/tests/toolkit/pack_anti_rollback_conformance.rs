//! Fixture driver for `packs/fixtures/anti_rollback_and_window.json`.

use apcore_kit::packs::{PackError, PackManager};
use serde_json::Value;

#[test]
fn anti_rollback_fixture() {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("repo root")
        .join("conformance/packs/fixtures/anti_rollback_and_window.json");
    let fx: Value =
        serde_json::from_str(&std::fs::read_to_string(path).expect("fixture")).expect("parse");
    let catalogs = fx["catalog_json"].as_object().expect("catalogs");
    let sources = fx["sources"].as_array().expect("sources").clone();
    for case in fx["cases"].as_array().expect("cases") {
        let mut manager = PackManager::new(
            sources.clone(),
            case.get("manager_options")
                .and_then(|m| m.get("host_api_version"))
                .and_then(Value::as_str)
                .unwrap_or(fx["host_api_version"].as_str().unwrap()),
            case.get("now_utc")
                .and_then(Value::as_str)
                .unwrap_or(fx["now_utc"].as_str().unwrap()),
        );
        if let Some(overrides) = case.get("source_overrides").and_then(Value::as_object) {
            manager.source_overrides = overrides.clone();
            if let Some(namespaces) = overrides
                .get("allowed_namespaces")
                .and_then(Value::as_array)
            {
                manager.allowed_namespaces = Some(
                    namespaces
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect(),
                );
            }
        }
        for step in case["steps"].as_array().expect("steps") {
            let expected = step
                .get("expect")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            let op = step["op"].as_str().expect("op");
            let result: Result<Value, PackError> = match op {
                "set_clock" => {
                    manager.set_clock(step["now_utc"].as_str().unwrap());
                    continue;
                }
                "check" => manager.check(
                    catalogs[step["catalog_ref"].as_str().unwrap()]
                        .as_str()
                        .unwrap(),
                    step.get("source_id")
                        .and_then(Value::as_str)
                        .unwrap_or("official"),
                    step.get("save_candidate").and_then(Value::as_str),
                ),
                "stage" => manager.stage(step["candidate"].as_str().unwrap(), "official"),
                "activate" => manager.activate(
                    step["pack_id"].as_str().unwrap(),
                    step["sequence"].as_u64().unwrap(),
                    step.get("consent_granted")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                ),
                "rollback" => manager.rollback(
                    step["pack_id"].as_str().unwrap(),
                    step["sequence"].as_u64().unwrap(),
                    step.get("consent_granted")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                ),
                "disable" => {
                    manager.disable(step["pack_id"].as_str().unwrap());
                    Ok(Value::Object(Default::default()))
                }
                "prune" => manager.prune(&[]),
                other => panic!("unhandled op {other}"),
            };
            match result {
                Ok(out) => {
                    for (key, value) in &expected {
                        if matches!(
                            key.as_str(),
                            "error" | "index_unchanged" | "watermarks_unchanged"
                        ) {
                            continue;
                        }
                        if let Some(actual) = out.get(key) {
                            assert_eq!(actual, value, "[{}] {key}", case["id"]);
                        }
                    }
                }
                Err(error) => {
                    assert_eq!(
                        Some(error.code.as_str()),
                        expected.get("error").and_then(Value::as_str),
                        "[{}]",
                        case["id"]
                    );
                }
            }
        }
    }
}
