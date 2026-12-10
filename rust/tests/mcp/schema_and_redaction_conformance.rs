//! Fixture drivers for `schema_converter.json` and `output_redaction.json`.

use apcore::executor::redact_sensitive;
use apcore_kit::mcp::SchemaConverter;
use serde_json::Value;

fn fixture(name: &str) -> Value {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("repo root")
        .join("conformance/mcp/fixtures")
        .join(name);
    serde_json::from_str(&std::fs::read_to_string(path).expect("fixture")).expect("parse")
}

#[test]
fn schema_converter_fixture() {
    let fx = fixture("schema_converter.json");
    for case in fx["test_cases"].as_array().expect("test_cases") {
        let result = SchemaConverter::convert_input_schema_strict(&case["input_schema"], false)
            .expect("convert");
        assert_eq!(result, case["expected_inlined_schema"], "[{}]", case["id"]);
    }
    for case in fx["error_cases"].as_array().expect("error_cases") {
        let error = SchemaConverter::convert_input_schema_strict(&case["input_schema"], false)
            .expect_err("missing definition must fail");
        let message = error.to_string();
        assert!(
            message.contains(case["expected_error_substring"].as_str().unwrap()),
            "[{}] {message}",
            case["id"]
        );
    }
}

#[test]
fn output_redaction_fixture() {
    let fx = fixture("output_redaction.json");
    for case in fx["test_cases"].as_array().expect("test_cases") {
        let redacted = redact_sensitive(&case["output"], &case["output_schema"]);
        assert_eq!(
            redacted, case["expected_redacted_output"],
            "[{}]",
            case["id"]
        );
    }
}
