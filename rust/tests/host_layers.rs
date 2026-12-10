//! Conformance & unit tests for `apcore_kit::{config, runtime, ops}` host layers.
#![allow(clippy::result_large_err)]

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{json, Map, Value};

use apcore::authorizer::{
    AuthorizationPhase, AuthorizationRequest, Authorizer, DecisionVerdict, DenyAllAuthorizer,
    VisibilityHint,
};
use apcore::cancel::{CancelReason, CancelToken};
use apcore::clock::FakeClock;
use apcore::context::{Context, Identity};
use apcore::errors::{ErrorCode, ErrorCodeRegistry, ModuleError};
use apcore::middleware::{Middleware, OnErrorOutcome};
use apcore::module::{Module, ModuleAnnotations};
use apcore::perception::UsageCollector;
use apcore::registry::{ModuleDescriptor, Registry};

use apcore_kit::app::AppBuilder;
use apcore_kit::config::{
    build_strategy_from_config, compile_pipeline_config, register_config_error_codes,
    ACLAuthorizer, ACLEffect, ACLRule, Config, MiddlewareFactoryRegistry, PipelineCompileOptions,
    ACL, CONFIG_ERROR_CODES,
};
use apcore_kit::ops::{
    is_module_disabled, register_ops_error_codes, register_sys_modules, render_prometheus_metrics,
    AuditStore, ContextLogger, InMemoryAuditStore, ManifestFullModule, ManifestModule,
    ManifestSearchModule, MetricsCollector, NoopUsageExporter, OpsReloadHandler,
    PeriodicUsageExporter, RedactionConfig, RegisterSysModulesOptions, ReloadModule,
    ToggleFeatureModule, ToggleState, UpdateConfigModule, UsageExporter, OPS_ERROR_CODES,
};
use apcore_kit::runtime::{
    attach_registry_observer, builtin_middleware_factories, register_runtime_error_codes,
    ApCoreEvent, AsyncTaskManager, CircuitBreakerMiddleware, CircuitBreakerOptions,
    CircuitBreakerState, EventEmitter, EventRetryConfig, EventSubscriber, ManagedReloader,
    ModuleReloader, ReloadOutcome, ReloadTimeoutPolicy, RetryConfig, RetryMiddleware, TaskExecutor,
    TaskStatus, CTX_CIRCUIT_STATE, RUNTIME_ERROR_CODES,
};

fn wire_code(code: &apcore::errors::ErrorCode) -> String {
    serde_json::to_value(code)
        .ok()
        .and_then(|v| v.as_str().map(ToString::to_string))
        .unwrap_or_else(|| format!("{code:?}"))
}

fn conformance_dir(layer: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("repo root")
        .join("conformance")
        .join(layer)
}

#[derive(Debug)]
struct SimpleModule {
    value: String,
    in_schema: Value,
}

impl SimpleModule {
    fn new(v: &str) -> Self {
        Self {
            value: v.to_string(),
            in_schema: json!({ "type": "object", "properties": {} }),
        }
    }
    fn with_schema(v: &str, in_schema: Value) -> Self {
        Self {
            value: v.to_string(),
            in_schema,
        }
    }
}

#[async_trait]
impl Module for SimpleModule {
    fn input_schema(&self) -> Value {
        self.in_schema.clone()
    }
    fn output_schema(&self) -> Value {
        json!({ "type": "object", "properties": { "v": { "type": "string" } } })
    }
    fn description(&self) -> &str {
        &self.value
    }
    async fn execute(&self, _inputs: Value, _ctx: &Context<Value>) -> Result<Value, ModuleError> {
        Ok(json!({ "v": self.value }))
    }
}

fn make_descriptor(module_id: &str, desc: &str) -> ModuleDescriptor {
    ModuleDescriptor {
        module_id: module_id.to_string(),
        name: Some(module_id.to_string()),
        description: desc.to_string(),
        documentation: None,
        input_schema: json!({ "type": "object", "properties": {} }),
        output_schema: json!({ "type": "object", "properties": {} }),
        version: "1.0.0".to_string(),
        tags: Vec::new(),
        annotations: None,
        examples: Vec::new(),
        metadata: HashMap::new(),
        display: None,
        sunset_date: None,
        dependencies: Vec::new(),
        enabled: true,
    }
}

fn register_simple(registry: &Registry, id: &str, val: &str) {
    registry
        .register(
            id,
            Box::new(SimpleModule::new(val)),
            make_descriptor(id, val),
        )
        .expect("register");
}

#[test]
fn official_layer_error_codes_fixture() {
    let raw =
        std::fs::read_to_string(conformance_dir("config").join("official_layer_error_codes.json"))
            .expect("read fixture");
    let fixture: Value = serde_json::from_str(&raw).expect("parse fixture");

    let (mut reg, auth) = ErrorCodeRegistry::with_authority();
    let cfg_tok = auth.issue("config").expect("issue config");
    let run_tok = auth.issue("runtime").expect("issue runtime");
    let ops_tok = auth.issue("ops").expect("issue ops");

    register_config_error_codes(&mut reg, &cfg_tok).expect("register config");
    register_runtime_error_codes(&mut reg, &run_tok).expect("register runtime");
    register_ops_error_codes(&mut reg, &ops_tok).expect("register ops");

    let all = reg.all_codes();
    for case in fixture["cases"].as_array().expect("cases") {
        let layer_id = case["layer_id"].as_str().expect("layer_id");
        let expected: Vec<&str> = case["expected_codes"]
            .as_array()
            .expect("expected_codes")
            .iter()
            .filter_map(Value::as_str)
            .collect();
        for code in expected {
            assert!(all.contains(code), "missing {code} for layer {layer_id}");
            match layer_id {
                "config" => assert!(CONFIG_ERROR_CODES.contains(&code)),
                "runtime" => assert!(RUNTIME_ERROR_CODES.contains(&code)),
                "ops" => assert!(OPS_ERROR_CODES.contains(&code)),
                _ => {}
            }
        }
    }

    // Untrusted module still cannot claim reserved prefixes
    let rogue: HashSet<String> = ["CONFIG_CUSTOM_ROGUE".to_string()].into_iter().collect();
    assert!(reg.register("mod.rogue", &rogue).is_err());
}

#[test]
fn mcp_pipeline_convergence_fixture() {
    let raw =
        std::fs::read_to_string(conformance_dir("config").join("mcp_pipeline_convergence.json"))
            .expect("read fixture");
    let fixture: Value = serde_json::from_str(&raw).expect("parse fixture");

    for case in fixture["cases"].as_array().expect("cases") {
        let inp = &case["input"];
        let expected = &case["expected"];
        let opts = PipelineCompileOptions {
            governed: inp["governed"].as_bool().expect("governed"),
            prebuilt_executor_present: inp["prebuilt_executor_present"]
                .as_bool()
                .expect("prebuilt"),
        };
        let res = compile_pipeline_config(Some(&inp["pipeline_config"]), opts);
        if expected["ok"].as_bool().expect("ok") {
            let compiled = res.unwrap_or_else(|e| panic!("case {} failed: {e}", case["id"]));
            if let Some(wc) = expected.get("warnings_count").and_then(Value::as_u64) {
                assert_eq!(compiled.warnings.len() as u64, wc);
            }
            if let Some(pp) = expected.get("prebuilt_precedence").and_then(Value::as_bool) {
                assert_eq!(compiled.prebuilt_precedence, pp);
            }
            if let Some(sn) = expected.get("strategy_name").and_then(Value::as_str) {
                assert_eq!(compiled.strategy.name(), sn);
            }
        } else {
            let err = res.expect_err("expected error");
            assert_eq!(
                wire_code(&err.code),
                expected["error_code"].as_str().expect("error_code")
            );
        }
    }

    let strat = build_strategy_from_config(Some(&json!({ "strategy": "standard" })), true)
        .expect("build standard");
    assert_eq!(strat.name(), "standard");
}

#[tokio::test]
async fn acl_authorizer_two_phase_and_decoupled_middleware_registry() {
    let acl = ACL::new(
        vec![
            ACLRule {
                callers: vec!["role:analyst".into()],
                targets: vec!["math.*".into()],
                effect: ACLEffect::Allow,
                conditions: Some(json!({
                    "roles": ["analyst"],
                    "arguments": { "allowed_keys": ["x"] }
                })),
                approval: None,
                approval_required: false,
                description: None,
            },
            ACLRule {
                callers: vec!["role:admin".into()],
                targets: vec!["admin.*".into()],
                effect: ACLEffect::Allow,
                conditions: None,
                approval: None,
                approval_required: false,
                description: None,
            },
        ],
        ACLEffect::Deny,
    )
    .expect("acl");
    let authorizer = ACLAuthorizer::new(acl);

    let mut analyst_ctx = Context::anonymous();
    analyst_ctx.caller_id = Some("role:analyst".into());
    analyst_ctx.identity = Some(Identity::new(
        "alice".to_string(),
        "user".to_string(),
        vec!["analyst".into()],
        HashMap::new(),
    ));
    let mut guest_ctx = Context::anonymous();
    guest_ctx.caller_id = Some("role:guest".into());

    let pre = authorizer
        .authorize(&AuthorizationRequest {
            module_id: "math.add".into(),
            module_version: "1.0.0".into(),
            annotations: ModuleAnnotations::default(),
            context: analyst_ctx.clone(),
            phase: AuthorizationPhase::PreExecute,
            inputs: None,
            canonical_args_digest: None,
            caller_id: Some("role:analyst".into()),
        })
        .await
        .expect("pre");
    assert_eq!(pre.verdict, DecisionVerdict::AllowConditional);

    let post_ok = authorizer
        .authorize(&AuthorizationRequest {
            module_id: "math.add".into(),
            module_version: "1.0.0".into(),
            annotations: ModuleAnnotations::default(),
            context: analyst_ctx.clone(),
            phase: AuthorizationPhase::PostValidation,
            inputs: Some(json!({ "x": 10 })),
            canonical_args_digest: None,
            caller_id: Some("role:analyst".into()),
        })
        .await
        .expect("post_ok");
    assert_eq!(post_ok.verdict, DecisionVerdict::Allow);

    let post_deny = authorizer
        .authorize(&AuthorizationRequest {
            module_id: "math.add".into(),
            module_version: "1.0.0".into(),
            annotations: ModuleAnnotations::default(),
            context: analyst_ctx.clone(),
            phase: AuthorizationPhase::PostValidation,
            inputs: Some(json!({ "forbidden": true })),
            canonical_args_digest: None,
            caller_id: Some("role:analyst".into()),
        })
        .await
        .expect("post_deny");
    assert_eq!(post_deny.verdict, DecisionVerdict::Deny);

    let desc = make_descriptor("math.add", "Add");
    let vis_a = authorizer
        .check_visibility("math.add", &desc, &analyst_ctx)
        .expect("vis_a");
    assert!(vis_a.visible);
    assert_eq!(vis_a.access_hint, VisibilityHint::Conditional);

    let vis_g = authorizer
        .check_visibility("admin.purge", &desc, &guest_ctx)
        .expect("vis_g");
    assert!(!vis_g.visible);
    assert_eq!(vis_g.access_hint, VisibilityHint::Denied);

    // Register runtime factories into config::MiddlewareFactoryRegistry (host-level composition)
    let mut mw_reg = MiddlewareFactoryRegistry::new();
    mw_reg
        .register_many(builtin_middleware_factories())
        .expect("register factories");
    assert_eq!(
        mw_reg.list_types(),
        vec!["circuit_breaker", "logging", "retry"]
    );
    let chain = mw_reg
        .build_chain(&[json!({ "type": "circuit_breaker", "min_samples": 3 })])
        .expect("build chain");
    assert_eq!(chain.len(), 1);
    assert!(mw_reg.build(&json!({ "type": "unknown" })).is_err());

    let cfg = Config::from_value(json!({ "version": "2.1.0", "project": { "name": "demo" } }));
    assert_eq!(cfg.get("project.name"), Some(&json!("demo")));
    assert_eq!(cfg.get("executor.default_timeout"), Some(&json!(30_000)));
}

#[tokio::test]
async fn managed_reloader_conformance_fixture() {
    let raw = std::fs::read_to_string(conformance_dir("runtime").join("managed_reloader.json"))
        .expect("read fixture");
    let fixture: Value = serde_json::from_str(&raw).expect("parse fixture");

    for case in fixture["cases"].as_array().expect("cases") {
        let scenario = case["scenario"].as_str().expect("scenario");
        let expected = &case["expected"];
        let registry = Arc::new(Registry::new());
        register_simple(&registry, "demo.mod", "v1");
        let initial = registry
            .current_generation_handle("demo.mod", None)
            .expect("handle");

        match scenario {
            "idle_replace" => {
                let reloader = ManagedReloader::new(
                    Arc::clone(&registry),
                    Arc::new(|_, _| Ok(Arc::new(SimpleModule::new("v2")))),
                );
                let res = reloader
                    .reload("demo.mod", None, None)
                    .await
                    .expect("reload");
                assert_eq!(res.outcome.as_str(), expected["outcome"].as_str().unwrap());
                assert_eq!(res.new_generation, initial.generation + 1);
                assert_eq!(
                    registry.get("demo.mod").unwrap().unwrap().description(),
                    "v2"
                );
            }
            "candidate_load_error" => {
                let reloader = ManagedReloader::new(
                    Arc::clone(&registry),
                    Arc::new(|_, _| Err(ModuleError::new(ErrorCode::ModuleExecuteError, "boom"))),
                );
                let res = reloader
                    .reload("demo.mod", None, None)
                    .await
                    .expect("reload");
                assert_eq!(res.outcome, ReloadOutcome::Aborted);
                assert_eq!(
                    registry
                        .current_generation_handle("demo.mod", None)
                        .unwrap()
                        .generation,
                    initial.generation
                );
                assert!(registry.admissions_open(&initial));
                assert_eq!(
                    registry.get("demo.mod").unwrap().unwrap().description(),
                    "v1"
                );
            }
            "candidate_invalid_schema" => {
                let reloader = ManagedReloader::new(
                    Arc::clone(&registry),
                    Arc::new(|_, _| {
                        Ok(Arc::new(SimpleModule::with_schema(
                            "v2-bad",
                            json!("not-an-object"),
                        )))
                    }),
                );
                let res = reloader
                    .reload("demo.mod", None, None)
                    .await
                    .expect("reload");
                assert_eq!(res.outcome, ReloadOutcome::Aborted);
                assert_eq!(
                    registry
                        .current_generation_handle("demo.mod", None)
                        .unwrap()
                        .generation,
                    initial.generation
                );
                assert!(registry.admissions_open(&initial));
                assert_eq!(
                    registry.get("demo.mod").unwrap().unwrap().description(),
                    "v1"
                );
            }
            "timeout_abort" => {
                let clock = Arc::new(FakeClock::new(0, None));
                let aborted = Arc::new(Mutex::new(Vec::<usize>::new()));
                let aborted_cb = Arc::clone(&aborted);
                let token = CancelToken::new();
                let reloader = ManagedReloader::new(
                    Arc::clone(&registry),
                    Arc::new(|_, _| Ok(Arc::new(SimpleModule::new("v2")))),
                )
                .with_drain_timeout_ms(100)
                .with_timeout_policy(ReloadTimeoutPolicy::Abort)
                .with_on_drain_aborted(Arc::new(move |_, n| {
                    aborted_cb.lock().unwrap().push(n);
                }))
                .with_clock(Arc::clone(&clock) as Arc<dyn apcore::clock::Clock>);

                let lease = registry
                    .acquire_generation_lease(&initial, Some(token.clone()))
                    .expect("lease");
                let r_task =
                    tokio::spawn(async move { reloader.reload("demo.mod", None, None).await });
                tokio::time::sleep(Duration::from_millis(15)).await;
                clock.advance(150);
                let res = r_task.await.unwrap().expect("reload");
                drop(lease);

                assert_eq!(res.outcome, ReloadOutcome::Aborted);
                assert_eq!(*aborted.lock().unwrap(), vec![1]);
                assert!(!token.is_cancelled());
                assert!(registry.admissions_open(&initial));
            }
            "timeout_cancel_and_drain" => {
                let clock = Arc::new(FakeClock::new(0, None));
                let token = CancelToken::new();
                let reloader = ManagedReloader::new(
                    Arc::clone(&registry),
                    Arc::new(|_, _| Ok(Arc::new(SimpleModule::new("v2")))),
                )
                .with_drain_timeout_ms(50)
                .with_timeout_policy(ReloadTimeoutPolicy::CancelAndDrain)
                .with_cancel_reason(CancelReason::HostShutdown)
                .with_post_cancel_timeout_ms(500)
                .with_clock(Arc::clone(&clock) as Arc<dyn apcore::clock::Clock>);

                let lease = registry
                    .acquire_generation_lease(&initial, Some(token.clone()))
                    .expect("lease");
                let tok_worker = token.clone();
                let worker = tokio::spawn(async move {
                    while !tok_worker.is_cancelled() {
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                    drop(lease);
                });
                let r_task =
                    tokio::spawn(async move { reloader.reload("demo.mod", None, None).await });
                tokio::time::sleep(Duration::from_millis(15)).await;
                clock.advance(100);
                let res = r_task.await.unwrap().expect("reload");
                worker.await.unwrap();

                assert_eq!(res.outcome, ReloadOutcome::Reloaded);
                assert!(token.is_cancelled());
                assert_eq!(token.reason(), Some(CancelReason::HostShutdown));
                assert_eq!(res.new_generation, initial.generation + 1);
                assert_eq!(
                    registry.get("demo.mod").unwrap().unwrap().description(),
                    "v2"
                );
            }
            other => panic!("unexpected scenario {other}"),
        }
    }
}

#[derive(Debug)]
struct CaptureSub {
    pattern: String,
    fail: bool,
    events: Arc<Mutex<Vec<ApCoreEvent>>>,
}

#[async_trait]
impl EventSubscriber for CaptureSub {
    fn event_pattern(&self) -> &str {
        &self.pattern
    }
    fn retry_config(&self) -> EventRetryConfig {
        EventRetryConfig {
            max_attempts: 2,
            initial_backoff_ms: 1,
            max_backoff_ms: 2,
            backoff_multiplier: 1.0,
        }
    }
    async fn on_event(&self, event: &ApCoreEvent) -> Result<(), String> {
        if self.fail {
            return Err("boom".into());
        }
        self.events.lock().unwrap().push(event.clone());
        Ok(())
    }
}

#[derive(Debug)]
struct EchoExecutor;

#[async_trait]
impl TaskExecutor for EchoExecutor {
    async fn call_async(
        &self,
        module_id: &str,
        inputs: Value,
        _ctx: &Context<Value>,
    ) -> Result<Value, ModuleError> {
        Ok(json!({ "module_id": module_id, "echo": inputs }))
    }
}

#[tokio::test]
async fn runtime_resilience_events_observer_and_async_task() {
    let clock = Arc::new(FakeClock::new(1_000, None));
    let cb = CircuitBreakerMiddleware::new(CircuitBreakerOptions {
        open_threshold: 0.5,
        recovery_window_ms: 500,
        window_size: 4,
        min_samples: 2,
        priority: 100,
        emitter: None,
        clock: Some(Arc::clone(&clock) as Arc<dyn apcore::clock::Clock>),
    });
    let mut ctx = Context::anonymous();
    ctx.caller_id = Some("svc-a".into());
    cb.before("m.op", json!({}), &ctx).await.expect("b1");
    cb.on_error(
        "m.op",
        json!({}),
        &ModuleError::new(ErrorCode::ModuleExecuteError, "e1"),
        &ctx,
    )
    .await
    .expect("e1");
    cb.before("m.op", json!({}), &ctx).await.expect("b2");
    cb.on_error(
        "m.op",
        json!({}),
        &ModuleError::new(ErrorCode::ModuleExecuteError, "e2"),
        &ctx,
    )
    .await
    .expect("e2");
    assert_eq!(
        cb.get_state("m.op", Some("svc-a")),
        CircuitBreakerState::Open
    );
    assert!(cb.before("m.op", json!({}), &ctx).await.is_err());
    assert_eq!(
        ctx.data.read().get(CTX_CIRCUIT_STATE).cloned(),
        Some(json!("OPEN"))
    );

    clock.advance(600);
    assert_eq!(
        cb.get_state("m.op", Some("svc-a")),
        CircuitBreakerState::HalfOpen
    );

    // RetryMiddleware NEVER retries executed or unknown states
    let retry = RetryMiddleware::new(
        RetryConfig {
            max_retries: 2,
            strategy: "fixed".into(),
            base_delay_ms: 0,
            max_delay_ms: 0,
            jitter: false,
        },
        100,
    );
    let mut exec_details = HashMap::new();
    exec_details.insert("execution_state".into(), json!("executed"));
    let mut exec_err =
        ModuleError::new(ErrorCode::ModuleExecuteError, "post commit").with_details(exec_details);
    exec_err.retryable = Some(true);
    assert!(retry
        .on_error_outcome("m.op", json!({}), &exec_err, &Context::anonymous())
        .await
        .unwrap()
        .is_none());

    let mut unk_details = HashMap::new();
    unk_details.insert("execution_state".into(), json!("unknown"));
    let mut unk_err =
        ModuleError::new(ErrorCode::ModuleExecuteError, "timeout").with_details(unk_details);
    unk_err.retryable = Some(true);
    assert!(retry
        .on_error_outcome("m.op", json!({}), &unk_err, &Context::anonymous())
        .await
        .unwrap()
        .is_none());

    let mut ok_details = HashMap::new();
    ok_details.insert("execution_state".into(), json!("not_executed"));
    let mut ok_err =
        ModuleError::new(ErrorCode::ModuleExecuteError, "transient").with_details(ok_details);
    ok_err.retryable = Some(true);
    assert!(matches!(
        retry
            .on_error_outcome("m.op", json!({}), &ok_err, &Context::anonymous())
            .await
            .unwrap(),
        Some(OnErrorOutcome::Retry(_))
    ));

    // EventEmitter + DLQ + Core Observer bridge
    let emitter = EventEmitter::new();
    let good_events = Arc::new(Mutex::new(Vec::new()));
    let dlq_events = Arc::new(Mutex::new(Vec::new()));
    emitter.subscribe(Arc::new(CaptureSub {
        pattern: "apcore.registry.*".into(),
        fail: false,
        events: Arc::clone(&good_events),
    }));
    emitter.subscribe(Arc::new(CaptureSub {
        pattern: "apcore.registry.*".into(),
        fail: true,
        events: Arc::new(Mutex::new(Vec::new())),
    }));
    emitter.subscribe(Arc::new(CaptureSub {
        pattern: "apcore.event.delivery_failed".into(),
        fail: false,
        events: Arc::clone(&dlq_events),
    }));

    let registry = Registry::new();
    let obs_id = attach_registry_observer(&registry, emitter.clone());
    register_simple(&registry, "demo.evt", "v1");
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(registry.remove_observer(obs_id));

    assert!(good_events
        .lock()
        .unwrap()
        .iter()
        .any(|e| e.event_type == "apcore.registry.module_registered"
            && e.module_id.as_deref() == Some("demo.evt")));
    assert!(!dlq_events.lock().unwrap().is_empty());

    // AsyncTaskManager
    let mgr = AsyncTaskManager::new(Arc::new(EchoExecutor), 4);
    let tid = mgr
        .submit("demo.echo", json!({ "k": "v" }), None)
        .expect("submit");
    for _ in 0..50 {
        if mgr
            .get_status(&tid)
            .is_some_and(|i| i.status == TaskStatus::Completed)
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let info = mgr.get_status(&tid).expect("status");
    assert_eq!(info.status, TaskStatus::Completed);
    assert_eq!(
        info.result,
        Some(json!({ "module_id": "demo.echo", "echo": { "k": "v" } }))
    );
}

#[derive(Debug)]
struct OkReloadHandler;

#[async_trait]
impl OpsReloadHandler for OkReloadHandler {
    async fn reload(&self, _module_id: &str, _timeout_ms: Option<i64>) -> Result<(), String> {
        Ok(())
    }
}

#[derive(Debug)]
struct CaptureUsageExporter {
    exported: Arc<Mutex<Vec<Value>>>,
    shutdowns: Arc<Mutex<usize>>,
}

impl UsageExporter for CaptureUsageExporter {
    fn export(&self, summary: Value) {
        self.exported.lock().unwrap().push(summary);
    }
    fn shutdown(&self) {
        *self.shutdowns.lock().unwrap() += 1;
    }
}

#[tokio::test]
async fn ops_conformance_fixtures_and_sys_modules() {
    // 1. in_memory_update_config.json
    let uc_raw =
        std::fs::read_to_string(conformance_dir("ops").join("in_memory_update_config.json"))
            .expect("read");
    let uc_fix: Value = serde_json::from_str(&uc_raw).expect("parse");
    let mut initial = HashMap::new();
    initial.insert("executor.default_timeout".into(), json!(30_000));
    let uc_mod = UpdateConfigModule::new(initial, None, None);
    let ctx = Context::anonymous();
    for case in uc_fix["cases"].as_array().expect("cases") {
        let expected = &case["expected"];
        let res = uc_mod.execute(case["input"].clone(), &ctx).await;
        if let Some(code) = expected.get("error_code").and_then(Value::as_str) {
            let err = res.expect_err("expected error");
            assert_eq!(wire_code(&err.code), code);
        } else {
            let out = res.expect("ok");
            assert_eq!(out["success"], expected["success"]);
            assert_eq!(out["new_value"], expected["new_value"]);
        }
    }

    // 2. toggle_state_isolation.json
    let tg_raw =
        std::fs::read_to_string(conformance_dir("ops").join("toggle_state_isolation.json"))
            .expect("read");
    let tg_fix: Value = serde_json::from_str(&tg_raw).expect("parse");
    for case in tg_fix["test_cases"].as_array().expect("cases") {
        let mut regs: HashMap<String, Arc<Registry>> = HashMap::new();
        let mut states: HashMap<String, Arc<ToggleState>> = HashMap::new();
        let mut mods: HashMap<String, ToggleFeatureModule> = HashMap::new();
        for inst in case["instances"].as_array().expect("instances") {
            let name = inst.as_str().unwrap().to_string();
            let reg = Arc::new(Registry::new());
            register_simple(&reg, "executor.math.add", "a");
            register_simple(&reg, "executor.math.sub", "s");
            let st = Arc::new(ToggleState::new());
            let m = ToggleFeatureModule::new(Arc::clone(&reg), Arc::clone(&st), None, None);
            regs.insert(name.clone(), reg);
            states.insert(name.clone(), st);
            mods.insert(name, m);
        }
        for op in case["operations"].as_array().expect("ops") {
            let inst = op["instance"].as_str().unwrap();
            match op["action"].as_str().unwrap() {
                "disable" => {
                    mods[inst]
                        .execute(
                            json!({ "module_id": op["module_id"], "enabled": false, "reason": "t" }),
                            &ctx,
                        )
                        .await
                        .unwrap();
                }
                "enable" => {
                    mods[inst]
                        .execute(
                            json!({ "module_id": op["module_id"], "enabled": true, "reason": "t" }),
                            &ctx,
                        )
                        .await
                        .unwrap();
                }
                "reload" => {
                    let _ = regs[inst].unregister("executor.math.add");
                    register_simple(&regs[inst], "executor.math.add", "a2");
                }
                _ => {}
            }
        }
        for (inst, expected_arr) in case["expected_disabled"].as_object().unwrap() {
            let exp: HashSet<&str> = expected_arr
                .as_array()
                .unwrap()
                .iter()
                .filter_map(Value::as_str)
                .collect();
            for mid in ["executor.math.add", "executor.math.sub"] {
                assert_eq!(is_module_disabled(mid, &states[inst]), exp.contains(mid));
            }
        }
    }

    // 3. reload_path_filter.json
    let rl_raw = std::fs::read_to_string(conformance_dir("ops").join("reload_path_filter.json"))
        .expect("read");
    let rl_fix: Value = serde_json::from_str(&rl_raw).expect("parse");
    for case in rl_fix["test_cases"].as_array().expect("cases") {
        let reg = Arc::new(Registry::new());
        for mid in case["registered_modules"].as_array().unwrap() {
            register_simple(&reg, mid.as_str().unwrap(), "x");
        }
        let audit = Arc::new(InMemoryAuditStore::new());
        let mod_r = ReloadModule::new(
            Arc::clone(&reg),
            Some(Arc::new(OkReloadHandler) as Arc<dyn OpsReloadHandler>),
            Some(Arc::clone(&audit) as Arc<dyn AuditStore>),
            None,
        );
        let expected = &case["expected"];
        let res = mod_r.execute(case["input"].clone(), &ctx).await;
        if let Some(code) = expected.get("error_code").and_then(Value::as_str) {
            let err = res.expect_err("expected error");
            assert_eq!(wire_code(&err.code), code);
        } else {
            let out = res.expect("ok");
            assert_eq!(out["success"], expected["success"]);
            assert!(out.get("error").is_none());
            let actual: HashSet<String> = if case["input"].get("module_id").is_some() {
                assert_eq!(out["module_id"], case["input"]["module_id"]);
                assert!(out.get("reloaded_modules").is_none());
                [out["module_id"].as_str().unwrap().to_string()]
                    .into_iter()
                    .collect()
            } else {
                assert!(out["module_id"].is_null());
                out["reloaded_modules"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| v.as_str().unwrap().to_string())
                    .collect()
            };
            let exp: HashSet<String> = expected["reloaded_modules_set"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap().to_string())
                .collect();
            assert_eq!(actual, exp);
            if let Some(audit_set) = expected
                .get("audit_target_module_ids_set")
                .and_then(Value::as_array)
            {
                let entries = audit.query(None, None, None);
                let actual_targets: HashSet<String> =
                    entries.iter().map(|e| e.target_module_id.clone()).collect();
                let exp_targets: HashSet<String> = audit_set
                    .iter()
                    .map(|v| v.as_str().unwrap().to_string())
                    .collect();
                assert_eq!(actual_targets, exp_targets);
                let cids: HashSet<String> =
                    entries.iter().map(|e| e.correlation_id.clone()).collect();
                assert_eq!(cids.len(), 1);
                assert!(!cids.into_iter().next().unwrap().is_empty());
            }
        }
    }

    // 4. contextual_audit.json
    let ca_raw = std::fs::read_to_string(conformance_dir("ops").join("contextual_audit.json"))
        .expect("read");
    let ca_fix: Value = serde_json::from_str(&ca_raw).expect("parse");
    for case in ca_fix["test_cases"].as_array().expect("cases") {
        let reg = Arc::new(Registry::new());
        register_simple(&reg, "risky.module", "r");
        register_simple(&reg, "executor.email.send", "e");
        let captured = Arc::new(Mutex::new(Vec::<(String, Value)>::new()));
        let cap_cb = Arc::clone(&captured);
        let cb = Arc::new(move |etype: &str, _mid: Option<&str>, data: Value| {
            cap_cb.lock().unwrap().push((etype.to_string(), data));
        });

        let mut c = Context::anonymous();
        c.caller_id = case["context"]["caller_id"]
            .as_str()
            .map(ToString::to_string);
        if let Some(ident_obj) = case["context"]["identity"].as_object() {
            let id = ident_obj["id"].as_str().unwrap().to_string();
            let id_type = ident_obj["type"].as_str().unwrap().to_string();
            let roles: Vec<String> = ident_obj
                .get("roles")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(ToString::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let mut attrs = HashMap::new();
            for (k, v) in ident_obj {
                if k != "id" && k != "type" && k != "roles" {
                    attrs.insert(k.clone(), v.clone());
                }
            }
            c.identity = Some(Identity::new(id, id_type, roles, attrs));
        }

        match case["module_id"].as_str().unwrap() {
            "system.control.update_config" => {
                let mut init = HashMap::new();
                init.insert("executor.default_timeout".into(), json!(30_000));
                let m = UpdateConfigModule::new(init, None, Some(cb));
                m.execute(case["input"].clone(), &c).await.unwrap();
            }
            "system.control.toggle_feature" => {
                let m = ToggleFeatureModule::new(
                    Arc::clone(&reg),
                    Arc::new(ToggleState::new()),
                    None,
                    Some(cb),
                );
                let out = m.execute(case["input"].clone(), &c).await.unwrap();
                assert_eq!(out["success"], json!(true));
                assert!(out.get("enabled").is_some());
                assert!(out.get("previous_state").is_none());
            }
            "system.control.reload_module" => {
                let m = ReloadModule::new(
                    Arc::clone(&reg),
                    Some(Arc::new(OkReloadHandler) as Arc<dyn OpsReloadHandler>),
                    None,
                    Some(cb),
                );
                let out = m.execute(case["input"].clone(), &c).await.unwrap();
                assert_eq!(out["success"], json!(true));
                assert_eq!(out["module_id"], case["input"]["module_id"]);
                assert!(out.get("reloaded_modules").is_none());
                assert!(out.get("error").is_none());
            }
            _ => unreachable!(),
        }

        let evts = captured.lock().unwrap();
        assert_eq!(evts.len(), 1);
        let (ref etype, ref data) = evts[0];
        let expected = &case["expected"];
        assert_eq!(etype, expected["event_type"].as_str().unwrap());
        if let Some(dc) = expected.get("data_contains").and_then(Value::as_object) {
            for (k, v) in dc {
                assert_eq!(data.get(k), Some(v), "case {} key {k}", case["id"]);
            }
        }
        if let Some(forb) = expected
            .get("data_must_not_contain_keys")
            .and_then(Value::as_array)
        {
            for k in forb {
                assert!(data.get(k.as_str().unwrap()).is_none());
            }
        }
        if let Some(forb) = expected
            .get("identity_must_not_contain_keys")
            .and_then(Value::as_array)
        {
            if let Some(ident) = data.get("identity").and_then(Value::as_object) {
                for k in forb {
                    assert!(!ident.contains_key(k.as_str().unwrap()));
                }
            }
        }
    }

    // 5. prometheus_metrics.json + ContextLogger + UsageExporter + register_sys_modules
    let pm_raw = std::fs::read_to_string(conformance_dir("ops").join("prometheus_metrics.json"))
        .expect("read");
    let pm_fix: Value = serde_json::from_str(&pm_raw).expect("parse");
    let state = &pm_fix["test_cases"][0]["input"]["collector_state"];
    let collector = MetricsCollector::new();
    for _ in 0..state["apcore_module_calls_total"].as_u64().unwrap() {
        collector.record_call("demo.op", "success", None, None);
    }
    for _ in 0..state["apcore_module_errors_total"].as_u64().unwrap() {
        collector.record_error("demo.op", "MODULE_EXECUTE_ERROR");
    }
    for obs in state["apcore_module_duration_seconds_observations"]
        .as_array()
        .unwrap()
    {
        collector.observe_duration("demo.op", obs.as_f64().unwrap());
    }
    let prom = render_prometheus_metrics(&collector);
    for req in pm_fix["test_cases"][0]["expected"]["output_contains"]
        .as_array()
        .unwrap()
    {
        assert!(prom.contains(req.as_str().unwrap()));
    }

    // ContextLogger
    let redaction = RedactionConfig::default()
        .with_regex_patterns(&[r"sk-[a-z0-9]+"])
        .unwrap();
    let clog = ContextLogger::new(redaction);
    let mut lctx = Context::anonymous();
    lctx.caller_id = Some("ops-user".into());
    let mut fields = Map::new();
    fields.insert("api_secret".into(), json!("s3cr3t"));
    fields.insert("note".into(), json!("sk-live123"));
    fields.insert("safe".into(), json!("ok"));
    let out = clog.info("test", Some(&lctx), &fields);
    assert_eq!(out["trace_id"], json!(lctx.trace_id));
    assert_eq!(out["caller_id"], json!("ops-user"));
    assert_eq!(out["api_secret"], json!("***REDACTED***"));
    assert_eq!(out["note"], json!("***REDACTED***"));
    assert_eq!(out["safe"], json!("ok"));

    // UsageExporter
    let noop = NoopUsageExporter;
    noop.export(json!({}));
    noop.shutdown();

    let usage = Arc::new(UsageCollector::new(60_000, None));
    usage.record_call("executor.math.add", false, 12.0);
    let exported = Arc::new(Mutex::new(Vec::new()));
    let shutdowns = Arc::new(Mutex::new(0usize));
    let periodic = PeriodicUsageExporter::new(
        Arc::clone(&usage),
        Arc::new(CaptureUsageExporter {
            exported: Arc::clone(&exported),
            shutdowns: Arc::clone(&shutdowns),
        }),
        vec!["executor.math.add".into()],
        Duration::from_millis(20),
    );
    periodic.start();
    tokio::time::sleep(Duration::from_millis(75)).await;
    periodic.stop().await;
    periodic.stop().await;
    assert!(exported.lock().unwrap().len() >= 2);
    assert_eq!(*shutdowns.lock().unwrap(), 1);

    // register_sys_modules
    let sys_reg = Arc::new(Registry::new());
    let registered =
        register_sys_modules(&sys_reg, RegisterSysModulesOptions::default()).expect("register sys");
    assert_eq!(registered.len(), 10);
    assert!(registered.contains(&"system.control.update_config".to_string()));
    assert!(registered.contains(&"system.control.toggle_feature".to_string()));
    assert!(registered.contains(&"system.control.reload_module".to_string()));
}

#[derive(Debug)]
struct CancelAwareExecutor {
    saw_cancel: Arc<std::sync::atomic::AtomicBool>,
    started: Arc<tokio::sync::Notify>,
}

#[async_trait]
impl TaskExecutor for CancelAwareExecutor {
    async fn call_async(
        &self,
        _module_id: &str,
        _inputs: Value,
        ctx: &Context<Value>,
    ) -> Result<Value, ModuleError> {
        self.started.notify_one();
        for _ in 0..80 {
            if ctx
                .cancel_token
                .as_ref()
                .is_some_and(CancelToken::is_cancelled)
            {
                self.saw_cancel
                    .store(true, std::sync::atomic::Ordering::SeqCst);
                return Ok(json!({ "cancelled": true }));
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        Ok(json!({ "cancelled": false }))
    }
}

#[tokio::test]
async fn hardening_regressions_acl_reloader_cancel_task_ownership_and_ops_security() {
    // 1. Canonical ACL arguments predicates + approval: "required" + delegation scopes ceiling
    let rule_json = json!({
        "callers": ["role:ops"],
        "targets": ["db.query"],
        "effect": "allow",
        "approval": "required",
        "conditions": {
            "arguments": { "has_key": ["query"], "has_none_of": ["drop_table"] },
            "scopes": ["db:read"]
        }
    });
    let rule: ACLRule = serde_json::from_value(rule_json).expect("deser rule");
    assert!(rule.requires_approval());
    let acl = ACL::new(vec![rule], ACLEffect::Deny).expect("acl");
    let authorizer = ACLAuthorizer::new(acl);

    let delegate: Identity = serde_json::from_value(json!({
        "id": "a1",
        "type": "agent",
        "roles": ["ops"],
        "scopes": ["db:read"],
        "on_behalf_of": {
            "id": "u1",
            "type": "user",
            "roles": ["ops"],
            "scopes": ["db:read", "db:write"]
        }
    }))
    .expect("delegate identity");
    let limited: Identity = serde_json::from_value(json!({
        "id": "a2",
        "type": "agent",
        "roles": ["ops"],
        "scopes": ["other:read"],
        "on_behalf_of": {
            "id": "u2",
            "type": "user",
            "roles": ["ops"],
            "scopes": ["other:read"]
        }
    }))
    .expect("limited identity");

    let mut ok_ctx = Context::anonymous();
    ok_ctx.caller_id = Some("role:ops".into());
    ok_ctx.identity = Some(delegate);
    let mut bad_scope_ctx = Context::anonymous();
    bad_scope_ctx.caller_id = Some("role:ops".into());
    bad_scope_ctx.identity = Some(limited);

    let ok_dec = authorizer
        .authorize(&AuthorizationRequest {
            module_id: "db.query".into(),
            module_version: "1.0.0".into(),
            annotations: ModuleAnnotations::default(),
            context: ok_ctx.clone(),
            phase: AuthorizationPhase::PostValidation,
            inputs: Some(json!({ "query": "SELECT 1" })),
            canonical_args_digest: None,
            caller_id: Some("role:ops".into()),
        })
        .await
        .expect("ok");
    assert_eq!(ok_dec.verdict, DecisionVerdict::RequireApproval);
    assert!(ok_dec.approval_required);

    let drop_dec = authorizer
        .authorize(&AuthorizationRequest {
            module_id: "db.query".into(),
            module_version: "1.0.0".into(),
            annotations: ModuleAnnotations::default(),
            context: ok_ctx,
            phase: AuthorizationPhase::PostValidation,
            inputs: Some(json!({ "query": "SELECT 1", "drop_table": true })),
            canonical_args_digest: None,
            caller_id: Some("role:ops".into()),
        })
        .await
        .expect("drop");
    assert_eq!(drop_dec.verdict, DecisionVerdict::Deny);

    let scope_dec = authorizer
        .authorize(&AuthorizationRequest {
            module_id: "db.query".into(),
            module_version: "1.0.0".into(),
            annotations: ModuleAnnotations::default(),
            context: bad_scope_ctx,
            phase: AuthorizationPhase::PostValidation,
            inputs: Some(json!({ "query": "SELECT 1" })),
            canonical_args_digest: None,
            caller_id: Some("role:ops".into()),
        })
        .await
        .expect("scope");
    assert_eq!(scope_dec.verdict, DecisionVerdict::Deny);

    // 2. Pipeline compiler rejects replace of protected PEP step & invalid insert
    assert!(compile_pipeline_config(
        Some(&json!({ "strategy": "standard", "replace": { "acl_check": "custom" } })),
        PipelineCompileOptions {
            governed: true,
            prebuilt_executor_present: false,
        }
    )
    .is_err());
    assert!(compile_pipeline_config(
        Some(&json!({ "strategy": "standard", "insert": [{ "type": "custom", "before": "a", "after": "b" }] })),
        PipelineCompileOptions {
            governed: true,
            prebuilt_executor_present: false,
        }
    )
    .is_err());

    // 3. ManagedReloader Drop/Abort guard releases reservation & reopens admissions
    let reg = Arc::new(Registry::new());
    register_simple(&reg, "demo.abort", "v1");
    let handle = reg.current_generation_handle("demo.abort", None).unwrap();
    let clock = Arc::new(FakeClock::new(0, None));
    let lease = reg
        .acquire_generation_lease(&handle, Some(CancelToken::new()))
        .expect("lease");
    let rel = Arc::new(
        ManagedReloader::new(
            Arc::clone(&reg),
            Arc::new(|_, _| Ok(Arc::new(SimpleModule::new("v2")))),
        )
        .with_drain_timeout_ms(5_000)
        .with_clock(Arc::clone(&clock) as Arc<dyn apcore::clock::Clock>),
    );
    let rel_clone = Arc::clone(&rel);
    let fut = tokio::spawn(async move { rel_clone.reload("demo.abort", None, None).await });
    tokio::time::sleep(Duration::from_millis(20)).await;
    fut.abort();
    let _ = fut.await;
    drop(lease);
    assert!(reg.admissions_open(&handle));
    let res = rel
        .reload("demo.abort", None, None)
        .await
        .expect("follow-up");
    assert_eq!(res.outcome, ReloadOutcome::Reloaded);

    // 4. AsyncTaskManager cancellation propagation & caller ownership
    let saw_cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let started = Arc::new(tokio::sync::Notify::new());
    let mgr = AsyncTaskManager::new(
        Arc::new(CancelAwareExecutor {
            saw_cancel: Arc::clone(&saw_cancel),
            started: Arc::clone(&started),
        }),
        4,
    );
    let mut owner_ctx = Context::anonymous();
    owner_ctx.caller_id = Some("alice".into());
    let tid = mgr
        .submit("demo.slow", json!({}), Some(owner_ctx))
        .expect("submit");
    started.notified().await;
    assert!(mgr.get_status_for(&tid, "mallory").is_err());
    assert!(mgr.cancel_for(&tid, "mallory").is_err());
    assert!(mgr.cancel_for(&tid, "alice").expect("owner cancel"));
    for _ in 0..50 {
        if mgr
            .get_status_for(&tid, "alice")
            .unwrap()
            .is_some_and(|i| i.status == TaskStatus::Cancelled)
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(saw_cancel.load(std::sync::atomic::Ordering::SeqCst));

    // 5. Ops nested redaction, manifest visibility, and reloader-absent failure
    let mut init = HashMap::new();
    init.insert(
        "example.profile".into(),
        json!({ "name": "North", "members": [{ "member_code": "sample-a", "api_token": "tok-1" }] }),
    );
    let audit = Arc::new(InMemoryAuditStore::new());
    let uc = UpdateConfigModule::new(init, Some(Arc::clone(&audit) as Arc<dyn AuditStore>), None)
        .with_sensitive_keys(vec!["example.profile.members.member_code".into()]);
    let out = uc
        .execute(
            json!({
                "key": "example.profile",
                "value": { "name": "South", "members": [{ "member_code": "sample-b", "api_token": "tok-2" }] }
            }),
            &Context::anonymous(),
        )
        .await
        .expect("uc");
    assert_eq!(
        out["old_value"],
        json!({ "name": "North", "members": [{ "member_code": "***REDACTED***", "api_token": "***REDACTED***" }] })
    );
    assert_eq!(
        out["new_value"],
        json!({ "name": "South", "members": [{ "member_code": "***REDACTED***", "api_token": "***REDACTED***" }] })
    );

    let deny: Arc<dyn Authorizer> = Arc::new(DenyAllAuthorizer::default());
    let m_search =
        ManifestSearchModule::new(Arc::clone(&reg)).with_authorizer(Some(Arc::clone(&deny)));
    let m_full = ManifestFullModule::new(Arc::clone(&reg)).with_authorizer(Some(Arc::clone(&deny)));
    let m_single = ManifestModule::new(Arc::clone(&reg)).with_authorizer(Some(deny));
    assert_eq!(
        m_search
            .execute(json!({}), &Context::anonymous())
            .await
            .unwrap(),
        json!({ "items": [], "next_cursor": Value::Null })
    );
    assert_eq!(
        m_full
            .execute(json!({}), &Context::anonymous())
            .await
            .unwrap(),
        json!({ "project_name": "apcore", "module_count": 0, "modules": [] })
    );
    assert!(m_single
        .execute(json!({ "module_id": "demo.abort" }), &Context::anonymous())
        .await
        .is_err());

    let no_rel = ReloadModule::new(Arc::clone(&reg), None, None, None);
    let err = no_rel
        .execute(json!({ "module_id": "demo.abort" }), &Context::anonymous())
        .await
        .expect_err("must fail without reloader");
    assert_eq!(err.code, ErrorCode::ReloadFailed);

    // 6. P0 ACL scope-enabled identity + $not negation + whole-tree precheck + pending approval survival + pipeline.configure fail-fast + Config::path_typed_keys
    let unscoped = ACL::new(
        vec![
            ACLRule {
                callers: vec!["role:ops".into()],
                targets: vec!["open.*".into()],
                effect: ACLEffect::Allow,
                conditions: None,
                approval: None,
                approval_required: false,
                description: None,
            },
            ACLRule {
                callers: vec!["role:ops".into()],
                targets: vec!["open.*".into()],
                effect: ACLEffect::Allow,
                conditions: Some(json!({ "scopes": ["db:read"] })),
                approval: None,
                approval_required: false,
                description: None,
            },
        ],
        ACLEffect::Allow,
    )
    .expect("unscoped");
    let mut scoped_ctx = Context::anonymous();
    scoped_ctx.caller_id = Some("role:ops".into());
    scoped_ctx.identity = Some(
        serde_json::from_value(json!({
            "id": "a1",
            "type": "agent",
            "roles": ["ops"],
            "scopes": ["db:read"]
        }))
        .expect("scoped"),
    );
    assert_eq!(
        unscoped
            .check_access(Some("role:ops"), "open.read", Some(&scoped_ctx), None)
            .access,
        ACLEffect::Deny
    );
    assert_eq!(
        unscoped
            .check_access(Some("role:ops"), "other.read", Some(&scoped_ctx), None)
            .access,
        ACLEffect::Deny
    );

    let not_acl = ACL::new(
        vec![ACLRule {
            callers: vec!["$not".into(), "banned_user".into()],
            targets: vec!["*".into()],
            effect: ACLEffect::Allow,
            conditions: None,
            approval: None,
            approval_required: false,
            description: None,
        }],
        ACLEffect::Deny,
    )
    .expect("not_acl");
    assert_eq!(
        not_acl
            .check_access(Some("good_user"), "any", None, None)
            .access,
        ACLEffect::Allow
    );
    assert_eq!(
        not_acl
            .check_access(Some("banned_user"), "any", None, None)
            .access,
        ACLEffect::Deny
    );

    let malformed_deny = ACL::new(
        vec![ACLRule {
            callers: vec!["*".into()],
            targets: vec!["*".into()],
            effect: ACLEffect::Deny,
            conditions: Some(json!({
                "$and": [{ "roles": ["nonexistent"] }, { "bogus_predicate": 123 }]
            })),
            approval: None,
            approval_required: false,
            description: None,
        }],
        ACLEffect::Allow,
    )
    .expect("malformed_deny");
    assert_eq!(
        malformed_deny
            .check_access(Some("u"), "any", None, None)
            .access,
        ACLEffect::Deny
    );

    let pending_acl = ACL::new(
        vec![
            serde_json::from_value(json!({
                "callers": ["role:ops"],
                "targets": ["pay.*"],
                "effect": "allow",
                "approval": "required",
                "conditions": { "arguments": { "has_key": ["amount"] } }
            }))
            .expect("r1"),
            serde_json::from_value(json!({
                "callers": ["role:ops"],
                "targets": ["pay.*"],
                "effect": "allow"
            }))
            .expect("r2"),
        ],
        ACLEffect::Deny,
    )
    .expect("pending_acl");
    let pend = pending_acl.check_access(Some("role:ops"), "pay.charge", None, None);
    assert_eq!(pend.access, ACLEffect::Allow);
    assert!(pend.approval_required);

    let cfg_err = compile_pipeline_config(
        Some(&json!({
            "strategy": "standard",
            "configure": { "input_validation": { "requires": ["a"], "provides": ["b"] } }
        })),
        PipelineCompileOptions::default(),
    )
    .expect_err("must reject requires/provides");
    assert!(cfg_err.message.contains("requires") && cfg_err.message.contains("provides"));

    let path_fix: Value = serde_json::from_str(
        &std::fs::read_to_string(conformance_dir("config").join("config_path_typed_keys.json"))
            .expect("read path fixture"),
    )
    .expect("parse");
    let expected_paths: HashSet<&str> = path_fix["path_typed_keys"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert_eq!(Config::path_typed_keys(), expected_paths);
}

// ---------------------------------------------------------------------------
// App composition: update_config reaches the executor settings
// ---------------------------------------------------------------------------

struct SlowModule;

#[async_trait]
impl Module for SlowModule {
    fn input_schema(&self) -> Value {
        json!({"type": "object", "properties": {}})
    }
    fn output_schema(&self) -> Value {
        json!({"type": "object"})
    }
    fn description(&self) -> &'static str {
        "Sleep long enough to trip a short timeout"
    }
    fn annotations(&self) -> ModuleAnnotations {
        ModuleAnnotations::default()
    }
    async fn execute(&self, _inputs: Value, _ctx: &Context<Value>) -> Result<Value, ModuleError> {
        tokio::time::sleep(Duration::from_millis(100)).await;
        Ok(json!({"ok": true}))
    }
}

#[tokio::test]
async fn app_update_config_changes_the_next_call_timeout() {
    let registry = Arc::new(Registry::new());
    registry
        .register_module("demo.slow", Box::new(SlowModule))
        .expect("register");
    let app = AppBuilder::new()
        .with_registry(Arc::clone(&registry))
        .with_approval_handler(Box::new(apcore::approval::AutoApproveHandler))
        .build()
        .expect("app builds");

    let ctx = Context::anonymous();
    let updated = app
        .executor
        .call(
            "system.control.update_config",
            json!({"key": "executor.default_timeout", "value": 10, "reason": "test"}),
            Some(&ctx),
            None,
        )
        .await
        .expect("update accepted");
    assert_eq!(updated["success"], true);
    assert_eq!(app.executor.settings().default_timeout, 10);

    let error = app
        .executor
        .call("demo.slow", json!({}), Some(&ctx), None)
        .await
        .expect_err("the next call must use the updated timeout");
    assert_eq!(error.code, ErrorCode::ModuleTimeout);
}

#[tokio::test]
async fn app_update_config_does_not_change_an_in_flight_call() {
    let registry = Arc::new(Registry::new());
    registry
        .register_module("demo.slow", Box::new(SlowModule))
        .expect("register");
    let app = AppBuilder::new()
        .with_registry(Arc::clone(&registry))
        .with_approval_handler(Box::new(apcore::approval::AutoApproveHandler))
        .build()
        .expect("app builds");
    let executor = Arc::clone(&app.executor);
    let ctx = Context::anonymous();

    // The first call captures the default 30s timeout before the update.
    let in_flight = {
        let executor = Arc::clone(&executor);
        let ctx = ctx.clone();
        tokio::spawn(async move {
            executor
                .call("demo.slow", json!({}), Some(&ctx), None)
                .await
        })
    };
    tokio::time::sleep(Duration::from_millis(20)).await;
    executor
        .call(
            "system.control.update_config",
            json!({"key": "executor.default_timeout", "value": 5, "reason": "test"}),
            Some(&ctx),
            None,
        )
        .await
        .expect("update accepted");

    in_flight
        .await
        .expect("join")
        .expect("the in-flight call keeps its captured timeout");
    let error = executor
        .call("demo.slow", json!({}), Some(&ctx), None)
        .await
        .expect_err("the next call uses the shorter timeout");
    assert_eq!(error.code, ErrorCode::ModuleTimeout);
}

#[tokio::test]
async fn app_with_acl_builds_a_governed_authorizer_assembly() {
    let acl = ACL::new(
        vec![ACLRule {
            callers: vec!["*".into()],
            targets: vec!["demo.allowed".into()],
            effect: ACLEffect::Allow,
            conditions: None,
            approval: None,
            approval_required: false,
            description: None,
        }],
        ACLEffect::Deny,
    )
    .expect("acl");
    let registry = Arc::new(Registry::new());
    registry
        .register_module("demo.allowed", Box::new(SimpleModule::new("ok")))
        .expect("register allowed");
    registry
        .register_module("demo.denied", Box::new(SimpleModule::new("no")))
        .expect("register denied");
    let app = AppBuilder::new()
        .with_registry(registry)
        .with_acl(acl)
        .with_audit_sink(Arc::new(apcore::audit::NoopAuditSink))
        .build()
        .expect("app builds");
    assert!(app.executor.governed_config().is_some());

    let ctx = Context::anonymous();
    let output = app
        .executor
        .call("demo.allowed", json!({}), Some(&ctx), None)
        .await
        .expect("allowed call");
    assert_eq!(output["v"], "ok");
    let denied = app
        .executor
        .call("demo.denied", json!({}), Some(&ctx), None)
        .await
        .expect_err("denied call");
    assert_eq!(denied.code, ErrorCode::ACLDenied);
}

#[tokio::test]
async fn event_naming_fixture_registry_cases() {
    let raw = std::fs::read_to_string(conformance_dir("runtime").join("event_naming.json"))
        .expect("event_naming.json");
    let fixture: Value = serde_json::from_str(&raw).expect("parse fixture");
    let cases: std::collections::HashMap<&str, &Value> = fixture["test_cases"]
        .as_array()
        .expect("test_cases")
        .iter()
        .map(|case| (case["id"].as_str().expect("id"), case))
        .collect();

    let drive = |pattern: &str, actions: &[&Value]| {
        let pattern = pattern.to_string();
        let actions: Vec<(String, String)> = actions
            .iter()
            .map(|action| {
                (
                    action["action"].as_str().expect("action").to_string(),
                    action["target_id"].as_str().expect("target_id").to_string(),
                )
            })
            .collect();
        async move {
            let emitter = EventEmitter::new();
            let events = Arc::new(Mutex::new(Vec::new()));
            emitter.subscribe(Arc::new(CaptureSub {
                pattern,
                fail: false,
                events: Arc::clone(&events),
            }));
            let registry = Registry::new();
            let seeded: std::collections::HashSet<String> = actions
                .iter()
                .filter(|(action, _)| action == "registry.register")
                .map(|(_, id)| id.clone())
                .collect();
            for (action, id) in &actions {
                if action == "registry.unregister" && !seeded.contains(id) {
                    register_simple(&registry, id, "seed");
                }
            }
            let observer = attach_registry_observer(&registry, emitter.clone());
            for (action, id) in &actions {
                match action.as_str() {
                    "registry.register" => register_simple(&registry, id, "v1"),
                    "registry.unregister" => {
                        let _ = registry.unregister(id);
                    }
                    other => panic!("unhandled action {other}"),
                }
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
            registry.remove_observer(observer);
            let events = events.lock().unwrap().clone();
            events
        }
    };

    for id in [
        "canonical_module_registered",
        "canonical_module_unregistered",
        "legacy_names_are_not_emitted",
    ] {
        let case = cases[id];
        let events = drive("apcore.registry.*", &[&case["trigger"]]).await;
        let expected = &case["expected"];
        if let Some(canonical) = expected.get("canonical_event") {
            let event_type = canonical["event_type"].as_str().expect("event_type");
            assert!(
                events.iter().any(|event| event.event_type == event_type),
                "[{id}] missing {event_type}"
            );
            let module_id = canonical["data_contains"]["module_id"]
                .as_str()
                .expect("module_id");
            assert!(
                events
                    .iter()
                    .any(|event| event.data["module_id"] == module_id),
                "[{id}] missing module_id in payload"
            );
        }
        for wanted in expected["events"].as_array().into_iter().flatten() {
            let event_type = wanted["event_type"].as_str().expect("event_type");
            assert!(
                events.iter().any(|event| event.event_type == event_type),
                "[{id}] missing {event_type}"
            );
        }
        for forbidden in expected["forbidden_event_types"]
            .as_array()
            .into_iter()
            .flatten()
        {
            let event_type = forbidden.as_str().expect("event_type");
            assert!(
                events.iter().all(|event| event.event_type != event_type),
                "[{id}] emitted forbidden {event_type}"
            );
        }
    }

    let glob = cases["glob_subscription_registry"];
    let actions: Vec<&Value> = glob["trigger_sequence"]
        .as_array()
        .expect("trigger_sequence")
        .iter()
        .collect();
    let events = drive(
        glob["subscription_pattern"].as_str().expect("pattern"),
        &actions,
    )
    .await;
    let actual: Vec<&str> = events
        .iter()
        .map(|event| event.event_type.as_str())
        .collect();
    let expected: Vec<&str> = glob["expected"]["received_event_types"]
        .as_array()
        .expect("received_event_types")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert_eq!(actual, expected, "[glob_subscription_registry]");
}
