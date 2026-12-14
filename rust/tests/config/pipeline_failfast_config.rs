//! Drive `pipeline_failfast_config.json` under APCore Kit 0.3 fixed-pipeline retirement (§3.2).

use serde_json::{json, Value};

use crate::config_fixture_common::fixtures_root;

fn fixture() -> Value {
    let path = fixtures_root().join("pipeline_failfast_config.json");
    let raw = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("reading {}: {e}", path.display()));
    serde_json::from_str(&raw).expect("pipeline_failfast_config.json parses")
}

#[cfg(feature = "app")]
#[test]
fn pipeline_yaml_cases_fail_fast_with_config_invalid() {
    let fx = fixture();
    let cases = fx["test_cases"].as_array().expect("test_cases is an array");
    let mut checked = 0usize;
    for tc in cases {
        let id = tc["id"].as_str().expect("id");
        let Some(yaml) = tc["input"].get("yaml") else {
            continue;
        };
        let pipeline = &yaml["pipeline"];
        let cfg = apcore_kit::config::Config::from_value(json!({ "pipeline": pipeline }));
        let err = apcore_kit::app::AppBuilder::new()
            .with_config(std::sync::Arc::new(cfg))
            .with_sys_modules(false)
            .build()
            .expect_err("retired pipeline config must fail fast");
        assert_eq!(err.wire_code(), "CONFIG_INVALID", "[{id}] {err}");
        assert!(err.message.contains("pipeline"), "[{id}] {err}");
        checked += 1;
    }
    assert!(checked > 0, "expected at least one yaml pipeline case");
}
