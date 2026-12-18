//! Drive `pipeline_section_wiring.json` verifying Kit 0.3 rejects declarative `pipeline` sections (§3.2).

use serde_json::Value;

use crate::config_fixture_common::fixtures_root;

fn fixture() -> Value {
    let path = fixtures_root().join("pipeline_section_wiring.json");
    let raw = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("reading {}: {e}", path.display()));
    serde_json::from_str(&raw).expect("pipeline_section_wiring.json parses")
}

#[cfg(feature = "app")]
#[test]
fn loaded_pipeline_section_fails_closed_at_app_startup() {
    let fx = fixture();
    let cases = fx["test_cases"].as_array().expect("test_cases is an array");
    assert!(!cases.is_empty());
    for tc in cases {
        let id = tc["id"].as_str().expect("id");
        let config_data = &tc["input"]["config"];
        let cfg = apcore_kit::config::Config::from_value(config_data.clone());
        let builder = apcore_kit::app::AppBuilder::new()
            .with_config(std::sync::Arc::new(cfg))
            .with_sys_modules(false);
        if config_data.get("pipeline").is_none() {
            let app = builder.build().unwrap_or_else(|e| panic!("[{id}] {e}"));
            assert!(app.executor.governed_config().is_some());
        } else {
            let err = builder
                .build()
                .expect_err("declarative pipeline section must fail closed");
            assert_eq!(err.wire_code(), "CONFIG_INVALID", "[{id}] {err}");
            assert!(err.message.contains("pipeline"), "[{id}] {err}");
        }
    }
}
