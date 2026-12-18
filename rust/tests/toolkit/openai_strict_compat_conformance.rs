//! Conformance driver for `openai_strict_compat.json`.
//!
//! Drives `apcore_kit::toolkit::openai_strict::detect_openai_strict_incompatibilities`
//! directly. Feature lists are compared for exact equality including order:
//! byte-identical output across SDKs is the fixture's point. The detector must
//! also never mutate the schema it inspects.

use apcore_kit::toolkit::detect_openai_strict_incompatibilities;

use crate::toolkit_fixture_support::load_json;

#[test]
fn openai_strict_compat_fixture() {
    let fixture = load_json("openai_strict_compat.json");
    let cases = fixture["test_cases"].as_array().expect("test_cases array");
    assert!(!cases.is_empty(), "the shared corpus is empty");

    for case in cases {
        let id = case["id"].as_str().expect("case id");
        let schema = &case["schema"];
        let before = schema.clone();

        let actual = detect_openai_strict_incompatibilities(schema);
        let expected: Vec<String> = case["expected_features"]
            .as_array()
            .expect("expected_features")
            .iter()
            .map(|value| value.as_str().expect("feature is a string").to_string())
            .collect();

        assert_eq!(
            actual, expected,
            "FAIL [{id}]: feature-list mismatch\n  schema: {}",
            schema
        );
        assert_eq!(
            schema, &before,
            "FAIL [{id}]: detector must never rewrite the input schema"
        );
    }
}

#[test]
fn openai_strict_fixture_records_keyword_provenance() {
    let fixture = load_json("openai_strict_compat.json");
    let source = &fixture["keyword_set_source"];
    assert!(source["url"]
        .as_str()
        .is_some_and(|url| url.contains("structured-outputs")));
    assert!(source["verified"].as_str().is_some_and(|v| !v.is_empty()));
    assert_eq!(
        source["supported_formats"].as_array().map(Vec::len),
        Some(9)
    );
}
