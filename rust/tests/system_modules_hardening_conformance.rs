//! Kit-home drivers for the pure in-memory system module contracts.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;

use apcore::context::{Context, Identity};
use apcore::errors::ModuleError;
use apcore::module::{Module, ModuleAnnotations};
use apcore::registry::registry::{ModuleDescriptor, Registry};
use apcore_kit::ops::{
    register_sys_modules, AuditStore, HealthModule, HealthSummaryModule, InMemoryAuditStore,
    ManifestFullModule, ManifestModule, MetricsCollector, OpsReloadHandler,
    RegisterSysModulesOptions, ReloadModule, ToggleFeatureModule, ToggleState, UpdateConfigModule,
    UsageCollector,
};
use serde_json::{json, Value};

fn fixture() -> Value {
    let directory = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let fixture = "conformance/ops/system_modules_hardening.json";
    let path = [directory.join(fixture), directory.join("..").join(fixture)]
        .into_iter()
        .find(|path| path.is_file())
        .expect("system modules hardening fixture");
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

#[derive(Debug)]
struct SampleModule;

#[async_trait]
impl Module for SampleModule {
    fn input_schema(&self) -> Value {
        json!({"type": "object"})
    }
    fn output_schema(&self) -> Value {
        json!({"type": "object"})
    }
    fn description(&self) -> &'static str {
        "Fixture module"
    }
    fn annotations(&self) -> ModuleAnnotations {
        ModuleAnnotations::default()
    }
    async fn execute(&self, _inputs: Value, _ctx: &Context<Value>) -> Result<Value, ModuleError> {
        Ok(json!({}))
    }
}

fn wire_code(error: &ModuleError) -> Value {
    error.to_dict()["code"].clone()
}

#[tokio::test]
async fn config_update_rejects_empty_root_without_events_or_changes() {
    let c = case(&fixture(), "config_update_rejects_empty_path");
    let input = &c["action"]["input"];
    let key = input["key"].as_str().unwrap();
    let events = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&events);
    let module = UpdateConfigModule::new(
        HashMap::from([(key.to_string(), c["setup"]["initial_root"].clone())]),
        None,
        Some(Arc::new(move |event, _, _| {
            recorded.lock().unwrap().push(event.to_string())
        })),
    );
    let error = module
        .execute(input.clone(), &Context::anonymous())
        .await
        .unwrap_err();
    assert_eq!(wire_code(&error), c["expected"]["error_code"]);
    assert_eq!(
        module.get_value(key).unwrap(),
        c["expected"]["effective_value"]
    );
    assert_eq!(
        events.lock().unwrap().len(),
        c["expected"]["update_events"].as_u64().unwrap() as usize
    );
}

#[tokio::test]
async fn manifest_responses_follow_canonical_schema() {
    let c = case(&fixture(), "manifest_responses_follow_canonical_schema");
    let id = c["setup"]["module_id"].as_str().unwrap();
    let descriptor: ModuleDescriptor = serde_json::from_value(json!({
        "module_id": id,
        "description": "Fixture module",
        "input_schema": SampleModule.input_schema(),
        "output_schema": SampleModule.output_schema(),
        "dependencies": [c["setup"]["dependency"].clone()],
    }))
    .unwrap();
    let registry = Arc::new(Registry::new());
    registry
        .register(id, Box::new(SampleModule), descriptor)
        .unwrap();
    registry
        .register_module("sample.other", Box::new(SampleModule))
        .unwrap();
    let ctx = Context::anonymous();
    let single = ManifestModule::new(Arc::clone(&registry))
        .execute(json!({"module_id": id}), &ctx)
        .await
        .unwrap();
    let full = ManifestFullModule::new(registry)
        .execute(
            json!({"prefix": id, "include_schemas": false, "include_source_paths": false}),
            &ctx,
        )
        .await
        .unwrap();
    assert_eq!(full["module_count"], 1);
    for (key, value) in c["expected"]["entry"].as_object().unwrap() {
        assert_eq!(&single[key], value, "single manifest {key}");
        assert_eq!(&full["modules"][0][key], value, "full manifest {key}");
    }
    for (key, value) in c["expected"]["suppressed_fields"].as_object().unwrap() {
        assert_eq!(&full["modules"][0][key], value, "suppressed field {key}");
    }
}

#[tokio::test]
async fn manifest_unions_governance_from_both_sources() {
    struct GovernedModule(bool);

    #[async_trait]
    impl Module for GovernedModule {
        fn input_schema(&self) -> Value {
            SampleModule.input_schema()
        }
        fn output_schema(&self) -> Value {
            SampleModule.output_schema()
        }
        fn description(&self) -> &'static str {
            "Fixture module"
        }
        fn annotations(&self) -> ModuleAnnotations {
            ModuleAnnotations {
                requires_approval: self.0,
                destructive: self.0,
                ..Default::default()
            }
        }
        async fn execute(&self, inputs: Value, ctx: &Context<Value>) -> Result<Value, ModuleError> {
            SampleModule.execute(inputs, ctx).await
        }
    }

    for declared in [true, false] {
        let registry = Arc::new(Registry::new());
        let id = "fixture.governance";
        let descriptor: ModuleDescriptor = serde_json::from_value(json!({
            "module_id": id,
            "input_schema": SampleModule.input_schema(),
            "output_schema": SampleModule.output_schema(),
            "annotations": {"requires_approval": declared, "destructive": declared},
        }))
        .unwrap();
        registry
            .register(id, Box::new(GovernedModule(!declared)), descriptor)
            .unwrap();
        let context = Context::anonymous();
        let single = ManifestModule::new(Arc::clone(&registry))
            .execute(json!({"module_id": id}), &context)
            .await
            .unwrap();
        let full = ManifestFullModule::new(registry)
            .execute(json!({"prefix": id}), &context)
            .await
            .unwrap();
        for entry in [&single, &full["modules"][0]] {
            assert_eq!(entry["annotations"]["requires_approval"], true);
            assert_eq!(entry["annotations"]["destructive"], true);
        }
    }
}

#[tokio::test]
async fn health_threshold_preserves_the_fixed_error_boundary() {
    let fixture = fixture();
    for case_id in [
        "error_rate_threshold_moves_only_the_healthy_boundary",
        "the_error_boundary_stays_at_the_table_value",
    ] {
        let c = case(&fixture, case_id);
        let observed = &c["action"]["observed"];
        let id = observed["module_id"].as_str().unwrap();
        let registry = Arc::new(Registry::new());
        registry
            .register_module(id, Box::new(SampleModule))
            .unwrap();
        let metrics = Arc::new(MetricsCollector::new());
        for index in 0..observed["total_calls"].as_u64().unwrap() {
            let failed = index < observed["error_calls"].as_u64().unwrap();
            let (status, code) = if failed {
                ("error", Some("PROBE"))
            } else {
                ("success", None)
            };
            metrics.record_call(id, status, None, code);
        }
        let health = Arc::new(HealthModule::new(
            Arc::clone(&registry),
            Some(metrics),
            None,
        ));
        let result = HealthSummaryModule::new(health, registry)
            .execute(c["action"]["input"].clone(), &Context::anonymous())
            .await
            .unwrap();
        assert_eq!(
            result["modules"][0]["status"], c["expected"]["module_status"],
            "{case_id}"
        );
    }
}

#[test]
fn startup_registration_reports_structured_result() {
    let fixture = fixture();
    let success = case(&fixture, "rust_register_returns_result");
    let clean = Arc::new(Registry::new());
    let result: Result<Vec<String>, ModuleError> =
        register_sys_modules(&clean, RegisterSysModulesOptions::default());
    assert!(result.unwrap().iter().any(|id| id
        == success["expected"]["registered_module_id"]
            .as_str()
            .unwrap()));

    for case_id in [
        "startup_fail_on_error_true_raises",
        "startup_fail_on_error_false_continues",
    ] {
        let c = case(&fixture, case_id);
        let id = c["setup"]["simulated_failure"]["module_id"]
            .as_str()
            .unwrap();
        let registry = Arc::new(Registry::new());
        let descriptor: ModuleDescriptor = serde_json::from_value(json!({
            "module_id": id, "input_schema": SampleModule.input_schema(), "output_schema": SampleModule.output_schema(),
        })).unwrap();
        registry
            .register_internal(id, Box::new(SampleModule), descriptor)
            .unwrap();
        let fail_on_error = c["action"]["params"]["fail_on_error"].as_bool().unwrap();
        let result = register_sys_modules(
            &registry,
            RegisterSysModulesOptions {
                fail_on_error,
                ..Default::default()
            },
        );
        if c["expected"]["raises"] == true {
            let error = result.unwrap_err();
            assert_eq!(wire_code(&error), c["expected"]["error_code"]);
            assert_eq!(wire_code(&error), success["expected"]["error_code"]);
            assert_eq!(error.retryable, Some(false));
            assert_eq!(error.user_fixable, Some(false));
            assert!(error
                .message
                .contains(c["expected"]["error_includes_module_id"].as_str().unwrap()));
        } else {
            let ids = result.unwrap();
            assert_eq!(
                ids.contains(&"system.manifest.full".into()),
                c["expected"]["remaining_modules_registered"]
                    .as_bool()
                    .unwrap()
            );
            assert!(!ids.iter().any(|registered| registered == id));
        }
    }
}

#[derive(Debug, Default)]
struct CaptureReload(Mutex<Vec<String>>);

#[async_trait]
impl OpsReloadHandler for CaptureReload {
    async fn reload(&self, id: &str, _timeout: Option<i64>) -> Result<(), String> {
        self.0.lock().unwrap().push(id.into());
        Ok(())
    }
}

#[tokio::test]
async fn reload_glob_checks_actual_attempts_and_conflicts() {
    let fixture = fixture();
    for case_id in [
        "reload_with_path_filter",
        "reload_module_id_and_filter_conflict",
    ] {
        let c = case(&fixture, case_id);
        let registry = Arc::new(Registry::new());
        if let Some(ids) = c["setup"]["registered_modules"].as_array() {
            for id in ids {
                registry
                    .register_module(id.as_str().unwrap(), Box::new(SampleModule))
                    .unwrap();
            }
        }
        let reloader = Arc::new(CaptureReload::default());
        let module = ReloadModule::new(registry, Some(reloader.clone()), None, None);
        let result = module
            .execute(c["action"]["input"].clone(), &Context::anonymous())
            .await;
        let attempted = reloader.0.lock().unwrap();
        if c["expected"]["call_success"] == true {
            assert_eq!(
                result.unwrap()["reloaded_modules"],
                c["expected"]["reloaded_modules"]
            );
            assert_eq!(json!(*attempted), c["expected"]["reloaded_modules"]);
            for id in c["expected"]["not_reloaded"].as_array().unwrap() {
                assert!(!attempted
                    .iter()
                    .any(|actual| actual == id.as_str().unwrap()));
            }
        } else {
            let error = result.unwrap_err();
            assert_eq!(wire_code(&error), c["expected"]["error_code"]);
            assert!(error
                .message
                .contains(c["expected"]["error_message_contains"].as_str().unwrap()));
            assert!(attempted.is_empty());
        }
    }
}

#[tokio::test]
async fn toggle_audit_records_actor_and_state_change() {
    let c = case(&fixture(), "audit_entry_records_change");
    let id = c["setup"]["initial_module_state"]["module_id"]
        .as_str()
        .unwrap();
    let registry = Arc::new(Registry::new());
    registry
        .register_module(id, Box::new(SampleModule))
        .unwrap();
    let state = Arc::new(ToggleState::new());
    let audit = Arc::new(InMemoryAuditStore::new());
    let module = ToggleFeatureModule::new(registry, state, Some(audit.clone()), None);
    let identity = &c["action"]["context_identity"];
    module
        .execute(
            c["action"]["input"].clone(),
            &context_with_identity(
                identity["id"].as_str().unwrap(),
                identity["type"].as_str().unwrap(),
            ),
        )
        .await
        .unwrap();
    let entries = audit.query(None, None, None);
    assert_eq!(
        entries.len(),
        c["expected"]["audit_entries_count"].as_u64().unwrap() as usize
    );
    let entry = serde_json::to_value(&entries[0]).unwrap();
    for (key, value) in c["expected"]["audit_entry"].as_object().unwrap() {
        if key == "change" {
            for (field, expected) in value.as_object().unwrap() {
                assert_eq!(&entry[key][field], expected);
            }
        } else {
            assert_eq!(&entry[key], value);
        }
    }
}

#[test]
fn prometheus_usage_exports_calls_total() {
    let c = case(&fixture(), "prometheus_usage_exports_calls_total");
    let usage = UsageCollector::new();
    for data in c["setup"]["usage_collector_data"].as_array().unwrap() {
        for (status, count) in data["status_breakdown"].as_object().unwrap() {
            for _ in 0..count.as_u64().unwrap() {
                usage.record(
                    data["module_id"].as_str().unwrap(),
                    Some("host"),
                    1.0,
                    status == "success",
                );
            }
        }
    }
    let output = usage.export_prometheus();
    for fragment in c["expected"]["metrics_endpoint_contains"]
        .as_array()
        .unwrap()
    {
        assert!(
            output.contains(fragment.as_str().unwrap()),
            "Missing {fragment}"
        );
    }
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
    assert_eq!(wire_code(&err), c["expected"]["error_code"]);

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
    assert_eq!(out["project"]["name"], c["expected"]["project_name"]);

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

#[tokio::test]
async fn measured_health_and_filtered_summary_contract() {
    let root = std::path::Path::new(env!("APCORE_KIT_FIXTURE_ROOT"));
    let read = |name: &str| -> Value {
        serde_json::from_slice(&std::fs::read(root.join(name)).unwrap()).unwrap()
    };
    let fx = read("conformance/ops/health_contract.json");
    let registry = Arc::new(Registry::new());
    let metrics = Arc::new(MetricsCollector::new());
    let state = Arc::new(ToggleState::new());
    for row in fx["observations"].as_array().unwrap() {
        let id = row["module_id"].as_str().unwrap();
        registry
            .register_module(id, Box::new(SampleModule))
            .unwrap();
        if row["disabled"] == true {
            state.disable(id, "paused");
        }
        for i in 0..row["calls"].as_u64().unwrap() {
            let failed = i < row["errors"].as_u64().unwrap();
            metrics.record_call(
                id,
                if failed { "error" } else { "success" },
                None,
                (failed && row["omit_error_code"] != true).then_some("PROBE"),
            );
        }
        if let Some(codes) = row["error_events"].as_array() {
            for code in codes {
                metrics.record_error(id, code.as_str().unwrap());
            }
        }
    }
    let detail = Arc::new(HealthModule::new(
        Arc::clone(&registry),
        Some(metrics),
        Some(state),
    ));
    let summary = HealthSummaryModule::new(Arc::clone(&detail), registry)
        .with_project_name(fx["project"]["name"].as_str().unwrap())
        .with_project_version(fx["project"]["version"].as_str().map(str::to_owned));
    let detail_schema = read("schemas/sys-health-module.schema.json");
    let summary_schema = read("schemas/sys-health-summary.schema.json");
    assert_eq!(detail.output_schema(), detail_schema);
    assert_eq!(summary.output_schema(), summary_schema);
    let ctx = Context::anonymous();
    for expected in fx["details"].as_array().unwrap() {
        let actual = detail
            .execute(json!({"module_id":expected["module_id"]}), &ctx)
            .await
            .unwrap();
        apcore::executor::validate_against_schema(&actual, &detail_schema, "Output").unwrap();
        assert_eq!(actual, *expected);
    }
    for case in fx["test_cases"].as_array().unwrap() {
        let actual = summary.execute(case["input"].clone(), &ctx).await.unwrap();
        apcore::executor::validate_against_schema(&actual, &summary_schema, "Output").unwrap();
        assert_eq!(actual, case["expected"]);
    }
}
