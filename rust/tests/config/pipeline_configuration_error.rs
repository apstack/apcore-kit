//! APCore Kit 0.3.0 §3.2 retirement verification for declarative `pipeline` configs.

#[cfg(feature = "app")]
#[test]
fn retired_pipeline_sections_fail_closed_with_config_invalid() {
    use serde_json::json;

    for raw in [
        json!({ "pipeline": { "remove": ["nonexistent.step"] } }),
        json!({ "pipeline": { "configure": { "nonexistent.step": { "ignore_errors": true } } } }),
        json!({ "pipeline": { "steps": [{ "name": "s", "type": "custom", "after": "unknown" }] } }),
        json!({ "mcp": { "pipeline": { "strategy": "standard" } } }),
    ] {
        let cfg = apcore_kit::config::Config::from_value(raw);
        let err = apcore_kit::app::AppBuilder::new()
            .with_config(std::sync::Arc::new(cfg))
            .with_sys_modules(false)
            .build()
            .expect_err("retired pipeline config must fail closed");
        assert_eq!(err.wire_code(), "CONFIG_INVALID", "{err}");
    }
}
