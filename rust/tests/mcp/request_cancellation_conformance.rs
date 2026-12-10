//! Fixture inventory guard for `request_cancellation.json`.
//!
//! The behavioural driver lives beside the transport implementation in
//! `src/mcp/server/transport/tests.rs`, where it can exercise real stdio and
//! Streamable HTTP sessions. This file keeps the canonical fixture visible to
//! the test tree and fails when a case is added without a transport driver.

use serde_json::Value;

#[test]
fn request_cancellation_fixture_inventory() {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("repo root")
        .join("conformance/mcp/fixtures/request_cancellation.json");
    let fixture: Value =
        serde_json::from_str(&std::fs::read_to_string(path).expect("fixture")).expect("parse");
    let ids: Vec<&str> = fixture["test_cases"]
        .as_array()
        .expect("test_cases")
        .iter()
        .filter_map(|case| case["id"].as_str())
        .collect();
    assert_eq!(
        ids,
        vec![
            "stdio_other_request_survives",
            "http_same_request_id_in_another_session_survives"
        ]
    );
}
