#![cfg(feature = "app")]
//! AP-09 verification tests for APCore Kit 0.3.0 Rust breaking refactor (§3.2).

use std::sync::Arc;

use apcore::{Context, Module, ModuleError, OutcomeObserver};
use apcore_kit::app::AppBuilder;
use apcore_kit::config::Config;
use apcore_kit::ops::{
    ContextLogger, LoggingObserver, MetricsCollector, MetricsObserver, UsageCollector,
    UsageObserver,
};
use async_trait::async_trait;
use serde_json::{json, Value};

#[derive(Debug)]
struct PingModule;

#[async_trait]
impl Module for PingModule {
    fn description(&self) -> &str {
        "ping"
    }

    fn input_schema(&self) -> Value {
        json!({"type": "object"})
    }

    fn output_schema(&self) -> Value {
        json!({"type": "object"})
    }

    async fn execute(&self, _inputs: Value, _ctx: &Context<Value>) -> Result<Value, ModuleError> {
        Ok(json!({"pong": true}))
    }
}

#[test]
fn ap09_kit_modules_do_not_export_retired_middleware_symbols() {
    let ops_mod = include_str!("../src/ops/mod.rs");
    for sym in [
        "MetricsMiddleware",
        "ObsLoggingMiddleware",
        "UsageMiddleware",
        "platform_notify",
    ] {
        assert!(!ops_mod.contains(sym), "ops/mod.rs still mentions {sym}");
    }

    let runtime_mod = include_str!("../src/runtime/mod.rs");
    for sym in [
        "CircuitBreakerMiddleware",
        "RetryMiddleware",
        "LoggingMiddleware",
        "builtin_middleware_factories",
        "RuntimeMiddlewareFactory",
        "CTX_CIRCUIT_STATE",
        "RETRY_COUNT_BASE",
        "CircuitBreakerBuilder",
        "CircuitBreakerConfig",
        "CircuitBreakerOptions",
    ] {
        assert!(
            !runtime_mod.contains(sym),
            "runtime/mod.rs still mentions {sym}"
        );
    }

    let config_mod = include_str!("../src/config/mod.rs");
    for sym in [
        "MiddlewareFactoryRegistry",
        "MiddlewareChainConfig",
        "compile_pipeline_config",
        "build_strategy_from_config",
    ] {
        assert!(
            !config_mod.contains(sym),
            "config/mod.rs still mentions {sym}"
        );
    }

    let app_mod = include_str!("../src/app/mod.rs");
    for sym in [
        "register_builtin_middleware_factories",
        "with_middleware_factory_registry",
        "with_middleware_config",
    ] {
        assert!(!app_mod.contains(sym), "app/mod.rs still mentions {sym}");
    }
}

#[test]
fn ap09_retired_config_keys_fail_with_config_invalid() {
    for (key, value) in [
        (
            "mcp.pipeline",
            json!({"mcp": {"pipeline": {"strategy": "standard"}}}),
        ),
        (
            "mcp.middleware",
            json!({"mcp": {"middleware": [{"type": "retry"}]}}),
        ),
        ("pipeline", json!({"pipeline": {"strategy": "minimal"}})),
        ("middleware", json!({"middleware": [{"type": "retry"}]})),
    ] {
        let cfg = Arc::new(Config::from_value(value));
        let err = AppBuilder::new()
            .with_config(cfg)
            .with_sys_modules(false)
            .build()
            .unwrap_err();
        assert_eq!(err.wire_code(), "CONFIG_INVALID");
        assert!(
            err.message.contains(key),
            "expected error message to name '{key}', got: {}",
            err.message
        );
    }
}

#[test]
fn ap09_explicit_empty_or_null_retired_keys_fail_with_config_invalid() {
    for value in [
        json!({"mcp": {"middleware": []}}),
        json!({"mcp": {"middleware": null}}),
        json!({"middleware": []}),
        json!({"pipeline": null}),
    ] {
        let cfg = Arc::new(Config::from_value(value));
        let err = AppBuilder::new()
            .with_config(cfg)
            .with_sys_modules(false)
            .build()
            .unwrap_err();
        assert_eq!(err.wire_code(), "CONFIG_INVALID");
    }
}

#[test]
fn ap09_undeclared_retired_keys_do_not_block_startup() {
    // The MCP namespace still publishes `middleware: []` for lookup purposes;
    // only a key the host declared is retired.
    let cfg = Arc::new(Config::from_value(json!({"mcp": {"port": 8000}})));
    AppBuilder::new()
        .with_config(cfg)
        .with_sys_modules(false)
        .build()
        .expect("undeclared retired keys must not block startup");
}

#[tokio::test]
async fn ap09_kit_observers_receive_step11_snapshots_and_record_metrics_usage_logs() {
    let app = AppBuilder::local()
        .with_metrics(true)
        .with_usage(true)
        .build()
        .expect("build local app");

    let logger = ContextLogger::default();
    let log_obs: Arc<dyn OutcomeObserver> = Arc::new(LoggingObserver::new(logger));
    app.executor.add_outcome_observer(log_obs);

    let extra_metrics = Arc::new(MetricsCollector::new());
    let extra_usage = UsageCollector::new();
    let m_obs: Arc<dyn OutcomeObserver> =
        Arc::new(MetricsObserver::new(Arc::clone(&extra_metrics)));
    let u_obs: Arc<dyn OutcomeObserver> = Arc::new(UsageObserver::new(extra_usage.clone()));
    app.executor.add_outcome_observer(m_obs);
    app.executor.add_outcome_observer(u_obs);

    let desc = apcore::registry::ModuleDescriptor {
        module_id: "kit.ping".to_string(),
        name: Some("kit.ping".to_string()),
        description: "ping".to_string(),
        documentation: None,
        input_schema: json!({"type": "object"}),
        output_schema: json!({"type": "object"}),
        version: "1.0.0".to_string(),
        tags: Vec::new(),
        annotations: None,
        examples: Vec::new(),
        metadata: std::collections::HashMap::new(),
        display: None,
        sunset_date: None,
        dependencies: Vec::new(),
        enabled: true,
    };
    app.registry
        .register("kit.ping", Box::new(PingModule), desc)
        .unwrap();

    let out = app
        .executor
        .call("kit.ping", json!({}), None, None)
        .await
        .unwrap();
    assert_eq!(out, json!({"pong": true}));

    let prom = extra_metrics.export_prometheus();
    assert!(
        prom.contains("kit.ping"),
        "metrics should record kit.ping: {prom}"
    );

    let stats = extra_usage
        .get_module_summary("kit.ping")
        .expect("usage summary for kit.ping");
    assert_eq!(stats.call_count, 1);
    assert_eq!(stats.error_count, 0);
}

#[test]
fn kit_layer_dag_has_no_forbidden_static_imports() {
    use std::path::PathBuf;

    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
    let rules: &[(&str, &[&str])] = &[
        (
            "config",
            &[
                "runtime", "ops", "toolkit", "packs", "app", "mcp", "a2a", "cli",
            ],
        ),
        (
            "runtime",
            &[
                "config", "ops", "toolkit", "packs", "app", "mcp", "a2a", "cli",
            ],
        ),
        ("ops", &["toolkit", "packs", "app", "mcp", "a2a", "cli"]),
        (
            "toolkit",
            &["runtime", "ops", "packs", "app", "mcp", "a2a", "cli"],
        ),
        (
            "packs",
            &["config", "runtime", "ops", "app", "mcp", "a2a", "cli"],
        ),
        ("app", &["packs", "mcp", "a2a", "cli"]),
        ("mcp", &["a2a", "cli", "packs", "app"]),
        ("a2a", &["mcp", "cli", "packs", "app"]),
        ("cli", &["mcp", "a2a", "packs", "app"]),
    ];
    fn visit(dir: &PathBuf, files: &mut Vec<PathBuf>) {
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    visit(&path, files);
                } else if path.extension().is_some_and(|ext| ext == "rs") {
                    files.push(path);
                }
            }
        }
    }
    for (layer, forbidden) in rules {
        let dir = root.join(layer);
        if !dir.exists() {
            continue;
        }
        let mut files = Vec::new();
        visit(&dir, &mut files);
        for file in files {
            let text = std::fs::read_to_string(&file).unwrap();
            for (line_no, line) in text.lines().enumerate() {
                for module in *forbidden {
                    let needle = format!("crate::{module}");
                    assert!(
                        !line.contains(&needle),
                        "{}:{} layer '{layer}' must not reference '{needle}': {}",
                        file.display(),
                        line_no + 1,
                        line.trim()
                    );
                }
            }
        }
    }
}

#[test]
fn cargo_feature_graph_respects_layer_dag_and_install_isolation() {
    let manifest = include_str!("../Cargo.toml");
    fn feature_block(manifest: &str, name: &str) -> String {
        let needle = format!("{name} = ");
        let start = manifest
            .find(&format!("\n{needle}"))
            .map(|pos| pos + 1)
            .unwrap_or_else(|| panic!("feature '{name}' missing"));
        let rest = &manifest[start + needle.len()..];
        if rest.starts_with('[') {
            let mut depth = 0usize;
            for (idx, ch) in rest.char_indices() {
                match ch {
                    '[' => depth += 1,
                    ']' => {
                        depth -= 1;
                        if depth == 0 {
                            return rest[..=idx].to_string();
                        }
                    }
                    _ => {}
                }
            }
            panic!("unterminated feature block '{name}'");
        }
        rest.lines().next().unwrap_or_default().to_string()
    }
    fn feature_refs(block: &str) -> Vec<String> {
        let mut refs = Vec::new();
        let mut rest = block;
        while let Some(start) = rest.find('"') {
            let after = &rest[start + 1..];
            let Some(end) = after.find('"') else { break };
            let token = &after[..end];
            let token = token
                .strip_prefix("dep:")
                .unwrap_or(token)
                .split('/')
                .next()
                .unwrap_or(token);
            refs.push(token.to_string());
            rest = &after[end + 1..];
        }
        refs
    }
    assert_eq!(feature_block(manifest, "default").trim(), "[]");
    assert!(!manifest.lines().any(|line| line.starts_with("packs =")));
    assert!(!feature_refs(&feature_block(manifest, "all"))
        .iter()
        .any(|feature| feature == "packs"));
    let rules: &[(&str, &[&str])] = &[
        (
            "config",
            &[
                "runtime", "ops", "toolkit", "packs", "app", "mcp", "a2a", "cli",
            ],
        ),
        (
            "runtime",
            &[
                "config", "ops", "toolkit", "packs", "app", "mcp", "a2a", "cli",
            ],
        ),
        ("ops", &["toolkit", "packs", "app", "mcp", "a2a", "cli"]),
        (
            "toolkit",
            &["runtime", "ops", "packs", "app", "mcp", "a2a", "cli"],
        ),
        ("app", &["packs", "mcp", "a2a", "cli"]),
        (
            "mcp",
            &[
                "config", "runtime", "ops", "toolkit", "a2a", "cli", "packs", "app",
            ],
        ),
        ("mcp-host", &["a2a", "cli", "packs", "app"]),
        (
            "a2a",
            &[
                "config", "runtime", "ops", "toolkit", "mcp", "cli", "packs", "app",
            ],
        ),
        ("a2a-host", &["mcp", "cli", "packs", "app"]),
        (
            "cli",
            &[
                "config", "runtime", "ops", "toolkit", "mcp", "a2a", "packs", "app",
            ],
        ),
        ("cli-host", &["mcp", "a2a", "packs", "app"]),
    ];
    for (feature, forbidden) in rules {
        let refs = feature_refs(&feature_block(manifest, feature));
        for forbidden_dep in *forbidden {
            assert!(
                !refs.iter().any(|reference| reference == forbidden_dep),
                "Cargo feature '{feature}' must not enable '{forbidden_dep}' (refs: {refs:?})"
            );
        }
    }
    // Authoring/YAML dependencies stay optional behind config/toolkit features.
    for dep in ["serde_yaml_ng", "syn", "ureq", "walkdir"] {
        let line = manifest
            .lines()
            .find(|line| line.trim_start().starts_with(&format!("{dep} =")))
            .unwrap_or_else(|| panic!("dependency '{dep}' missing"));
        assert!(
            line.contains("optional = true"),
            "dependency '{dep}' must be optional: {line}"
        );
    }
    assert!(
        !manifest.contains("notify-types"),
        "notify-types pin must be removed"
    );
    // The OpenAI converter feature is independent of the transport-only mcp feature.
    let openai_refs = feature_refs(&feature_block(manifest, "mcp-openai"));
    assert!(openai_refs.iter().any(|reference| reference == "mcp"));
    assert!(openai_refs.iter().any(|reference| reference == "toolkit"));
    assert!(!openai_refs.iter().any(|reference| reference == "mcp-host"));
}

#[test]
fn core_reexport_preserves_runtime_type_identity() {
    use std::any::TypeId;

    fn assert_same_type<T: 'static, U: 'static>() {
        assert_eq!(TypeId::of::<T>(), TypeId::of::<U>());
    }
    assert_same_type::<apcore_kit::core::Executor, apcore::Executor>();
    assert_same_type::<apcore_kit::core::Registry, apcore::Registry>();
    assert_same_type::<apcore_kit::core::ModuleError, apcore::ModuleError>();
    assert_same_type::<apcore_kit::core::ErrorCode, apcore::ErrorCode>();
    assert_same_type::<
        apcore_kit::core::Context<serde_json::Value>,
        apcore::Context<serde_json::Value>,
    >();
    assert_same_type::<apcore_kit::core::StrategyInfo, apcore::StrategyInfo>();

    let registry = apcore_kit::core::Registry::new();
    let executor = apcore_kit::core::Executor::new_default(registry);
    let _: &apcore::Executor = &executor;
    assert_eq!(
        apcore_kit::core::ErrorCode::official("CONFIG_INVALID"),
        apcore::ErrorCode::official("CONFIG_INVALID")
    );
}

#[test]
fn toolkit_official_layer_error_codes_are_registered_and_reserved() {
    use apcore::errors::ErrorCodeRegistry;
    use apcore_kit::toolkit::{register_toolkit_error_codes, TOOLKIT_ERROR_CODES};
    use std::collections::HashSet;

    let app = AppBuilder::new()
        .build()
        .expect("app registers toolkit codes");
    let all = app.error_code_registry.all_codes();
    for code in TOOLKIT_ERROR_CODES {
        assert!(
            all.contains(*code),
            "app registry missing toolkit code {code}"
        );
    }

    let (mut registry, authority) = ErrorCodeRegistry::with_authority();
    register_toolkit_error_codes(&mut registry, &authority.issue("toolkit").unwrap())
        .expect("toolkit layer registration");
    let rogue: HashSet<String> = ["BINDING_ROGUE".to_string()].into_iter().collect();
    assert!(
        registry.register("mod.rogue", &rogue).is_err(),
        "untrusted modules must not claim reserved BINDING_* codes"
    );
}
