//! D-121 removal through the configured reload module's public call path.

use apcore::{
    AllowAllAuthorizer, ErrorCode, Executor, GovernedConfig, InMemoryAuditSink, Registry,
};
use apcore_kit::ops::{register_sys_modules, RegisterSysModulesOptions};
use serde_json::json;
use std::sync::Arc;

#[tokio::test]
async fn removed_reload_dependents_is_rejected_by_the_module_input_schema() {
    let registry = Arc::new(Registry::new());
    register_sys_modules(&registry, RegisterSysModulesOptions::default()).unwrap();
    let mut governed = GovernedConfig::default();
    governed.authorizer = Some(Arc::new(AllowAllAuthorizer));
    governed.audit_sink = Some(Arc::new(InMemoryAuditSink::default()));
    let executor = Executor::in_memory_governed(registry.clone(), governed);
    let module_id = "system.control.reload_module";
    let descriptor = registry.get_definition(module_id).unwrap().unwrap();
    assert_eq!(descriptor.input_schema["additionalProperties"], false);
    assert!(descriptor.input_schema["properties"]
        .get("reload_dependents")
        .is_none());

    let error = executor
        .call(
            module_id,
            json!({"path_filter": "demo.*", "reason": "test reload", "reload_dependents": true}),
            None,
            None,
        )
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::SchemaValidationError);
}
