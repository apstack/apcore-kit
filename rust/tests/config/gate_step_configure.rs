//! Cross-language conformance driver for `gate_step_configure.json`
//! (PROTOCOL_SPEC 5.16.1 — governance gates cannot be weakened by
//! `configure`, D-130).
//!
//! Fixture source: apcore-kit/conformance/config/gate_step_configure.json.
//!
//! Per `driver_contract.path`, each case builds the strategy through
//! `build_strategy_from_config` — the same public config path
//! `pipeline_failfast_config.json` drives — and asserts at that point, never
//! executing a call. Per `assert_the_wire_code`, the error is asserted by its
//! wire code, not its type.

use apcore::builtin_steps::BuiltinACLCheck;
use apcore::errors::{ErrorCode, ModuleError};
use apcore::pipeline::ExecutionStrategy;
use apcore::pipeline::{BuiltinGate, Step};
use serde_json::json;

fn build_strategy_from_config(config: &Value) -> Result<ExecutionStrategy, ModuleError> {
    apcore_kit::config::build_strategy_from_config(Some(config), false)
}
use serde_json::Value;

use crate::config_fixture_common::fixtures_root;

fn fixture() -> Value {
    let path = fixtures_root().join("gate_step_configure.json");
    let raw = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("reading {}: {e}", path.display()));
    serde_json::from_str(&raw).expect("gate_step_configure.json parses")
}

fn expected_code(wire: &str) -> ErrorCode {
    match wire {
        "PIPELINE_CONFIGURATION_ERROR" => ErrorCode::PipelineConfigurationError,
        other => panic!(
            "gate_step_configure.json names error_code `{other}` this driver cannot map — \
             teach the driver, do not skip it"
        ),
    }
}

fn run_case(tc: &Value) {
    let id = tc["id"].as_str().expect("every case needs an id");
    let pipeline = &tc["input"]["yaml"]["pipeline"];
    assert!(
        pipeline.is_object(),
        "[{id}] input.yaml.pipeline must be an object map"
    );
    let outcome: Result<ExecutionStrategy, ModuleError> = build_strategy_from_config(pipeline);

    let expected = tc["expected"]
        .as_object()
        .unwrap_or_else(|| panic!("[{id}] case has no expected object"));
    for (field, want) in expected {
        match field.as_str() {
            "raises" => assert_eq!(
                outcome.is_err(),
                want.as_bool().expect("raises is a bool"),
                "[{id}] raises: {:?}",
                outcome.as_ref().err().map(|e| e.message.clone())
            ),
            "error_code" => {
                let err = outcome
                    .as_ref()
                    .err()
                    .unwrap_or_else(|| panic!("[{id}] expected an error, got Ok"));
                assert_eq!(
                    err.code,
                    expected_code(want.as_str().expect("error_code is a string")),
                    "[{id}] error_code (message: {})",
                    err.message
                );
            }
            "error_message_contains" => {
                let err = outcome
                    .as_ref()
                    .err()
                    .unwrap_or_else(|| panic!("[{id}] expected an error, got Ok"));
                for fragment in want.as_array().expect("error_message_contains is an array") {
                    let fragment = fragment.as_str().expect("fragment is a string");
                    assert!(
                        err.message.contains(fragment),
                        "[{id}] error message must mention `{fragment}`, got: {}",
                        err.message
                    );
                }
            }
            other => panic!(
                "[{id}] gate_step_configure.json grew expectation `{other}` that this driver \
                 does not check — teach the driver, do not skip it"
            ),
        }
    }
}

#[test]
fn conformance_gate_step_configure() {
    let fx = fixture();
    let cases = fx["test_cases"].as_array().expect("test_cases is an array");
    assert!(!cases.is_empty(), "fixture must carry at least one case");
    for tc in cases {
        run_case(tc);
    }
}

#[test]
fn config_path_names_every_offending_key() {
    let err = build_strategy_from_config(&json!({
        "configure": {"approval_gate": {"ignore_errors": true, "match_modules": [], "pure": true}}
    }))
    .err()
    .expect("weakening keys are rejected");
    assert_eq!(err.code, ErrorCode::PipelineConfigurationError);
    for key in ["approval_gate", "ignore_errors", "match_modules", "pure"] {
        assert!(
            err.message.contains(key),
            "message names `{key}`: {}",
            err.message
        );
    }
}

/// An empty `match_modules` list matches nothing, so it exempts every module:
/// it is rejected like any other list.
#[test]
fn config_path_rejects_empty_match_modules_on_acl_check() {
    let err = build_strategy_from_config(&json!({
        "configure": {"acl_check": {"match_modules": []}}
    }))
    .err()
    .expect("an empty match_modules list is rejected");
    assert_eq!(err.code, ErrorCode::PipelineConfigurationError);
    assert!(err.message.contains("match_modules"), "{}", err.message);
}

/// The ACL gate is pure by default (`validate()` runs it), so `pure` is not a
/// weakening key there: either value is accepted.
#[test]
fn config_path_accepts_either_pure_value_on_acl_check() {
    for pure in [true, false] {
        let s = build_strategy_from_config(&json!({
            "configure": {"acl_check": {"pure": pure}}
        }))
        .unwrap_or_else(|e| panic!("pure: {pure} on acl_check is accepted: {}", e.message));
        let gate = s
            .steps()
            .iter()
            .find(|st| st.name() == "acl_check")
            .unwrap();
        assert_eq!(gate.pure(), pure);
        assert_eq!(gate.builtin_gate(), Some(BuiltinGate::Acl));
    }
}

#[test]
fn config_path_accepts_default_values_on_gates() {
    build_strategy_from_config(&json!({
        "configure": {
            "acl_check": {"ignore_errors": false},
            "approval_gate": {"pure": false, "ignore_errors": false, "match_modules": null}
        }
    }))
    .expect("default values weaken nothing");
}

/// A gate configured with an accepted field is still the gate: the overlay
/// forwards `builtin_gate()` (and its capability contract), so
/// `governance_state()` does not stop reporting it as wired.
#[test]
fn configured_gate_keeps_its_identity() {
    let s = build_strategy_from_config(&json!({
        "configure": {"acl_check": {"timeout_ms": 500}, "approval_gate": {"timeout_ms": 30000}}
    }))
    .expect("timeout_ms is configurable on a gate");
    let acl = s
        .steps()
        .iter()
        .find(|st| st.name() == "acl_check")
        .unwrap();
    let approval = s
        .steps()
        .iter()
        .find(|st| st.name() == "approval_gate")
        .unwrap();
    assert_eq!(acl.timeout_ms(), 500);
    assert_eq!(acl.builtin_gate(), Some(BuiltinGate::Acl));
    assert_eq!(acl.requires(), BuiltinACLCheck.requires());
    assert_eq!(approval.timeout_ms(), 30000);
    assert_eq!(approval.builtin_gate(), Some(BuiltinGate::Approval));
}
