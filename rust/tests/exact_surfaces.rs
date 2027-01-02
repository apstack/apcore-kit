//! Batch A + exact-numbers/v1 Kit surface tests (Rust).

use serde_json::{json, Value};

#[test]
fn ref_resolver_handles_nested_v090_and_escaped_b05_pointers() {
    let v090 = json!({
        "type": "object",
        "properties": {
            "value": {
                "type": "object",
                "$defs": {
                    "item": {
                        "type": ["null", "string"],
                        "format": "decimal",
                        "x-apcore-exact": {"version": 1, "precision": 5, "scale": 2, "scaleMode": "fixed"}
                    }
                },
                "properties": {
                    "prices": {
                        "type": "array",
                        "items": {"$ref": "#/properties/value/$defs/item"}
                    }
                }
            }
        }
    });
    let resolved =
        apcore_kit::cli::ref_resolver::resolve_refs(&v090, 32, "v090").expect("resolve V090");
    let item = &resolved["properties"]["value"]["properties"]["prices"]["items"];
    assert_eq!(item["type"], json!(["null", "string"]));
    assert_eq!(item["x-apcore-exact"]["scale"], json!(2));

    let b05 = json!({
        "type": "object",
        "$defs": {
            "a/b~c": {
                "type": "string",
                "format": "decimal",
                "x-apcore-exact": {"version": 1, "precision": 5, "scale": 2, "scaleMode": "fixed"}
            }
        },
        "properties": {
            "value": {"$ref": "#/$defs/a~1b~0c"}
        }
    });
    let resolved_esc =
        apcore_kit::cli::ref_resolver::resolve_refs(&b05, 32, "b05").expect("resolve B05");
    assert_eq!(
        resolved_esc["properties"]["value"]["format"],
        json!("decimal")
    );
}

#[test]
fn cli_allows_negative_exact_and_nullable_scalar_values() {
    let schema = json!({
        "type": "object",
        "properties": {
            "value": {
                "type": ["null", "string"],
                "format": "decimal",
                "x-apcore-exact": {"version": 1, "precision": 5, "scale": 2, "scaleMode": "fixed"}
            },
            "count": {
                "type": ["null", "integer"]
            }
        },
        "required": ["value"]
    });
    let args =
        apcore_kit::cli::schema_parser::schema_to_clap_args(&schema, None).expect("clap args");
    let cmd = clap::Command::new("test").args(args.args);

    // F01/F02/F08: both --value -0.01 and --value=-0.01 must parse cleanly
    let m_space = cmd
        .clone()
        .try_get_matches_from(["test", "--value", "-0.01", "--count", "-42"])
        .expect("space negative");
    assert_eq!(
        m_space.get_one::<String>("value").map(String::as_str),
        Some("-0.01")
    );
    assert_eq!(
        m_space.get_one::<String>("count").map(String::as_str),
        Some("-42")
    );

    let m_eq = cmd
        .try_get_matches_from(["test", "--value=-0.01", "--count=-42"])
        .expect("equals negative");
    assert_eq!(
        m_eq.get_one::<String>("value").map(String::as_str),
        Some("-0.01")
    );
    assert_eq!(
        m_eq.get_one::<String>("count").map(String::as_str),
        Some("-42")
    );
}

#[test]
fn float_roundtrip_enabled_in_single_feature_cli() {
    // 0.12345678901230005 used to decode as 0.12345678901230003 without serde_json/float_roundtrip
    let v: Value = serde_json::from_str("0.12345678901230005").expect("parse float");
    let expected: f64 = "0.12345678901230005".parse().expect("f64 parse");
    assert_eq!(v.as_f64(), Some(expected));
}

#[test]
fn c1_probe_reflects_linked_core_capability() {
    let result = apcore_kit::exact_probe::verify_exact_numbers_runtime();
    // Old and candidate builds may share a package version. Cross-check the
    // probe against the linked executor instead of assuming a dependency source.
    let schema = json!({"type":"object","properties":{"value":exact()}});
    let accepts = |value: &str| {
        apcore::executor::validate_against_schema(&json!({"value":value}), &schema, "Input").is_ok()
    };
    assert!(accepts("1.00"));
    assert_eq!(result.is_ok(), !accepts("10.00"));
    match std::env::var("APCORE_EXPECT_EXACT_V1").as_deref() {
        Ok("1") => result.expect("candidate Core must pass C1 exact-numbers/v1 probe"),
        Ok("0") => assert!(result.is_err(), "old Core must fail the probe"),
        _ => {}
    }
}

#[test]
fn review_fixes_broken_ref_pointer_and_ambiguous_enum_rejected() {
    // Broken #/ pointer must NOT fall back to unrelated root $defs
    let broken = json!({
        "type": "object",
        "$defs": { "item": { "type": "string" } },
        "properties": { "value": { "$ref": "#/properties/nonexistent/$defs/item" } }
    });
    assert!(apcore_kit::cli::ref_resolver::resolve_refs(&broken, 32, "broken").is_err());

    // Ambiguous enum [1, "1"] must be rejected by try_reconvert_enum_values
    let mixed_schema = json!({
        "type": "object",
        "properties": {
            "mixed": { "enum": [1, "1"] },
            "code": { "type": "integer", "enum": [1, 2] }
        }
    });
    let args = apcore_kit::cli::schema_parser::schema_to_clap_args(&mixed_schema, None).unwrap();
    let mut kwargs = std::collections::HashMap::new();
    kwargs.insert("mixed".to_string(), Value::String("1".to_string()));
    let err = apcore_kit::cli::schema_parser::try_reconvert_enum_values(kwargs, &args).unwrap_err();
    assert!(err.contains("Ambiguous enum value"), "got: {err}");

    let mut ok_kwargs = std::collections::HashMap::new();
    ok_kwargs.insert("code".to_string(), Value::String("1".to_string()));
    let ok = apcore_kit::cli::schema_parser::try_reconvert_enum_values(ok_kwargs, &args).unwrap();
    assert_eq!(ok.get("code"), Some(&json!(1)));
}

use apcore::{registry::ModuleDescriptor, Context, Executor, Module, ModuleError, Registry};
use apcore_kit::cli::cli::{build_module_command, dispatch_module_with_result};
use apcore_kit::cli::discovery::ApCoreRegistryProvider;
use std::sync::Arc;

const ID: &str = "test.money";

fn exact() -> Value {
    json!({"type":"string", "format":"decimal", "x-apcore-exact":{
        "version":1, "precision":5,"scale":2,"scaleMode":"fixed","maximum":"9.99"
    }})
}

struct Echo(Value);
#[async_trait::async_trait]
impl Module for Echo {
    fn description(&self) -> &str {
        "Echo"
    }
    fn input_schema(&self) -> Value {
        self.0.clone()
    }
    fn output_schema(&self) -> Value {
        self.0.clone()
    }
    async fn execute(&self, input: Value, _: &Context<Value>) -> Result<Value, ModuleError> {
        Ok(input)
    }
}

fn registered(property: Value) -> (Arc<Registry>, ModuleDescriptor, Executor) {
    let registry = Arc::new(Registry::new());
    let schema = json!({"type":"object","properties":{"value":property}});
    registry
        .register_module(ID, Box::new(Echo(schema)))
        .unwrap();
    let desc = registry.get_definition(ID).unwrap().unwrap();
    let mut config = apcore::GovernedConfig::default();
    config.authorizer = Some(Arc::new(apcore::AllowAllAuthorizer));
    config.audit_sink = Some(Arc::new(apcore::InMemoryAuditSink::default()));
    let executor = Executor::in_memory_governed(registry.clone(), config);
    (registry, desc, executor)
}

#[tokio::test]
async fn cli_rejects_ambiguous_and_null_argv_before_coercion_or_json_merge() {
    for property in [
        json!({"type":"integer","enum":[1,"1"]}),
        json!({"enum":[1,"1"]}),
        json!({"type":["string","null"],"enum":["1.00",null]}),
    ] {
        let arg = if property["enum"][1].is_null() {
            "null"
        } else {
            "1"
        };
        let (registry, desc, executor) = registered(property);
        let matches = build_module_command(&desc)
            .unwrap()
            .try_get_matches_from([ID, "--input", r#"{"value":"1.00"}"#, "--value", arg])
            .unwrap();
        let provider = ApCoreRegistryProvider::from_shared(registry);
        assert_eq!(
            dispatch_module_with_result(ID, &matches, &provider, &executor, false).await,
            Err(2)
        );
    }
}

#[tokio::test]
async fn cli_gates_command_and_live_dispatch_independently() {
    let (registry, desc, executor) = registered(exact());
    let supported = apcore_kit::exact_probe::verify_exact_numbers_runtime().is_ok();
    assert_eq!(build_module_command(&desc).is_ok(), supported);
    let mut stale = desc.clone();
    stale.input_schema = json!({"type":"object","properties":{"value":{"type":"string"}}});
    stale.output_schema = json!({});
    let cmd = build_module_command(&stale).unwrap();
    let provider = ApCoreRegistryProvider::from_shared(registry);
    for (raw, valid) in [("10.00", false), ("1.00", true)] {
        let matches = cmd
            .clone()
            .try_get_matches_from([ID, "--value", raw])
            .unwrap();
        assert_eq!(
            dispatch_module_with_result(ID, &matches, &provider, &executor, false)
                .await
                .is_ok(),
            supported && valid
        );
    }
}

#[test]
fn negative_enum_and_nullable_positionals_parse_without_swallowing_options() {
    let (_, desc, _) =
        registered(json!({"type":["null","integer"],"enum":[-1,1],"x-cli-positional":1}));
    let cmd = build_module_command(&desc).unwrap();
    assert!(cmd
        .clone()
        .try_get_matches_from([ID, "--value", "-1"])
        .is_ok());
    assert!(cmd.clone().try_get_matches_from([ID, "-1"]).is_ok());
    assert!(cmd.try_get_matches_from([ID, "--no-such-flag"]).is_err());
    let mut property = exact();
    property["enum"] = json!(["-0.01", "1.00"]);
    property["x-cli-positional"] = json!(1);
    let (_, desc, _) = registered(property);
    if apcore_kit::exact_probe::verify_exact_numbers_runtime().is_ok() {
        let cmd = build_module_command(&desc).unwrap();
        assert!(cmd
            .clone()
            .try_get_matches_from([ID, "--value", "-0.01"])
            .is_ok());
        assert!(cmd.try_get_matches_from([ID, "-0.01"]).is_ok());
    }
}

#[cfg(feature = "mcp")]
#[test]
fn mcp_gates_publication_and_validates_exact_oneof_structured_results() {
    use apcore_kit::mcp::server::{
        factory::MCPServerFactory,
        types::{CallToolResult, TextContent},
    };
    let supported = apcore_kit::exact_probe::verify_exact_numbers_runtime().is_ok();
    let (_, desc, _) = registered(json!({"oneOf":[exact(),{"const":"unknown"}]}));
    assert_eq!(
        MCPServerFactory::new()
            .build_tool(&desc, "Echo", None)
            .is_ok(),
        supported
    );
    for (raw, valid) in [("10.00", false), ("unknown", true), ("1.00", true)] {
        let value = json!({"value":raw});
        let result = CallToolResult::new(vec![TextContent::new(value.to_string())], false)
            .with_structured_content(Some(&desc.output_schema));
        assert_eq!(!result.is_error, supported && valid);
        if !result.is_error {
            assert_eq!(result.content[0].text, value.to_string());
            assert_eq!(result.structured_content, Some(value));
        }
    }
}

#[cfg(feature = "a2a")]
#[tokio::test]
async fn a2a_live_dispatch_requires_exact_core() {
    use apcore_kit::a2a::{
        adapters::{parts::PartConverter, schema::SchemaConverter},
        server::executor::ApCoreAgentExecutor,
    };
    let supported = apcore_kit::exact_probe::verify_exact_numbers_runtime().is_ok();
    let (_, _, executor) = registered(exact());
    let agent = ApCoreAgentExecutor::new(
        Arc::new(executor),
        PartConverter::new(SchemaConverter::new()),
        5,
    );
    for (raw, valid) in [("10.00", false), ("1.00", true)] {
        assert_eq!(
            agent
                .call(
                    ID,
                    json!({"value":raw}),
                    None,
                    apcore::cancel::CancelToken::new()
                )
                .await
                .is_ok(),
            supported && valid
        );
    }
}

#[cfg(feature = "runtime")]
#[tokio::test]
async fn managed_reload_keeps_previous_generation_without_exact_support() {
    use apcore_kit::runtime::ManagedReloader;
    let (registry, _, _) = registered(json!({"type":"string"}));
    let before = registry.current_generation_handle(ID, None).unwrap();
    let reloader = ManagedReloader::new(
        registry.clone(),
        Arc::new(|_, _| {
            Ok(Arc::new(Echo(
                json!({"type":"object","properties":{"value":exact()}}),
            )))
        }),
    );
    let result = reloader
        .reload_with_options(ID, Default::default())
        .await
        .unwrap();
    let after = registry.current_generation_handle(ID, None).unwrap();
    let supported = apcore_kit::exact_probe::verify_exact_numbers_runtime().is_ok();
    assert_eq!(before != after, supported);
    assert_eq!(result.error.is_none(), supported);
}

#[cfg(feature = "mcp")]
#[tokio::test]
async fn mcp_checks_the_live_version_even_without_configured_schemas() {
    use apcore_kit::mcp::server::router::{
        ExecutionRouter, Executor as RouterExecutor, ExecutorError,
    };
    struct Adapter(Executor);
    #[async_trait::async_trait]
    impl RouterExecutor for Adapter {
        fn version_hint_default(&self, _: &str) -> Option<String> {
            Some("1.0.0".to_owned())
        }
        fn discovery_executor(&self) -> Option<&Executor> {
            Some(&self.0)
        }
        async fn call_async(
            &self,
            id: &str,
            args: &Value,
            _: Option<&Value>,
            version: Option<&str>,
        ) -> Result<Value, ExecutorError> {
            self.0
                .call(id, args.clone(), None, version)
                .await
                .map_err(|_| ExecutorError::Validation("validation failed".into()))
        }
    }
    let (registry, _, executor) = registered(exact());
    registry
        .register_versioned(
            ID,
            Box::new(Echo(json!({"type":"object"}))),
            Some("2.0.0"),
            None,
        )
        .unwrap();
    let router = ExecutionRouter::new(Box::new(Adapter(executor)), false, None);
    let supported = apcore_kit::exact_probe::verify_exact_numbers_runtime().is_ok();
    let args = json!({"value":"1.00"});
    let latest = json!({"version_hint":"2.0.0"});
    assert!(!router.handle_call(ID, &args, Some(&latest)).await.1);
    assert_eq!(!router.handle_call(ID, &args, None).await.1, supported);
    assert_eq!(
        !router.handle_call_with_extra(ID, &args, None).await.1,
        supported
    );
    assert!(
        router
            .handle_call_with_extra(ID, &json!({"value":"10.00"}), None)
            .await
            .1
    );
    let extra = json!({"version_hint":"1.0.0"});
    assert_eq!(
        !router.handle_call(ID, &args, Some(&extra)).await.1,
        supported
    );
    assert!(
        router
            .handle_call(ID, &json!({"value":"10.00"}), Some(&extra))
            .await
            .1
    );
}

#[test]
fn output_only_reference_is_gated_but_example_data_is_not_a_schema() {
    let (_, mut descriptor, _) = registered(json!({"type":"string"}));
    descriptor.input_schema["examples"] = json!([{"x-apcore-exact":{"version":42}}]);
    assert!(build_module_command(&descriptor).is_ok());
    descriptor.output_schema = json!({"type":"object","$defs":{"money":exact()},
        "properties":{"value":{"$ref":"#/$defs/money"}}});
    assert_eq!(
        build_module_command(&descriptor).is_ok(),
        apcore_kit::exact_probe::verify_exact_numbers_runtime().is_ok()
    );
}

#[cfg(feature = "mcp")]
#[tokio::test]
async fn mcp_preview_requires_exact_support() {
    use apcore_kit::mcp::server::async_task_bridge::AsyncTaskBridge;

    let (_, _, executor) = registered(exact());
    let bridge = AsyncTaskBridge::new(Arc::new(executor));
    let result = bridge
        .handle_meta_tool(
            "__apcore_module_preview",
            &json!({"module_id":ID,"arguments":{"value":"1.00"}}),
            None,
            None,
            None,
            None,
        )
        .await
        .unwrap();
    assert_eq!(
        result.is_ok(),
        apcore_kit::exact_probe::verify_exact_numbers_runtime().is_ok()
    );
}

#[cfg(feature = "toolkit")]
#[test]
fn json_verifier_with_schema_enforces_exact_numbers() {
    use apcore_kit::toolkit::output::verifiers::JSONVerifier;
    use apcore_kit::toolkit::Verifier;

    let supported = apcore_kit::exact_probe::verify_exact_numbers_runtime().is_ok();
    let schema = json!({"type": "object", "properties": {"value": exact()}, "required": ["value"]});
    let verifier = JSONVerifier::with_schema(schema);

    let dir = tempfile::tempdir().expect("tempdir");
    let ok_path = dir.path().join("ok.json");
    let bad_path = dir.path().join("bad.json");
    std::fs::write(&ok_path, r#"{"value":"9.99"}"#).unwrap();
    std::fs::write(&bad_path, r#"{"value":"10.00"}"#).unwrap();

    assert_eq!(
        verifier.verify(ok_path.to_str().unwrap(), "ledger").ok,
        supported
    );
    assert!(!verifier.verify(bad_path.to_str().unwrap(), "ledger").ok);
}

#[tokio::test]
async fn cli_provider_and_preflight_gate_exact_runtime() {
    use apcore_kit::cli::discovery::RegistryProvider;
    use apcore_kit::cli::validate::build_preflight_result;

    let supported = apcore_kit::exact_probe::verify_exact_numbers_runtime().is_ok();
    let (registry, desc, executor) = registered(exact());
    let provider = ApCoreRegistryProvider::from_shared(registry);

    assert_eq!(provider.get_module_descriptor(ID).is_some(), supported);

    let bad = build_preflight_result(&executor, &desc, &json!({"value": "10.00"})).await;
    assert_eq!(bad.get("valid").and_then(Value::as_bool), Some(false));

    let ok = build_preflight_result(&executor, &desc, &json!({"value": "1.00"})).await;
    assert_eq!(ok.get("valid").and_then(Value::as_bool), Some(supported));
}

#[test]
fn cli_ref_resolver_preserves_exact_in_anyof_oneof_and_ref_siblings() {
    let cases = [
        json!({
            "type": "object",
            "properties": { "value": { "anyOf": [exact(), {"type": "null"}] } }
        }),
        json!({
            "type": "object",
            "properties": { "value": { "oneOf": [exact(), {"type": "null"}] } }
        }),
        json!({
            "type": "object",
            "$defs": { "base": { "type": "string", "format": "decimal" } },
            "properties": {
                "value": {
                    "$ref": "#/$defs/base",
                    "x-apcore-exact": exact()["x-apcore-exact"].clone()
                }
            }
        }),
    ];
    for (idx, schema) in cases.iter().enumerate() {
        let resolved =
            apcore_kit::cli::ref_resolver::resolve_refs(schema, 32, "exact.comb").expect("resolve");
        let args = apcore_kit::cli::schema_parser::schema_to_clap_args(&resolved, None)
            .expect("clap args");
        let cmd = clap::Command::new("test").args(args.args);
        let parsed = cmd
            .try_get_matches_from(["test", "--value", "-0.01"])
            .unwrap_or_else(|e| panic!("case {idx} failed to parse --value -0.01: {e}"));
        assert_eq!(
            parsed.get_one::<String>("value").map(String::as_str),
            Some("-0.01")
        );
    }
}

#[cfg(feature = "mcp")]
#[tokio::test]
async fn mcp_router_skips_pre_auth_validate_for_exact_modules() {
    use apcore_kit::mcp::server::router::{
        ExecutionRouter, Executor as McpExecutor, ExecutorError, ValidationResult,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct CountingAdapter {
        inner: Executor,
        validate_calls: Arc<AtomicUsize>,
    }

    #[async_trait::async_trait]
    impl McpExecutor for CountingAdapter {
        async fn call_async(
            &self,
            module_id: &str,
            inputs: &Value,
            _ctx: Option<&Value>,
            version_hint: Option<&str>,
        ) -> Result<Value, ExecutorError> {
            self.inner
                .call(module_id, inputs.clone(), None, version_hint)
                .await
                .map_err(|e| ExecutorError::Validation(e.message))
        }

        fn validate(
            &self,
            _module_id: &str,
            _inputs: &Value,
            _context: Option<&Value>,
        ) -> Option<ValidationResult> {
            self.validate_calls.fetch_add(1, Ordering::SeqCst);
            Some(ValidationResult {
                valid: false,
                errors: vec![],
                requires_approval: false,
            })
        }

        fn discovery_executor(&self) -> Option<&Executor> {
            Some(&self.inner)
        }
    }

    let (_, _, executor) = registered(exact());
    let validate_calls = Arc::new(AtomicUsize::new(0));
    let router = ExecutionRouter::new(
        Box::new(CountingAdapter {
            inner: executor,
            validate_calls: Arc::clone(&validate_calls),
        }),
        true,
        None,
    );
    let (_, is_error, _) = router
        .handle_call(ID, &json!({"value": "1.00"}), None)
        .await;
    assert_eq!(validate_calls.load(Ordering::SeqCst), 0);
    assert_eq!(
        !is_error,
        apcore_kit::exact_probe::verify_exact_numbers_runtime().is_ok()
    );
}

#[test]
fn canonical_pointer_indices() {
    let path = std::path::Path::new(env!("APCORE_KIT_FIXTURE_ROOT"))
        .join("conformance/cli/fixtures/pointer_indices.json");
    let cases: Vec<Value> = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    for case in cases {
        let schema = json!({
            "prefixItems":[{"type":"string"},{"type":"integer"}],
            "properties":{"value":{"$ref":format!("#/prefixItems/{}",case["segment"].as_str().unwrap())}}
        });
        let result = apcore_kit::cli::ref_resolver::resolve_refs(&schema, 32, "test.pointer");
        if case["expected"].is_null() {
            assert!(result.is_err(), "{case}");
        } else {
            assert_eq!(
                result.unwrap()["properties"]["value"]["type"],
                case["expected"]
            );
        }
    }
}
