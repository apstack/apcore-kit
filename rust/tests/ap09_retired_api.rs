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
use serde_json::{Value, json};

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
