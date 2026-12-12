//! Drive governed pipeline compilation from a loaded Kit Config.

use apcore::errors::ModuleError;
use apcore::pipeline::{ExecutionStrategy, PipelineContext, Step, StepResult};
use apcore_kit::config::{
    compile_pipeline_config, register_step_type, unregister_step_type, Config,
    PipelineCompileOptions,
};
use async_trait::async_trait;
use serde_json::Value;

use crate::config_fixture_common::fixtures_root;

fn fixture() -> Value {
    let path = fixtures_root().join("pipeline_section_wiring.json");
    let raw = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("reading {}: {e}", path.display()));
    serde_json::from_str(&raw).expect("pipeline_section_wiring.json parses")
}

/// No-op step registered under the fixture's `register_step_type` name.
struct ProbeStep(String);

#[async_trait]
impl Step for ProbeStep {
    fn name(&self) -> &str {
        &self.0
    }
    fn description(&self) -> &str {
        "No-op step registered for the pipeline_section_wiring fixture."
    }
    fn removable(&self) -> bool {
        true
    }
    fn replaceable(&self) -> bool {
        true
    }
    async fn execute(&self, _ctx: &mut PipelineContext) -> Result<StepResult, ModuleError> {
        Ok(StepResult::continue_step())
    }
}

fn build(config_doc: &Value) -> Result<ExecutionStrategy, ModuleError> {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("apcore.yaml");
    std::fs::write(&path, serde_yaml_ng::to_string(config_doc).expect("yaml")).expect("write");
    let config = Config::load_from_path(Some(&path), None).expect("config loads");
    compile_pipeline_config(
        config.get("pipeline"),
        PipelineCompileOptions {
            governed: true,
            ..PipelineCompileOptions::default()
        },
    )
    .map(|result| result.strategy)
}

#[test]
fn conformance_pipeline_section_wiring() {
    let fx = fixture();
    let cases = fx["test_cases"].as_array().expect("test_cases is an array");
    assert!(!cases.is_empty(), "the fixture drove nothing");

    for case in cases {
        let id = case["id"].as_str().expect("case id");
        let input = &case["input"];
        let expected = &case["expected"];

        let type_name = input.get("register_step_type").and_then(Value::as_str);
        if let Some(name) = type_name {
            let owned = name.to_string();
            register_step_type(
                name,
                std::sync::Arc::new(move |_| Ok(Box::new(ProbeStep(owned.clone())))),
            )
            .unwrap();
        }

        let result = build(&input["config"]);
        if let Some(name) = type_name {
            assert!(unregister_step_type(name));
        }

        if let Some(code) = expected["error_code"].as_str() {
            let error = result.expect_err("governed compilation rejects the step edit");
            assert_eq!(error.wire_code(), code, "case {id}");
            assert!(
                error
                    .message
                    .contains(expected["step"].as_str().expect("step name")),
                "case {id}: {error}"
            );
        } else {
            let steps: Vec<&str> = expected["steps"]
                .as_array()
                .expect("expected.steps")
                .iter()
                .map(|v| v.as_str().expect("step name"))
                .collect();
            assert_eq!(
                result.expect("Kit strategy compiles").step_names(),
                steps,
                "case {id}"
            );
        }
    }
}
