//! Drivers for `acl_evaluation.json`, `acl_agent_scoping.json` and
//! `specificity.json`.
//!
//! Adapted from Core's `tests/conformance_test.rs` sections 2, 7 and 7b. The
//! rules, contexts and expected decisions are the fixture's; this file only
//! supplies the adapter from JSON to the **Kit** ACL types
//! (`apcore_kit::config::{ACL, ACLRule}`). `calculate_specificity` remains a
//! Core utility (§A10) with no Kit-specific copy.

use std::collections::HashMap;

use apcore::context::{Context, Identity};
use apcore::utils::calculate_specificity;
use apcore_kit::config::{ACLRule, ACL};
use serde_json::{json, Value};

use crate::config_fixture_common::load_fixture;

/// Build one `acl_evaluation` case's rules as Core's in-memory type.
fn acl_rules_of(case: &Value) -> Vec<ACLRule> {
    let patterns = |rule: &Value, key: &str| -> Vec<String> {
        rule[key]
            .as_array()
            .unwrap_or_else(|| panic!("{key} is an array"))
            .iter()
            .map(|value| value.as_str().expect("pattern is a string").to_string())
            .collect()
    };
    case["rules"]
        .as_array()
        .expect("rules is an array")
        .iter()
        .map(|rule| {
            let mut built = ACLRule::new(
                patterns(rule, "callers"),
                patterns(rule, "targets"),
                rule["effect"].as_str().expect("rule.effect"),
            );
            built.description = rule
                .get("description")
                .and_then(Value::as_str)
                .map(String::from);
            built.conditions = rule.get("conditions").cloned();
            built
        })
        .collect()
}

/// The context a case needs, or `None` when no identity/depth/condition is
/// involved. Mirrors Core's `conformance_acl_evaluation` construction.
fn context_of(case: &Value) -> Option<Context<Value>> {
    let caller_id = case["caller_id"].as_str().unwrap_or("unknown");
    let call_depth = case.get("call_depth").and_then(Value::as_u64).unwrap_or(0);
    let needs_context = case.get("caller_identity").is_some()
        || call_depth > 0
        || case["rules"]
            .as_array()
            .expect("rules")
            .iter()
            .any(|rule| rule.get("conditions").is_some());
    if !needs_context {
        return None;
    }

    let identity = case
        .get("caller_identity")
        .and_then(Value::as_object)
        .map(|identity| {
            Identity::new(
                caller_id.to_string(),
                identity
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("user")
                    .to_string(),
                identity
                    .get("roles")
                    .and_then(Value::as_array)
                    .map(|roles| {
                        roles
                            .iter()
                            .map(|role| role.as_str().expect("role is a string").to_string())
                            .collect()
                    })
                    .unwrap_or_default(),
                HashMap::new(),
            )
        });

    let mut context: Context<Value> =
        Context::create(identity, None, None, None, Value::Null, None);
    for depth in 0..call_depth {
        context.call_chain.push(format!("_depth_{depth}"));
    }
    Some(context)
}

#[test]
fn conformance_acl_evaluation() {
    let fixture = load_fixture("acl_evaluation.json");
    let cases = fixture["test_cases"].as_array().expect("test_cases");

    for case in cases {
        let id = case["id"].as_str().expect("case id");
        let target_id = case["target_id"].as_str().expect("target_id");
        let expected = case["expected"].as_bool().expect("expected");
        let default_effect = case["default_effect"].as_str().expect("default_effect");

        let acl = ACL::try_new(acl_rules_of(case), default_effect, None).expect("ACL is valid");
        let context = context_of(case);
        let caller = case["caller_id"].as_str();

        assert_eq!(
            acl.check(caller, target_id, context.as_ref()),
            expected,
            "FAIL [{id}]: ACL check(caller={caller:?}, target={target_id:?})"
        );
    }
}

#[test]
fn conformance_identity_delegation_acl() {
    let fixture = load_fixture("identity_delegation_acl.json");
    for case in fixture["test_cases"].as_array().expect("test_cases") {
        let id = case["id"].as_str().expect("case ID");
        let input = &case["input"];
        let context = Context::<Value>::deserialize(json!({ "identity": input["identity"] }))
            .unwrap_or_else(|error| panic!("[{id}] fixture identity failed to restore: {error}"));
        let default_effect = input["default_effect"].as_str().unwrap_or("deny");
        let acl = ACL::try_new(acl_rules_of(input), default_effect, None)
            .unwrap_or_else(|error| panic!("[{id}] fixture ACL failed to build: {error}"));
        let effect = if acl.check(Some("@external"), "delegation.target", Some(&context)) {
            "allow"
        } else {
            "deny"
        };
        assert_eq!(json!(effect), case["expected"]["effect"], "[{id}]");
    }
}

#[test]
fn conformance_specificity() {
    let fixture = load_fixture("specificity.json");
    let cases = fixture["test_cases"].as_array().expect("test_cases");

    for case in cases {
        let id = case["id"].as_str().expect("case id");
        let pattern = case["pattern"].as_str().expect("pattern");
        #[allow(clippy::cast_possible_truncation)] // scores are small integers
        let expected = case["expected_score"].as_u64().expect("expected_score") as u32;

        assert_eq!(
            calculate_specificity(pattern),
            expected,
            "FAIL [{id}]: calculate_specificity({pattern:?})"
        );
    }
}

/// One shared default-deny ruleset scopes tool access by caller pattern,
/// identity roles and call-chain depth (issue #72).
#[test]
fn conformance_acl_agent_scoping() {
    let fixture = load_fixture("acl_agent_scoping.json");

    let default_effect = fixture["default_effect"].as_str().expect("default_effect");
    let rules: Vec<ACLRule> = fixture["rules"]
        .as_array()
        .expect("rules")
        .iter()
        .map(|rule| {
            let mut built = ACLRule::new(
                rule["callers"]
                    .as_array()
                    .expect("callers")
                    .iter()
                    .map(|value| value.as_str().expect("caller").to_string())
                    .collect(),
                rule["targets"]
                    .as_array()
                    .expect("targets")
                    .iter()
                    .map(|value| value.as_str().expect("target").to_string())
                    .collect(),
                rule["effect"].as_str().expect("effect"),
            );
            built.description = rule
                .get("description")
                .and_then(Value::as_str)
                .map(String::from);
            built.conditions = rule.get("conditions").cloned();
            built
        })
        .collect();

    let acl = ACL::try_new(rules, default_effect, None).expect("ACL is valid");

    let cases = fixture["test_cases"].as_array().expect("test_cases");
    for case in cases {
        let id = case["id"].as_str().expect("case id");
        let caller_id = case["caller_id"].as_str();
        let target_id = case["target_id"].as_str().expect("target_id");
        let expected = case["expected"].as_bool().expect("expected");
        let call_depth = case.get("call_depth").and_then(Value::as_u64).unwrap_or(0);
        let identity_value = case
            .get("caller_identity")
            .filter(|value| value.is_object());
        let needs_context = identity_value.is_some() || call_depth > 0;

        let context = needs_context.then(|| {
            let identity = identity_value.map(|identity| {
                Identity::new(
                    caller_id.unwrap_or("unknown").to_string(),
                    identity
                        .get("type")
                        .and_then(Value::as_str)
                        .unwrap_or("user")
                        .to_string(),
                    identity
                        .get("roles")
                        .and_then(Value::as_array)
                        .map(|roles| {
                            roles
                                .iter()
                                .map(|role| role.as_str().expect("role").to_string())
                                .collect()
                        })
                        .unwrap_or_default(),
                    HashMap::new(),
                )
            });
            let mut context: Context<Value> =
                Context::create(identity, None, None, None, json!(null), None);
            for depth in 0..call_depth {
                context.call_chain.push(format!("_depth_{depth}"));
            }
            context
        });

        assert_eq!(
            acl.check(caller_id, target_id, context.as_ref()),
            expected,
            "FAIL [{id}]: agent-scoping check(caller={caller_id:?}, target={target_id:?})"
        );
    }
}
