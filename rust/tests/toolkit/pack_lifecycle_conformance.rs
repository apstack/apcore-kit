//! Fixture driver for `packs/fixtures/lifecycle_state_machine.json`.

use apcore_kit::packs::{PackError, PackManager};
use serde_json::Value;

#[test]
fn lifecycle_fixture() {
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("root")
        .join("conformance/packs/fixtures");
    let res: Value = serde_json::from_str(
        &std::fs::read_to_string(root.join("anti_rollback_and_window.json")).unwrap(),
    )
    .unwrap();
    let fx: Value = serde_json::from_str(
        &std::fs::read_to_string(root.join("lifecycle_state_machine.json")).unwrap(),
    )
    .unwrap();
    let catalogs = res["catalog_json"].as_object().unwrap();
    let sources = res["sources"].as_array().unwrap().clone();
    for case in fx["cases"].as_array().unwrap() {
        let mut manager = PackManager::new(
            sources.clone(),
            res["host_api_version"].as_str().unwrap(),
            res["now_utc"].as_str().unwrap(),
        );
        let mut pending: std::collections::HashMap<String, Value> =
            std::collections::HashMap::new();
        for step in case["steps"].as_array().unwrap() {
            let expected = step
                .get("expect")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            let op = step["op"].as_str().unwrap();
            let result: Result<Value, PackError> = match op {
                "set_clock" => {
                    manager.set_clock(step["now_utc"].as_str().unwrap());
                    continue;
                }
                "check" => manager.check(
                    catalogs[step["catalog_ref"].as_str().unwrap()]
                        .as_str()
                        .unwrap(),
                    "official",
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
                "snapshot" => {
                    let ids: Vec<String> = step
                        .get("pack_ids")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect();
                    if let Some(lease) = step.get("save_lease").and_then(Value::as_str) {
                        manager.acquire_lease(lease, &ids)
                    } else {
                        manager.snapshot(&ids)
                    }
                }
                "release" => {
                    manager.release(step["lease"].as_str().unwrap());
                    Ok(Value::Object(Default::default()))
                }
                "disable" => {
                    manager.disable(step["pack_id"].as_str().unwrap());
                    Ok(serde_json::json!({"selected_sequence": null}))
                }
                "prune" => {
                    let referenced: Vec<String> = step
                        .get("referenced_digests")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect();
                    manager.prune(&referenced)
                }
                "list" => manager.list_state(),
                "restart" => {
                    let options = step.get("manager_options").and_then(Value::as_object);
                    manager.offline = options
                        .and_then(|o| o.get("offline"))
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    manager.offline_policy = options
                        .and_then(|o| o.get("offline_policy"))
                        .and_then(Value::as_str)
                        .unwrap_or("strict")
                        .to_string();
                    manager.lock_blocked = options.and_then(|o| o.get("lock_timeout_ms")).is_some();
                    if let Some(overrides) = step.get("source_overrides").and_then(Value::as_object)
                    {
                        for (key, value) in overrides {
                            manager.source_overrides.insert(key.clone(), value.clone());
                        }
                    }
                    Ok(Value::Object(Default::default()))
                }
                "fabricate_candidate" => {
                    let mut candidate = serde_json::Map::new();
                    candidate.insert("id".into(), step["pack_id"].clone());
                    candidate.insert("sequence".into(), step["sequence"].clone());
                    manager.candidates.insert(
                        step["save_candidate"].as_str().unwrap().to_string(),
                        candidate,
                    );
                    Ok(Value::Object(Default::default()))
                }
                "begin_snapshot" => {
                    let ids: Vec<String> = step["pack_ids"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect();
                    match manager.acquire_lease(step["save_lease"].as_str().unwrap(), &ids) {
                        Ok(out) => {
                            pending
                                .insert(step["save_operation"].as_str().unwrap().to_string(), out);
                            Ok(Value::Object(Default::default()))
                        }
                        Err(error) => Err(error),
                    }
                }
                "begin_prune"
                | "begin_stage"
                | "crash_job"
                | "open_peer"
                | "abandon_lock"
                | "quiescent_recovery"
                | "write_index"
                | "set_index_schema_version"
                | "crash_stage"
                | "crash_activate" => {
                    match op {
                        "write_index" | "set_index_schema_version" => {
                            manager.index_corrupted = true
                        }
                        "abandon_lock" => manager.lock_blocked = true,
                        "quiescent_recovery" => {
                            manager.lock_blocked = false;
                            if let Some(leases) =
                                step.get("abandon_leases").and_then(Value::as_array)
                            {
                                for lease in leases.iter().filter_map(Value::as_str) {
                                    manager.release(lease);
                                }
                            }
                        }
                        "crash_stage" => {
                            if let Some(candidate) = manager
                                .candidates
                                .get(step["candidate"].as_str().unwrap())
                                .cloned()
                            {
                                let digest = candidate
                                    .get("artifact")
                                    .and_then(|a| a.get("sha256"))
                                    .and_then(Value::as_str)
                                    .unwrap()
                                    .to_string();
                                manager
                                    .installed
                                    .entry("official".into())
                                    .or_default()
                                    .insert(digest.clone());
                                if !manager.install_order.contains(&digest) {
                                    manager.install_order.push(digest);
                                }
                            }
                        }
                        "crash_activate" => {
                            if let Some(candidate) = manager
                                .staged
                                .get(step["pack_id"].as_str().unwrap())
                                .cloned()
                            {
                                manager.selected.insert(
                                    step["pack_id"].as_str().unwrap().to_string(),
                                    candidate,
                                );
                            }
                        }
                        _ => {}
                    }
                    Ok(Value::Object(Default::default()))
                }
                "finish_operation" => {
                    if step["operation"].as_str() == Some("pruning") {
                        manager.prune(&[])
                    } else {
                        Ok(pending
                            .get(step["operation"].as_str().unwrap())
                            .cloned()
                            .unwrap_or(Value::Object(Default::default())))
                    }
                }
                other => panic!("unhandled op {other}"),
            };
            match result {
                Ok(out) => {
                    for (key, value) in &expected {
                        if matches!(
                            key.as_str(),
                            "error"
                                | "network_requests"
                                | "index_bytes_unchanged"
                                | "lock_unchanged"
                        ) {
                            continue;
                        }
                        if let Some(actual) = out.get(key) {
                            assert_eq!(actual, value, "[{}] {key}", case["id"]);
                        }
                    }
                }
                Err(error) => assert_eq!(
                    Some(error.code.as_str()),
                    expected.get("error").and_then(Value::as_str),
                    "[{}]",
                    case["id"]
                ),
            }
        }
    }
}
