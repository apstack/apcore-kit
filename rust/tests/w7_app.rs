//! APCore Kit 0.3 W7 conformance tests: PG-01 local app, BoundEntry, and Step 8 CircuitBreakerGuard.

use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};

use async_trait::async_trait;
use serde_json::{json, Value};

use apcore::audit::{AuditStatus, CommitState, InMemoryAuditSink};
use apcore::context::Context;
use apcore::entry::{AuditDeclaration, EntryAccessMode, EntrySpec, PublicCatalogueState};
use apcore::errors::{ErrorCode, ModuleError};
use apcore::module::Module;
use apcore::outcome::InvocationStatus;
use apcore::registry::ModuleDescriptor;
use apcore_kit::app::{APCoreApp, AppBuilder};
use apcore_kit::runtime::{CircuitBreakerGuard, CircuitBreakerGuardConfig};

struct GreetMod;

#[async_trait]
impl Module for GreetMod {
    fn description(&self) -> &str {
        "greet"
    }
    fn input_schema(&self) -> Value {
        json!({ "type": "object", "properties": { "name": { "type": "string" } }, "required": ["name"] })
    }
    fn output_schema(&self) -> Value {
        json!({ "type": "object", "properties": { "msg": { "type": "string" } }, "required": ["msg"] })
    }
    async fn execute(&self, inputs: Value, _ctx: &Context<Value>) -> Result<Value, ModuleError> {
        Ok(json!({ "msg": format!("hi {}", inputs["name"].as_str().unwrap_or("")) }))
    }
}

struct FlakyMod(Arc<AtomicUsize>);

#[async_trait]
impl Module for FlakyMod {
    fn description(&self) -> &str {
        "flaky"
    }
    fn input_schema(&self) -> Value {
        json!({ "type": "object", "properties": { "name": { "type": "string" } }, "required": ["name"] })
    }
    fn output_schema(&self) -> Value {
        json!({ "type": "object", "properties": { "msg": { "type": "string" } }, "required": ["msg"] })
    }
    async fn execute(&self, _inputs: Value, _ctx: &Context<Value>) -> Result<Value, ModuleError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(ModuleError::new(ErrorCode::ModuleExecuteError, "boom"))
    }
}

fn desc(id: &str) -> ModuleDescriptor {
    serde_json::from_value(json!({
        "module_id": id,
        "description": "w7 test",
        "input_schema": { "type": "object", "properties": { "name": { "type": "string" } }, "required": ["name"] },
        "output_schema": { "type": "object", "properties": { "msg": { "type": "string" } }, "required": ["msg"] }
    }))
    .unwrap()
}

#[tokio::test]
async fn w7_pg01_local_app_bind_and_circuit_breaker_guard() {
    let app = APCoreApp::local().expect("local app builds");
    assert!(app.sys_modules.is_empty());
    app.registry
        .register("greet", Box::new(GreetMod), desc("greet"))
        .unwrap();

    let outcome = app
        .executor
        .invoke("greet", json!({ "name": "world" }), None, None)
        .await;
    assert_eq!(outcome.status, InvocationStatus::Succeeded);
    assert_eq!(outcome.output, Some(json!({ "msg": "hi world" })));
    assert_eq!(outcome.audit_status, AuditStatus::Disabled);
    assert_eq!(outcome.audit_id, None);
    assert_eq!(outcome.commit_state, CommitState::NotApplicable);

    // Invalid assembly rejected by app.bind()
    let bad_spec = EntrySpec {
        entry_id: Some("mcp-bad".into()),
        mode: EntryAccessMode::Authorized,
        remote: true,
        audit: AuditDeclaration::Required,
        sink_present: true,
        has_provider: false,
        has_acl: false,
        ..EntrySpec::default()
    };
    assert!(app.bind(&bad_spec, None, None).is_err());

    // Valid explicit public entry accepted (best_effort + real sink)
    let pub_spec = EntrySpec {
        entry_id: Some("mcp-pub".into()),
        mode: EntryAccessMode::Public,
        remote: true,
        audit: AuditDeclaration::BestEffort,
        sink_present: true,
        public_catalogue_state: PublicCatalogueState::ExactPublicReadonly,
        public_open_world: Some(false),
        allowed_targets: vec!["greet".into()],
        ..EntrySpec::default()
    };
    let bound = app
        .bind(&pub_spec, None, Some(Arc::new(InMemoryAuditSink::new(true, None))))
        .expect("public bind ok");
    assert_eq!(bound.scope().entry_id, "mcp-pub");

    // EX-01 via AppBuilder::local().with_admission_guard(...)
    let dispatched = Arc::new(AtomicUsize::new(0));
    let guard = Arc::new(CircuitBreakerGuard::new(
        CircuitBreakerGuardConfig {
            open_threshold: 0.5,
            recovery_window_ms: 100,
            window_size: 4,
            min_samples: 2,
        },
        None,
        None,
    ));
    let cb_app = AppBuilder::local()
        .with_audit_sink(Arc::new(InMemoryAuditSink::new(true, None)))
        .with_admission_guard(guard)
        .build()
        .unwrap();
    cb_app
        .registry
        .register("flaky", Box::new(FlakyMod(Arc::clone(&dispatched))), desc("flaky"))
        .unwrap();

    for _ in 0..2 {
        assert!(cb_app
            .executor
            .call("flaky", json!({ "name": "a" }), None, None)
            .await
            .is_err());
    }
    assert_eq!(dispatched.load(Ordering::SeqCst), 2);
    let err3 = cb_app
        .executor
        .call("flaky", json!({ "name": "a" }), None, None)
        .await
        .expect_err("expected CIRCUIT_BREAKER_OPEN");
    assert_eq!(err3.wire_code(), "CIRCUIT_BREAKER_OPEN");
    assert_eq!(dispatched.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn r1_default_builder_matches_local_and_bind_validates_real_components() {
    let app = AppBuilder::new().build().expect("default AppBuilder matches local");
    assert!(app.sys_modules.is_empty());
    let mut greet_desc = desc("demo.greet");
    greet_desc.annotations = Some(apcore::module::ModuleAnnotations {
        readonly: true,
        open_world: false,
        ..Default::default()
    });
    app.registry
        .register("demo.greet", Box::new(GreetMod), greet_desc.clone())
        .unwrap();
    let mut other_desc = desc("demo.other");
    other_desc.annotations = greet_desc.annotations.clone();
    app.registry
        .register("demo.other", Box::new(GreetMod), other_desc)
        .unwrap();

    let out = app
        .executor
        .invoke("demo.greet", json!({ "name": "r1" }), None, None)
        .await;
    assert_eq!(out.status, InvocationStatus::Succeeded);
    assert_eq!(out.audit_status, AuditStatus::Disabled);
    assert_eq!(out.audit_id, None);

    // sink_present=true without real audit_sink MUST fail
    let bad_pub = EntrySpec {
        entry_id: Some("pub-nosink".into()),
        mode: EntryAccessMode::Public,
        remote: true,
        sink_present: true,
        public_catalogue_state: PublicCatalogueState::ExactPublicReadonly,
        public_open_world: Some(false),
        allowed_targets: vec!["demo.greet".into()],
        ..EntrySpec::default()
    };
    assert!(app.bind(&bad_pub, None, None).is_err());

    // Valid public entry executes allowed target and audits out-of-scope target for real
    let sink = Arc::new(InMemoryAuditSink::new(true, None));
    let pub_entry = app
        .bind(&bad_pub, None, Some(Arc::clone(&sink) as Arc<dyn apcore::audit::AuditSink>))
        .expect("valid public entry compiles");
    assert!(pub_entry.executor().remote_governance_ready());

    let ok = pub_entry
        .invoke("demo.greet", json!({ "name": "world" }), None, None)
        .await
        .unwrap();
    assert_eq!(ok.status, InvocationStatus::Succeeded);
    assert_eq!(ok.audit_status, AuditStatus::Recorded);
    assert_eq!(sink.records().len(), 2);

    let denied = pub_entry
        .invoke("demo.other", json!({ "name": "world" }), None, None)
        .await
        .unwrap();
    assert_eq!(denied.status, InvocationStatus::Denied);
    assert_eq!(denied.audit_status, AuditStatus::Recorded);
    assert_eq!(sink.records().len(), 3);
}

#[tokio::test]
async fn r5_use_extension_wr09_and_error_sanitization() {
    use apcore_kit::app::{AppBuilder, AppExtension};
    use std::sync::Mutex;

    #[derive(Debug)]
    struct TestUow;
    #[async_trait::async_trait]
    impl apcore::UnitOfWork for TestUow {
        fn value(&self) -> Arc<dyn std::any::Any + Send + Sync> { Arc::new(()) }
        async fn commit(self: Box<Self>) -> apcore::CommitResult {
            apcore::CommitResult { state: apcore::CommitResultState::Committed, diagnostic: None }
        }
        async fn rollback(self: Box<Self>) -> apcore::RollbackResult {
            apcore::RollbackResult { state: apcore::RollbackResultState::RolledBack, diagnostic: None }
        }
    }

    #[derive(Debug)]
    struct TestUowFac(&'static str);
    #[async_trait::async_trait]
    impl apcore::UnitOfWorkFactory for TestUowFac {
        fn inject_key_name(&self) -> &str { self.0 }
        async fn begin(&self, _s: &apcore::ResourceScope, _r: &apcore::ReadonlyResourceMap) -> Result<Box<dyn apcore::UnitOfWork>, ModuleError> {
            Ok(Box::new(TestUow))
        }
    }

    #[derive(Debug, Default)]
    struct CaptureObs(Mutex<Vec<serde_json::Value>>);
    impl apcore::OutcomeObserver for CaptureObs {
        fn observe(&self, snapshot: &serde_json::Value) {
            self.0.lock().unwrap().push(snapshot.clone());
        }
    }

    struct FailMod;
    #[async_trait::async_trait]
    impl apcore::Module for FailMod {
        fn description(&self) -> &str { "fail" }
        fn input_schema(&self) -> serde_json::Value { json!({ "type": "object" }) }
        fn output_schema(&self) -> serde_json::Value { json!({ "type": "object" }) }
        async fn execute(&self, _i: serde_json::Value, _c: &apcore::Context<serde_json::Value>) -> Result<serde_json::Value, ModuleError> {
            Err(ModuleError::new(apcore::ErrorCode::ModuleExecuteError, "SECRET_EXCEPTION_MARKER"))
        }
    }

    // Duplicate UnitOfWorkFactory rejected (WR-09)
    let dup = AppBuilder::new()
        .use_extension(AppExtension::UnitOfWorkFactory(Arc::new(TestUowFac("tx1"))))
        .unwrap()
        .use_extension(AppExtension::UnitOfWorkFactory(Arc::new(TestUowFac("tx2"))));
    assert!(dup.is_err());

    let obs = Arc::new(CaptureObs::default());
    let app = AppBuilder::new()
        .use_extension(AppExtension::UnitOfWorkFactory(Arc::new(TestUowFac("tx"))))
        .unwrap()
        .use_extension(AppExtension::OutcomeObserver(Arc::clone(&obs) as Arc<dyn apcore::OutcomeObserver>))
        .unwrap()
        .build()
        .unwrap();

    // Post-build extension registration rejected (WR-09)
    assert!(app.use_extension(AppExtension::OutcomeObserver(Arc::clone(&obs) as Arc<dyn apcore::OutcomeObserver>)).is_err());

    let desc: apcore::contract::ModuleDescriptor = serde_json::from_value(json!({
        "module_id": "demo.fail",
        "description": "fail",
        "input_schema": { "type": "object" },
        "output_schema": { "type": "object" }
    })).unwrap();
    app.registry.register("demo.fail", Box::new(FailMod), desc).unwrap();

    let out = app.invoke("demo.fail", json!({}), None, None).await;
    assert_eq!(out.status, InvocationStatus::Failed);
    assert!(!out.error.as_ref().unwrap().message.contains("SECRET_EXCEPTION_MARKER"));
    let snaps = obs.0.lock().unwrap();
    assert!(!snaps.last().unwrap().to_string().contains("SECRET_EXCEPTION_MARKER"));
    let safe = apcore::entry::project_safe_outcome_for_model(&out);
    assert!(!safe.to_string().contains("SECRET_EXCEPTION_MARKER"));
}
