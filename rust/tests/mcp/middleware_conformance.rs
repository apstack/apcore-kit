//! Cross-language conformance: retired `mcp.middleware` Config Bus validation (Kit 0.3.0 §3.2).
//!
//! Drives the Rust validator against `middleware_config.json`: empty/null entries
//! succeed, while any non-empty or invalid `mcp.middleware` entry is rejected with
//! `CONFIG_INVALID`.

use crate::mcp_common as common;

use apcore_kit::mcp::middleware_builder::build_middleware_from_config;
use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize)]
struct Fixture {
    test_cases: Vec<SuccessCase>,
    error_cases: Vec<ErrorCase>,
}

#[derive(Deserialize)]
struct SuccessCase {
    id: String,
    input_entries: Value,
    #[allow(dead_code)]
    expected_middleware_names: Vec<String>,
}

#[derive(Deserialize)]
struct ErrorCase {
    id: String,
    input_entries: Value,
    #[allow(dead_code)]
    expected_error_substring: String,
}

#[test]
fn conformance_success_cases() {
    let Some(fixture) = common::load_fixture::<Fixture>("middleware_config.json") else {
        return;
    };

    for case in &fixture.test_cases {
        let is_empty = case.input_entries.is_null()
            || case
                .input_entries
                .as_array()
                .is_some_and(|arr| arr.is_empty());
        let result = build_middleware_from_config(Some(&case.input_entries));
        if is_empty {
            assert!(
                result.is_ok(),
                "case {}: empty entries should succeed, got {result:?}",
                case.id
            );
        } else {
            let err = format!(
                "{}",
                result.expect_err("non-empty retired mcp.middleware must fail")
            );
            assert!(
                err.contains("CONFIG_INVALID") && err.contains("mcp.middleware"),
                "case {}: unexpected error: {err}",
                case.id
            );
        }
    }
}

#[test]
fn conformance_error_cases() {
    let Some(fixture) = common::load_fixture::<Fixture>("middleware_config.json") else {
        return;
    };

    for case in &fixture.error_cases {
        let result = build_middleware_from_config(Some(&case.input_entries));
        let err = match result {
            Err(e) => format!("{e}"),
            Ok(()) => panic!(
                "case {}: expected retired mcp.middleware error but build succeeded",
                case.id
            ),
        };
        assert!(
            err.contains("CONFIG_INVALID") && err.contains("mcp.middleware"),
            "case {}: unexpected error: {err}",
            case.id
        );
    }
}
