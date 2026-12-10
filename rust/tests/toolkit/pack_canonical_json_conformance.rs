//! Fixture driver for `packs/fixtures/canonical_json.json`.

use apcore_kit::packs::canonicalize_json;
use serde_json::Value;

#[test]
fn canonical_json_fixture() {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("repo root")
        .join("conformance/packs/fixtures/canonical_json.json");
    let fx: Value =
        serde_json::from_str(&std::fs::read_to_string(path).expect("fixture")).expect("parse");
    for case in fx["cases"].as_array().expect("cases") {
        let raw = case["raw_json"].as_str().expect("raw_json");
        match canonicalize_json(raw) {
            Ok(actual) => {
                assert_eq!(
                    actual,
                    case["expected_canonical"]
                        .as_str()
                        .expect("expected_canonical"),
                    "[{}]",
                    case["id"]
                );
            }
            Err(error) => {
                assert_eq!(
                    error.code,
                    case["expected_error"].as_str().expect("expected_error"),
                    "[{}]",
                    case["id"]
                );
            }
        }
    }
}
