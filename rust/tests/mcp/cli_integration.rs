//! Integration tests for the apcore-mcp CLI binary.
//!
//! These tests invoke the compiled binary via `std::process::Command` and
//! verify exit codes and output for various argument combinations.

use std::process::Command;

const CLI_BINARY: &str = env!("CARGO_BIN_EXE_apcore-mcp");

fn write_openapi_spec(dir: &tempfile::TempDir) -> std::path::PathBuf {
    let spec = dir.path().join("openapi.json");
    std::fs::write(
        &spec,
        serde_json::json!({
            "openapi": "3.0.3",
            "info": {"title": "Test server", "version": "1.0.0"},
            "servers": [{"url": "https://api.example.com"}],
            "paths": {
                "/pets": {
                    "get": {
                        "operationId": "listPets",
                        "responses": {"200": {"description": "OK"}}
                    }
                }
            }
        })
        .to_string(),
    )
    .unwrap();
    spec
}

#[test]
fn stdio_lifecycle_diagnostics_never_use_stdout() {
    use std::io::Write;
    use std::process::Stdio;

    let directory = tempfile::tempdir().unwrap();
    let spec = write_openapi_spec(&directory);
    let mut child = Command::new(CLI_BINARY)
        .arg("--from-openapi")
        .arg(&spec)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(concat!(
        "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":\"2025-06-18\",\"capabilities\":{},\"clientInfo\":{\"name\":\"stdio-test\",\"version\":\"1\"}}}\n",
        "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n",
        "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/list\"}\n",
        "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"tools/call\",\"params\":{\"name\":\"does_not_exist\",\"arguments\":{}}}\n",
        "not-json\n",
    ).as_bytes()).unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    let mut response_ids = Vec::new();
    for line in stdout.lines() {
        let message: serde_json::Value = serde_json::from_str(line)
            .unwrap_or_else(|error| panic!("stdout contains diagnostics: {line:?}: {error}"));
        assert_eq!(message["jsonrpc"], "2.0");
        if let Some(identifier) = message["id"].as_u64() {
            response_ids.push(identifier);
        }
    }
    response_ids.sort_unstable();
    assert_eq!(response_ids, [1, 2, 3], "{stdout}");
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("Starting stdio transport"), "{stderr}");
    assert!(stderr.contains("invalid JSON"), "{stderr}");
    assert!(stderr.contains("EOF"), "{stderr}");
}

#[test]
fn standalone_version_reports_the_package_without_starting_a_server() {
    let output = Command::new(CLI_BINARY).arg("--version").output().unwrap();
    assert!(output.status.success());
    assert!(output.stderr.is_empty());
    assert_eq!(
        String::from_utf8(output.stdout).unwrap().trim(),
        concat!("apcore-mcp ", env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn help_exits_zero() {
    let output = Command::new(CLI_BINARY)
        .arg("--help")
        .output()
        .expect("failed to run binary");
    assert!(
        output.status.success(),
        "expected exit 0, got {:?}",
        output.status.code()
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(output.stderr.is_empty());
    assert!(
        stdout.contains("from-openapi"),
        "help should mention --from-openapi"
    );
    assert!(
        stdout.contains("apcore-mcp"),
        "help should mention apcore-mcp"
    );
}

#[test]
fn missing_backend_source_exits_nonzero() {
    let output = Command::new(CLI_BINARY)
        .output()
        .expect("failed to run binary");
    assert!(
        !output.status.success(),
        "expected non-zero exit, got {:?}",
        output.status.code()
    );
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("a backend source is required"),
        "expected the backend-source message, got: {stderr}"
    );
}

#[test]
fn unsupported_extensions_directory_exits_one() {
    let dir = tempfile::tempdir().unwrap();
    let output = Command::new(CLI_BINARY)
        .arg("--extensions-dir")
        .arg(dir.path())
        .output()
        .expect("failed to run binary");
    assert_eq!(
        output.status.code(),
        Some(1),
        "expected exit 1 for unsupported directory backend"
    );
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("--extensions-dir is unsupported in Rust"),
        "stderr should explain the unsupported backend: {stderr}"
    );
}

#[test]
fn port_zero_exits_nonzero() {
    let output = Command::new(CLI_BINARY)
        .args(["--from-openapi", "openapi.json", "--port", "0"])
        .output()
        .expect("failed to run binary");
    assert!(
        !output.status.success(),
        "expected non-zero exit for port 0"
    );
    // clap validation exits with 2
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn name_too_long_exits_one() {
    let long_name = "x".repeat(256);
    let output = Command::new(CLI_BINARY)
        .args(["--from-openapi", "openapi.json", "--name", &long_name])
        .output()
        .expect("failed to run binary");
    assert_eq!(
        output.status.code(),
        Some(1),
        "expected exit 1 for name too long"
    );
    assert!(String::from_utf8_lossy(&output.stderr).contains("--name must be at most 255"));
}

#[test]
fn jwt_key_file_nonexistent_exits_one() {
    let output = Command::new(CLI_BINARY)
        .args([
            "--from-openapi",
            "openapi.json",
            "--jwt-key-file",
            "/nonexistent/key.pem",
        ])
        .output()
        .expect("failed to run binary");
    assert_eq!(
        output.status.code(),
        Some(1),
        "expected exit 1 for nonexistent jwt key file"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("does not exist"),
        "stderr should mention missing key file: {stderr}"
    );
}

/// [B-RS-1] The shipped binary must actually start and answer requests.
///
/// The earlier tests only covered `--help` and error paths, which let a
/// nested-runtime panic ship: `#[tokio::main]` in `bin/apcore-mcp.rs` plus a
/// `Runtime::new().block_on(..)` inside `serve()` aborted every transport at
/// startup. This drives a real stdio session end to end.
#[test]
fn stdio_transport_answers_tools_list() {
    use std::io::{BufRead, BufReader, Write};
    use std::process::Stdio;

    let dir = tempfile::tempdir().unwrap();
    let spec = write_openapi_spec(&dir);
    let mut child = Command::new(CLI_BINARY)
        .arg("--from-openapi")
        .arg(&spec)
        .args(["--transport", "stdio"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("failed to spawn binary");

    {
        let stdin = child.stdin.as_mut().expect("stdin");
        writeln!(
            stdin,
            r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"protocolVersion":"2024-11-05","capabilities":{{}},"clientInfo":{{"name":"conformance","version":"1"}}}}}}"#
        )
        .expect("write initialize");
        writeln!(stdin, r#"{{"jsonrpc":"2.0","id":2,"method":"tools/list"}}"#)
            .expect("write tools/list");
        stdin.flush().expect("flush");
    }

    // Read until the `tools/list` reply (id 2) arrives, then shut the child down.
    let stdout = child.stdout.take().expect("stdout");
    let mut tools_reply = None;
    for line in BufReader::new(stdout).lines() {
        let line = line.expect("read stdout line");
        let value: serde_json::Value = match serde_json::from_str(&line) {
            Ok(v) => v,
            Err(_) => continue,
        };
        if value.get("id").and_then(|v| v.as_u64()) == Some(2) {
            tools_reply = Some(value);
            break;
        }
    }

    let _ = child.kill();
    let _ = child.wait();

    let reply = tools_reply
        .expect("no tools/list response on stdio — the binary never reached a serving state");
    assert!(
        reply.get("error").is_none(),
        "tools/list returned an error: {reply}"
    );
    let tools = reply
        .pointer("/result/tools")
        .and_then(serde_json::Value::as_array)
        .expect("tools/list response includes result.tools");
    assert!(
        tools.iter().any(|tool| tool["name"] == "list_pets"),
        "{reply}"
    );
}
