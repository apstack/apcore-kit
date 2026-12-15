//! Drive both migrated pipeline fixtures through Kit 0.3 app assembly.

use serde_json::{json, Value};

use crate::config_fixture_common::fixtures_root;

fn fixture(name: &str) -> Value {
    let path = fixtures_root().join(name);
    let raw = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("reading {}: {e}", path.display()));
    serde_json::from_str(&raw).expect("pipeline fixture parses")
}

#[cfg(feature = "app")]
#[test]
fn retired_pipeline_fails_at_assembly() {
    for name in ["gate_step_configure.json", "pipeline_failfast_config.json"] {
        let fx = fixture(name);
        let cases = fx["test_cases"].as_array().expect("test_cases is an array");
        assert!(!cases.is_empty(), "{name} must contain cases");
        for tc in cases {
            let id = tc["id"].as_str().expect("id");
            let inputs = &tc["input"];
            let config = inputs.get("yaml").cloned().unwrap_or_else(|| {
                json!({ "pipeline": inputs.get("strategy").expect("legacy strategy") })
            });
            let cfg = apcore_kit::config::Config::from_value(config);
            let err = apcore_kit::app::AppBuilder::new()
                .with_config(std::sync::Arc::new(cfg))
                .with_sys_modules(false)
                .build()
                .expect_err("retired pipeline config must fail fast");
            let expected = tc["expected"]["error_code"].as_str().expect("error code");
            assert_eq!(err.wire_code(), expected, "[{id}] {err}");
            assert!(err.message.contains("pipeline"), "[{id}] {err}");
        }
    }
}
