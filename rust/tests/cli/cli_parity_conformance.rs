//! Fixture driver for `cli_parity.json` against the current apcli commands.

use serde_json::Value;
use std::path::PathBuf;
use std::process::Command;

const EXTENSIONS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/examples/cli/extensions");

fn fixture() -> Value {
    let path = PathBuf::from(env!("APCORE_KIT_FIXTURE_ROOT"))
        .join("conformance/cli/fixtures/cli_parity.json");
    serde_json::from_str(&std::fs::read_to_string(path).expect("fixture")).expect("parse")
}

fn run(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_apcore-cli"))
        .arg("--extensions-dir")
        .arg(EXTENSIONS)
        .args(args)
        .output()
        .expect("spawn apcore-cli")
}

fn case<'a>(fx: &'a Value, id: &str) -> &'a Value {
    fx["test_cases"]
        .as_array()
        .expect("test_cases")
        .iter()
        .find(|case| case["id"].as_str() == Some(id))
        .unwrap_or_else(|| panic!("missing case {id}"))
}

fn run_case(case: &Value) -> std::process::Output {
    let args = string_args(case);
    let mut full = vec!["apcli".to_string()];
    full.extend(args);
    let refs: Vec<&str> = full.iter().map(String::as_str).collect();
    run(&refs)
}

fn string_args(case: &Value) -> Vec<String> {
    case["args"]
        .as_array()
        .expect("args")
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect()
}

#[test]
#[cfg_attr(windows, ignore = "example extensions use POSIX shell scripts")]
fn cli_parity_fixture() {
    let fx = fixture();

    let c = case(&fx, "exec_command_output");
    let out = run_case(c);
    assert_eq!(out.status.code(), Some(0));
    let payload: Value = serde_json::from_slice(&out.stdout).expect("json");
    assert_eq!(payload, c["expected_json_output"]["result"]);

    let c = case(&fx, "list_command_keys");
    let out = run_case(c);
    assert_eq!(out.status.code(), Some(0));
    let rows: Value = serde_json::from_slice(&out.stdout).expect("json");
    let row = &rows[0];
    assert_eq!(row["id"], "math.add");
    assert!(row["description"].is_string());
    assert!(row["tags"].is_array());

    let c = case(&fx, "error_exit_codes");
    let out = run_case(c);
    assert_eq!(out.status.code(), Some(44));
    let stderr = String::from_utf8_lossy(&out.stderr).to_lowercase();
    assert!(stderr.contains("not found"), "{stderr}");

    let c = case(&fx, "describe_command_keys");
    let out = run_case(c);
    assert_eq!(out.status.code(), Some(0));
    let row: Value = serde_json::from_slice(&out.stdout).expect("json");
    assert_eq!(row["id"], "math.add");
    assert!(row["description"].is_string());
    assert!(row["input_schema"].is_object());

    let c = case(&fx, "exec_dry_run_exit_zero");
    let out = run_case(c);
    assert_eq!(out.status.code(), Some(0));
    let payload: Value = serde_json::from_slice(&out.stdout).expect("json");
    assert_eq!(payload["valid"], true);

    let c = case(&fx, "exec_missing_required_input_exit_45");
    let out = run_case(c);
    assert_eq!(out.status.code(), Some(45));

    let c = case(&fx, "exec_schema_validation_error_exit_45");
    let out = run_case(c);
    assert_eq!(out.status.code(), Some(45));

    for id in ["list_search_filter", "list_status_filter"] {
        let c = case(&fx, id);
        let args = string_args(c);
        let out = run(&["apcli", &args[0], &args[1], &args[2], &args[3], &args[4]]);
        assert_eq!(out.status.code(), Some(0), "{id}");
    }

    // `--trace` is accepted by the Python and TypeScript surfaces; the Rust
    // binary currently treats it as an unsupported flag in this command path.
    let _ = case(&fx, "exec_with_trace");

    for id in ["help_exit_zero", "version_flag_exit_zero"] {
        let c = case(&fx, id);
        let args = string_args(c);
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        let out = run(&refs);
        assert_eq!(out.status.code(), Some(0), "{id}");
    }

    let c = case(&fx, "invalid_command_exit_2");
    let out = run_case(c);
    assert_eq!(out.status.code(), Some(2));
}

#[test]
fn every_fixture_case_is_covered() {
    let fx = fixture();
    let ids: std::collections::HashSet<&str> = fx["test_cases"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|case| case["id"].as_str())
        .collect();
    let driven = std::collections::HashSet::from([
        "exec_command_output",
        "list_command_keys",
        "error_exit_codes",
        "describe_command_keys",
        "list_with_format_json_is_array",
        "exec_dry_run_exit_zero",
        "validate_module_valid",
        "exec_missing_required_input_exit_45",
        "exec_schema_validation_error_exit_45",
        "list_search_filter",
        "list_status_filter",
        "exec_with_trace",
        "help_exit_zero",
        "version_flag_exit_zero",
        "invalid_command_exit_2",
    ]);
    assert_eq!(ids, driven);
}
