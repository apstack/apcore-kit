//! Sync alignment (W-7): pipeline-configuration errors that are NOT about
//! `requires`/`provides` mismatch should surface as
//! `ErrorCode::PipelineConfigurationError` (or the existing `PipelineConfigInvalid`
//! when missing-anchor/missing-step) — distinct from
//! `PipelineDependencyError` which is reserved for graph-dependency failures.
//!
//! Behaviour expected:
//!   - removing a non-existent step -> PipelineConfigurationError
//!   - configuring a non-existent step -> PipelineConfigurationError
//!   - inserting after/before an unknown anchor -> PipelineConfigurationError
//!   - missing both anchor (after/before) on a custom step -> PipelineConfigurationError
//!
//! NONE of these should yield `PipelineDependencyError`.

use apcore::errors::{ErrorCode, ModuleError};
use apcore::pipeline::{PipelineContext, Step, StepResult};
use apcore_kit::config::{build_strategy_from_config, register_step_type, unregister_step_type};
use async_trait::async_trait;
use serde_json::{json, Value};

struct NoopStep;
#[async_trait]
impl Step for NoopStep {
    fn name(&self) -> &'static str {
        "noop_for_test"
    }
    fn description(&self) -> &'static str {
        "no-op"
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

fn register_noop_type() {
    register_step_type(
        "noop_for_test",
        std::sync::Arc::new(|_cfg: &Value| -> Result<Box<dyn Step>, ModuleError> {
            Ok(Box::new(NoopStep))
        }),
    )
    .unwrap();
}

fn cleanup_noop_type() {
    let _ = unregister_step_type("noop_for_test");
}

#[test]
fn missing_step_in_remove_yields_configuration_error_not_dependency() {
    let cfg = json!({
        "remove": ["nonexistent.step"]
    });
    let err = build_strategy_from_config(Some(&cfg), false).expect_err("must fail");
    assert_ne!(
        err.code,
        ErrorCode::PipelineDependencyError,
        "missing-step removal must not be classified as a dependency error"
    );
    assert_eq!(err.code, ErrorCode::PipelineConfigurationError);
}

#[test]
fn missing_step_in_configure_yields_configuration_error_not_dependency() {
    let cfg = json!({
        "configure": {
            "nonexistent.step": { "ignore_errors": true }
        }
    });
    let err = build_strategy_from_config(Some(&cfg), false).expect_err("must fail");
    assert_ne!(err.code, ErrorCode::PipelineDependencyError);
    assert_eq!(err.code, ErrorCode::PipelineConfigurationError);
}

#[test]
fn missing_anchor_yields_configuration_error_not_dependency() {
    register_noop_type();
    let cfg = json!({
        "steps": [
            {
                "name": "custom",
                "type": "noop_for_test",
                "after": "no.such.anchor",
                "config": {}
            }
        ]
    });
    let result = build_strategy_from_config(Some(&cfg), false);
    cleanup_noop_type();
    let err = result.expect_err("must fail");
    assert_ne!(err.code, ErrorCode::PipelineDependencyError);
    // Missing-anchor is structurally a configuration / step-not-found problem.
    assert!(
        matches!(
            err.code,
            ErrorCode::PipelineConfigurationError | ErrorCode::PipelineStepNotFound
        ),
        "expected PipelineConfigurationError or PipelineStepNotFound, got {:?}",
        err.code
    );
}

#[tokio::test]
async fn build_strategy_from_config_remove_unknown_step_returns_error() {
    let config: Value = json!({
        "remove": ["__nonexistent_step__"],
    });
    let result = build_strategy_from_config(Some(&config), false);
    let err = result.expect_err("remove of unknown step must fail-fast");
    // Either PipelineConfigInvalid or PipelineStepNotFound is acceptable;
    // both signal a structural YAML/config error.
    assert!(
        matches!(
            err.code,
            ErrorCode::PipelineConfigInvalid
                | ErrorCode::PipelineStepNotFound
                | ErrorCode::PipelineConfigurationError
        ),
        "expected PipelineConfigInvalid, PipelineStepNotFound, or PipelineConfigurationError, got {:?}",
        err.code
    );
    assert!(err.message.contains("__nonexistent_step__"));
}

#[tokio::test]
async fn build_strategy_from_config_configure_unknown_step_returns_error() {
    let config: Value = json!({
        "configure": {
            "__nonexistent_step__": {"timeout_ms": 1000}
        }
    });
    let result = build_strategy_from_config(Some(&config), false);
    let err = result.expect_err("configure of unknown step must fail-fast");
    assert!(
        matches!(
            err.code,
            ErrorCode::PipelineConfigInvalid
                | ErrorCode::PipelineStepNotFound
                | ErrorCode::PipelineConfigurationError
        ),
        "expected PipelineConfigInvalid, PipelineStepNotFound, or PipelineConfigurationError, got {:?}",
        err.code
    );
    assert!(err.message.contains("__nonexistent_step__"));
}

#[tokio::test]
async fn build_strategy_from_config_step_without_anchor_returns_error() {
    // Custom step inserted without `after`/`before` anchors must fail-fast
    // rather than silently warn-and-skip.
    let config: Value = json!({
        "steps": [{
            "name": "orphan",
            "type": "__never_registered__",
        }]
    });
    let result = build_strategy_from_config(Some(&config), false);
    assert!(result.is_err(), "step without anchor must surface an error");
}

#[test]
fn registered_steps_apply_name_and_metadata_with_host_limits() {
    use apcore_kit::config::{compile_host_pipeline_config, Config, PipelineCompileOptions};

    let type_name = "configured_step_metadata_probe";
    let factory: apcore_kit::config::StepFactory = std::sync::Arc::new(|entry| {
        assert_eq!(entry["config"]["quota"], 4);
        Ok(Box::new(NoopStep))
    });
    assert!(register_step_type("invalid type", factory.clone()).is_err());
    register_step_type(type_name, factory.clone()).unwrap();
    assert!(register_step_type(type_name, factory).is_err());
    assert!(apcore_kit::config::registered_step_types()
        .iter()
        .any(|name| name == type_name));

    let config = Config::from_value(json!({
        "validation": {"pipeline": {"step_name_max_length": 2, "timeout_ms_max": 15}}
    }));
    let mut section = json!({"steps":[{
        "name": "审计", "type": type_name, "after": "execute",
        "match_modules": ["orders.*"], "ignore_errors": true,
        "pure": true, "timeout_ms": 15, "config": {"quota": 4}
    }]});
    let compile = |section: &Value| {
        compile_host_pipeline_config(&config, Some(section), PipelineCompileOptions::default())
    };
    let result = compile(&section).unwrap();
    let step = result
        .strategy
        .steps()
        .iter()
        .find(|step| step.name() == "审计")
        .unwrap();
    assert_eq!(step.match_modules().unwrap(), ["orders.*"]);
    assert!(step.ignore_errors());
    assert!(step.pure());
    assert_eq!(step.timeout_ms(), 15);

    section["steps"][0]["name"] = json!("审计项");
    let error = compile(&section).unwrap_err();
    assert_eq!(error.code, ErrorCode::official("CONFIG_INVALID"));
    assert!(error.message.contains("step_name_max_length"));

    section["steps"][0]["name"] = json!("审计");
    section["steps"][0]["after"] = json!(5);
    let error = compile(&section).unwrap_err();
    assert_eq!(error.code, ErrorCode::PipelineConfigurationError);
    assert!(error.message.contains("after"));
    assert!(unregister_step_type(type_name));
}
