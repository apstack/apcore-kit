//! Driver for `config_defaults.json`.
//!
//! Reads every canonical default through the Kit `Config` default view
//! (`Config::default()`), not a private table: a key that resolves to `null`
//! here resolves to the documented value in the other SDKs.
//!
//! `Config::default()` rather than a process-environment-sensitive constructor:
//! the env drivers beside this one set and clear `APCORE_*` variables, and the
//! canonical default table's answer must not depend on their timing.

use apcore_kit::config::Config;
use serde_json::Value;

use crate::config_fixture_common::load_fixture;

#[test]
fn conformance_config_defaults() {
    let fixture = load_fixture("config_defaults.json");
    let config = Config::default();
    let cases = fixture["test_cases"].as_array().expect("test_cases");

    for case in cases {
        let id = case["id"].as_str().expect("case id");
        let key = case["key"].as_str().expect("key");
        let expected = &case["expected"];

        let actual = config.get(key).unwrap_or_else(|| {
            panic!(
                "FAIL [{id}]: Config::default().get({key:?}) returned None, but \
                 config_defaults.json declares the canonical default {expected}"
            )
        });

        match (expected, &actual) {
            (Value::Number(expected), Value::Number(actual)) => assert_eq!(
                expected.as_f64(),
                actual.as_f64(),
                "FAIL [{id}]: key={key:?} expected={expected} got={actual}"
            ),
            _ => assert_eq!(
                actual, expected,
                "FAIL [{id}]: key={key:?} expected={expected} got={actual}"
            ),
        }
    }
}
