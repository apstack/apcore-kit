//! Fixture driver for `mcp_input_contract.json`.

use apcore::executor::validate_against_schema;
use serde_json::Value;

fn fixture() -> Value {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("repo root")
        .join("conformance/mcp/fixtures/mcp_input_contract.json");
    serde_json::from_str(&std::fs::read_to_string(path).expect("fixture")).expect("parse")
}

#[test]
fn mcp_input_contract_fixture() {
    let fx = fixture();
    for case in fx["schema_cases"].as_array().expect("schema_cases") {
        for sample in case["samples"].as_array().expect("samples") {
            let valid =
                validate_against_schema(&sample["arguments"], &case["input_schema"], "Input")
                    .is_ok();
            assert_eq!(
                valid,
                sample["valid"].as_bool().expect("valid"),
                "[{}::{}]",
                case["id"],
                sample["id"]
            );
        }
    }
    for case in fx["root_schema_cases"]
        .as_array()
        .expect("root_schema_cases")
    {
        // MCP tool roots must be object-shaped (or untyped). The converter's
        // permissive projection is covered by schema_converter.json; this case
        // pins the root contract itself.
        let accepted = match case["input_schema"].get("type") {
            None => true,
            Some(Value::String(kind)) => kind == "object",
            Some(Value::Array(kinds)) => {
                let mut seen = std::collections::HashSet::new();
                let mut has_object = false;
                let mut valid = true;
                for kind in kinds {
                    let Some(kind) = kind.as_str() else {
                        valid = false;
                        break;
                    };
                    if !seen.insert(kind) {
                        valid = false;
                        break;
                    }
                    if !matches!(
                        kind,
                        "object" | "string" | "number" | "integer" | "boolean" | "array" | "null"
                    ) {
                        valid = false;
                        break;
                    }
                    has_object |= kind == "object";
                }
                valid && has_object
            }
            _ => false,
        };
        assert_eq!(
            accepted,
            case["accepted"].as_bool().expect("accepted"),
            "[{}]",
            case["id"]
        );
    }
}
