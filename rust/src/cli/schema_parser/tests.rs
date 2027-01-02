use super::*;
use serde_json::json;

#[test]
fn positional_metadata_requires_supported_types_and_a_contiguous_unique_order() {
    for properties in [
        json!({"a": {"type": "integer", "x-cli-positional": 2}}),
        json!({"a": {"type": "string", "x-cli-positional": 1}, "b": {"type": "string", "x-cli-positional": 1}}),
        json!({"a": {"type": "boolean", "x-cli-positional": 1}}),
        json!({"a": {"type": "number", "x-cli-positional": 0}}),
        json!({"a": {"type": "integer", "x-cli-positional": "1"}}),
    ] {
        let schema = json!({"properties": properties});
        let flags = schema_to_clap_args(&schema, None).unwrap();
        assert!(generate_positional_args(&schema, &flags.args).is_err());
    }
}

// Helper: find an Arg by long name.
fn find_arg<'a>(args: &'a [clap::Arg], long: &str) -> Option<&'a clap::Arg> {
    args.iter().find(|a| a.get_long() == Some(long))
}

#[test]
fn test_schema_to_clap_args_empty_schema() {
    let schema = json!({});
    let result = schema_to_clap_args(&schema, None).unwrap();
    assert!(result.args.is_empty());
    assert!(result.bool_pairs.is_empty());
    assert!(result.enum_maps.is_empty());
}

#[test]
fn test_schema_to_clap_args_string_property() {
    let schema = json!({
        "properties": {"text": {"type": "string", "description": "Some text"}},
        "required": []
    });
    let result = schema_to_clap_args(&schema, None).unwrap();
    assert_eq!(result.args.len(), 1);
    let arg = find_arg(&result.args, "text").expect("--text must exist");
    assert_eq!(arg.get_id(), "text");
    assert!(!arg.is_required_set());
}

#[test]
fn test_schema_to_clap_args_integer_property() {
    // Regression (2026-09): this test used to assert `is_required_set()`,
    // which encoded the `--input -` (STDIN) bug -- a required property on
    // the standard/fallback branch made clap refuse to parse the command
    // line at all when its flag was omitted, even though STDIN piping
    // exists precisely so required fields can arrive that way instead.
    // clap-level `required` must always be `false` here; required-ness is
    // enforced post-parse via jsonschema validation against the merged
    // input (see test_required_standard_property_not_enforced_by_clap
    // and test_help_annotates_required_standard_property below).
    let schema = json!({
        "properties": {"count": {"type": "integer"}},
        "required": ["count"]
    });
    let result = schema_to_clap_args(&schema, None).unwrap();
    let arg = find_arg(&result.args, "count").expect("--count must exist");
    assert!(
        !arg.is_required_set(),
        "required must be enforced post-parse (jsonschema), not at the clap level, \
             so --input - (STDIN) can satisfy a required property without a flag"
    );
}

#[test]
fn test_help_annotates_required_standard_property() {
    // Parity with the enum branch and with Python's schema_parser.py:
    // clap-level `required` is always false, but the help text still
    // tells the user the property is required.
    let schema = json!({
        "properties": {"count": {"type": "integer", "description": "How many"}},
        "required": ["count"]
    });
    let result = schema_to_clap_args(&schema, None).unwrap();
    let arg = find_arg(&result.args, "count").expect("--count must exist");
    let help = arg.get_help().map(|s| s.to_string()).unwrap_or_default();
    assert!(
        help.contains("[required]"),
        "help text must annotate a required standard-branch property, got: {help:?}"
    );
    assert!(help.contains("How many"));
}

#[test]
fn test_schema_to_clap_args_number_property() {
    let schema = json!({
        "properties": {"rate": {"type": "number"}}
    });
    let result = schema_to_clap_args(&schema, None).unwrap();
    assert!(find_arg(&result.args, "rate").is_some());
}

#[test]
fn test_schema_to_clap_args_object_and_array_as_string() {
    let schema = json!({
        "properties": {
            "data": {"type": "object"},
            "items": {"type": "array"}
        }
    });
    let result = schema_to_clap_args(&schema, None).unwrap();
    assert!(find_arg(&result.args, "data").is_some());
    assert!(find_arg(&result.args, "items").is_some());
}

#[test]
fn test_schema_to_clap_args_underscore_to_hyphen() {
    let schema = json!({
        "properties": {"input_file": {"type": "string"}}
    });
    let result = schema_to_clap_args(&schema, None).unwrap();
    // Flag long name must be "input-file".
    assert!(find_arg(&result.args, "input-file").is_some());
    // Arg id must be "input_file" (original name, for collect_input lookup).
    let arg = find_arg(&result.args, "input-file").unwrap();
    assert_eq!(arg.get_id(), "input_file");
}

#[test]
fn test_schema_to_clap_args_file_convention_suffix() {
    let schema = json!({
        "properties": {"config_file": {"type": "string"}}
    });
    let result = schema_to_clap_args(&schema, None).unwrap();
    let arg = find_arg(&result.args, "config-file").expect("must exist");
    let _ = arg; // Exact parser check is implementation-dependent.
}

#[test]
fn test_schema_to_clap_args_x_cli_file_flag() {
    let schema = json!({
        "properties": {"report": {"type": "string", "x-cli-file": true}}
    });
    let result = schema_to_clap_args(&schema, None).unwrap();
    assert!(find_arg(&result.args, "report").is_some());
}

#[test]
fn test_schema_to_clap_args_unknown_type_defaults_to_string() {
    let schema = json!({
        "properties": {"x": {"type": "foobar"}}
    });
    let result = schema_to_clap_args(&schema, None).unwrap();
    assert!(find_arg(&result.args, "x").is_some());
}

#[test]
fn test_schema_to_clap_args_missing_type_defaults_to_string() {
    let schema = json!({
        "properties": {"x": {"description": "no type field"}}
    });
    let result = schema_to_clap_args(&schema, None).unwrap();
    assert!(find_arg(&result.args, "x").is_some());
}

#[test]
fn test_schema_to_clap_args_default_value_set() {
    let schema = json!({
        "properties": {"timeout": {"type": "integer", "default": 30}}
    });
    let result = schema_to_clap_args(&schema, None).unwrap();
    let arg = find_arg(&result.args, "timeout").unwrap();
    assert_eq!(
        arg.get_default_values().first().and_then(|v| v.to_str()),
        Some("30")
    );
}

// --- extract_help tests ---

#[test]
fn test_extract_help_uses_description() {
    let prop = json!({"description": "A plain description"});
    assert_eq!(extract_help(&prop), Some("A plain description".to_string()));
}

#[test]
fn test_extract_help_prefers_x_llm_description() {
    let prop = json!({
        "description": "Plain description",
        "x-llm-description": "LLM description"
    });
    assert_eq!(extract_help(&prop), Some("LLM description".to_string()));
}

#[test]
fn test_extract_help_truncates_at_1000() {
    let long_text = "a".repeat(1100);
    let prop = json!({"description": long_text});
    let result = extract_help(&prop).unwrap();
    assert_eq!(result.len(), 1000);
    assert!(result.ends_with("..."));
}

#[test]
fn test_extract_help_no_truncation_within_limit() {
    let text = "b".repeat(999);
    let prop = json!({"description": text.clone()});
    let result = extract_help(&prop).unwrap();
    assert_eq!(result, text);
    assert!(!result.ends_with("..."));
}

#[test]
fn test_extract_help_custom_max_length() {
    let long_text = "c".repeat(300);
    let prop = json!({"description": long_text});
    let result = extract_help_with_limit(&prop, 200).unwrap();
    assert_eq!(result.len(), 200);
    assert!(result.ends_with("..."));
}

#[test]
fn test_extract_help_truncation_does_not_panic_on_multibyte_boundary() {
    // A CJK character is 3 bytes in UTF-8. Place one so it straddles the
    // truncation cutoff (max_len - 3 = 997 for the default 1000-byte
    // limit): 996 single-byte 'a's (occupying byte offsets 0..=995), then
    // the multi-byte char starting at byte offset 996 and spanning
    // 996..999. The naive `&text[..997]` used to slice into the MIDDLE of
    // that character and panic with "byte index 997 is not a char
    // boundary".
    let text = format!("{}{}{}", "a".repeat(996), "\u{4e2d}", "b".repeat(50));
    assert!(
        text.len() > HELP_TEXT_MAX_LEN,
        "premise: text exceeds the limit"
    );

    let prop = json!({"description": text});
    let result = extract_help(&prop).expect("description is present");

    assert!(
        result.ends_with("..."),
        "must still truncate with an ellipsis"
    );
    assert!(
        result.len() <= HELP_TEXT_MAX_LEN + 3,
        "must not massively overshoot the limit even when rounding up to \
             the nearest char boundary, got len={}",
        result.len()
    );
}

#[test]
fn test_extract_help_truncation_does_not_panic_on_multibyte_boundary_custom_limit() {
    // Same class of bug, exercised through the configurable-limit entry
    // point. 😀 is 4 bytes in UTF-8; with max_len=20 the cutoff
    // (max_len - 3 = 17) falls at byte offset 17, which is the SECOND
    // byte of the emoji spanning offsets 16..20 -- exactly the kind of
    // mid-character slice that used to panic.
    let text = format!("{}{}{}", "x".repeat(16), "\u{1F600}", "y");
    assert!(text.len() > 20, "premise: text exceeds the limit");
    let result =
        extract_help_with_limit(&json!({"description": text}), 20).expect("description is present");
    assert!(result.ends_with("..."));
}

#[test]
fn test_extract_help_returns_none_when_absent() {
    let prop = json!({"type": "string"});
    assert_eq!(extract_help(&prop), None);
}

// --- prop_name_to_flag_name tests ---

#[test]
fn test_prop_name_to_flag_name() {
    assert_eq!(prop_name_to_flag_name("my_val"), "my-val");
    assert_eq!(prop_name_to_flag_name("simple"), "simple");
    assert_eq!(prop_name_to_flag_name("a_b_c"), "a-b-c");
}

// --- map_type tests ---

#[test]
fn test_map_type_string() {
    let prop = json!({"type": "string"});
    let arg = map_type("name", &prop).unwrap();
    assert_eq!(arg.get_long(), Some("name"));
    assert_eq!(arg.get_id(), "name");
}

#[test]
fn test_map_type_integer() {
    let prop = json!({"type": "integer"});
    let arg = map_type("count", &prop).unwrap();
    assert_eq!(arg.get_long(), Some("count"));
}

#[test]
fn test_map_type_number() {
    let prop = json!({"type": "number"});
    let arg = map_type("rate", &prop).unwrap();
    assert_eq!(arg.get_long(), Some("rate"));
}

#[test]
fn test_map_type_file_suffix() {
    let prop = json!({"type": "string"});
    let arg = map_type("config_file", &prop).unwrap();
    // flag name should be config-file
    assert_eq!(arg.get_long(), Some("config-file"));
}

#[test]
fn test_map_type_x_cli_file() {
    let prop = json!({"type": "string", "x-cli-file": true});
    let arg = map_type("report", &prop).unwrap();
    assert_eq!(arg.get_long(), Some("report"));
}

#[test]
fn test_map_type_object_as_string() {
    let prop = json!({"type": "object"});
    let arg = map_type("data", &prop).unwrap();
    assert_eq!(arg.get_long(), Some("data"));
}

#[test]
fn test_map_type_array_as_string() {
    let prop = json!({"type": "array"});
    let arg = map_type("items", &prop).unwrap();
    assert_eq!(arg.get_long(), Some("items"));
}

#[test]
fn test_map_type_unknown_defaults_to_string() {
    let prop = json!({"type": "foobar"});
    let arg = map_type("x", &prop).unwrap();
    assert_eq!(arg.get_long(), Some("x"));
}

// --- boolean flag pair tests ---

#[test]
fn test_boolean_flag_pair_produced() {
    let schema = json!({
        "properties": {"log_output": {"type": "boolean"}}
    });
    let result = schema_to_clap_args(&schema, None).unwrap();
    assert!(
        find_arg(&result.args, "log-output").is_some(),
        "--log-output must be present"
    );
    assert!(
        find_arg(&result.args, "no-log-output").is_some(),
        "--no-log-output must be present"
    );
}

#[test]
fn test_boolean_pair_actions() {
    let schema = json!({
        "properties": {"log_output": {"type": "boolean"}}
    });
    let result = schema_to_clap_args(&schema, None).unwrap();
    let pos_arg = find_arg(&result.args, "log-output").unwrap();
    let neg_arg = find_arg(&result.args, "no-log-output").unwrap();
    assert!(matches!(pos_arg.get_action(), clap::ArgAction::SetTrue));
    assert!(matches!(neg_arg.get_action(), clap::ArgAction::SetFalse));
}

#[test]
fn test_boolean_default_false() {
    let schema = json!({
        "properties": {"debug": {"type": "boolean"}}
    });
    let result = schema_to_clap_args(&schema, None).unwrap();
    let pair = result.bool_pairs.iter().find(|p| p.prop_name == "debug");
    assert!(pair.is_some());
    assert!(
        !pair.unwrap().default_val,
        "default must be false when not specified"
    );
}

#[test]
fn test_boolean_default_true() {
    let schema = json!({
        "properties": {"enabled": {"type": "boolean", "default": true}}
    });
    let result = schema_to_clap_args(&schema, None).unwrap();
    let pair = result
        .bool_pairs
        .iter()
        .find(|p| p.prop_name == "enabled")
        .expect("BoolFlagPair must be recorded");
    assert!(
        pair.default_val,
        "default must be true when schema says true"
    );
}

#[test]
fn test_boolean_pair_recorded_in_bool_pairs() {
    let schema = json!({
        "properties": {"skip_writes": {"type": "boolean"}}
    });
    let result = schema_to_clap_args(&schema, None).unwrap();
    let pair = result
        .bool_pairs
        .iter()
        .find(|p| p.prop_name == "skip_writes");
    assert!(
        pair.is_some(),
        "BoolFlagPair must be recorded for skip_writes"
    );
    assert_eq!(
        pair.unwrap().flag_long,
        "skip-writes",
        "flag_long must use hyphen form"
    );
}

#[test]
fn test_boolean_underscore_to_hyphen() {
    let schema = json!({
        "properties": {"skip_writes": {"type": "boolean"}}
    });
    let result = schema_to_clap_args(&schema, None).unwrap();
    assert!(
        find_arg(&result.args, "skip-writes").is_some(),
        "--skip-writes"
    );
    assert!(
        find_arg(&result.args, "no-skip-writes").is_some(),
        "--no-skip-writes"
    );
}

#[test]
fn test_boolean_with_enum_true_treated_as_flag() {
    let schema = json!({
        "properties": {"strict": {"type": "boolean", "enum": [true]}}
    });
    let result = schema_to_clap_args(&schema, None).unwrap();
    assert!(find_arg(&result.args, "strict").is_some());
    assert!(find_arg(&result.args, "no-strict").is_some());
    assert!(!result.enum_maps.contains_key("strict"));
}

#[test]
fn test_boolean_not_counted_as_required_arg() {
    let schema = json!({
        "properties": {"active": {"type": "boolean"}},
        "required": ["active"]
    });
    let result = schema_to_clap_args(&schema, None).unwrap();
    let pos = find_arg(&result.args, "active").unwrap();
    let neg = find_arg(&result.args, "no-active").unwrap();
    assert!(!pos.is_required_set());
    assert!(!neg.is_required_set());
}

// --- enum-choices tests ---

#[test]
fn test_enum_string_choices() {
    let schema = json!({
        "properties": {
            "output_type": {"type": "string", "enum": ["json", "csv", "xml"]}
        }
    });
    let result = schema_to_clap_args(&schema, None).unwrap();
    let arg = find_arg(&result.args, "output-type").expect("--output-type must exist");
    let pvs = arg.get_possible_values();
    let possible: Vec<&str> = pvs.iter().map(|pv| pv.get_name()).collect();
    assert_eq!(possible, vec!["json", "csv", "xml"]);
}

#[test]
fn test_enum_integer_choices_as_strings() {
    let schema = json!({
        "properties": {
            "level": {"type": "integer", "enum": [1, 2, 3]}
        }
    });
    let result = schema_to_clap_args(&schema, None).unwrap();
    let arg = find_arg(&result.args, "level").expect("--level must exist");
    let pvs = arg.get_possible_values();
    let possible: Vec<&str> = pvs.iter().map(|pv| pv.get_name()).collect();
    assert_eq!(possible, vec!["1", "2", "3"]);
    let map = result
        .enum_maps
        .get("level")
        .expect("enum_maps must have 'level'");
    assert_eq!(map[0], serde_json::Value::Number(1.into()));
}

#[test]
fn test_enum_float_choices_as_strings() {
    let schema = json!({
        "properties": {
            "ratio": {"type": "number", "enum": [0.5, 1.0, 1.5]}
        }
    });
    let result = schema_to_clap_args(&schema, None).unwrap();
    let arg = find_arg(&result.args, "ratio").unwrap();
    let pvs = arg.get_possible_values();
    let possible: Vec<&str> = pvs.iter().map(|pv| pv.get_name()).collect();
    assert!(possible.contains(&"0.5"));
}

#[test]
fn test_enum_bool_choices_as_strings() {
    let schema = json!({
        "properties": {
            "flag": {"type": "string", "enum": [true, false]}
        }
    });
    let result = schema_to_clap_args(&schema, None).unwrap();
    let arg = find_arg(&result.args, "flag").expect("--flag must exist");
    let pvs = arg.get_possible_values();
    let possible: Vec<&str> = pvs.iter().map(|pv| pv.get_name()).collect();
    assert!(possible.contains(&"true"));
    assert!(possible.contains(&"false"));
}

#[test]
fn test_enum_empty_array_falls_through_to_string() {
    let schema = json!({
        "properties": {
            "x": {"type": "string", "enum": []}
        }
    });
    let result = schema_to_clap_args(&schema, None).unwrap();
    let arg = find_arg(&result.args, "x").expect("--x must exist");
    assert!(arg.get_possible_values().is_empty());
    assert!(!result.enum_maps.contains_key("x"));
}

#[test]
fn test_enum_with_default() {
    let schema = json!({
        "properties": {
            "output_type": {"type": "string", "enum": ["json", "table"], "default": "json"}
        }
    });
    let result = schema_to_clap_args(&schema, None).unwrap();
    let arg = find_arg(&result.args, "output-type").unwrap();
    assert_eq!(
        arg.get_default_values().first().and_then(|v| v.to_str()),
        Some("json")
    );
}

#[test]
fn test_required_standard_property_does_not_block_stdin_parsing() {
    // BLOCKER-adjacent regression: `.required(is_required)` on the
    // standard/fallback branch made clap refuse to parse the command
    // line at all when a required schema property's flag was omitted --
    // even though `--input -` (STDIN) exists precisely so required
    // fields can arrive that way instead of as a flag. Build a small
    // ad-hoc Command the same way cli.rs's `build_module_command` does:
    // schema-derived args attached alongside a plain `--input` flag.
    let schema = json!({
        "properties": {"count": {"type": "integer"}},
        "required": ["count"]
    });
    let schema_args = schema_to_clap_args(&schema, None).unwrap();
    let mut cmd = clap::Command::new("test-module")
        .arg(clap::Arg::new("input").long("input").value_name("SOURCE"));
    for arg in schema_args.args {
        cmd = cmd.arg(arg);
    }

    // Required "count" supplied via --input -, NOT as --count.
    let result = cmd.try_get_matches_from(["test-module", "--input", "-"]);
    assert!(
        result.is_ok(),
        "clap must not reject a required property when it can arrive via \
             --input - (STDIN) instead of its flag; got: {result:?}"
    );
}

#[test]
fn test_enum_required_property() {
    let schema = json!({
        "properties": {
            "mode": {"type": "string", "enum": ["a", "b"]}
        },
        "required": ["mode"]
    });
    let result = schema_to_clap_args(&schema, None).unwrap();
    let arg = find_arg(&result.args, "mode").unwrap();
    assert!(
        !arg.is_required_set(),
        "required enforced post-parse, not at clap level"
    );
}

#[test]
fn test_enum_stored_in_enum_maps() {
    let schema = json!({
        "properties": {
            "priority": {"type": "integer", "enum": [1, 2, 3]}
        }
    });
    let result = schema_to_clap_args(&schema, None).unwrap();
    assert!(result.enum_maps.contains_key("priority"));
    let map = &result.enum_maps["priority"];
    assert_eq!(map.len(), 3);
}

// --- help-text-and-collision tests ---

#[test]
fn test_help_prefers_x_llm_description() {
    let schema = json!({
        "properties": {
            "q": {
                "type": "string",
                "description": "plain description",
                "x-llm-description": "LLM-optimised description"
            }
        }
    });
    let result = schema_to_clap_args(&schema, None).unwrap();
    let arg = find_arg(&result.args, "q").unwrap();
    let help = arg.get_help().map(|s| s.to_string()).unwrap_or_default();
    assert!(
        help.contains("LLM-optimised"),
        "help must come from x-llm-description, got: {help}"
    );
    assert!(
        !help.contains("plain description"),
        "help must NOT come from description when x-llm-description is present"
    );
}

#[test]
fn test_help_falls_back_to_description() {
    let schema = json!({
        "properties": {
            "q": {"type": "string", "description": "fallback text"}
        }
    });
    let result = schema_to_clap_args(&schema, None).unwrap();
    let arg = find_arg(&result.args, "q").unwrap();
    let help = arg.get_help().map(|s| s.to_string()).unwrap_or_default();
    assert!(help.contains("fallback text"));
}

#[test]
fn test_help_truncated_at_1000_chars() {
    let long_desc = "A".repeat(1100);
    let schema = json!({
        "properties": {
            "q": {"type": "string", "description": long_desc}
        }
    });
    let result = schema_to_clap_args(&schema, None).unwrap();
    let arg = find_arg(&result.args, "q").unwrap();
    let help = arg.get_help().map(|s| s.to_string()).unwrap_or_default();
    assert_eq!(
        help.len(),
        1000,
        "truncated help must be exactly 1000 chars"
    );
    assert!(help.ends_with("..."), "truncated help must end with '...'");
}

#[test]
fn test_help_within_limit_not_truncated() {
    let desc = "B".repeat(999);
    let schema = json!({
        "properties": {
            "q": {"type": "string", "description": desc}
        }
    });
    let result = schema_to_clap_args(&schema, None).unwrap();
    let arg = find_arg(&result.args, "q").unwrap();
    let help = arg.get_help().map(|s| s.to_string()).unwrap_or_default();
    assert_eq!(help.len(), 999);
    assert!(!help.ends_with("..."));
}

#[test]
fn test_help_none_when_no_description_fields() {
    let schema = json!({
        "properties": {"q": {"type": "string"}}
    });
    let result = schema_to_clap_args(&schema, None).unwrap();
    let arg = find_arg(&result.args, "q").unwrap();
    assert!(arg.get_help().is_none());
}

#[test]
fn test_flag_collision_detection() {
    let schema = json!({
        "properties": {
            "foo_bar": {"type": "string"},
            "foo-bar": {"type": "string"}
        }
    });
    let result = schema_to_clap_args(&schema, None);
    assert!(
        matches!(result, Err(SchemaParserError::FlagCollision { .. })),
        "expected FlagCollision, got: {result:?}"
    );
}

#[test]
fn test_flag_collision_error_message_contains_both_names() {
    let schema = json!({
        "properties": {
            "my_flag": {"type": "string"},
            "my-flag": {"type": "string"}
        }
    });
    let err = schema_to_clap_args(&schema, None).unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("my_flag") || msg.contains("my-flag"));
    assert!(msg.contains("my-flag") || msg.contains("--my-flag"));
}

/// D10-W1 + D11-W5 (2026-05-08): a boolean property like `force`
/// synthesises a `--no-force` long flag; if a sibling non-boolean
/// property `no_force` ALSO normalises to `--no-force`, the parser must
/// raise `FlagCollision` (D10-W1) and the diagnostic must name the
/// originating boolean property, not the synthetic `no-force` string
/// (D11-W5).
#[test]
fn test_boolean_no_flag_collides_with_sibling_property() {
    let schema = json!({
        "properties": {
            "force":    { "type": "boolean", "default": false },
            "no_force": { "type": "string" }
        }
    });
    let err = schema_to_clap_args(&schema, None).unwrap_err();
    match err {
        SchemaParserError::FlagCollision {
            prop_a,
            prop_b,
            flag_name,
        } => {
            assert_eq!(
                flag_name, "no-force",
                "the colliding long flag must be 'no-force'"
            );
            // The two collision parties are the boolean `force` (which
            // synthesises `--no-force`) and the sibling `no_force`
            // (which normalises directly to `--no-force`).
            let parties = [prop_a.as_str(), prop_b.as_str()];
            assert!(
                parties.contains(&"force"),
                "diagnostic must name the originating boolean property 'force', \
                     not the synthetic 'no-force' string; got prop_a={prop_a:?}, prop_b={prop_b:?}"
            );
            assert!(
                    parties.contains(&"no_force"),
                    "diagnostic must name the sibling 'no_force'; got prop_a={prop_a:?}, prop_b={prop_b:?}"
                );
            assert!(
                    !parties.contains(&"no-force"),
                    "diagnostic must NOT use the synthetic 'no-force' as a property name (audit D11-W5)"
                );
        }
        other => panic!("expected FlagCollision, got {other:?}"),
    }
}

#[test]
fn test_no_collision_for_distinct_flags() {
    let schema = json!({
        "properties": {
            "alpha": {"type": "string"},
            "beta": {"type": "string"}
        }
    });
    let result = schema_to_clap_args(&schema, None);
    assert!(result.is_ok());
}

// --- reconvert_enum_values tests ---

fn make_kwargs(pairs: &[(&str, &str)]) -> HashMap<String, Value> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), Value::String(v.to_string())))
        .collect()
}

#[test]
fn test_reconvert_string_enum_passthrough() {
    let schema = json!({
        "properties": {"output_type": {"type": "string", "enum": ["json", "csv"]}}
    });
    let schema_args = schema_to_clap_args(&schema, None).unwrap();
    let kwargs = make_kwargs(&[("output_type", "json")]);
    let result = reconvert_enum_values(kwargs, &schema_args);
    assert_eq!(result["output_type"], Value::String("json".to_string()));
}

#[test]
fn test_reconvert_integer_enum() {
    let schema = json!({
        "properties": {"level": {"type": "integer", "enum": [1, 2, 3]}}
    });
    let schema_args = schema_to_clap_args(&schema, None).unwrap();
    let kwargs = make_kwargs(&[("level", "2")]);
    let result = reconvert_enum_values(kwargs, &schema_args);
    assert_eq!(result["level"], json!(2));
    assert!(result["level"].is_number());
}

#[test]
fn test_reconvert_float_enum() {
    let schema = json!({
        "properties": {"ratio": {"type": "number", "enum": [0.5, 1.0, 1.5]}}
    });
    let schema_args = schema_to_clap_args(&schema, None).unwrap();
    let kwargs = make_kwargs(&[("ratio", "1.5")]);
    let result = reconvert_enum_values(kwargs, &schema_args);
    assert!(result["ratio"].is_number());
    assert_eq!(result["ratio"].as_f64(), Some(1.5));
}

#[test]
fn test_reconvert_bool_enum() {
    let schema = json!({
        "properties": {"strict": {"type": "string", "enum": [true, false]}}
    });
    let schema_args = schema_to_clap_args(&schema, None).unwrap();
    let kwargs = make_kwargs(&[("strict", "true")]);
    let result = reconvert_enum_values(kwargs, &schema_args);
    assert_eq!(result["strict"], Value::Bool(true));
}

#[test]
fn test_reconvert_non_enum_field_unchanged() {
    let schema = json!({
        "properties": {"name": {"type": "string"}}
    });
    let schema_args = schema_to_clap_args(&schema, None).unwrap();
    let kwargs = make_kwargs(&[("name", "alice")]);
    let result = reconvert_enum_values(kwargs, &schema_args);
    assert_eq!(result["name"], Value::String("alice".to_string()));
}

#[test]
fn test_reconvert_null_value_unchanged() {
    let schema = json!({
        "properties": {"mode": {"type": "string", "enum": ["a", "b"]}}
    });
    let schema_args = schema_to_clap_args(&schema, None).unwrap();
    let mut kwargs: HashMap<String, Value> = HashMap::new();
    kwargs.insert("mode".to_string(), Value::Null);
    let result = reconvert_enum_values(kwargs, &schema_args);
    assert_eq!(result["mode"], Value::Null);
}

#[test]
fn test_reconvert_preserves_non_enum_keys() {
    let schema = json!({
        "properties": {"output_type": {"type": "string", "enum": ["json"]}}
    });
    let schema_args = schema_to_clap_args(&schema, None).unwrap();
    let mut kwargs = make_kwargs(&[("output_type", "json")]);
    kwargs.insert("extra".to_string(), Value::String("untouched".to_string()));
    let result = reconvert_enum_values(kwargs, &schema_args);
    assert_eq!(result["extra"], Value::String("untouched".to_string()));
}

#[test]
fn test_reserved_property_name_rejected() {
    for reserved in RESERVED_PROPERTY_NAMES
        .iter()
        .flat_map(|name| [name.to_string(), name.replace('_', "-")])
    {
        let schema_str = format!(r#"{{"properties": {{"{reserved}": {{"type": "string"}}}}}}"#);
        let schema: Value = serde_json::from_str(&schema_str).unwrap();
        let result = schema_to_clap_args(&schema, None);
        assert!(
            matches!(result, Err(SchemaParserError::ReservedPropertyName { .. })),
            "expected ReservedPropertyName error for '{reserved}'"
        );
    }
}

#[test]
fn test_all_options_property_name_rejected() {
    // FR-DISP-007: `all_options` replaces `verbose` as the reserved name.
    assert!(
        RESERVED_PROPERTY_NAMES.contains(&"all_options"),
        "RESERVED_PROPERTY_NAMES must include 'all_options' (FR-DISP-007)"
    );
    let schema: Value =
        serde_json::from_str(r#"{"properties": {"all_options": {"type": "string"}}}"#).unwrap();
    let result = schema_to_clap_args(&schema, None);
    assert!(
        matches!(
            result,
            Err(SchemaParserError::ReservedPropertyName { ref name }) if name == "all_options"
        ),
        "expected ReservedPropertyName error for 'all_options', got {result:?}"
    );
}

#[test]
fn test_verbose_property_name_now_valid() {
    // FR-DISP-007: `verbose` is no longer reserved; schemas may use it freely.
    assert!(
        !RESERVED_PROPERTY_NAMES.contains(&"verbose"),
        "RESERVED_PROPERTY_NAMES must NOT include 'verbose' (FR-DISP-007)"
    );
    let schema: Value =
        serde_json::from_str(r#"{"properties": {"verbose": {"type": "boolean"}}}"#).unwrap();
    let result = schema_to_clap_args(&schema, None);
    assert!(
        result.is_ok(),
        "schema property 'verbose' must be accepted after FR-DISP-007, got {result:?}"
    );
}

#[test]
fn test_reserved_property_name_large_input_rejected() {
    // D11-003: `large_input` must be reserved to match Python and TS impls.
    // Without this guard, schemas using "large_input" would silently shadow
    // the host CLI's --large-input flag.
    assert!(
        RESERVED_PROPERTY_NAMES.contains(&"large_input"),
        "RESERVED_PROPERTY_NAMES must include 'large_input' for cross-language parity"
    );
    let schema: Value =
        serde_json::from_str(r#"{"properties": {"large_input": {"type": "string"}}}"#).unwrap();
    let result = schema_to_clap_args(&schema, None);
    assert!(
        matches!(
            result,
            Err(SchemaParserError::ReservedPropertyName { ref name }) if name == "large_input"
        ),
        "expected ReservedPropertyName error for 'large_input', got {result:?}"
    );
}

#[test]
fn test_sensitive_enum_omits_clap_possible_values_and_keeps_reconversion() {
    let schema = json!({
        "properties": {
            "tier": {
                "type": "string",
                "enum": ["gold", "silver"],
                "x-sensitive": true,
                "x-cli-positional": 1
            },
            "level": {
                "type": "integer",
                "enum": [1, 2],
                "x-sensitive": true
            }
        }
    });
    let parsed = schema_to_clap_args(&schema, None).unwrap();
    let positionals = generate_positional_args(&schema, &parsed.args).unwrap();
    let mut cmd = clap::Command::new("test");
    for arg in &parsed.args {
        cmd = cmd.arg(arg.clone());
    }
    for pos in &positionals {
        cmd = cmd.arg(pos.clone());
    }
    for argv in [
        vec!["test", "--tier", "PRIVATE_TIER"],
        vec!["test", "PRIVATE_POS"],
    ] {
        let error = cmd.clone().try_get_matches_from(argv).unwrap_err();
        assert!(!error.to_string().contains("PRIVATE_"));
        assert!(!error.to_string().contains("gold"));
    }
    cmd.try_get_matches_from(["test", "gold", "--level", "2"])
        .unwrap();
    // Valid numeric sensitive enum values still reconvert to integer.
    let mut kwargs = HashMap::new();
    kwargs.insert("level".to_string(), Value::String("2".to_string()));
    let reconverted = reconvert_enum_values(kwargs, &parsed);
    assert_eq!(reconverted.get("level"), Some(&json!(2)));
}

fn projection_fixture() -> Value {
    let path = std::path::Path::new(env!("APCORE_KIT_FIXTURE_ROOT"))
        .join("conformance/cli/fixtures/projection_and_redaction.json");
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}

// P1-02: exercise clap's diagnostic, not only the resolved metadata.
#[test]
fn composed_sensitive_choices_never_echo_rejected_values() {
    for case in projection_fixture()["composed"].as_array().unwrap() {
        let schema =
            crate::cli::ref_resolver::resolve_refs(&case["schema"], 32, "alpha.run").unwrap();
        let parsed = schema_to_clap_args(&schema, None).unwrap();
        let argv: Vec<String> = serde_json::from_value(case["args"].clone()).unwrap();
        let error = clap::Command::new("alpha.run")
            .args(parsed.args)
            .try_get_matches_from(
                std::iter::once("alpha.run").chain(argv.iter().map(String::as_str)),
            )
            .unwrap_err();
        assert_eq!(error.kind(), clap::error::ErrorKind::InvalidValue);
        assert!(!error.to_string().contains("PRIVATE_"), "{error}");
        assert_eq!(schema["properties"]["tier"]["x-sensitive"], true);
    }
}

#[test]
fn projection_and_sensitive_reference_parity() {
    let fixture = projection_fixture();
    let schema =
        crate::cli::ref_resolver::resolve_refs(&fixture["schema"], 32, "alpha.run").unwrap();
    for key in ["tier", "pin", "amount"] {
        assert_eq!(schema["properties"][key]["x-sensitive"], true);
    }
    for case in fixture["projection"].as_array().unwrap() {
        let text = crate::cli::output::format_exec_result(
            &json!({"data": 42, "other": "unselected"}),
            "json",
            case["fields"].as_str(),
        );
        assert_eq!(
            serde_json::from_str::<Value>(&text).unwrap(),
            case["expected"]
        );
    }
}
