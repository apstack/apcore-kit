// apcore-cli — Integration tests for JSON Schema → clap Arg translator.
// Protocol spec: FE-09

use std::collections::HashMap;

use apcore_kit::cli::schema_parser::{
    reconvert_enum_values, schema_to_clap_args, SchemaParserError,
};
use serde_json::{json, Value};

fn find_arg<'a>(args: &'a [clap::Arg], long: &str) -> Option<&'a clap::Arg> {
    args.iter().find(|a| a.get_long() == Some(long))
}

fn make_kwargs(pairs: &[(&str, &str)]) -> HashMap<String, Value> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), Value::String(v.to_string())))
        .collect()
}

#[test]
fn test_schema_to_clap_args_empty_schema() {
    let schema = json!({});
    let result = schema_to_clap_args(&schema, None).unwrap();
    assert!(result.args.is_empty(), "empty schema must produce no args");
    assert!(result.bool_pairs.is_empty());
    assert!(result.enum_maps.is_empty());
}

#[test]
fn test_schema_parser_error_is_exhaustive() {
    let schema = json!({"properties": {"input": {"type": "string"}}});
    let error = schema_to_clap_args(&schema, None).unwrap_err();
    let name = match error {
        SchemaParserError::ReservedPropertyName { name } => name,
        SchemaParserError::FlagCollision { flag_name, .. } => flag_name,
    };
    assert_eq!(name, "input");
}

#[test]
fn test_schema_to_clap_args_string_property() {
    let schema = json!({
        "type": "object",
        "properties": {
            "text": {"type": "string", "description": "The input text"}
        },
        "required": []
    });
    let result = schema_to_clap_args(&schema, None).unwrap();
    assert_eq!(result.args.len(), 1);
    let arg = find_arg(&result.args, "text").expect("--text must exist");
    assert_eq!(arg.get_id(), "text");
    assert!(!arg.is_required_set());
}

#[test]
fn test_schema_to_clap_args_required_field_is_not_required_at_clap_level() {
    // Regression (2026-09): this test used to assert `is_required_set()`,
    // which encoded the `--input -` (STDIN) bug -- a required property made
    // clap refuse to parse the command line at all when its flag was
    // omitted, even though STDIN piping exists precisely so required fields
    // can arrive that way instead. clap-level `required` must always be
    // `false`; required-ness is enforced post-parse via jsonschema
    // validation against the merged input (matching Python's
    // schema_parser.py: `required=False` at the Click level, `[required]`
    // appended to help text instead).
    let schema = json!({
        "type": "object",
        "properties": {
            "a": {"type": "integer", "description": "First operand"}
        },
        "required": ["a"]
    });
    let result = schema_to_clap_args(&schema, None).unwrap();
    let arg = find_arg(&result.args, "a").expect("--a must exist");
    assert!(
        !arg.is_required_set(),
        "required must be enforced post-parse, not at the clap level, so \
         --input - (STDIN) can satisfy a required property without a flag"
    );
    let help = arg.get_help().map(|s| s.to_string()).unwrap_or_default();
    assert!(
        help.contains("[required]"),
        "help text must still annotate the property as required, got: {help:?}"
    );
}

#[test]
fn test_schema_to_clap_args_enum_field() {
    let schema = json!({
        "type": "object",
        "properties": {
            "mode": {"type": "string", "enum": ["fast", "slow"]}
        },
        "required": []
    });
    let result = schema_to_clap_args(&schema, None).unwrap();
    let arg = find_arg(&result.args, "mode").expect("--mode must exist");
    let pvs = arg.get_possible_values();
    let names: Vec<&str> = pvs.iter().map(|pv| pv.get_name()).collect();
    assert!(
        names.contains(&"fast"),
        "possible values must contain 'fast'"
    );
    assert!(
        names.contains(&"slow"),
        "possible values must contain 'slow'"
    );
}

#[test]
fn test_reconvert_enum_values_string_passthrough() {
    let schema = json!({
        "properties": {"output_type": {"type": "string", "enum": ["json", "csv"]}}
    });
    let schema_args = schema_to_clap_args(&schema, None).unwrap();
    let kwargs = make_kwargs(&[("output_type", "json")]);
    let result = reconvert_enum_values(kwargs, &schema_args);
    assert_eq!(result["output_type"], Value::String("json".to_string()));
}

#[test]
fn test_reconvert_enum_values_integer_coercion() {
    let schema = json!({
        "properties": {"level": {"type": "integer", "enum": [1, 2, 3]}}
    });
    let schema_args = schema_to_clap_args(&schema, None).unwrap();
    let kwargs = make_kwargs(&[("level", "2")]);
    let result = reconvert_enum_values(kwargs, &schema_args);
    assert!(
        result["level"].is_number(),
        "integer enum must be a JSON number"
    );
    assert_eq!(result["level"], json!(2));
}

#[test]
fn test_reconvert_enum_values_boolean_coercion() {
    let schema = json!({
        "properties": {"strict": {"type": "string", "enum": [true, false]}}
    });
    let schema_args = schema_to_clap_args(&schema, None).unwrap();
    let kwargs = make_kwargs(&[("strict", "true")]);
    let result = reconvert_enum_values(kwargs, &schema_args);
    assert_eq!(result["strict"], Value::Bool(true));
}

// --- Full pipeline integration tests ---

#[test]
fn test_full_pipeline_integer_enum_roundtrip() {
    let schema = json!({
        "properties": {
            "level": {"type": "integer", "enum": [1, 2, 3]}
        }
    });
    let schema_args = schema_to_clap_args(&schema, None).unwrap();

    let cmd = schema_args
        .args
        .iter()
        .cloned()
        .fold(clap::Command::new("test"), |c, a| c.arg(a));
    let matches = cmd.try_get_matches_from(["test", "--level", "2"]).unwrap();

    let raw_val = matches.get_one::<String>("level").cloned().unwrap();
    let mut kwargs = HashMap::new();
    kwargs.insert("level".to_string(), Value::String(raw_val));

    let result = reconvert_enum_values(kwargs, &schema_args);
    assert_eq!(result["level"], json!(2));
    assert!(result["level"].is_number());
}

#[test]
fn test_full_pipeline_boolean_flag_pair() {
    let schema = json!({
        "properties": {"log_output": {"type": "boolean"}}
    });
    let schema_args = schema_to_clap_args(&schema, None).unwrap();

    let cmd = schema_args
        .args
        .iter()
        .cloned()
        .fold(clap::Command::new("test"), |c, a| c.arg(a));

    let matches = cmd
        .clone()
        .try_get_matches_from(["test", "--log-output"])
        .unwrap();
    assert!(
        matches.get_flag("log_output"),
        "--log-output must set log_output=true"
    );

    // --no-log-output can be parsed without error; log_output stays false.
    let matches2 = cmd
        .try_get_matches_from(["test", "--no-log-output"])
        .unwrap();
    assert!(
        !matches2.get_flag("log_output"),
        "--no-log-output must leave log_output unset"
    );
}
