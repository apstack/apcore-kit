//! Kit-home drivers for the subset of `system_modules_hardening.json` that
//! exercises the pure in-memory ops modules.

use std::collections::HashMap;
use std::sync::Arc;

use apcore::context::{Context, Identity};
use apcore::errors::ModuleError;
use apcore::module::{Module, ModuleAnnotations};
use apcore::registry::registry::Registry;
use apcore_kit::ops::{
    AuditStore, HealthModule, HealthSummaryModule, InMemoryAuditStore, ManifestFullModule,
    ToggleState, UpdateConfigModule,
};
use serde_json::{json, Value};

fn fixture() -> Value {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("repo root")
        .join("conformance/ops/system_modules_hardening.json");
    serde_json::from_str(&std::fs::read_to_string(path).expect("fixture")).expect("parse")
}

fn case(fx: &Value, id: &str) -> Value {
    fx["test_cases"]
        .as_array()
        .expect("test_cases")
        .iter()
        .find(|case| case["id"].as_str() == Some(id))
        .unwrap_or_else(|| panic!("missing case {id}"))
        .clone()
}

fn context_with_identity(id: &str, kind: &str) -> Context<Value> {
    let mut ctx = Context::anonymous();
    ctx.identity = Some(Identity::new(
        id.to_string(),
        kind.to_string(),
        Vec::new(),
        HashMap::new(),
    ));
    ctx
}

#[tokio::test]
async fn system_modules_hardening_kit_cases() {
    let fx = fixture();

    let c = case(&fx, "first_config_update_has_null_old_value");
    let module = UpdateConfigModule::new(HashMap::new(), None, None);
    let out = Module::execute(&module, c["action"]["input"].clone(), &Context::anonymous())
        .await
        .expect("update");
    assert_eq!(out["success"], c["expected"]["success"]);
    assert_eq!(out["key"], c["expected"]["key"]);
    assert!(out["old_value"].is_null());
    assert_eq!(out["new_value"], c["expected"]["new_value"]);

    let c = case(&fx, "config_update_rejects_persisted_toggle_keys");
    let module = UpdateConfigModule::new(HashMap::new(), None, None);
    let err = Module::execute(&module, c["action"]["input"].clone(), &Context::anonymous())
        .await
        .expect_err("restricted key");
    assert_eq!(
        serde_json::to_value(err.code).unwrap().as_str(),
        Some(c["expected"]["error_code"].as_str().unwrap())
    );

    let c = case(&fx, "config_update_redacts_configured_keys");
    let initial = HashMap::from([(
        "example.profile".to_string(),
        c["setup"]["initial_value"].clone(),
    )]);
    let module = UpdateConfigModule::new(initial, None, None).with_sensitive_keys(
        c["setup"]["sensitive_keys"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string),
    );
    let out = Module::execute(&module, c["action"]["input"].clone(), &Context::anonymous())
        .await
        .expect("update");
    assert_eq!(out["old_value"], c["expected"]["old_value"]);
    assert_eq!(out["new_value"], c["expected"]["new_value"]);

    let c = case(&fx, "audit_entry_records_actor");
    let audit = Arc::new(InMemoryAuditStore::new());
    let module = UpdateConfigModule::new(HashMap::new(), Some(audit.clone()), None);
    let ctx = context_with_identity(
        c["action"]["context_identity"]["id"].as_str().unwrap(),
        c["action"]["context_identity"]["type"].as_str().unwrap(),
    );
    Module::execute(&module, c["action"]["input"].clone(), &ctx)
        .await
        .expect("update");
    let entries = audit.query(None, None, None);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].action, "update_config");
    assert_eq!(
        entries[0].target_module_id,
        c["expected"]["audit_entry"]["target_module_id"]
            .as_str()
            .unwrap()
    );
    assert_eq!(
        entries[0].actor_id,
        c["expected"]["audit_entry"]["actor_id"].as_str().unwrap()
    );
    assert_eq!(
        entries[0].actor_type,
        c["expected"]["audit_entry"]["actor_type"].as_str().unwrap()
    );

    let c = case(&fx, "manifest_full_project_name_defaults_to_apcore");
    let registry = Arc::new(Registry::new());
    let out = Module::execute(
        &ManifestFullModule::new(Arc::clone(&registry)),
        json!({}),
        &Context::anonymous(),
    )
    .await
    .expect("manifest");
    assert_eq!(out["project_name"], c["expected"]["project_name"]);

    let c = case(&fx, "health_summary_project_name_agrees_with_manifest_full");
    let registry = Arc::new(Registry::new());
    let health = Arc::new(HealthModule::new(
        Arc::clone(&registry),
        None,
        Some(Arc::new(ToggleState::new())),
    ));
    let out = Module::execute(
        &HealthSummaryModule::new(health, Arc::clone(&registry)),
        json!({}),
        &Context::anonymous(),
    )
    .await
    .expect("health");
    assert_eq!(out["project_name"], c["expected"]["project_name"]);

    let c = case(&fx, "system_modules_declare_open_world_false");
    let registry = Arc::new(Registry::new());
    let ids = apcore_kit::ops::register_sys_modules(
        &registry,
        apcore_kit::ops::RegisterSysModulesOptions::default(),
    )
    .expect("register");
    assert!(ids.len() >= c["expected"]["at_least"].as_u64().unwrap() as usize);
    for id in ids.iter().filter(|id| id.starts_with("system.")) {
        let definition = registry
            .get_definition(id)
            .expect("definition")
            .expect("present");
        assert_eq!(
            definition.annotations.unwrap_or_default().open_world,
            c["expected"]["every_value"].as_bool().unwrap(),
            "{id}"
        );
    }
}
