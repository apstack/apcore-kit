// apcore-cli — Integration tests for CLI dispatcher.
// Protocol spec: FE-01 (build_module_command, collect_input, validate_module_id)

mod common;

use std::collections::HashMap;
use std::io::Cursor;
use std::sync::Mutex;

use apcore_kit::cli::cli::{collect_input_from_reader, validate_module_id, CliError};
use apcore_kit::cli::collect_input;
use serde_json::{json, Value};

/// Mutex serializes tests that manipulate the global all-options help flag.
/// (`dead_code` false positive: statics in integration test files trigger
/// this warning even when used, because each test file is a separate crate.)
#[allow(dead_code)]
static VERBOSE_MUTEX: Mutex<()> = Mutex::new(());

// ---------------------------------------------------------------------------
// validate_module_id
// ---------------------------------------------------------------------------

fn trusted_executor(registry: impl Into<std::sync::Arc<apcore::Registry>>) -> apcore::Executor {
    let mut governance = apcore::GovernedConfig::default();
    governance.authorizer = Some(std::sync::Arc::new(apcore::AllowAllAuthorizer));
    governance.audit_sink = Some(std::sync::Arc::new(apcore::InMemoryAuditSink::default()));
    apcore::Executor::in_memory_governed(registry, governance)
}

#[test]
fn test_validate_module_id_valid_ids() {
    for id in ["math.add", "text.summarize", "a", "a.b.c"] {
        assert!(validate_module_id(id).is_ok(), "expected ok for '{id}'");
    }
}

#[test]
fn test_validate_module_id_too_long() {
    // PROTOCOL_SPEC §2.7 — bumped from 128 to 192 in spec 1.6.0-draft.
    let long_id = "a".repeat(193);
    assert!(validate_module_id(&long_id).is_err());
}

#[test]
fn test_validate_module_id_invalid_formats() {
    for id in ["INVALID!ID", "123abc", ".leading.dot", "a..b", "a."] {
        assert!(validate_module_id(id).is_err(), "expected error for '{id}'");
    }
}

#[test]
fn test_validate_module_id_max_length_ok() {
    // PROTOCOL_SPEC §2.7 — bumped from 128 to 192 in spec 1.6.0-draft.
    let max_id = "a".repeat(192);
    assert!(validate_module_id(&max_id).is_ok());
}

// ---------------------------------------------------------------------------
// collect_input
// ---------------------------------------------------------------------------

#[test]
fn test_collect_input_no_stdin_drops_null_values() {
    let mut kwargs = HashMap::new();
    kwargs.insert("a".to_string(), json!(5));
    kwargs.insert("b".to_string(), Value::Null);
    let result = collect_input(None, kwargs, false).unwrap();
    assert_eq!(result.get("a"), Some(&json!(5)));
    assert!(!result.contains_key("b"), "Null values must be dropped");
}

#[test]
fn test_collect_input_stdin_valid_json() {
    let stdin_bytes = b"{\"x\": 42}";
    let reader = Cursor::new(stdin_bytes.to_vec());
    let result = collect_input_from_reader(Some("-"), HashMap::new(), false, reader).unwrap();
    assert_eq!(result.get("x"), Some(&json!(42)));
}

#[test]
fn test_collect_input_cli_overrides_stdin() {
    let stdin_bytes = b"{\"a\": 5}";
    let reader = Cursor::new(stdin_bytes.to_vec());
    let mut kwargs = HashMap::new();
    kwargs.insert("a".to_string(), json!(99));
    let result = collect_input_from_reader(Some("-"), kwargs, false, reader).unwrap();
    assert_eq!(result.get("a"), Some(&json!(99)), "CLI must override STDIN");
}

#[test]
fn test_collect_input_oversized_stdin_rejected() {
    let big = vec![b' '; 10 * 1024 * 1024 + 1];
    let reader = Cursor::new(big);
    let err = collect_input_from_reader(Some("-"), HashMap::new(), false, reader).unwrap_err();
    assert!(matches!(err, CliError::InputTooLarge { .. }));
}

#[test]
fn test_collect_input_large_input_allowed() {
    let mut payload = b"{\"k\": \"".to_vec();
    payload.extend(vec![b'x'; 11 * 1024 * 1024]);
    payload.extend(b"\"}");
    let reader = Cursor::new(payload);
    let result = collect_input_from_reader(Some("-"), HashMap::new(), true, reader);
    assert!(
        result.is_ok(),
        "large_input=true must accept oversized payload"
    );
}

#[test]
fn test_collect_input_invalid_json_returns_error() {
    let reader = Cursor::new(b"not json at all".to_vec());
    let err = collect_input_from_reader(Some("-"), HashMap::new(), false, reader).unwrap_err();
    assert!(matches!(err, CliError::JsonParse(_)));
}

#[test]
fn test_collect_input_non_object_json_returns_error() {
    let reader = Cursor::new(b"[1, 2, 3]".to_vec());
    let err = collect_input_from_reader(Some("-"), HashMap::new(), false, reader).unwrap_err();
    assert!(matches!(err, CliError::NotAnObject));
}

#[test]
fn test_collect_input_empty_stdin_returns_empty_map() {
    let reader = Cursor::new(b"".to_vec());
    let result = collect_input_from_reader(Some("-"), HashMap::new(), false, reader).unwrap();
    assert!(result.is_empty());
}

#[test]
fn test_collect_input_no_stdin_flag_returns_cli_kwargs() {
    let mut kwargs = HashMap::new();
    kwargs.insert("foo".to_string(), json!("bar"));
    let result = collect_input(None, kwargs.clone(), false).unwrap();
    assert_eq!(result.get("foo"), Some(&json!("bar")));
}

// ---------------------------------------------------------------------------
// build_module_command
// ---------------------------------------------------------------------------

/// Helper: build a test module command with a simple two-property schema.
fn build_test_module_command(name: &str) -> clap::Command {
    use apcore_kit::cli::cli::build_module_command;

    let module_def = apcore::registry::registry::ModuleDescriptor {
        module_id: name.to_string(),
        name: None,
        description: String::new(),
        documentation: None,
        input_schema: json!({
            "type": "object",
            "properties": {
                "a": {"type": "integer"},
                "b": {"type": "integer"}
            }
        }),
        output_schema: json!({}),
        version: "1.0.0".to_string(),
        tags: vec![],
        annotations: Some(apcore::module::ModuleAnnotations::default()),
        examples: vec![],
        metadata: std::collections::HashMap::new(),
        display: None,
        sunset_date: None,
        dependencies: vec![],
        enabled: true,
    };
    build_module_command(&module_def).expect("should build command")
}

#[test]
fn test_build_module_command_creates_command() {
    let _guard = VERBOSE_MUTEX.lock().unwrap();
    // Ensure all-options is on so built-in flags are visible, then restore.
    apcore_kit::cli::cli::set_all_options_help(true);
    let cmd = build_test_module_command("math.add");
    apcore_kit::cli::cli::set_all_options_help(false);

    assert_eq!(cmd.get_name(), "math.add");
    // Verify built-in flags are present.
    let arg_names: Vec<&str> = cmd.get_arguments().map(|a| a.get_id().as_str()).collect();
    assert!(arg_names.contains(&"input"), "missing --input flag");
    assert!(arg_names.contains(&"yes"), "missing --yes flag");
    assert!(arg_names.contains(&"format"), "missing --format flag");
    assert!(arg_names.contains(&"sandbox"), "missing --sandbox flag");
    // Verify schema-derived args are present.
    assert!(arg_names.contains(&"a"), "missing schema arg --a");
    assert!(arg_names.contains(&"b"), "missing schema arg --b");
}

// ---------------------------------------------------------------------------
// all-options help flag — built-in option visibility
// ---------------------------------------------------------------------------

#[test]
fn builtin_flags_hidden_by_default() {
    let _guard = VERBOSE_MUTEX.lock().unwrap();
    apcore_kit::cli::cli::set_all_options_help(false);
    let cmd = build_test_module_command("test.hidden");
    let input_arg = cmd.get_arguments().find(|a| a.get_id() == "input").unwrap();
    assert!(
        input_arg.is_hide_set(),
        "--input should be hidden when all-options is off"
    );
    let yes_arg = cmd.get_arguments().find(|a| a.get_id() == "yes").unwrap();
    assert!(
        yes_arg.is_hide_set(),
        "--yes should be hidden when all-options is off"
    );
    let sandbox_arg = cmd
        .get_arguments()
        .find(|a| a.get_id() == "sandbox")
        .unwrap();
    assert!(
        sandbox_arg.is_hide_set(),
        "--sandbox should be hidden when all-options is off"
    );
}

#[test]
fn builtin_flags_shown_when_all_options() {
    let _guard = VERBOSE_MUTEX.lock().unwrap();
    apcore_kit::cli::cli::set_all_options_help(true);
    let cmd = build_test_module_command("test.visible");
    let input_arg = cmd.get_arguments().find(|a| a.get_id() == "input").unwrap();
    assert!(
        !input_arg.is_hide_set(),
        "--input should be visible when all-options is on"
    );
    let yes_arg = cmd.get_arguments().find(|a| a.get_id() == "yes").unwrap();
    assert!(
        !yes_arg.is_hide_set(),
        "--yes should be visible when all-options is on"
    );
    // sandbox is always hidden (not yet implemented)
    let sandbox_arg = cmd
        .get_arguments()
        .find(|a| a.get_id() == "sandbox")
        .unwrap();
    assert!(
        sandbox_arg.is_hide_set(),
        "--sandbox should always be hidden (not yet implemented)"
    );
    // Reset to default state.
    apcore_kit::cli::cli::set_all_options_help(false);
}

// ---------------------------------------------------------------------------
// Schema $ref resolution error propagation (review #8)
// ---------------------------------------------------------------------------

#[test]
fn test_build_module_command_propagates_circular_ref_error() {
    // Regression for review #8: a circular $ref in input_schema must surface
    // as CliError::SchemaRefResolution mapped to EXIT_SCHEMA_CIRCULAR_REF (48),
    // not silently fall back to the un-resolved schema.
    use apcore_kit::cli::cli::{build_module_command, CliError};

    let module_def = apcore::registry::registry::ModuleDescriptor {
        module_id: "circular.test".to_string(),
        name: None,
        description: String::new(),
        documentation: None,
        input_schema: json!({
            "$ref": "#/definitions/x",
            "definitions": { "x": { "$ref": "#/definitions/x" } }
        }),
        output_schema: json!({}),
        version: "1.0.0".to_string(),
        tags: vec![],
        annotations: Some(apcore::module::ModuleAnnotations::default()),
        examples: vec![],
        metadata: std::collections::HashMap::new(),
        display: None,
        sunset_date: None,
        dependencies: vec![],
        enabled: true,
    };
    let err = build_module_command(&module_def).expect_err("circular ref must surface as error");
    assert!(
        matches!(err, CliError::SchemaRefResolution { .. }),
        "expected SchemaRefResolution, got {err:?}"
    );
    assert_eq!(err.exit_code(), apcore_kit::cli::EXIT_SCHEMA_CIRCULAR_REF);
}

#[test]
fn test_build_module_command_unresolvable_ref_maps_to_exit_45() {
    // Audit D10-002 (2026-05-08): an unresolvable `$ref` (target missing)
    // must surface with EXIT_SCHEMA_VALIDATION_ERROR (45). Previously every
    // SchemaRefResolution variant collapsed to 48, so callers could not
    // distinguish "schema is invalid" from "schema cannot be inlined".
    use apcore_kit::cli::cli::{build_module_command, CliError};

    let module_def = apcore::registry::registry::ModuleDescriptor {
        module_id: "unresolvable.test".to_string(),
        name: None,
        description: String::new(),
        documentation: None,
        input_schema: json!({
            "$ref": "#/definitions/missing",
            "definitions": { "x": { "type": "string" } }
        }),
        output_schema: json!({}),
        version: "1.0.0".to_string(),
        tags: vec![],
        annotations: Some(apcore::module::ModuleAnnotations::default()),
        examples: vec![],
        metadata: std::collections::HashMap::new(),
        display: None,
        sunset_date: None,
        dependencies: vec![],
        enabled: true,
    };
    let err =
        build_module_command(&module_def).expect_err("unresolvable ref must surface as error");
    assert!(
        matches!(err, CliError::SchemaRefResolution { .. }),
        "expected SchemaRefResolution, got {err:?}"
    );
    assert_eq!(
        err.exit_code(),
        apcore_kit::cli::EXIT_SCHEMA_VALIDATION_ERROR,
        "unresolvable $ref must map to EXIT_SCHEMA_VALIDATION_ERROR (45), not 48"
    );
}

struct StatusModule {
    streaming: bool,
}

#[async_trait::async_trait]
impl apcore::module::Module for StatusModule {
    fn input_schema(&self) -> Value {
        json!({"type": "object", "properties": {}})
    }

    fn output_schema(&self) -> Value {
        json!({"type": "object"})
    }

    fn description(&self) -> &str {
        "Read status"
    }

    fn annotations(&self) -> apcore::ModuleAnnotations {
        apcore::ModuleAnnotations {
            streaming: self.streaming,
            ..Default::default()
        }
    }

    async fn execute(
        &self,
        _inputs: Value,
        _ctx: &apcore::Context<Value>,
    ) -> Result<Value, apcore::errors::ModuleError> {
        Ok(json!({"status": "embedded-result-ready", "details": {"progress": 100}}))
    }

    fn as_streaming(&self) -> Option<&dyn apcore::StreamingModule> {
        self.streaming.then_some(self)
    }

    fn stream(&self, inputs: Value, ctx: &apcore::Context<Value>) -> Option<apcore::ChunkStream> {
        self.streaming
            .then(|| apcore::StreamingModule::stream_typed(self, inputs, ctx))
    }
}

impl apcore::StreamingModule for StatusModule {
    fn stream_typed(&self, _inputs: Value, _ctx: &apcore::Context<Value>) -> apcore::ChunkStream {
        Box::pin(futures_util::stream::iter([
            Ok(json!({"status": "embedded-stream-ready"})),
            Ok(json!({"details": {"progress": 100}})),
        ]))
    }
}

fn status_registry(streaming: bool) -> apcore::Registry {
    let registry = apcore::Registry::new();
    registry
        .register_module("post.status", Box::new(StatusModule { streaming }))
        .unwrap();
    registry
}

struct StrictStreamModule {
    mode: String,
    calls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

#[async_trait::async_trait]
impl apcore::Module for StrictStreamModule {
    fn input_schema(&self) -> Value {
        json!({"type": "object"})
    }

    fn output_schema(&self) -> Value {
        json!({"type": "object", "required": ["value"], "properties": {"value": {"type": "integer"}}})
    }

    fn description(&self) -> &'static str {
        "Provide chunks for strict completion"
    }

    fn annotations(&self) -> apcore::ModuleAnnotations {
        apcore::ModuleAnnotations {
            streaming: self.mode != "fallback",
            ..Default::default()
        }
    }

    async fn execute(
        &self,
        _inputs: Value,
        _ctx: &apcore::Context<Value>,
    ) -> Result<Value, apcore::ModuleError> {
        assert!(
            matches!(
                self.mode.as_str(),
                "fallback" | "reserve" | "open-intent" | "open-outcome"
            ) || self.mode.starts_with("interrupt")
        );
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if self.mode.starts_with("interrupt") {
            std::fs::write(
                std::env::var("APCORE_CLI_AUDIT_ENTERED").unwrap(),
                b"entered",
            )
            .unwrap();
            std::future::pending::<()>().await;
        }
        Ok(json!({"value": 9}))
    }

    fn as_streaming(&self) -> Option<&dyn apcore::StreamingModule> {
        (self.mode != "fallback").then_some(self)
    }

    fn stream(&self, inputs: Value, ctx: &apcore::Context<Value>) -> Option<apcore::ChunkStream> {
        self.as_streaming()
            .map(|module| module.stream_typed(inputs, ctx))
    }
}

impl apcore::StreamingModule for StrictStreamModule {
    fn stream_typed(&self, _inputs: Value, _ctx: &apcore::Context<Value>) -> apcore::ChunkStream {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        // Core 0.35 governed streaming validates every chunk and never emits
        // an invalid one (see conformance/fixtures/stream_completion.json).
        // A valid first chunk remains visible before the final invalid chunk
        // fails the invocation.
        let emitted = if matches!(self.mode.as_str(), "validation" | "legacy_validation") {
            vec![Ok(json!({"value": 1})), Ok(json!({"value": "invalid"}))]
        } else {
            vec![Ok(json!({"value": 9}))]
        };
        let chunks = futures_util::stream::iter(emitted);
        if self.mode == "interrupt-stream" {
            use futures_util::StreamExt;
            return Box::pin(chunks.chain(futures_util::stream::once(async {
                std::fs::write(
                    std::env::var("APCORE_CLI_AUDIT_ENTERED").unwrap(),
                    b"entered",
                )
                .unwrap();
                std::future::pending::<Result<Value, apcore::ModuleError>>().await
            })));
        }
        Box::pin(chunks)
    }
}

#[tokio::test]
async fn strict_stream_retains_jsonl_and_audits_only_the_completed_outcome() {
    use apcore_kit::cli::cli::{exec_command, set_audit_logger, set_executables};
    use apcore_kit::cli::discovery::ApCoreRegistryProvider;
    use apcore_kit::cli::dispatch_module_with_result;
    use apcore_kit::cli::security::AuditLogger;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };

    const CHILD_MODE: &str = "APCORE_CLI_TEST_STRICT_STREAM";
    const AUDIT_PATH: &str = "APCORE_CLI_TEST_AUDIT_PATH";
    const MODULE: &str = "test.strict_stream";
    if let Ok(mode) = std::env::var(CHILD_MODE) {
        let calls = Arc::new(AtomicUsize::new(0));
        let registry = || {
            let registry = apcore::Registry::new();
            registry
                .register_module(
                    MODULE,
                    Box::new(StrictStreamModule {
                        mode: mode.clone(),
                        calls: Arc::clone(&calls),
                    }),
                )
                .unwrap();
            registry
        };
        let provider = ApCoreRegistryProvider::new(registry());
        let executor = trusted_executor(registry());
        set_audit_logger(Some(AuditLogger::new(Some(
            std::env::var(AUDIT_PATH).unwrap().into(),
        ))));
        if mode == "after" {
            std::panic::set_hook(Box::new(|_| {}));
            #[derive(Debug)]
            struct FailAfterObserver;
            impl apcore::OutcomeObserver for FailAfterObserver {
                fn observe(&self, _redacted_outcome: &Value) {
                    panic!("after failure");
                }
            }
            executor.add_outcome_observer(Arc::new(FailAfterObserver));
        }
        if mode == "script" {
            set_executables(HashMap::from([(
                MODULE.to_string(),
                "/not-a-test-program".into(),
            )]));
        }
        let stream_flag = if mode == "legacy_validation" {
            "--stream"
        } else {
            "--strict-stream"
        };
        let matches = exec_command().get_matches_from(["exec", MODULE, stream_flag]);
        if mode == "closed_pipe" {
            let mut start = String::new();
            std::io::stdin().read_line(&mut start).unwrap();
            assert_eq!(start, "start\n");
        }
        let result =
            dispatch_module_with_result(MODULE, &matches, &provider, &executor, true).await;
        assert_eq!(calls.load(Ordering::SeqCst), usize::from(mode != "script"));
        std::process::exit(result.err().unwrap_or(0));
    }

    let work = tempfile::tempdir().unwrap();
    for (mode, expected_exit, expected_value, expected_error) in [
        ("fallback", 0, Some(json!(9)), ""),
        ("native", 0, Some(json!(9)), ""),
        (
            "legacy_validation",
            45,
            Some(json!(1)),
            "SCHEMA_VALIDATION_ERROR",
        ),
        (
            "validation",
            45,
            Some(json!(1)),
            "SCHEMA_VALIDATION_ERROR",
        ),
        ("after", 0, Some(json!(9)), ""),
        ("closed_pipe", 1, None, "Unable to write streaming output"),
        ("script", 2, None, "requires in-process Core execution"),
    ] {
        let audit_path = work.path().join(format!("{mode}.jsonl"));
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--exact",
                "strict_stream_retains_jsonl_and_audits_only_the_completed_outcome",
                "--nocapture",
            ])
            .env(CHILD_MODE, mode)
            .env(AUDIT_PATH, &audit_path);
        let output = if mode == "closed_pipe" {
            use std::io::{BufRead, BufReader, Write};
            use std::process::Stdio;
            let mut child = command
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            // Wait for the test harness's startup line before closing its output.
            let mut stdout = BufReader::new(child.stdout.take().unwrap());
            let mut line = String::new();
            while !line.contains("running 1 test") {
                assert_ne!(stdout.read_line(&mut line).unwrap(), 0);
            }
            drop(stdout);
            child.stdin.take().unwrap().write_all(b"start\n").unwrap();
            child.wait_with_output().unwrap()
        } else {
            command.output().unwrap()
        };
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(
            output.status.code(),
            Some(expected_exit),
            "{mode}: {stderr}"
        );
        let objects: Vec<Value> = String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect();
        assert_eq!(
            objects,
            expected_value
                .map(|value| json!({"value": value}))
                .into_iter()
                .collect::<Vec<_>>()
        );
        if mode == "script" {
            assert!(stderr.contains(expected_error));
            assert!(!audit_path.exists());
            continue;
        }
        if expected_exit == 0 {
            assert!(stderr.is_empty(), "{stderr}");
        } else {
            assert!(stderr.contains(expected_error), "{stderr}");
        }
        let audit = std::fs::read_to_string(&audit_path).unwrap();
        assert_eq!(audit.lines().count(), 1);
        let audit: Value = serde_json::from_str(audit.trim()).unwrap();
        assert_eq!(
            audit["status"],
            if expected_exit == 0 {
                "success"
            } else {
                "error"
            }
        );
        assert_eq!(audit["exit_code"], expected_exit);
    }
}

#[cfg(feature = "cli-host")]
#[tokio::test]
async fn governed_cli_reports_terminal_audit() {
    verify_governed_cli_terminal_audit("governed_cli_reports_terminal_audit", true).await;
}

#[tokio::test]
async fn embedded_governed_cli_reports_terminal_audit() {
    verify_governed_cli_terminal_audit("embedded_governed_cli_reports_terminal_audit", false).await;
}

async fn verify_governed_cli_terminal_audit(test_name: &str, standalone: bool) {
    use apcore::governed::GovernedConfig;
    use apcore::{AuditAck, AuditFailurePolicy, AuditPhase, AuditRecord, AuditSink};
    use apcore_kit::cli::cli::exec_command;
    use apcore_kit::cli::discovery::{ApCoreRegistryProvider, RegistryProvider};
    use apcore_kit::cli::dispatch_module_with_result;
    use std::process::{Command, Stdio};
    use std::sync::Arc;

    #[derive(Debug)]
    struct Sink {
        mode: String,
    }

    #[async_trait::async_trait]
    impl AuditSink for Sink {
        async fn record(&self, record: AuditRecord) -> Result<AuditAck, apcore::ModuleError> {
            if record.phase == AuditPhase::Outcome && self.mode.starts_with("interrupt") {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                std::fs::write(
                    std::env::var("APCORE_CLI_AUDIT_SETTLED").unwrap(),
                    serde_json::to_vec(&record.outcome).unwrap(),
                )
                .unwrap();
            }
            let dropped = match self.mode.as_str() {
                "reserve" | "open-intent" => AuditPhase::Intent,
                "interrupt-recorded" => return Ok(AuditAck::ok(record.audit_id)),
                _ => AuditPhase::Outcome,
            };
            Ok(if record.phase == dropped {
                AuditAck::rejected(record.audit_id, "not acknowledged")
            } else {
                AuditAck::ok(record.audit_id)
            })
        }
    }

    const MODE: &str = "APCORE_CLI_GOVERNED_AUDIT_TEST";
    const MODULE: &str = "test.governed_cli_audit";
    if let Ok(mode) = std::env::var(MODE) {
        let registry = || {
            let registry = apcore::Registry::new();
            registry
                .register_module(
                    MODULE,
                    Box::new(StrictStreamModule {
                        mode: mode.clone(),
                        calls: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
                    }),
                )
                .unwrap();
            registry
        };
        let provider: Arc<dyn RegistryProvider> = Arc::new(ApCoreRegistryProvider::new(registry()));
        let mut config = GovernedConfig::default();
        config.authorizer = Some(Arc::new(apcore::AllowAllAuthorizer));
        config.audit_sink = Some(Arc::new(Sink { mode: mode.clone() }));
        if mode.starts_with("open") {
            config.audit_failure_policy = AuditFailurePolicy::FailOpen;
        }
        let executor = apcore::Executor::in_memory_governed(registry(), config);
        let mut args = vec!["exec", MODULE, "--format", "json"];
        if matches!(mode.as_str(), "post" | "interrupt-stream") {
            args.push("--strict-stream");
        }
        if mode == "open-outcome" {
            args.push("--trace");
        }
        let matches = exec_command().get_matches_from(args);
        #[cfg(feature = "cli-host")]
        if standalone {
            apcore_kit::cli::dispatch_module(MODULE, &matches, &provider, &executor).await;
        }
        let result =
            dispatch_module_with_result(MODULE, &matches, provider.as_ref(), &executor, true).await;
        std::process::exit(result.err().unwrap_or(0));
    }

    let temp = tempfile::tempdir().unwrap();
    for (mode, exit_code, audit_status, executed, error_code) in [
        (
            "reserve",
            1,
            "reservation_failed",
            Some(false),
            Some("AUDIT_RESERVATION_FAILED"),
        ),
        (
            "post",
            1,
            "post_commit_failed",
            Some(true),
            Some("AUDIT_POST_COMMIT_FAILED"),
        ),
        ("open-intent", 0, "dropped_fail_open", Some(true), None),
        ("open-outcome", 0, "dropped_fail_open", Some(true), None),
        (
            "interrupt-recorded",
            130,
            "recorded",
            None,
            Some("EXECUTION_CANCELLED"),
        ),
        (
            "interrupt-failed",
            130,
            "post_commit_failed",
            None,
            Some("AUDIT_POST_COMMIT_FAILED"),
        ),
        (
            "interrupt-stream",
            130,
            "post_commit_failed",
            None,
            Some("AUDIT_POST_COMMIT_FAILED"),
        ),
    ] {
        let interrupt = mode.starts_with("interrupt");
        if interrupt && (!standalone || !cfg!(unix)) {
            continue;
        }
        let entered = temp.path().join(format!("{mode}-entered"));
        let settled = temp.path().join(format!("{mode}-settled"));
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", test_name, "--nocapture"])
            .env(MODE, mode)
            .env("APCORE_CLI_AUDIT_ENTERED", &entered)
            .env("APCORE_CLI_AUDIT_SETTLED", &settled)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn().unwrap();
        if interrupt {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
            while !entered.exists()
                && child.try_wait().unwrap().is_none()
                && std::time::Instant::now() < deadline
            {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            if !entered.exists() {
                child.kill().ok();
                let output = child.wait_with_output().unwrap();
                panic!(
                    "module did not start: {}",
                    String::from_utf8_lossy(&output.stderr)
                );
            }
            assert!(Command::new("kill")
                .args(["-INT", &child.id().to_string()])
                .status()
                .unwrap()
                .success());
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while child.try_wait().unwrap().is_none() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        if child.try_wait().unwrap().is_none() {
            child.kill().ok();
        }
        let output = child.wait_with_output().unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(exit_code), "{mode}: {stderr}");
        let envelope: Value = serde_json::from_str(stderr.trim()).unwrap();
        let audit = &envelope[if error_code.is_some() {
            "recovery"
        } else {
            "audit_diagnostic"
        }];
        assert_eq!(audit["audit_status"], audit_status, "{mode}: {stderr}");
        assert_eq!(audit["executed"], json!(executed));
        assert_eq!(audit["retryable"], false);
        assert!(audit["attempt_id"].is_string());
        assert!(audit["trace_id"].is_string());
        assert!(audit["audit_id"].is_string());
        if let Some(code) = error_code {
            assert_eq!(audit["error_code"], code);
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert_eq!(
            stdout.contains("\"value\""),
            executed == Some(true) || mode == "interrupt-stream",
            "{mode}: {stdout}"
        );
        if interrupt {
            assert_eq!(audit["execution_state"], "unknown");
            assert_eq!(std::fs::read_to_string(&settled).unwrap(), "\"cancelled\"");
        }
    }
}

#[tokio::test]
async fn embedded_dispatch_returns_raw_result() {
    use apcore_kit::cli::cli::exec_command;
    use apcore_kit::cli::discovery::{ApCoreRegistryProvider, RegistryProvider};
    use apcore_kit::cli::{build_module_command, dispatch_module_with_result};

    let provider = ApCoreRegistryProvider::new(status_registry(false));
    let executor = trusted_executor(status_registry(false));
    let descriptor = provider.get_module_descriptor("post.status").unwrap();
    let module_matches = build_module_command(&descriptor)
        .unwrap()
        .get_matches_from(["status", "--format", "json", "--fields", "status"]);
    let exec_matches =
        exec_command().get_matches_from(["exec", "post.status", "--format", "json", "--trace"]);

    for matches in [module_matches, exec_matches] {
        let result =
            dispatch_module_with_result("post.status", &matches, &provider, &executor, false)
                .await
                .unwrap();
        assert_eq!(
            result,
            Some(json!({"status": "embedded-result-ready", "details": {"progress": 100}})),
        );
    }

    let preflight = exec_command().get_matches_from(["exec", "post.status", "--dry-run"]);
    assert_eq!(
        dispatch_module_with_result("post.status", &preflight, &provider, &executor, false).await,
        Ok(None),
    );
}

#[tokio::test]
async fn embedded_dispatch_returns_exit_codes_to_the_host() {
    use apcore_kit::cli::cli::exec_command;
    use apcore_kit::cli::discovery::ApCoreRegistryProvider;
    use apcore_kit::cli::{dispatch_module_with_result, EXIT_INVALID_INPUT, EXIT_MODULE_NOT_FOUND};

    let provider = ApCoreRegistryProvider::new(apcore::Registry::new());
    let executor = apcore::Executor::new_default(apcore::Registry::new());

    for (id, code) in [
        ("INVALID!", EXIT_INVALID_INPUT),
        ("missing.module", EXIT_MODULE_NOT_FOUND),
    ] {
        let matches = exec_command().get_matches_from(["exec", id]);
        assert_eq!(
            dispatch_module_with_result(id, &matches, &provider, &executor, false).await,
            Err(code),
        );
    }
}

#[tokio::test]
async fn embedded_dispatch_suppresses_stdout_and_preserves_terminal_trace() {
    use apcore_kit::cli::cli::exec_command;
    use apcore_kit::cli::discovery::ApCoreRegistryProvider;
    use apcore_kit::cli::dispatch_module_with_result;

    const CHILD_MODE: &str = "APCORE_CLI_TEST_EMBEDDED_OUTPUT";
    if let Ok(mode) = std::env::var(CHILD_MODE) {
        let streaming = mode == "stream";
        let provider = ApCoreRegistryProvider::new(status_registry(streaming));
        let executor = trusted_executor(status_registry(streaming));
        if streaming {
            let matches = exec_command().get_matches_from(["exec", "post.status", "--stream"]);
            assert_eq!(
                dispatch_module_with_result("post.status", &matches, &provider, &executor, false)
                    .await,
                Ok(None),
            );
            return;
        }
        for flags in [
            &["--format", "json"][..],
            &["--trace", "--format", "json"][..],
            &["--trace", "--format", "table"][..],
            &["--stream"][..],
        ] {
            let matches = exec_command().get_matches_from(
                ["exec", "post.status"]
                    .into_iter()
                    .chain(flags.iter().copied()),
            );
            let result =
                dispatch_module_with_result("post.status", &matches, &provider, &executor, false)
                    .await
                    .unwrap();
            assert_eq!(
                result,
                Some(json!({"status": "embedded-result-ready", "details": {"progress": 100}})),
            );
        }
        return;
    }

    let run_child = |mode| {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "embedded_dispatch_suppresses_stdout_and_preserves_terminal_trace",
                "--nocapture",
            ])
            .env(CHILD_MODE, mode)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        output
    };

    let quiet = run_child("quiet");
    let stdout = String::from_utf8(quiet.stdout).unwrap();
    assert!(!stdout.contains("embedded-result-ready"), "{stdout}");
    let stderr = String::from_utf8(quiet.stderr).unwrap();
    assert!(stderr.contains("Pipeline Trace"), "{stderr}");

    let stream = run_child("stream");
    let stdout = String::from_utf8(stream.stdout).unwrap();
    let chunks: Vec<Value> = stdout
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect();
    assert_eq!(
        chunks,
        [
            json!({"status": "embedded-stream-ready"}),
            json!({"details": {"progress": 100}}),
        ],
    );
}

#[tokio::test]
async fn embedded_dispatch_rejects_sandbox_before_constructing_dispatch_future() {
    use apcore_kit::cli::cli::exec_command;
    use apcore_kit::cli::discovery::ApCoreRegistryProvider;
    use apcore_kit::cli::{dispatch_module_with_result, EXIT_INVALID_INPUT};

    let provider = ApCoreRegistryProvider::new(status_registry(false));
    let executor = trusted_executor(status_registry(false));
    for flags in [
        &["--sandbox"][..],
        &["--sandbox", "--trace"][..],
        &["--sandbox", "--stream"][..],
        &["--sandbox", "--strategy", "standard"][..],
    ] {
        let matches = exec_command().get_matches_from(
            ["exec", "post.status"]
                .into_iter()
                .chain(flags.iter().copied()),
        );
        assert_eq!(
            dispatch_module_with_result("post.status", &matches, &provider, &executor, false).await,
            Err(EXIT_INVALID_INPUT),
        );
    }

    let matches = exec_command().get_matches_from([
        "exec",
        "post.status",
        "--sandbox",
        "--trace",
        "--dry-run",
    ]);
    assert_eq!(
        dispatch_module_with_result("post.status", &matches, &provider, &executor, false).await,
        Ok(None),
    );
}

// ---------------------------------------------------------------------------
// Embedded-host parity: extra_input, on_error, error_stream, docs URL
// ---------------------------------------------------------------------------

struct EchoModule;

#[async_trait::async_trait]
impl apcore::module::Module for EchoModule {
    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "url": {"type": "string"},
                "json": {"type": "boolean"}
            },
            "required": ["url"]
        })
    }

    fn output_schema(&self) -> Value {
        json!({"type": "object"})
    }

    fn description(&self) -> &str {
        "Echo inputs"
    }

    async fn execute(
        &self,
        inputs: Value,
        _ctx: &apcore::Context<Value>,
    ) -> Result<Value, apcore::errors::ModuleError> {
        Ok(inputs)
    }
}

#[tokio::test]
async fn embedded_dispatch_merges_extra_input() {
    use apcore_kit::cli::cli::exec_command;
    use apcore_kit::cli::discovery::ApCoreRegistryProvider;
    use apcore_kit::cli::{dispatch_module_with_options, DispatchOptions};

    let registry = apcore::Registry::new();
    registry
        .register_module("echo.input", Box::new(EchoModule))
        .unwrap();
    let executor = trusted_executor({
        let r = apcore::Registry::new();
        r.register_module("echo.input", Box::new(EchoModule))
            .unwrap();
        r
    });
    let provider = ApCoreRegistryProvider::new(registry);
    let matches = exec_command().get_matches_from([
        "exec",
        "echo.input",
        "--input",
        r#"{"url":"https://example.com","json":false}"#,
    ]);

    let options = DispatchOptions {
        extra_input: Some(json!({"json": true})),
        print_result: false,
        ..DispatchOptions::default()
    };
    let result =
        dispatch_module_with_options("echo.input", &matches, &provider, &executor, &options)
            .await
            .unwrap();
    assert_eq!(
        result,
        Some(json!({"json": true, "url": "https://example.com"}))
    );
}

#[tokio::test]
async fn embedded_dispatch_reports_failures_to_on_error_and_the_chosen_stream() {
    use apcore_kit::cli::cli::exec_command;
    use apcore_kit::cli::discovery::ApCoreRegistryProvider;
    use apcore_kit::cli::{
        dispatch_module_with_options, DispatchFailure, DispatchOptions, ErrorStream,
        EXIT_MODULE_NOT_FOUND,
    };
    use std::sync::{Arc, Mutex};

    let provider = ApCoreRegistryProvider::new(apcore::Registry::new());
    let executor = apcore::Executor::new_default(apcore::Registry::new());
    let matches = exec_command().get_matches_from(["exec", "missing.module", "--format", "json"]);

    let failures: Arc<Mutex<Vec<DispatchFailure>>> = Arc::new(Mutex::new(Vec::new()));
    let lines: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let captured_failures = Arc::clone(&failures);
    let captured_lines = Arc::clone(&lines);
    let options = DispatchOptions {
        error_stream: ErrorStream::Custom(Arc::new(move |line: &str| {
            captured_lines.lock().unwrap().push(line.to_string());
        })),
        on_error: Some(Arc::new(move |failure: &DispatchFailure| {
            captured_failures.lock().unwrap().push(failure.clone());
        })),
        ..DispatchOptions::default()
    };

    let result =
        dispatch_module_with_options("missing.module", &matches, &provider, &executor, &options)
            .await;
    assert_eq!(result, Err(EXIT_MODULE_NOT_FOUND));

    let failures = failures.lock().unwrap();
    assert_eq!(failures.len(), 1);
    assert_eq!(failures[0].exit_code, EXIT_MODULE_NOT_FOUND);
    assert_eq!(failures[0].code.as_deref(), Some("MODULE_NOT_FOUND"));
    assert_eq!(failures[0].module_id, "missing.module");

    let lines = lines.lock().unwrap();
    assert_eq!(lines.len(), 1);
    let payload: Value = serde_json::from_str(&lines[0]).unwrap();
    assert_eq!(payload["error"], true);
    assert_eq!(payload["code"], "MODULE_NOT_FOUND");
    assert_eq!(payload["exit_code"], EXIT_MODULE_NOT_FOUND);
}

#[test]
fn docs_url_is_normalized_and_uses_the_full_module_path() {
    use apcore_kit::cli::cli::{build_module_command, get_docs_url, set_docs_url};
    use std::sync::{Mutex, OnceLock};

    static DOCS_MUTEX: OnceLock<Mutex<()>> = OnceLock::new();
    let _guard = DOCS_MUTEX.get_or_init(|| Mutex::new(())).lock().unwrap();

    set_docs_url(Some("https://docs.example.com/cli///".into()));
    assert_eq!(
        get_docs_url().as_deref(),
        Some("https://docs.example.com/cli")
    );

    let provider = apcore_kit::cli::discovery::ApCoreRegistryProvider::new(status_registry(false));
    use apcore_kit::cli::discovery::RegistryProvider;
    let descriptor = provider.get_module_descriptor("post.status").unwrap();
    let help = build_module_command(&descriptor)
        .unwrap()
        .render_help()
        .to_string();
    assert!(
        help.contains("https://docs.example.com/cli/commands/post.status"),
        "{help}"
    );
    assert!(!help.contains("//commands"), "{help}");

    set_docs_url(None);
}

#[tokio::test]
async fn embedded_dispatch_translates_exit_codes_for_the_host() {
    use apcore_kit::cli::cli::exec_command;
    use apcore_kit::cli::discovery::ApCoreRegistryProvider;
    use apcore_kit::cli::{
        dispatch_module_with_options, DispatchFailure, DispatchOptions, ErrorStream,
    };
    use std::sync::{Arc, Mutex};

    let provider = ApCoreRegistryProvider::new(apcore::Registry::new());
    let executor = apcore::Executor::new_default(apcore::Registry::new());
    let matches = exec_command().get_matches_from(["exec", "missing.module"]);

    let failures: Arc<Mutex<Vec<DispatchFailure>>> = Arc::new(Mutex::new(Vec::new()));
    let captured = Arc::clone(&failures);
    let mut exit_codes = std::collections::HashMap::new();
    exit_codes.insert("MODULE_NOT_FOUND".to_string(), 2);
    let options = DispatchOptions {
        error_stream: ErrorStream::Custom(Arc::new(|_| {})),
        on_error: Some(Arc::new(move |failure: &DispatchFailure| {
            captured.lock().unwrap().push(failure.clone());
        })),
        exit_codes,
        ..DispatchOptions::default()
    };

    let result =
        dispatch_module_with_options("missing.module", &matches, &provider, &executor, &options)
            .await;
    assert_eq!(result, Err(2), "host mapping must win over the CLI's 44");

    let failures = failures.lock().unwrap();
    assert_eq!(failures[0].exit_code, 2);
    assert_eq!(failures[0].code.as_deref(), Some("MODULE_NOT_FOUND"));
}

#[tokio::test]
async fn embedded_dispatch_reports_early_failures_once_as_json() {
    use apcore_kit::cli::cli::exec_command;
    use apcore_kit::cli::discovery::ApCoreRegistryProvider;
    use apcore_kit::cli::{
        dispatch_module_with_options, DispatchFailure, DispatchOptions, ErrorStream,
    };
    use std::sync::Arc;

    let registry = apcore::Registry::new();
    registry
        .register_module("echo.input", Box::new(EchoModule))
        .unwrap();
    let registry = Arc::new(registry);
    let provider = ApCoreRegistryProvider::from_shared(Arc::clone(&registry));
    let executor = trusted_executor(registry);
    for (module_id, flags, code, fallback) in [
        ("missing.module", &[][..], "MODULE_NOT_FOUND", 44),
        ("INVALID", &[][..], "GENERAL_INVALID_INPUT", 2),
        (
            "echo.input",
            &["--input", "{"][..],
            "GENERAL_INVALID_INPUT",
            2,
        ),
        (
            "echo.input",
            &["--input", "[]"][..],
            "GENERAL_INVALID_INPUT",
            2,
        ),
        (
            "echo.input",
            &["--sandbox", "--trace"][..],
            "GENERAL_INVALID_INPUT",
            2,
        ),
        ("echo.input", &[][..], "SCHEMA_VALIDATION_ERROR", 45),
    ] {
        for exit_code in [fallback, 7] {
            let matches = exec_command().get_matches_from(
                ["exec", module_id, "--format", "json"]
                    .into_iter()
                    .chain(flags.iter().copied()),
            );
            let events = Arc::new(Mutex::new(Vec::new()));
            let captured_failure = Arc::clone(&events);
            let captured_output = Arc::clone(&events);
            let options = DispatchOptions {
                on_error: Some(Arc::new(move |failure: &DispatchFailure| {
                    captured_failure.lock().unwrap().push(json!({
                        "module_id": failure.module_id,
                        "code": failure.code,
                        "exit_code": failure.exit_code,
                    }));
                })),
                error_stream: ErrorStream::Custom(Arc::new(move |line| {
                    captured_output
                        .lock()
                        .unwrap()
                        .push(serde_json::from_str(line).unwrap());
                })),
                exit_codes: if exit_code == fallback {
                    HashMap::new()
                } else {
                    HashMap::from([(code.to_string(), exit_code)])
                },
                ..DispatchOptions::default()
            };

            let result =
                dispatch_module_with_options(module_id, &matches, &provider, &executor, &options)
                    .await;

            assert_eq!(result, Err(exit_code));
            let events = events.lock().unwrap();
            assert_eq!(events.len(), 2, "{events:?}");
            assert_eq!(
                events[0],
                json!({"module_id": module_id, "code": code, "exit_code": exit_code})
            );
            assert_eq!(events[1]["error"], true);
            assert_eq!(events[1]["code"], code);
            assert_eq!(events[1]["exit_code"], exit_code);
        }
    }
}
