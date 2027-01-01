//! Conformance & unit tests for `apcore_kit::{config, runtime, ops}` host layers.
#![allow(clippy::result_large_err)]

#[cfg(feature = "app")]
#[path = "runtime/owned_reload_shutdown.rs"]
mod owned_reload_shutdown;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{json, Map, Value};

use apcore::audit::{AuditStatus, CommitState, ExecutionState, ModuleOutcome};
use apcore::authorizer::{
    AuthorizationPhase, AuthorizationRequest, Authorizer, DecisionVerdict, DenyAllAuthorizer,
    VisibilityHint,
};
use apcore::cancel::{CancelReason, CancelToken};
use apcore::clock::FakeClock;
use apcore::context::{Context, Identity};
use apcore::errors::{ErrorCode, ErrorCodeRegistry, ModuleError};
use apcore::module::{Module, ModuleAnnotations};
use apcore::outcome::{InvocationOutcome, InvocationStatus, OutcomeError};
use apcore::perception::UsageCollector;
use apcore::registry::{ModuleDescriptor, Registry};
use apcore::resources::{AdmissionGuard, AdmissionView, OutcomeObserver, PermitOutcomeFacts};

use apcore_kit::app::AppBuilder;
use apcore_kit::config::{
    register_config_error_codes, ACLAuthorizer, ACLRule, Config, ACL, CONFIG_ERROR_CODES,
};

#[test]
fn retired_middleware_and_pipeline_config_keys_fail_closed_with_config_invalid() {
    for cfg_json in [
        json!({"middleware": [{"type": "logging"}]}),
        json!({"pipeline": {"strategy": "standard"}}),
        json!({"mcp": {"middleware": [{"type": "logging"}]}}),
        json!({"mcp": {"pipeline": {"strategy": "standard"}}}),
    ] {
        let cfg = Config::from_value(cfg_json);
        let err = AppBuilder::new()
            .with_config(Arc::new(cfg))
            .with_sys_modules(false)
            .build()
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::official("CONFIG_INVALID"), "{err}");
    }
}
use apcore_kit::ops::{
    is_module_disabled, register_ops_error_codes, register_sys_modules, render_prometheus_metrics,
    AuditStore, ContextLogger, InMemoryAuditStore, ManifestFullModule, ManifestModule,
    ManifestSearchModule, MetricsCollector, MetricsObserver, NoopUsageExporter, OpsReloadHandler,
    PeriodicUsageExporter, RedactionConfig, RegisterSysModulesOptions, ReloadModule,
    ToggleFeatureModule, ToggleState, UpdateConfigModule, UsageExporter, OPS_ERROR_CODES,
};
use apcore_kit::runtime::{
    attach_registry_observer, register_runtime_error_codes, should_retry_outcome, ApCoreEvent,
    AsyncTaskManager, CircuitBreakerGuard, CircuitBreakerGuardConfig, CircuitBreakerState,
    EventEmitter, EventRetryConfig, EventSubscriber, ManagedReloader, ModuleReloader,
    ReloadOutcome, ReloadTimeoutPolicy, TaskExecutor, TaskStatus, RUNTIME_ERROR_CODES,
};

fn wire_code(code: &apcore::errors::ErrorCode) -> String {
    serde_json::to_value(code)
        .ok()
        .and_then(|v| v.as_str().map(ToString::to_string))
        .unwrap_or_else(|| format!("{code:?}"))
}

fn conformance_dir(layer: &str) -> PathBuf {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let staged = manifest.join("conformance").join(layer);
    if staged.is_dir() {
        staged
    } else {
        manifest.join("..").join("conformance").join(layer)
    }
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
    // 0.3.0 §3.2: mcp.pipeline and pipeline config keys are retired and fail closed with CONFIG_INVALID.
    let raw =
        std::fs::read_to_string(conformance_dir("config").join("mcp_pipeline_convergence.json"))
            .expect("read fixture");
    let fixture: Value = serde_json::from_str(&raw).expect("parse fixture");
    let cases = fixture["cases"].as_array().expect("cases");
    assert!(!cases.is_empty());
    for case in cases {
        let cfg = Config::from_value(json!({
            "mcp": { "pipeline": case["input"]["pipeline_config"] }
        }));
        let err = AppBuilder::new()
            .with_config(Arc::new(cfg))
            .with_sys_modules(false)
            .build()
            .unwrap_err();
        assert_eq!(wire_code(&err.code), "CONFIG_INVALID");
    }
}

#[tokio::test]
async fn acl_authorizer_two_phase_and_decoupled_middleware_registry() {
    let acl = ACL::try_new(
        vec![
            {
                let mut rule =
                    ACLRule::new(vec!["role:analyst".into()], vec!["math.*".into()], "allow");
                rule.conditions = Some(json!({
                    "roles": ["analyst"],
                    "arguments": { "has_none_of": ["forbidden"] }
                }));
                rule
            },
            ACLRule::new(vec!["role:admin".into()], vec!["admin.*".into()], "allow"),
        ],
        "deny",
        None,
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
            "core_lifecycle_report" => {
                let reloader = ManagedReloader::new(
                    Arc::clone(&registry),
                    Arc::new(|_, _| Ok(Arc::new(SimpleModule::new("v2")))),
                );
                let report = apcore::ModuleReloader::reload(&reloader, "demo.mod", None)
                    .await
                    .expect("reload report");
                let report = serde_json::to_value(report).unwrap();
                assert_eq!(report["kind"], expected["kind"]);
                assert_eq!(report["status"], expected["status"]);
                assert_eq!(report["modules"][0]["outcome"], expected["outcome"]);
                assert_eq!(
                    json!(registry.get("demo.mod").unwrap().unwrap().description() == "v2"),
                    expected["new_impl_active"]
                );
            }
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

#[tokio::test]
async fn managed_reloader_transfers_state_before_publish_and_compensates_failed_resume() {
    use apcore::lifecycle::{DrainAbortedContext, DrainContext};
    use apcore::module::{AsyncLifecycleModule, DrainableModule};

    struct LifecycleProbe {
        trace: Arc<Mutex<Vec<&'static str>>>,
        candidate: bool,
        resume_fails: bool,
        recovery_fails: bool,
        drain_waits_for_cancel: bool,
        expected_handle: Option<apcore::registry::GenerationHandle>,
        registry: Arc<Registry>,
    }

    #[async_trait]
    impl Module for LifecycleProbe {
        fn input_schema(&self) -> Value {
            json!({"type": "object"})
        }
        fn output_schema(&self) -> Value {
            json!({"type": "object"})
        }
        fn description(&self) -> &'static str {
            if self.candidate {
                "candidate"
            } else {
                "original"
            }
        }
        fn annotations(&self) -> ModuleAnnotations {
            ModuleAnnotations::default()
        }
        fn as_async_lifecycle(&self) -> Option<&dyn AsyncLifecycleModule> {
            Some(self)
        }
        fn as_drainable(&self) -> Option<&dyn DrainableModule> {
            Some(self)
        }
        async fn execute(
            &self,
            _inputs: Value,
            _ctx: &Context<Value>,
        ) -> Result<Value, ModuleError> {
            Ok(json!({}))
        }
    }

    #[async_trait]
    impl AsyncLifecycleModule for LifecycleProbe {
        async fn on_load_async(&self) -> Result<(), ModuleError> {
            self.trace.lock().unwrap().push("load");
            Ok(())
        }
        async fn on_suspend_async(&self) -> Result<Option<Value>, ModuleError> {
            self.trace.lock().unwrap().push("suspend");
            Ok(Some(json!({"state": 42})))
        }
        async fn on_resume_async(&self, state: Value) -> Result<(), ModuleError> {
            tokio::task::yield_now().await;
            assert_eq!(state, json!({"state": 42}));
            let initial = self.expected_handle.as_ref().unwrap();
            assert_eq!(
                &self
                    .registry
                    .current_generation_handle("fixture.reloader", Some(&initial.version_slot))
                    .unwrap(),
                initial
            );
            assert!(!self.registry.admissions_open(initial));
            self.trace.lock().unwrap().push("resume");
            if self.resume_fails {
                return Err(ModuleError::new(
                    ErrorCode::ModuleLoadError,
                    "resume failed",
                ));
            }
            Ok(())
        }
        async fn on_unload_async(&self) -> Result<(), ModuleError> {
            self.trace.lock().unwrap().push(if self.candidate {
                "candidate-unload"
            } else {
                "original-unload"
            });
            Ok(())
        }
    }

    #[async_trait]
    impl DrainableModule for LifecycleProbe {
        async fn on_drain(&self, context: &DrainContext) -> Result<(), ModuleError> {
            assert_eq!(context.module_id, "fixture.reloader");
            assert!(!context.cancel_token.is_cancelled());
            self.trace.lock().unwrap().push("drain");
            if self.drain_waits_for_cancel {
                context.cancel_token.cancelled().await;
                self.trace.lock().unwrap().push("drain-cancelled");
            }
            Ok(())
        }
        async fn on_drain_aborted(&self, context: &DrainAbortedContext) -> Result<(), ModuleError> {
            assert_eq!(context.module_id, "fixture.reloader");
            assert!(!context.cancel_token.is_cancelled());
            self.trace.lock().unwrap().push("recover");
            if self.recovery_fails {
                return Err(ModuleError::new(
                    ErrorCode::GeneralInternalError,
                    "recover failed",
                ));
            }
            Ok(())
        }
    }

    for (resume_fails, recovery_fails, drain_waits_for_cancel) in [
        (false, false, false),
        (true, false, false),
        (true, true, false),
        (false, false, true),
    ] {
        let registry = Arc::new(Registry::new());
        let trace = Arc::new(Mutex::new(Vec::new()));
        registry
            .register_async(
                "fixture.reloader",
                Box::new(LifecycleProbe {
                    trace: Arc::clone(&trace),
                    candidate: false,
                    resume_fails,
                    recovery_fails,
                    drain_waits_for_cancel,
                    expected_handle: None,
                    registry: Arc::clone(&registry),
                }),
            )
            .await
            .unwrap();
        trace.lock().unwrap().clear();
        let initial = registry
            .current_generation_handle("fixture.reloader", None)
            .unwrap();
        let original = registry.get("fixture.reloader").unwrap().unwrap();
        let candidate = Arc::new(LifecycleProbe {
            trace: Arc::clone(&trace),
            candidate: true,
            resume_fails,
            recovery_fails,
            drain_waits_for_cancel,
            expected_handle: Some(initial.clone()),
            registry: Arc::clone(&registry),
        });
        let reloader = ManagedReloader::new(
            Arc::clone(&registry),
            Arc::new(move |_, _| Ok(candidate.clone())),
        );
        let timeout = drain_waits_for_cancel.then_some(0);
        let outcome = tokio::time::timeout(
            Duration::from_secs(1),
            reloader.reload("fixture.reloader", Some(&initial.version_slot), timeout),
        )
        .await
        .unwrap()
        .unwrap();
        if drain_waits_for_cancel {
            assert_eq!(outcome.outcome, ReloadOutcome::Aborted);
            assert_eq!(
                outcome.abort_reason,
                Some(apcore::lifecycle::DrainAbortReason::DrainTimeout)
            );
            assert!(outcome.drain_timed_out);
            assert_eq!(
                *trace.lock().unwrap(),
                ["drain", "drain-cancelled", "recover"]
            );
            assert!(registry.admissions_open(&initial));
        } else if resume_fails {
            assert_eq!(outcome.outcome, ReloadOutcome::Aborted);
            assert!(matches!(
                outcome.error,
                Some((
                    ErrorCode::ModuleLoadError,
                    apcore_kit::runtime::ReloadFailurePhase::Resuming
                ))
            ));
            assert!(Arc::ptr_eq(
                &registry.get("fixture.reloader").unwrap().unwrap(),
                &original
            ));
            assert_eq!(
                *trace.lock().unwrap(),
                [
                    "drain",
                    "suspend",
                    "load",
                    "resume",
                    "candidate-unload",
                    "recover"
                ]
            );
            assert_eq!(registry.admissions_open(&initial), !recovery_fails);
            if recovery_fails {
                let retry = ManagedReloader::new(
                    Arc::clone(&registry),
                    Arc::new(|_, _| {
                        Err(ModuleError::new(ErrorCode::ModuleLoadError, "no candidate"))
                    }),
                );
                assert_eq!(
                    retry
                        .reload("fixture.reloader", None, None)
                        .await
                        .unwrap()
                        .outcome,
                    ReloadOutcome::Aborted
                );
                assert!(!registry.admissions_open(&initial));
            }
        } else {
            assert_eq!(outcome.outcome, ReloadOutcome::Reloaded);
            assert_eq!(
                *trace.lock().unwrap(),
                ["drain", "suspend", "load", "resume", "original-unload"]
            );
        }
    }
}

#[derive(Debug)]
struct CaptureSub {
    pattern: String,
    fail: bool,
    events: Arc<Mutex<Vec<ApCoreEvent>>>,
}

#[tokio::test]
async fn reload_control_reports_managed_outcomes_and_correlates_audit() {
    use apcore_kit::app::ManagedReloaderOpsAdapter;

    let registry = Arc::new(Registry::new());
    register_simple(&registry, "fixture.a_ready", "original");
    register_simple(&registry, "fixture.z_failed", "original");
    let audit = Arc::new(InMemoryAuditStore::new());
    let events = Arc::new(Mutex::new(Vec::new()));
    let before = registry
        .current_generation_handle("fixture.z_failed", None)
        .unwrap();
    let original = registry.get("fixture.z_failed").unwrap().unwrap();
    let replacement: Arc<dyn Module> = Arc::new(SimpleModule::new("candidate"));
    let selected = Arc::clone(&replacement);
    let reloader = ManagedReloader::new(
        Arc::clone(&registry),
        Arc::new(move |module_id, _| match module_id {
            "fixture.z_failed" => Err(ModuleError::new(
                ErrorCode::ModuleLoadError,
                "private load details",
            )),
            _ => Ok(Arc::clone(&selected)),
        }),
    );
    let reload = ReloadModule::new(
        Arc::clone(&registry),
        Some(Arc::new(ManagedReloaderOpsAdapter::new(Arc::new(reloader)))),
        Some(audit.clone()),
        Some(Arc::new({
            let events = Arc::clone(&events);
            move |event, _, payload| events.lock().unwrap().push((event.to_owned(), payload))
        })),
    );
    let ctx = Context::anonymous();
    let result = reload
        .execute(json!({"path_filter": "fixture.*", "lifecycle": {}}), &ctx)
        .await
        .unwrap();
    let report = &result["lifecycle_report"];
    let operation_id = report["operation_id"].as_str().unwrap();
    assert_eq!(report["status"], "failed");
    assert_eq!(result["reloaded_modules"], json!(["fixture.a_ready"]));
    assert_eq!(report["modules"][1]["outcome"], "failed");
    assert_eq!(
        report["modules"][1]["error"],
        json!({"code": "MODULE_LOAD_ERROR", "phase": "loading"})
    );
    assert!(!result.to_string().contains("private load details"));
    assert_eq!(
        registry
            .current_generation_handle("fixture.z_failed", None)
            .unwrap(),
        before
    );
    assert!(registry.admissions_open(&before));
    assert_eq!(report["modules"][0]["outcome"], "reloaded");
    assert!(Arc::ptr_eq(
        &registry.get("fixture.z_failed").unwrap().unwrap(),
        &original
    ));
    assert!(Arc::ptr_eq(
        &registry.get("fixture.a_ready").unwrap().unwrap(),
        &replacement
    ));
    let entries = audit.query(None, None, None);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].correlation_id, operation_id);
    {
        let events = events.lock().unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].0, "apcore.module.reloaded");
        assert_eq!(events[0].1["operation_id"], operation_id);
    }
    let no_match = reload
        .execute(json!({"path_filter": "absent.*", "lifecycle": {}}), &ctx)
        .await
        .unwrap();
    assert_eq!(no_match["lifecycle_report"]["status"], "completed");
    assert_eq!(no_match["lifecycle_report"]["modules"], json!([]));
    let version = registry
        .current_generation_handle("fixture.a_ready", None)
        .unwrap()
        .version_slot;
    for input in [
        json!({"module_id": "fixture.a_ready"}),
        json!({"module_id": "fixture.a_ready", "lifecycle": {}}),
    ] {
        let exact = reload.execute(input, &ctx).await.unwrap();
        assert_eq!(exact["previous_version"], version);
        assert_eq!(exact["new_version"], version);
    }
    assert!(result.get("previous_version").is_none());
    assert!(result.get("new_version").is_none());
    let legacy = reload
        .execute(json!({"module_id": "fixture.z_failed"}), &ctx)
        .await
        .unwrap_err();
    assert_eq!(legacy.code, ErrorCode::ReloadFailed);
    let unconfigured = ReloadModule::new(registry, None, None, None);
    let no_match = unconfigured
        .execute(json!({"path_filter": "absent.*", "lifecycle": {}}), &ctx)
        .await
        .unwrap();
    assert_eq!(no_match["lifecycle_report"]["status"], "completed");
    let legacy = unconfigured
        .execute(json!({"path_filter": "absent.*"}), &ctx)
        .await
        .unwrap_err();
    assert_eq!(legacy.code, ErrorCode::ReloadFailed);
}

#[tokio::test]
async fn toggle_control_cannot_disable_itself_and_self_enable_is_a_noop() {
    let registry = Arc::new(Registry::new());
    let toggle_id = "system.control.toggle_feature";
    let state = Arc::new(ToggleState::default());
    let build_module =
        || ToggleFeatureModule::new(Arc::clone(&registry), Arc::clone(&state), None, None);
    registry
        .register_internal(
            toggle_id,
            Box::new(build_module()),
            make_descriptor(toggle_id, "toggle"),
        )
        .unwrap();
    let toggle = build_module();
    let before = registry.current_generation_handle(toggle_id, None).unwrap();
    let ctx = Context::anonymous();
    let change = |enabled| json!({"module_id": toggle_id, "enabled": enabled, "reason": "self"});
    let error = toggle.execute(change(false), &ctx).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::GeneralInvalidInput);
    assert_eq!(
        toggle.execute(change(true), &ctx).await.unwrap(),
        json!({"success": true, "module_id": toggle_id, "enabled": true})
    );
    assert_eq!(
        registry.current_generation_handle(toggle_id, None).unwrap(),
        before
    );
    assert!(registry.admissions_open(&before));
    assert!(!state.is_disabled(toggle_id));

    let manifest_id = "system.manifest.search";
    registry
        .register_internal(
            manifest_id,
            Box::new(SimpleModule::new("manifest")),
            make_descriptor(manifest_id, "manifest"),
        )
        .unwrap();
    let change_manifest =
        json!({"module_id": manifest_id, "enabled": false, "reason": "maintenance"});
    assert_eq!(
        toggle.execute(change_manifest, &ctx).await.unwrap()["enabled"],
        false
    );
    assert!(state.is_disabled(manifest_id));
    assert_eq!(registry.is_enabled(manifest_id), Some(false));
}

#[tokio::test]
async fn managed_reload_finishes_after_the_caller_stops_waiting() {
    use tokio::sync::Notify;

    #[derive(Default)]
    struct BlockingReload {
        entered: Notify,
        may_finish: Notify,
    }

    #[async_trait]
    impl OpsReloadHandler for BlockingReload {
        async fn reload(&self, _module_id: &str, _timeout_ms: Option<i64>) -> Result<(), String> {
            self.entered.notify_one();
            self.may_finish.notified().await;
            Ok(())
        }
    }

    let registry = Arc::new(Registry::new());
    register_simple(&registry, "fixture.waiting", "original");
    let handler = Arc::new(BlockingReload::default());
    let audit = Arc::new(InMemoryAuditStore::new());
    let emitted = Arc::new(Notify::new());
    let reload = ReloadModule::new(
        registry,
        Some(handler.clone()),
        Some(audit.clone()),
        Some(Arc::new({
            let emitted = Arc::clone(&emitted);
            move |_, _, _| emitted.notify_one()
        })),
    );
    let caller = tokio::spawn(async move {
        reload
            .execute(
                json!({"module_id": "fixture.waiting", "lifecycle": {}}),
                &Context::anonymous(),
            )
            .await
    });
    handler.entered.notified().await;
    caller.abort();
    assert!(caller.await.unwrap_err().is_cancelled());
    handler.may_finish.notify_one();
    tokio::time::timeout(Duration::from_secs(1), emitted.notified())
        .await
        .unwrap();
    assert_eq!(audit.query(None, None, None).len(), 1);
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
    let cb = CircuitBreakerGuard::new(
        CircuitBreakerGuardConfig {
            open_threshold: 0.5,
            recovery_window_ms: 500,
            window_size: 4,
            min_samples: 2,
        },
        Some(Arc::clone(&clock) as Arc<dyn apcore::clock::Clock>),
        None,
    )
    .expect("valid circuit breaker config");
    let view = AdmissionView {
        partition_id: "default".into(),
        module_id: "m.op".into(),
        caller_id: Some("svc-a".into()),
        attempt_id: "att-1".into(),
        generation: 1,
        remaining_ms: None,
    };
    let fail_facts = PermitOutcomeFacts {
        dispatched: true,
        execution_state: ExecutionState::Executed,
        module_outcome: ModuleOutcome::Error,
        commit_state: CommitState::NotApplicable,
        audit_status: AuditStatus::Recorded,
        error_code: Some("MODULE_EXECUTE_ERROR".into()),
        timed_out: false,
        cancelled: false,
    };
    let p1 = cb.acquire(&view).expect("p1");
    p1.record_outcome(&fail_facts);
    p1.release_capacity();
    let p2 = cb.acquire(&view).expect("p2");
    p2.record_outcome(&fail_facts);
    p2.release_capacity();
    assert_eq!(
        cb.get_state("default", "m.op", Some("svc-a")),
        CircuitBreakerState::Open
    );
    assert!(cb.acquire(&view).is_err());

    clock.advance(600);
    assert_eq!(
        cb.get_state("default", "m.op", Some("svc-a")),
        CircuitBreakerState::HalfOpen
    );

    // Outer retry invariant: NEVER retries executed or unknown states; only NotExecuted + retryable.
    let make_outcome = |exec_state: ExecutionState, code: &str| InvocationOutcome::<Value> {
        invocation_id: "inv".into(),
        attempt_id: "att".into(),
        trace_id: "tr".into(),
        idempotency_key: None,
        audit_id: None,
        status: InvocationStatus::Failed,
        execution_state: exec_state,
        executed: match exec_state {
            ExecutionState::NotExecuted => Some(false),
            ExecutionState::Executed => Some(true),
            ExecutionState::Unknown => None,
        },
        module_outcome: ModuleOutcome::Error,
        commit_state: CommitState::NotApplicable,
        module_error_code: Some(code.into()),
        audit_status: AuditStatus::Recorded,
        retryable: true,
        output: None,
        error: Some(OutcomeError {
            code: code.into(),
            message: "err".into(),
        }),
        approval: None,
        recovery: None,
        diagnostics: vec![],
    };
    assert!(!should_retry_outcome(&make_outcome(
        ExecutionState::Executed,
        "MODULE_TIMEOUT"
    )));
    assert!(!should_retry_outcome(&make_outcome(
        ExecutionState::Unknown,
        "MODULE_TIMEOUT"
    )));
    assert!(should_retry_outcome(&make_outcome(
        ExecutionState::NotExecuted,
        "CIRCUIT_BREAKER_OPEN"
    )));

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
    let mgr = AsyncTaskManager::new(Arc::new(EchoExecutor), 4, 100);
    let tid = mgr
        .submit("demo.echo", json!({ "k": "v" }), None)
        .await
        .expect("submit");
    for _ in 0..50 {
        if mgr
            .get_status(&tid)
            .expect("store read")
            .is_some_and(|i| i.status == TaskStatus::Completed)
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let info = mgr.get_status(&tid).expect("store read").expect("status");
    assert_eq!(info.status, TaskStatus::Completed);
    assert_eq!(
        info.result,
        Some(json!({ "module_id": "demo.echo", "echo": { "k": "v" } }))
    );
}

#[derive(Debug, Default)]
struct OkReloadHandler(Mutex<Vec<String>>);

#[async_trait]
impl OpsReloadHandler for OkReloadHandler {
    async fn reload(&self, module_id: &str, _timeout_ms: Option<i64>) -> Result<(), String> {
        self.0.lock().unwrap().push(module_id.to_string());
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
                    regs[inst]
                        .replace("executor.math.add", SimpleModule::new("a2"), None)
                        .expect("replace in original slot");
                }
                action => panic!("unexpected toggle fixture operation: {action}"),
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
                assert_eq!(regs[inst].is_enabled(mid), Some(!exp.contains(mid)));
            }
        }
    }

    // 3. reload_path_filter.json
    let rl_raw = std::fs::read_to_string(conformance_dir("ops").join("reload_path_filter.json"))
        .expect("read");
    let rl_fix: Value = serde_json::from_str(&rl_raw).expect("parse");
    for case in rl_fix["test_cases"].as_array().expect("cases") {
        let reg = Arc::new(Registry::new());
        let audit = Arc::new(InMemoryAuditStore::new());
        let reloader = Arc::new(OkReloadHandler::default());
        let events = Arc::new(Mutex::new(Vec::new()));
        let captured = Arc::clone(&events);
        let mod_r = ReloadModule::new(
            Arc::clone(&reg),
            Some(Arc::clone(&reloader) as Arc<dyn OpsReloadHandler>),
            Some(Arc::clone(&audit) as Arc<dyn AuditStore>),
            Some(Arc::new(move |name, _, _| {
                captured.lock().unwrap().push(name.to_string())
            })),
        );
        for mid in case["registered_modules"].as_array().unwrap() {
            let mid = mid.as_str().unwrap();
            if mid == "system.control.reload_module" {
                reg.register_internal(
                    mid,
                    Box::new(ReloadModule::new(Arc::clone(&reg), None, None, None)),
                    make_descriptor(mid, "reload"),
                )
                .expect("register reload control");
            } else {
                register_simple(&reg, mid, "x");
            }
        }
        let generations = || {
            let mut ids = reg.list(None, None, None);
            ids.sort();
            ids.iter()
                .map(|id| reg.current_generation_handle(id, None).unwrap())
                .collect::<Vec<_>>()
        };
        let initial = generations();
        let expected = &case["expected"];
        let res = mod_r.execute(case["input"].clone(), &ctx).await;
        if let Some(code) = expected.get("error_code").and_then(Value::as_str) {
            let err = res.expect_err("expected error");
            assert_eq!(wire_code(&err.code), code);
            assert!(reloader.0.lock().unwrap().is_empty());
            assert!(audit.query(None, None, None).is_empty());
            if let Some(expected_events) = expected.get("events") {
                assert_eq!(json!(*events.lock().unwrap()), *expected_events);
            }
            if expected["registrations_preserved"] == true {
                assert_eq!(generations(), initial);
            }
            if expected["control_usable"] == true {
                assert_eq!(
                    mod_r
                        .execute(json!({"module_id": "executor.math.add"}), &ctx)
                        .await
                        .unwrap()["success"],
                    true
                );
            }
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
            {
                let attempts = reloader.0.lock().unwrap();
                assert_eq!(attempts.len(), exp.len());
                assert!(attempts.iter().all(|module_id| exp.contains(module_id)));
            }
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
                for module_id in &exp_targets {
                    let entries = audit.query(Some(module_id), None, None);
                    assert_eq!(entries.len(), 1);
                    assert_eq!(&entries[0].target_module_id, module_id);
                }
                let cids: HashSet<String> =
                    entries.iter().map(|e| e.correlation_id.clone()).collect();
                if expected["audit_correlation_ids_are_equal_and_non_empty"] == true {
                    assert_eq!(cids.len(), 1);
                    assert!(!cids.iter().next().unwrap().is_empty());
                    mod_r.execute(case["input"].clone(), &ctx).await.unwrap();
                    let groups: Vec<HashSet<String>> = exp_targets
                        .iter()
                        .map(|module_id| {
                            audit
                                .query(Some(module_id), None, None)
                                .into_iter()
                                .map(|entry| entry.correlation_id)
                                .collect()
                        })
                        .collect();
                    assert_eq!(groups[0].len(), 2);
                    assert!(!groups[0].contains(""));
                    assert!(groups.iter().all(|group| group == &groups[0]));
                    let module_id = exp_targets.iter().next().unwrap();
                    mod_r
                        .execute(json!({"module_id": module_id}), &ctx)
                        .await
                        .unwrap();
                    let exact: HashSet<_> = audit
                        .query(Some(module_id), None, None)
                        .into_iter()
                        .map(|entry| entry.correlation_id)
                        .collect();
                    let expected: HashSet<_> =
                        groups[0].iter().cloned().chain([String::new()]).collect();
                    assert_eq!(exact, expected);
                }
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
                    Some(Arc::new(OkReloadHandler::default()) as Arc<dyn OpsReloadHandler>),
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
        struct RecordCancellation<'a>(&'a CancelToken, &'a std::sync::atomic::AtomicBool);
        impl Drop for RecordCancellation<'_> {
            fn drop(&mut self) {
                self.1
                    .store(self.0.is_cancelled(), std::sync::atomic::Ordering::SeqCst);
            }
        }
        let token = ctx
            .cancel_token
            .as_ref()
            .expect("background cancellation token");
        let _record_cancellation = RecordCancellation(token, &self.saw_cancel);
        self.started.notify_one();
        token.cancelled().await;
        Ok(json!({"cancelled": true}))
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
    assert!(rule.approval_required());
    let acl = ACL::try_new(vec![rule], "deny", None).expect("acl");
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

    // 2. Retired pipeline config is rejected at assembly time
    assert!(AppBuilder::new()
        .with_config(Arc::new(Config::from_value(json!({
            "pipeline": { "strategy": "standard", "replace": { "acl_check": "custom" } }
        }))))
        .with_sys_modules(false)
        .build()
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
        100,
    );
    let mut owner_ctx = Context::anonymous();
    owner_ctx.caller_id = Some("alice".into());
    let tid = mgr
        .submit("demo.slow", json!({}), Some(owner_ctx))
        .await
        .expect("submit");
    started.notified().await;
    assert!(mgr.get_status_for(&tid, "mallory").is_err());
    assert!(mgr.cancel_for(&tid, "mallory").await.is_err());
    assert!(mgr.cancel_for(&tid, "alice").await.expect("owner cancel"));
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
    let unscoped = ACL::try_new(
        vec![
            ACLRule::new(vec!["role:ops".into()], vec!["open.*".into()], "allow"),
            {
                let mut rule =
                    ACLRule::new(vec!["role:ops".into()], vec!["open.*".into()], "allow");
                rule.conditions = Some(json!({ "scopes": ["db:read"] }));
                rule
            },
        ],
        "allow",
        None,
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
        "deny"
    );
    assert_eq!(
        unscoped
            .check_access(Some("role:ops"), "other.read", Some(&scoped_ctx), None)
            .access,
        "deny"
    );

    let not_acl = ACL::try_new(
        vec![ACLRule::new(
            vec!["$not".into(), "banned_user".into()],
            vec!["*".into()],
            "allow",
        )],
        "deny",
        None,
    )
    .expect("not_acl");
    assert_eq!(
        not_acl
            .check_access(Some("good_user"), "any", None, None)
            .access,
        "allow"
    );
    assert_eq!(
        not_acl
            .check_access(Some("banned_user"), "any", None, None)
            .access,
        "deny"
    );

    let malformed_deny = ACL::try_new(
        vec![{
            let mut rule = ACLRule::new(vec!["*".into()], vec!["*".into()], "deny");
            rule.conditions = Some(json!({
                "$or": [{ "roles": ["nonexistent"] }, { "bogus_predicate": 123 }]
            }));
            rule
        }],
        "allow",
        None,
    )
    .expect("malformed_deny");
    assert_eq!(
        malformed_deny
            .check_access(Some("u"), "any", None, None)
            .access,
        "deny"
    );

    let pending_acl = ACL::try_new(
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
        "deny",
        None,
    )
    .expect("pending_acl");
    let pend = pending_acl.check_access(
        Some("role:ops"),
        "pay.charge",
        Some(&Context::anonymous()),
        None,
    );
    assert_eq!(pend.access, "allow");
    assert!(pend.approval_required);

    let cfg_err = AppBuilder::new()
        .with_config(Arc::new(Config::from_value(json!({
            "pipeline": {
                "strategy": "standard",
                "configure": { "input_validation": { "requires": ["a"], "provides": ["b"] } }
            }
        }))))
        .with_sys_modules(false)
        .build()
        .expect_err("must reject retired pipeline config");
    assert_eq!(cfg_err.code, ErrorCode::official("CONFIG_INVALID"));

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

#[test]
fn app_initializes_executor_settings_from_the_host_config() {
    let mut config = Config::default();
    config
        .set("executor.default_timeout", json!(1234))
        .expect("set timeout");
    let app = AppBuilder::new()
        .with_config(Arc::new(config))
        .with_authorizer(Arc::new(DenyAllAuthorizer::default()))
        .build()
        .expect("app builds");

    assert_eq!(app.executor.settings().default_timeout, 1234);
    assert!(app.executor.governed_config().is_some());
}

struct SlowModule(Duration);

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
        tokio::time::sleep(self.0).await;
        Ok(json!({"ok": true}))
    }
}

#[tokio::test]
async fn app_update_config_changes_the_next_call_timeout() {
    let path = conformance_dir("ops").join("system_modules_hardening.json");
    let fixture: Value =
        serde_json::from_slice(&std::fs::read(path).expect("read hardening fixture"))
            .expect("parse hardening fixture");
    let case = fixture["test_cases"]
        .as_array()
        .expect("hardening cases")
        .iter()
        .find(|case| case["id"] == "config_update_changes_default_execution_timeout")
        .expect("timeout case");
    let probe_duration =
        Duration::from_millis(case["setup"]["probe_duration_ms"].as_u64().unwrap());
    let mut config = Config::default();
    config
        .set(
            "executor.default_timeout",
            case["setup"]["initial_default_timeout_ms"].clone(),
        )
        .expect("set initial timeout");
    let registry = Arc::new(Registry::new());
    registry
        .register_module("demo.slow", Box::new(SlowModule(probe_duration)))
        .expect("register");
    let app = AppBuilder::new()
        .with_registry(Arc::clone(&registry))
        .with_config(Arc::new(config))
        .with_authorizer(Arc::new(apcore::authorizer::AllowAllAuthorizer))
        .with_audit_sink(Arc::new(apcore::InMemoryAuditSink::default()))
        .with_approval_handler(Arc::new(apcore::approval::InMemoryApprovalHandler::new(
            "approved",
        )))
        .with_sys_modules(true)
        .build()
        .expect("app builds");

    let ctx = Context::anonymous();
    let updated = app
        .executor
        .call(
            "system.control.update_config",
            case["action"]["input"].clone(),
            Some(&ctx),
            None,
        )
        .await
        .expect("update accepted");
    assert_eq!(updated["success"], case["expected"]["call_success"]);
    assert_eq!(
        json!(app.executor.settings().default_timeout),
        case["action"]["input"]["value"]
    );

    let error = app
        .executor
        .call("demo.slow", json!({}), Some(&ctx), None)
        .await
        .expect_err("the next call must use the updated timeout");
    assert_eq!(
        json!(wire_code(&error.code)),
        case["expected"]["probe_error_code"]
    );
}

#[tokio::test]
async fn app_update_config_does_not_change_an_in_flight_call() {
    let registry = Arc::new(Registry::new());
    registry
        .register_module(
            "demo.slow",
            Box::new(SlowModule(Duration::from_millis(100))),
        )
        .expect("register");
    let app = AppBuilder::new()
        .with_registry(Arc::clone(&registry))
        .with_authorizer(Arc::new(apcore::authorizer::AllowAllAuthorizer))
        .with_audit_sink(Arc::new(apcore::InMemoryAuditSink::default()))
        .with_approval_handler(Arc::new(apcore::approval::InMemoryApprovalHandler::new(
            "approved",
        )))
        .with_sys_modules(true)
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
    let acl = ACL::try_new(
        vec![ACLRule::new(
            vec!["*".into()],
            vec!["demo.allowed".into()],
            "allow",
        )],
        "deny",
        None,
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
        .with_audit_sink(Arc::new(apcore::InMemoryAuditSink::default()))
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
async fn app_manifest_search_uses_the_originating_frame_and_acl() {
    let rules = serde_json::from_value(json!([
        {"callers": ["worker.reader"], "targets": ["system.manifest.search"], "effect": "allow"},
        {"callers": ["system.manifest.search"], "targets": ["demo.privileged"], "effect": "allow"},
        {"callers": ["worker.reader"], "targets": ["demo.ordinary"], "effect": "allow",
         "conditions": {"max_call_depth": 2}}
    ]))
    .expect("ACL rules");
    let acl = ACL::try_new(rules, "deny", None).expect("ACL");
    let registry = Arc::new(Registry::new());
    for module_id in ["demo.privileged", "demo.ordinary"] {
        registry
            .register_module(module_id, Box::new(SimpleModule::new("ok")))
            .expect("register module");
    }
    let app = AppBuilder::new()
        .with_registry(registry)
        .with_acl(acl)
        .with_audit_sink(Arc::new(apcore::InMemoryAuditSink::default()))
        .with_sys_modules(true)
        .build()
        .expect("build app with Kit manifest modules");
    let mut requester = Context::new(Identity::new(
        "requester".into(),
        "user".into(),
        vec![],
        HashMap::new(),
    ));
    requester.call_chain.push("worker.reader".into());

    let args = json!({"prefix": "demo."});
    let result = app
        .executor
        .call(
            "system.manifest.search",
            args.clone(),
            Some(&requester),
            None,
        )
        .await
        .expect("search as the authorized caller");
    let items = result["items"].as_array().expect("search items");
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["module_id"], "demo.ordinary");
    assert_eq!(result["next_cursor"], Value::Null);

    let null_query = app
        .executor
        .call(
            "system.manifest.search",
            json!({"query": null}),
            Some(&requester),
            None,
        )
        .await
        .expect_err("null query violates the schema");
    assert_eq!(null_query.code, ErrorCode::SchemaValidationError);
    let anonymous = app
        .executor
        .call("system.manifest.search", args, None, None)
        .await
        .expect_err("this ACL limits search to the worker");
    assert_eq!(anonymous.code, ErrorCode::ACLDenied);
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
                assert!(emitter.flush(1000).await);
            }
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

#[tokio::test]
async fn app_usage_and_metrics_record_governed_execution_duration() {
    struct TimedModule(Arc<FakeClock>);

    #[async_trait]
    impl Module for TimedModule {
        fn description(&self) -> &str {
            "Advance the injected clock during dispatch"
        }

        fn input_schema(&self) -> Value {
            json!({"type": "object"})
        }

        fn output_schema(&self) -> Value {
            json!({"type": "object"})
        }

        async fn execute(
            &self,
            _inputs: Value,
            _context: &Context<Value>,
        ) -> Result<Value, ModuleError> {
            self.0.advance(12);
            Ok(json!({"ok": true}))
        }
    }

    let clock = Arc::new(FakeClock::new(0, None));
    let registry = Arc::new(Registry::new());
    registry
        .register_module("demo.timed", Box::new(TimedModule(clock.clone())))
        .unwrap();
    let app = AppBuilder::new()
        .with_registry(registry)
        .with_authorizer(Arc::new(apcore::authorizer::AllowAllAuthorizer))
        .with_audit_sink(Arc::new(apcore::InMemoryAuditSink::default()))
        .with_metrics(true)
        .with_usage(true)
        .build()
        .unwrap();
    let context = Context::anonymous().with_clock(clock);
    assert_eq!(
        app.executor
            .call("demo.timed", json!({}), Some(&context), None)
            .await
            .unwrap(),
        json!({"ok": true})
    );
    let metrics = app
        .metrics
        .as_ref()
        .unwrap()
        .get_avg_latency_ms("demo.timed");
    let usage = app
        .usage
        .as_ref()
        .unwrap()
        .get_module_summary("demo.timed")
        .unwrap()
        .avg_latency_ms;
    assert!((metrics - 12.0).abs() < 0.01);
    assert!((usage - 12.0).abs() < 0.01);
}

#[test]
fn yaml_compiles_executor_settings_and_both_redaction_namespaces() {
    for namespace in ["obs", "observability"] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("apcore.yaml");
        std::fs::write(
            &path,
            format!(
                "apcore:\n  version: '2.1.0'\nexecutor:\n  max_call_depth: 42\n{namespace}:\n  redaction:\n    sensitive_keys: [username]\n"
            ),
        )
        .unwrap();
        let config = Config::load_from_path(Some(&path), None).unwrap();
        let settings = apcore_kit::config::compile_executor_settings(&config).unwrap();
        assert_eq!(settings.max_call_depth, 42);
        let mut payload = json!({"username": "alice", "password": "unchanged"});
        settings.redaction.redact(&mut payload);
        assert_eq!(
            payload,
            json!({"username": "***REDACTED***", "password": "unchanged"}),
            "source namespace: {namespace}"
        );
    }
}

#[tokio::test]
async fn governed_calls_apply_core_defaults_and_kit_yaml_redaction() {
    struct RedactionProbe;

    #[async_trait]
    impl Module for RedactionProbe {
        fn input_schema(&self) -> Value {
            json!({
                "type": "object",
                "properties": {"username": {"type": "string"}, "password": {"type": "string"}, "payload": {"type": "string"}}
            })
        }

        fn output_schema(&self) -> Value {
            self.input_schema()
        }

        fn description(&self) -> &str {
            "Echo a payload to verify audit redaction"
        }

        async fn execute(
            &self,
            inputs: Value,
            _context: &Context<Value>,
        ) -> Result<Value, ModuleError> {
            Ok(inputs)
        }
    }

    let registry = Arc::new(Registry::new());
    registry
        .register_module("demo.redaction", Box::new(RedactionProbe))
        .unwrap();
    let input = json!({"username": "alice", "password": "default-secret", "payload": "secret-42"});

    let direct_audit = Arc::new(apcore::audit::InMemoryAuditSink::default());
    let mut governance = apcore::GovernedConfig::default();
    governance.authorizer = Some(Arc::new(apcore::AllowAllAuthorizer));
    governance.audit_sink = Some(direct_audit.clone());
    let executor = apcore::Executor::in_memory_governed(registry.clone(), governance);
    assert_eq!(
        executor
            .call("demo.redaction", input.clone(), None, None)
            .await
            .unwrap(),
        input
    );
    let direct = direct_audit.records();
    assert_eq!(
        direct[0].redacted_inputs.as_ref().unwrap()["password"],
        "***REDACTED***"
    );
    assert_eq!(
        direct[1].redacted_output.as_ref().unwrap()["password"],
        "***REDACTED***"
    );

    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("apcore.yaml");
    std::fs::write(
        &path,
        r#"
apcore:
  version: '2.1.0'
obs:
  redaction:
    sensitive_keys: [username]
    regex_patterns: ['secret-[0-9]+']
    replacement: '[hidden]'
"#,
    )
    .unwrap();
    let config = Config::load_from_path(Some(&path), None).unwrap();
    let kit_audit = Arc::new(apcore::audit::InMemoryAuditSink::default());
    let app = AppBuilder::new()
        .with_registry(registry)
        .with_config(Arc::new(config))
        .with_authorizer(Arc::new(apcore::AllowAllAuthorizer))
        .with_audit_sink(kit_audit.clone())
        .build()
        .unwrap();
    assert_eq!(
        app.executor
            .call("demo.redaction", input.clone(), None, None)
            .await
            .unwrap(),
        input
    );
    let projected =
        json!({"username": "[hidden]", "password": "default-secret", "payload": "[hidden]"});
    let records = kit_audit.records();
    assert_eq!(records[0].redacted_inputs.as_ref(), Some(&projected));
    assert_eq!(records[1].redacted_output.as_ref(), Some(&projected));
}

#[tokio::test]
async fn configured_app_wires_acl_and_extension_roots() {
    let temp = tempfile::tempdir().unwrap();
    let policy = temp.path().join("global_acl.yaml");
    std::fs::write(
        &policy,
        "version: '1.0'\ndefault_effect: deny\nrules:\n  - callers: ['@external']\n    targets: ['demo.greet']\n    effect: allow\n",
    )
    .unwrap();
    let config_path = temp.path().join("apcore.yaml");
    std::fs::write(
        &config_path,
        "apcore:\n  version: '2.1.0'\nacl:\n  root: global_acl.yaml\nextensions:\n  roots: [plugins, {root: tasks, namespace: task}]\n",
    )
    .unwrap();
    let config = Arc::new(Config::load_from_path(Some(&config_path), None).unwrap());
    let registry = Arc::new(Registry::new());
    let echo = || {
        apcore::FunctionModule::with_description(
            ModuleAnnotations::default(),
            json!({"type":"object"}),
            json!({"type":"object"}),
            "Echo",
            None,
            vec![],
            "1.0.0",
            HashMap::new(),
            vec![],
            |input, _| Box::pin(async move { Ok(input) }),
        )
    };
    registry
        .register_module("demo.greet", Box::new(echo()))
        .unwrap();
    registry
        .register_module("demo.hidden", Box::new(echo()))
        .unwrap();
    let app = AppBuilder::new()
        .with_config(Arc::clone(&config))
        .with_registry(registry)
        .with_audit_sink(Arc::new(apcore::InMemoryAuditSink::default()))
        .with_sys_modules(false)
        .build()
        .unwrap();
    assert_eq!(
        app.executor
            .call("demo.greet", json!({"ok":true}), None, None)
            .await
            .unwrap(),
        json!({"ok":true})
    );
    assert_eq!(
        app.executor
            .call("demo.hidden", json!({}), None, None)
            .await
            .unwrap_err()
            .code,
        ErrorCode::ACLDenied
    );
}

#[test]
fn configured_app_preserves_explicit_wiring_and_rejects_a_missing_policy() {
    let temp = tempfile::tempdir().unwrap();
    let config = Arc::new(Config::from_value(json!({
        "acl": {"root": temp.path().join("missing.yaml")},
        "extensions": {"roots": [], "root": "from-config"}
    })));
    let startup = AppBuilder::new()
        .with_config(Arc::clone(&config))
        .build()
        .unwrap_err();
    assert_eq!(startup.code, ErrorCode::official("CONFIG_INVALID"));
    assert!(startup.message.contains("missing.yaml"));

    // Combining an explicit provider with a declared acl.root is a source
    // conflict (PG-04), even when the explicit provider would deny every call.
    let conflict = AppBuilder::new()
        .with_config(Arc::clone(&config))
        .with_registry(Arc::new(Registry::new()))
        .with_authorizer(Arc::new(DenyAllAuthorizer::default()))
        .build()
        .unwrap_err();
    assert_eq!(conflict.code, ErrorCode::official("CONFIG_INVALID"));
    assert!(
        conflict
            .message
            .contains("Conflicting authorization sources"),
        "{}",
        conflict.message
    );
    assert!(conflict.message.contains("provider"));
    assert!(conflict.message.contains("root"));

    // Explicit wiring is preserved when the config does not declare a
    // competing authorization source.
    let explicit: Arc<dyn Authorizer> = Arc::new(DenyAllAuthorizer::default());
    let config_without_acl_root = Arc::new(Config::from_value(json!({
        "extensions": {"roots": [], "root": "from-config"}
    })));
    let registry = Arc::new(Registry::new());
    let app = AppBuilder::new()
        .with_config(config_without_acl_root)
        .with_registry(registry)
        .with_authorizer(Arc::clone(&explicit))
        .build()
        .unwrap();
    let installed = app
        .executor
        .governed_config()
        .and_then(|governed| governed.authorizer.as_ref())
        .expect("explicit authorizer installed");
    assert!(Arc::ptr_eq(installed, &explicit));
}

#[test]
fn p99_falls_back_to_the_largest_finite_bucket() {
    let metrics = MetricsCollector::new();
    metrics.observe_duration("probe.slow", 20.0);
    metrics.observe_duration("probe.fast", 0.015);
    assert_eq!(
        metrics.estimate_p99_latency_ms("probe.slow"),
        Some(10_000.0)
    );
    assert_eq!(metrics.estimate_p99_latency_ms("probe.fast"), Some(25.0));
    assert_eq!(metrics.estimate_p99_latency_ms("probe.unused"), None);
    assert!(metrics
        .export_prometheus()
        .contains("apcore_module_duration_seconds_bucket{module_id=\"probe.slow\",le=\"+Inf\"} 1"));
}

#[test]
fn metrics_count_cancelled_and_unknown_outcomes_as_failed_calls() {
    let collector = Arc::new(MetricsCollector::new());
    let metrics = MetricsObserver::new(Arc::clone(&collector));
    for outcome in ["cancelled", "unknown"] {
        metrics.observe(&json!({ "module_id": "probe.fail", "module_outcome": outcome }));
    }
    assert_eq!(collector.get_call_counts("probe.fail"), (2, 2));
}

#[test]
fn metrics_escape_prometheus_label_values() {
    let metrics = MetricsCollector::new();
    metrics.record_call("quote\"back\\slash\nnewline", "success", None, None);
    assert!(metrics.export_prometheus().contains(
        "apcore_module_calls_total{module_id=\"quote\\\"back\\\\slash\\nnewline\",status=\"success\"} 1"
    ));
}

#[tokio::test]
async fn metrics_times_overlapping_invocations_in_one_trace_independently() {
    let collector = Arc::new(MetricsCollector::new());
    let metrics = MetricsObserver::new(Arc::clone(&collector));
    metrics.observe(&json!({
        "module_id": "probe.first",
        "duration_ms": 30.0,
        "module_outcome": "ok",
        "error_code": null
    }));
    metrics.observe(&json!({
        "module_id": "probe.second",
        "duration_ms": 5.0,
        "module_outcome": "error",
        "error_code": "MODULE_EXECUTE_ERROR"
    }));

    assert!(
        collector.get_avg_latency_ms("probe.first") > collector.get_avg_latency_ms("probe.second")
    );
    assert_eq!(collector.get_call_counts("probe.first"), (1, 0));
    assert_eq!(collector.get_call_counts("probe.second"), (1, 1));
    assert!(collector
        .export_prometheus()
        .contains("error_code=\"MODULE_EXECUTE_ERROR\""));
}

#[cfg(feature = "mcp")]
#[tokio::test]
async fn app_bound_entry_confirms_and_resumes_required_audit_approval() {
    use apcore::entry::{AuditDeclaration, EntryAccessMode, EntrySpec};
    use apcore::InMemoryAuditSink;
    use apcore_kit::mcp::adapters::approval::GovernedStorageBackedApprovalHandler;
    use apcore_kit::mcp::approval_store::{ApprovalStore, InMemoryApprovalStore};

    struct ReviewedModule;

    #[async_trait::async_trait]
    impl Module for ReviewedModule {
        fn description(&self) -> &str {
            "Execute a reviewed capability"
        }

        fn input_schema(&self) -> serde_json::Value {
            json!({"type": "object"})
        }

        fn output_schema(&self) -> serde_json::Value {
            json!({"type": "object"})
        }

        fn annotations(&self) -> ModuleAnnotations {
            ModuleAnnotations {
                requires_approval: true,
                ..Default::default()
            }
        }

        async fn execute(
            &self,
            _: serde_json::Value,
            _: &Context<serde_json::Value>,
        ) -> Result<serde_json::Value, ModuleError> {
            Ok(json!({"executed": true}))
        }
    }

    let registry = Arc::new(Registry::new());
    registry
        .register_module("test.reviewed", Box::new(ReviewedModule))
        .unwrap();
    let store = Arc::new(InMemoryApprovalStore::new());
    let private_delivery = Arc::new(Mutex::new(None));
    let handler = Arc::new(
        GovernedStorageBackedApprovalHandler::new(store.clone()).with_credential_delivery({
            let private_delivery = private_delivery.clone();
            move |_, credential| *private_delivery.lock().unwrap() = Some(credential.to_owned())
        }),
    );
    let app = AppBuilder::local()
        .with_registry(registry)
        .with_approval_handler(handler.clone())
        .with_approval_audit_coordinator(handler)
        .build()
        .unwrap();
    let spec = EntrySpec {
        mode: EntryAccessMode::Local,
        audit: AuditDeclaration::Required,
        requires_pending_approval_coordination: true,
        ..Default::default()
    };
    let bound = app
        .bind(&spec, None, Some(Arc::new(InMemoryAuditSink::default())))
        .unwrap();
    let context = Context::new(apcore::Identity::new(
        "reviewer".into(),
        "user".into(),
        vec![],
        Default::default(),
    ));
    let pending = bound
        .invoke("test.reviewed", json!({}), Some(&context), None)
        .await
        .unwrap();
    assert_eq!(pending.status, InvocationStatus::PendingApproval);
    let correlation = pending.approval.unwrap().approval_correlation_id.unwrap();
    let credential = private_delivery.lock().unwrap().take().unwrap();
    assert_ne!(correlation, credential);
    assert!(store.resolve(&correlation, true, None).await.unwrap());
    let resumed = bound
        .invoke(
            "test.reviewed",
            json!({"_approval_token": credential}),
            Some(&context),
            None,
        )
        .await
        .unwrap();
    assert_eq!(resumed.status, InvocationStatus::Succeeded);
    assert_eq!(resumed.output, Some(json!({"executed": true})));
}

#[tokio::test]
async fn health_project_metadata_through_governed_executor() {
    let mut config = Config::default();
    config.set("project.name", json!("store")).unwrap();
    config.set("project.version", json!("2.1.0")).unwrap();
    let app = AppBuilder::new()
        .with_config(Arc::new(config))
        .with_authorizer(Arc::new(apcore::authorizer::AllowAllAuthorizer))
        .with_audit_sink(Arc::new(apcore::InMemoryAuditSink::default()))
        .with_sys_modules(true)
        .build()
        .unwrap();
    let report = app
        .executor
        .call("system.health.summary", json!({}), None, None)
        .await
        .unwrap();
    assert_eq!(report["project"], json!({"name":"store","version":"2.1.0"}));
    assert_eq!(report.as_object().unwrap().len(), 3);
}

#[cfg(feature = "cli-host")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn health_detail_through_governed_ops_cli() {
    use apcore_kit::cli::system_cmd::{dispatch_health, register_health_command};

    // Keep the real CLI process exit isolated from the rest of the test suite.
    const CHILD: &str = "KIT_HEALTH_DETAIL_CHILD";
    if std::env::var_os(CHILD).is_some() {
        let app = AppBuilder::new()
            .with_authorizer(Arc::new(apcore::authorizer::AllowAllAuthorizer))
            .with_audit_sink(Arc::new(apcore::InMemoryAuditSink::default()))
            .with_sys_modules(true)
            .with_metrics(true)
            .build()
            .unwrap();
        let target = "system.health.summary";
        let metrics = app.metrics.as_ref().unwrap();
        metrics.record_call(target, "error", None, None);
        metrics.record_error(target, "ONE");
        metrics.record_error(target, "TWO");
        let matches = register_health_command(clap::Command::new("apcli"))
            .try_get_matches_from(["apcli", "health", target, "--format", "json"])
            .unwrap();
        dispatch_health(matches.subcommand_matches("health").unwrap(), &app.executor);
        unreachable!();
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "health_detail_through_governed_ops_cli",
            "--nocapture",
        ])
        .env(CHILD, "1")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8(output.stdout).unwrap();
    let response: Value = serde_json::from_str(&text[text.find('{').unwrap()..]).unwrap();
    assert_eq!(response["module_id"], "system.health.summary");
    assert_eq!(response["status"], "error");
    assert_eq!(response["total_calls"], 1);
    assert_eq!(response["error_count"], 1);
    assert_eq!(response["error_rate"], 1.0);
}
