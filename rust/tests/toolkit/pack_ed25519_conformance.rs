//! Fixture driver for `packs/fixtures/ed25519_verify.json`.

use apcore_kit::packs::verify_envelope;
use serde_json::Value;

#[test]
fn ed25519_fixture() {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("repo root")
        .join("conformance/packs/fixtures/ed25519_verify.json");
    let fx: Value =
        serde_json::from_str(&std::fs::read_to_string(path).expect("fixture")).expect("parse");
    let default_source = fx["source_config"]
        .as_object()
        .expect("source_config")
        .clone();
    for case in fx["cases"].as_array().expect("cases") {
        let mut source = case
            .get("source_config")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_else(|| default_source.clone());
        if let Some(overrides) = case.get("source_overrides").and_then(Value::as_object) {
            for (key, value) in overrides {
                source.insert(key.clone(), value.clone());
            }
        }
        let overrides = case
            .get("source_overrides")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let envelope = case["envelope"].as_object().expect("envelope");
        let role = case["role"].as_str().expect("role");
        match verify_envelope(envelope, &source, role, &overrides) {
            Ok(actual) => {
                assert_eq!(
                    actual,
                    case["expected_signing_input_base64"]
                        .as_str()
                        .expect("expected"),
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
