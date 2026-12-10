//! Fixture driver for `skill_sync.json`.

use apcore_kit::toolkit::skill_sync::{SkillSync, SkillSyncErrorCode, SyncOptions, SyncTarget};
use serde_json::Value;
use std::collections::HashMap;

fn fixture() -> Value {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("repo root")
        .join("conformance/cli/fixtures/skill_sync.json");
    serde_json::from_str(&std::fs::read_to_string(path).expect("fixture")).expect("parse")
}

fn platform() -> &'static str {
    if cfg!(target_os = "macos") {
        "darwin"
    } else if cfg!(target_os = "windows") {
        "win32"
    } else {
        "linux"
    }
}

#[test]
fn skill_sync_fixture() {
    let fx = fixture();
    let defaults = &fx["defaults"];
    for case in fx["cases"].as_array().expect("cases") {
        if let Some(platforms) = case.get("platforms").and_then(Value::as_array) {
            if !platforms.iter().any(|p| p.as_str() == Some(platform())) {
                continue;
            }
        }
        let mut sync = SkillSync::new(
            defaults["skill_name"].as_str().expect("skill_name"),
            defaults["content_utf8"].as_str().expect("content_utf8"),
        );
        for (path, content) in case["initial"]["files_utf8"]
            .as_object()
            .into_iter()
            .flatten()
        {
            sync.files_utf8.insert(
                path.clone(),
                content.as_str().unwrap_or_default().to_string(),
            );
        }
        for link in case["initial"]["links"].as_array().into_iter().flatten() {
            sync.links
                .insert(link["path"].as_str().unwrap().to_string());
        }

        for step in case["steps"].as_array().expect("steps") {
            let want = &step["expect"];
            let mut options = SyncOptions {
                agent_ids: step
                    .get("agent_ids")
                    .and_then(Value::as_array)
                    .map(|ids| {
                        ids.iter()
                            .filter_map(Value::as_str)
                            .map(str::to_string)
                            .collect()
                    })
                    .unwrap_or_else(|| {
                        defaults["agent_ids"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .filter_map(Value::as_str)
                            .map(str::to_string)
                            .collect()
                    }),
                force: step.get("force").and_then(Value::as_bool).unwrap_or(false),
                dry_run: step
                    .get("dry_run")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                scope: step
                    .get("scope")
                    .and_then(Value::as_str)
                    .unwrap_or("project")
                    .to_string(),
                platform: platform().to_string(),
                fail_before_replace: step
                    .get("fail_before_replace")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                ..SyncOptions::default()
            };
            options.extra_targets = step["extra_targets"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|target| SyncTarget {
                    agent_id: target["agent_id"].as_str().unwrap().to_string(),
                    project_rel_path: target["project_rel_path"].as_str().unwrap().to_string(),
                    user_rel_path: target
                        .get("user_rel_path")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    user_rel_path_by_os: target["user_rel_path_by_os"]
                        .as_object()
                        .into_iter()
                        .flatten()
                        .map(|(k, v)| (k.clone(), v.as_str().unwrap().to_string()))
                        .collect(),
                })
                .collect();

            match step["op"].as_str().expect("op") {
                "sync" => match sync.sync(&options) {
                    Ok(out) => {
                        if let Some(files) = want.get("files_utf8").and_then(Value::as_object) {
                            let actual: HashMap<_, _> = sync
                                .files_utf8
                                .iter()
                                .map(|(k, v)| (k.clone(), Value::String(v.clone())))
                                .collect();
                            assert_eq!(
                                Value::Object(actual.into_iter().collect()),
                                Value::Object(files.clone())
                            );
                        }
                        if let Some(writes) = want.get("writes").and_then(Value::as_u64) {
                            assert_eq!(out.writes as u64, writes, "{}", case["id"]);
                        }
                        if let Some(plan) = want.get("plan") {
                            let actual = serde_json::to_value(&out.plan).unwrap();
                            assert_eq!(actual, *plan, "{}", case["id"]);
                        }
                        if let Some(completed) = want.get("completed_paths") {
                            assert_eq!(
                                serde_json::to_value(&out.completed_paths).unwrap(),
                                *completed
                            );
                        }
                        if let Some(failed) = want.get("failed_path") {
                            assert_eq!(serde_json::to_value(&out.failed_path).unwrap(), *failed);
                        }
                        if let Some(unattempted) = want.get("unattempted_paths") {
                            assert_eq!(
                                serde_json::to_value(&out.unattempted_paths).unwrap(),
                                *unattempted
                            );
                        }
                    }
                    Err(error) => {
                        let expected = want["error"].as_str().expect("error");
                        let actual = match error.code {
                            SkillSyncErrorCode::Conflict => "SKILL_CONFLICT",
                            SkillSyncErrorCode::SymlinkRefused => "SKILL_SYMLINK_REFUSED",
                            SkillSyncErrorCode::UnknownAgent => "SKILL_UNKNOWN_AGENT",
                        };
                        assert_eq!(actual, expected, "{}", case["id"]);
                    }
                },
                "remove" => {
                    sync.remove(&options).expect("remove");
                    if let Some(files) = want.get("files_utf8").and_then(Value::as_object) {
                        let actual: HashMap<_, _> = sync
                            .files_utf8
                            .iter()
                            .map(|(k, v)| (k.clone(), Value::String(v.clone())))
                            .collect();
                        assert_eq!(
                            Value::Object(actual.into_iter().collect()),
                            Value::Object(files.clone())
                        );
                    }
                }
                "list" => {
                    if let Some(paths) = want.get("installed_paths") {
                        assert_eq!(serde_json::to_value(sync.list_installed()).unwrap(), *paths);
                    }
                }
                other => panic!("unhandled op {other}"),
            }
        }
    }
}
