// apcore-cli — End-to-end CLI invocation tests.
// These tests invoke the binary-level CLI and check exit codes + stdout.

use crate::cli_script_module::{math_add_extensions, write_script_module};

const EXAMPLE_EXTENSIONS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/examples/cli/extensions");

/// Helper: invoke the CLI binary with given args and return the full Output.
fn run_apcore(args: &[&str]) -> std::process::Output {
    std::process::Command::new(env!("CARGO_BIN_EXE_apcore-cli"))
        .args(args)
        .output()
        .expect("failed to spawn apcore-cli")
}

#[cfg(all(unix, feature = "test-support"))]
#[test]
fn standalone_script_runs_inside_governed_execution() {
    use serde_json::{json, Value};
    let temp = tempfile::tempdir().unwrap();
    let unique: String = temp
        .path()
        .file_name()
        .unwrap()
        .to_string_lossy()
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect::<String>()
        .to_ascii_lowercase();
    let module_id = format!("test.governed_{unique}");
    write_script_module(
        &temp.path().join("script"),
        json!({
            "name": module_id,
            "description": "Return the Core-validated input",
            "input_schema": {
                "type": "object",
                "properties": {"value": {"type": "integer"}},
                "required": ["value"],
            },
            "output_schema": {"type": "object"},
            "annotations": {"requires_approval": true},
        }),
        "#!/bin/sh\ncat\n",
    );
    let invoke = |approval: Option<&str>| {
        let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_apcore-cli"));
        command
            .current_dir(temp.path())
            .env_remove("APCORE_CLI_AUDIT_DISABLE")
            .env_remove("APCORE_CLI_AUTO_APPROVE")
            .args([
                "--extensions-dir",
                temp.path().to_str().unwrap(),
                &module_id,
                "--format",
                "json",
                "--value",
                "7",
            ]);
        if let Some(approval) = approval {
            command.arg(approval);
        }
        command.output().unwrap()
    };
    let denied = invoke(None);
    assert_eq!(
        denied.status.code(),
        Some(46),
        "{}",
        String::from_utf8_lossy(&denied.stderr)
    );
    assert!(denied.stdout.is_empty());
    let approved = invoke(Some("--yes"));
    assert!(
        approved.status.success(),
        "{}",
        String::from_utf8_lossy(&approved.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&approved.stdout).unwrap(),
        json!({"value": 7})
    );
    let audit_path = apcore_kit::cli::AuditLogger::test_redirect_path().unwrap();
    let events: Vec<Value> = std::fs::read_to_string(audit_path)
        .unwrap()
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|entry| entry["module_id"] == module_id && entry["phase"].is_string())
        .collect();
    assert_eq!(events.len(), 3, "{events:?}");
    assert_eq!(events[0]["phase"], "outcome");
    assert_eq!(events[0]["execution_state"], "not_executed");
    assert_eq!(events[1]["phase"], "intent");
    assert_eq!(events[2]["phase"], "outcome");
    assert_eq!(events[2]["execution_state"], "executed");
    assert_eq!(events[1]["attempt_id"], events[2]["attempt_id"]);
}

// ---------------------------------------------------------------------------
// Original placeholder tests (converted to real tests)
// ---------------------------------------------------------------------------

#[test]
fn test_e2e_help_flag_exits_0() {
    // `apcore-cli --extensions-dir ./examples/cli/extensions --help` must exit 0.
    let out = run_apcore(&["--extensions-dir", EXAMPLE_EXTENSIONS, "--help"]);
    assert_eq!(out.status.code(), Some(0));
}

#[test]
fn test_e2e_version_flag() {
    // `apcore-cli --version` must print a version string and exit 0.
    let out = run_apcore(&["--version"]);
    assert_eq!(out.status.code(), Some(0));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(!stdout.is_empty(), "version output must not be empty");
}

#[test]
fn test_e2e_list_command() {
    // `apcore-cli --extensions-dir ... apcli list` must exit 0.
    // Audit D9-003: root-level `list` shim removed in v0.8.
    let out = run_apcore(&["--extensions-dir", EXAMPLE_EXTENSIONS, "apcli", "list"]);
    assert_eq!(out.status.code(), Some(0));
}

#[test]
fn test_e2e_describe_command() {
    // Audit D9-003: root-level `describe` shim removed in v0.8.
    let out = run_apcore(&[
        "--extensions-dir",
        EXAMPLE_EXTENSIONS,
        "apcli",
        "describe",
        "math.add",
    ]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "apcli describe math.add must exit 0 with real extensions"
    );
}

#[test]
fn test_e2e_execute_math_add() {
    // The external subcommand must pass its arguments to the script as JSON.
    let extensions = math_add_extensions();
    let out = run_apcore(&[
        "--extensions-dir",
        extensions.path().to_str().unwrap(),
        "math.add",
        "--a",
        "3",
        "--b",
        "4",
    ]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "math.add --a 3 --b 4 must exit 0, got {:?}\nstderr: {}",
        out.status.code(),
        String::from_utf8_lossy(&out.stderr)
    );
    let output: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(output, serde_json::json!({"sum": 7}));
}

#[test]
fn test_e2e_sandbox_rejects_incompatible_flags() {
    for flags in [
        &["--trace"][..],
        &["--stream"][..],
        &["--strategy", "standard"][..],
    ] {
        let args = [
            "--extensions-dir",
            EXAMPLE_EXTENSIONS,
            "apcli",
            "exec",
            "math.add",
            "--sandbox",
        ]
        .into_iter()
        .chain(flags.iter().copied())
        .collect::<Vec<_>>();
        let out = run_apcore(&args);
        assert_eq!(out.status.code(), Some(apcore_kit::cli::EXIT_INVALID_INPUT));
        assert!(out.stdout.is_empty());
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("--sandbox cannot be combined"), "{stderr}");
    }
}

#[test]
fn test_e2e_sandbox_rejects_filesystem_script_modules() {
    let out = run_apcore(&[
        "--extensions-dir",
        EXAMPLE_EXTENSIONS,
        "math.add",
        "--a",
        "3",
        "--b",
        "4",
        "--sandbox",
    ]);
    assert_eq!(out.status.code(), Some(apcore_kit::cli::EXIT_INVALID_INPUT));
    assert!(out.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("--sandbox is not supported for filesystem script modules"),
        "{stderr}"
    );
}

#[test]
fn test_e2e_stdin_piping() {
    // Pipe JSON input via stdin to apcli exec math.add.
    // Audit D9-003: root-level `exec` shim removed in v0.8.
    use std::io::Write;
    let extensions = math_add_extensions();
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_apcore-cli"))
        .args([
            "--extensions-dir",
            extensions.path().to_str().unwrap(),
            "apcli",
            "exec",
            "math.add",
            "--input",
            "-",
        ])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"{\"a\": 10, \"b\": 20}")
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "exec math.add --input - must exit 0, stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("\"sum\""),
        "output must contain sum: {stdout}"
    );
}

#[test]
fn test_e2e_input_byte_limit_precedence() {
    let extensions = math_add_extensions();
    let temp = tempfile::tempdir().unwrap();
    let input = temp.path().join("input.json");
    std::fs::write(&input, br#"{"a":1,"b":2}"#).unwrap();
    std::fs::write(
        temp.path().join("apcore.yaml"),
        "cli:\n  stdin_buffer_limit: 1\n",
    )
    .unwrap();

    for mode in [&["math.add"][..], &["apcli", "exec", "math.add"][..]] {
        for (case, env, flags, expected) in [
            ("yaml limit", None, &[][..], 2),
            ("env overrides yaml", Some("13"), &[][..], 0),
            (
                "flag overrides env",
                Some("13"),
                &["--max-input-bytes", "12"][..],
                2,
            ),
            ("large input bypass", Some("1"), &["--large-input"][..], 0),
            (
                "invalid flag",
                None,
                &["--max-input-bytes", "9007199254740992"][..],
                2,
            ),
        ] {
            let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_apcore-cli"));
            command
                .current_dir(temp.path())
                .arg("--extensions-dir")
                .arg(extensions.path())
                .args(mode)
                .arg("--input")
                .arg(&input)
                .args(flags)
                .env_remove("APCORE_CLI_STDIN_BUFFER_LIMIT");
            if let Some(limit) = env {
                command.env("APCORE_CLI_STDIN_BUFFER_LIMIT", limit);
            }
            let out = command.output().unwrap();
            assert_eq!(
                out.status.code(),
                Some(expected),
                "{mode:?} {case}: {}",
                String::from_utf8_lossy(&out.stderr),
            );
        }
    }
}

#[test]
fn test_e2e_inline_json_is_available_with_a_smaller_file_limit() {
    let extensions = math_add_extensions();
    for command in [&["math.add"][..], &["apcli", "exec", "math.add"][..]] {
        let args: Vec<_> = ["--extensions-dir", extensions.path().to_str().unwrap()]
            .into_iter()
            .chain(command.iter().copied())
            .chain(["--max-input-bytes", "1", "--input", r#"{"a":1,"b":2}"#])
            .collect();
        let out = run_apcore(&args);
        assert_eq!(
            out.status.code(),
            Some(0),
            "{command:?}: {}",
            String::from_utf8_lossy(&out.stderr),
        );
        assert!(String::from_utf8_lossy(&out.stdout).contains("\"sum\""));
    }
}

#[test]
fn test_e2e_unknown_module_exits_44() {
    let out = run_apcore(&["--extensions-dir", EXAMPLE_EXTENSIONS, "nonexistent.module"]);
    assert_eq!(out.status.code(), Some(44));
}

#[test]
fn test_e2e_exec_subcommand_routes_to_dispatch() {
    // exec subcommand uses --input - for JSON input (schema flags like --a
    // are only available via the external subcommand path, not exec).
    // Audit D9-003: root-level `exec` shim removed in v0.8.
    use std::io::Write;
    let extensions = math_add_extensions();
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_apcore-cli"))
        .args([
            "--extensions-dir",
            extensions.path().to_str().unwrap(),
            "apcli",
            "exec",
            "math.add",
            "--input",
            "-",
        ])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"{\"a\": 1, \"b\": 2}")
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "exec math.add must exit 0, stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("\"sum\""),
        "output must contain sum: {stdout}"
    );
}

#[test]
fn test_e2e_exec_invalid_module_id_exits_2() {
    // An invalid module ID format (no dot separator) should exit 2.
    // Audit D9-003: root-level `exec` shim removed in v0.8.
    let out = run_apcore(&[
        "--extensions-dir",
        EXAMPLE_EXTENSIONS,
        "apcli",
        "exec",
        "INVALID",
    ]);
    assert_eq!(
        out.status.code(),
        Some(2),
        "exec with invalid module ID format must exit 2, got {:?}",
        out.status.code()
    );
}

#[test]
fn test_e2e_external_invalid_module_id_exits_2() {
    // An invalid module ID format via external subcommand should exit 2.
    let out = run_apcore(&["--extensions-dir", EXAMPLE_EXTENSIONS, "INVALID"]);
    assert_eq!(
        out.status.code(),
        Some(2),
        "external subcommand with invalid module ID must exit 2, got {:?}",
        out.status.code()
    );
}

#[test]
fn test_e2e_invalid_input_exits_2() {
    // Missing required positional for `apcli describe` exits 2.
    // Audit D9-003: root-level `describe` shim removed in v0.8.
    let out = run_apcore(&["--extensions-dir", EXAMPLE_EXTENSIONS, "apcli", "describe"]);
    assert_eq!(out.status.code(), Some(2));
}

#[test]
fn test_e2e_completion_bash() {
    // `apcore-cli --extensions-dir ... apcli completion bash` must exit 0.
    // Audit D9-003: root-level `completion` shim removed in v0.8.
    let out = run_apcore(&[
        "--extensions-dir",
        EXAMPLE_EXTENSIONS,
        "apcli",
        "completion",
        "bash",
    ]);
    assert_eq!(out.status.code(), Some(0));
}

// ---------------------------------------------------------------------------
// Tests from the task specification (RED phase)
// ---------------------------------------------------------------------------

#[test]
fn test_help_flag_exits_0_contains_builtins() {
    let out = run_apcore(&["--extensions-dir", EXAMPLE_EXTENSIONS, "--help"]);
    assert_eq!(out.status.code(), Some(0));
    let stdout = String::from_utf8_lossy(&out.stdout);
    // FE-13: former root-level built-ins (list, describe, completion, ...)
    // now live under the `apcli` group. Root --help shows the `apcli` entry
    // plus root-level meta commands (`man`, `help`).
    assert!(stdout.contains("apcli"), "help must mention 'apcli' group");
}

#[test]
fn test_version_flag_format() {
    let out = run_apcore(&["--version"]);
    assert_eq!(out.status.code(), Some(0));
    let output = String::from_utf8_lossy(&out.stdout);
    // Must match "apcore-cli, version X.Y.Z" per FR-01-04.
    assert!(
        output.contains("apcore-cli") && output.contains("version"),
        "version output: {output}"
    );
}

#[test]
fn test_empty_extensions_dir_reports_no_executable_modules_on_stderr() {
    let directory = tempfile::tempdir().unwrap();
    let output = run_apcore(&[
        "--extensions-dir",
        directory.path().to_str().unwrap(),
        "apcli",
        "list",
    ]);
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(stdout.trim(), "[]");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("No executable modules found"), "{stderr}");
    assert!(stderr.contains("compiled modules"), "{stderr}");
}

#[test]
fn test_extensions_dir_missing_exits_47() {
    let out = run_apcore(&[
        "--extensions-dir",
        "/tmp/definitely_does_not_exist_apcore_test",
    ]);
    assert_eq!(out.status.code(), Some(47));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("Extensions directory not found") || stderr.contains("not found"));
}

#[test]
fn test_extensions_dir_env_var_respected() {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_apcore-cli"))
        .env("APCORE_EXTENSIONS_ROOT", EXAMPLE_EXTENSIONS)
        .args(["--help"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
}

#[test]
fn test_extensions_dir_flag_overrides_env() {
    // --extensions-dir flag takes precedence over APCORE_EXTENSIONS_ROOT.
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_apcore-cli"))
        .env("APCORE_EXTENSIONS_ROOT", "/nonexistent/path")
        .args(["--extensions-dir", EXAMPLE_EXTENSIONS, "--help"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
}

#[test]
fn test_prog_name_in_version_output() {
    // When invoked as "apcore-cli", version output must contain "apcore-cli".
    let out = run_apcore(&["--version"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("apcore-cli"), "stdout: {stdout}");
}

// ---------------------------------------------------------------------------
// Regression: null exec result must write zero bytes to stdout
// ---------------------------------------------------------------------------

/// Build a scratch extensions directory holding one executable script module.
fn script_extensions_dir(script: &str, output_schema: serde_json::Value) -> tempfile::TempDir {
    let tmp = tempfile::tempdir().expect("tempdir");
    write_script_module(
        &tmp.path().join("test/script"),
        serde_json::json!({
            "name": "test.script",
            "description": "Executable script fixture",
            "input_schema": {
                "type": "object",
                "properties": {"message": {"type": "string"}}
            },
            "output_schema": output_schema,
        }),
        script,
    );
    tmp
}

#[test]
fn test_e2e_invalid_positional_metadata_only_blocks_the_generated_command() {
    #[cfg(not(windows))]
    let script = "#!/bin/sh\nprintf '{}'";
    #[cfg(windows)]
    let script = "@echo off\r\necho {}\r\nexit /b 0\r\n";
    let tmp = script_extensions_dir(script, serde_json::json!({"type": "object"}));
    let manifest_path = tmp.path().join("test/script/module.json");
    let mut manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&manifest_path).unwrap()).unwrap();
    manifest["input_schema"]["properties"]["message"]["x-cli-positional"] = serde_json::json!(2);
    std::fs::write(&manifest_path, manifest.to_string()).unwrap();
    let extensions = tmp.path().to_str().unwrap();

    let generated = run_apcore(&["--extensions-dir", extensions, "test.script", "--help"]);
    assert_eq!(
        generated.status.code(),
        Some(apcore_kit::cli::EXIT_SCHEMA_CIRCULAR_REF)
    );
    assert!(
        String::from_utf8_lossy(&generated.stderr)
            .contains("x-cli-positional indices must be consecutive starting at 1."),
        "{}",
        String::from_utf8_lossy(&generated.stderr)
    );
    let generic = run_apcore(&[
        "--extensions-dir",
        extensions,
        "apcli",
        "exec",
        "test.script",
        "--input",
        r#"{"message":"hello"}"#,
    ]);
    assert_eq!(
        generic.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&generic.stderr)
    );
}

#[test]
fn test_e2e_null_exec_result_writes_zero_bytes_to_stdout() {
    // `format_exec_result` returns "" for a `Value::Null` result (see
    // src/output.rs), but a call site that unconditionally does
    // `println!("{out_str}")` still emits exactly one newline byte for that
    // case. Python and TypeScript both write zero bytes for a null exec
    // result, so the documented byte-for-byte stdout equivalence across the
    // three SDKs requires the same here: this must be an EMPTY stdout, not
    // "\n".
    #[cfg(not(windows))]
    let script = "#!/usr/bin/env bash\necho null\n";
    #[cfg(windows)]
    let script = "@echo off\r\necho null\r\nexit /b 0\r\n";
    let tmp = script_extensions_dir(script, serde_json::json!({"type": "null"}));
    let out = run_apcore(&[
        "--extensions-dir",
        tmp.path().to_str().expect("utf8 tmp path"),
        "test.script",
    ]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "test.script must exit 0, stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        out.stdout.is_empty(),
        "a null exec result must write zero bytes to stdout, got {:?} ({} bytes)",
        String::from_utf8_lossy(&out.stdout),
        out.stdout.len()
    );
}

#[cfg(unix)]
fn run_script_with_unread_input(script: &str) -> std::process::Output {
    let tmp = script_extensions_dir(script, serde_json::json!({"type": "object"}));
    let input = tmp.path().join("input.json");
    // Use more data than a stdin pipe can buffer so the child must either
    // consume input or close the pipe before the full write completes.
    std::fs::write(
        &input,
        serde_json::json!({"message": "x".repeat(2 * 1024 * 1024)}).to_string(),
    )
    .expect("write large JSON input");
    run_apcore(&[
        "--extensions-dir",
        tmp.path().to_str().expect("utf8 tmp path"),
        "test.script",
        "--input",
        input.to_str().expect("utf8 input path"),
    ])
}

#[cfg(unix)]
#[test]
fn test_e2e_script_that_closes_stdin_can_return_json() {
    let out =
        run_script_with_unread_input("#!/bin/sh\nexec 0<&-\nprintf '%s\\n' '{\"ok\":true}'\n");
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&out.stdout).expect("JSON output"),
        serde_json::json!({"ok": true})
    );
}

#[cfg(unix)]
#[test]
fn test_e2e_script_that_closes_stdin_preserves_exit_and_stderr() {
    let out =
        run_script_with_unread_input("#!/bin/sh\nexec 0<&-\necho 'script failure' >&2\nexit 7\n");
    assert_eq!(
        out.status.code(),
        Some(apcore_kit::cli::EXIT_MODULE_EXECUTE_ERROR)
    );
    assert!(out.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("script exited with code 7"), "{stderr}");
    assert!(stderr.contains("script failure"), "{stderr}");
}
