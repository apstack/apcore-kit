//! APCore Kit 0.3 W6 conformance tests: CircuitBreakerGuard & OuterRetryDriver (EX-01..EX-10).

use std::collections::HashMap;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc, Mutex,
};

use async_trait::async_trait;
use serde_json::{json, Value};
use tokio::sync::Notify;

use apcore::audit::{
    AuditAck, AuditFailurePolicy, AuditRecord, AuditSink, AuditStatus, CommitState, ExecutionState,
    InMemoryAuditSink, ModuleOutcome,
};
use apcore::authorizer::{
    AccessDecision, AuthorizationRequest, Authorizer, VisibilityDecision, VisibilityHint,
};
use apcore::cancel::CancelToken;
use apcore::clock::FakeClock;
use apcore::context::{Context, Identity};
use apcore::errors::{ErrorCode, ModuleError};
use apcore::executor::Executor;
use apcore::governed::GovernedConfig;
use apcore::module::Module;
use apcore::outcome::{InvocationOutcome, InvocationStatus, OutcomeError, OutcomeRecovery};
use apcore::registry::{ModuleDescriptor, Registry};
use apcore_kit::runtime::{
    should_retry_outcome, CircuitBreakerGuard, CircuitBreakerGuardConfig, CircuitBreakerState,
    OuterRetryConfig, OuterRetryDriver, OuterRetryStrategy,
};

#[derive(Debug)]
struct AllowAuth;

#[async_trait]
impl Authorizer for AllowAuth {
    async fn authorize(&self, _req: &AuthorizationRequest) -> Result<AccessDecision, ModuleError> {
        Ok(AccessDecision::allow())
    }

    fn check_visibility(
        &self,
        _module_id: &str,
        _descriptor: &ModuleDescriptor,
        _context: &Context<Value>,
    ) -> Result<VisibilityDecision, ModuleError> {
        Ok(VisibilityDecision {
            visible: true,
            access_hint: VisibilityHint::Allowed,
            reason: None,
        })
    }
}

#[derive(Debug)]
struct FailSink;

#[async_trait]
impl AuditSink for FailSink {
    async fn record(&self, _entry: AuditRecord) -> Result<AuditAck, ModuleError> {
        Err(ModuleError::new(
            ErrorCode::GeneralInternalError,
            "audit down",
        ))
    }
}

fn make_ctx(partition_id: &str, clock: Option<Arc<FakeClock>>) -> Context<Value> {
    let mut attrs = HashMap::new();
    attrs.insert("partition_id".to_string(), json!(partition_id));
    let id = Identity::new("u1".into(), "user".into(), vec!["admin".into()], attrs);
    let mut ctx = Context::new(id);
    ctx.caller_id = Some("c1".into());
    if let Some(c) = clock {
        ctx = ctx.with_clock(c);
    }
    ctx
}

fn make_desc(id: &str) -> ModuleDescriptor {
    serde_json::from_value(json!({
        "module_id": id,
        "description": "w6 test module",
        "input_schema": {
            "type": "object",
            "properties": { "x": { "type": "integer" } },
            "required": ["x"]
        },
        "output_schema": {
            "type": "object",
            "properties": { "y": { "type": "integer" } },
            "required": ["y"]
        }
    }))
    .unwrap()
}

type AsyncFn = Arc<
    dyn Fn(Value) -> futures_util::future::BoxFuture<'static, Result<Value, ModuleError>>
        + Send
        + Sync,
>;

struct FnMod(AsyncFn);

#[async_trait]
impl Module for FnMod {
    fn description(&self) -> &str {
        "w6 test module"
    }
    fn input_schema(&self) -> Value {
        json!({ "type": "object", "properties": { "x": { "type": "integer" } }, "required": ["x"] })
    }
    fn output_schema(&self) -> Value {
        json!({ "type": "object", "properties": { "y": { "type": "integer" } }, "required": ["y"] })
    }
    async fn execute(&self, inputs: Value, _ctx: &Context<Value>) -> Result<Value, ModuleError> {
        (self.0)(inputs).await
    }
}

#[tokio::test]
async fn w6_ex01_ex02_ex03_circuit_breaker_guard() {
    let clock = Arc::new(FakeClock::new(1000, None));
    let dispatched = Arc::new(AtomicUsize::new(0));
    let mode = Arc::new(Mutex::new("fail".to_string()));

    let d_clone = Arc::clone(&dispatched);
    let m_clone = Arc::clone(&mode);
    let reg = Arc::new(Registry::new());
    reg.register(
        "mod.cb",
        Box::new(FnMod(Arc::new(move |inputs| {
            let d = Arc::clone(&d_clone);
            let m = Arc::clone(&m_clone);
            Box::pin(async move {
                d.fetch_add(1, Ordering::SeqCst);
                let cur = m.lock().unwrap().clone();
                if cur == "fail" {
                    return Err(ModuleError::new(ErrorCode::ModuleExecuteError, "boom"));
                }
                Ok(json!({ "y": inputs["x"] }))
            })
        }))),
        make_desc("mod.cb"),
    )
    .unwrap();

    let guard = Arc::new(
        CircuitBreakerGuard::new(
            CircuitBreakerGuardConfig {
                open_threshold: 0.5,
                recovery_window_ms: 100,
                window_size: 4,
                min_samples: 2,
            },
            Some(clock.clone()),
            None,
        )
        .expect("valid circuit breaker config"),
    );

    let mut gov = GovernedConfig::default();
    gov.authorizer = Some(Arc::new(AllowAuth));
    gov.audit_sink = Some(Arc::new(InMemoryAuditSink::new(true, None)));
    gov.admission_guards = vec![guard.clone()];
    gov.clock = Some(clock.clone());
    let ex = Executor::in_memory_governed(Arc::clone(&reg), gov);

    // EX-01: Two failures open breaker; 3rd call rejected BEFORE Step 9 (D stays 2)
    for _ in 0..2 {
        assert!(ex
            .call(
                "mod.cb",
                json!({ "x": 1 }),
                Some(&make_ctx("p1", Some(clock.clone()))),
                None
            )
            .await
            .is_err());
    }
    assert_eq!(dispatched.load(Ordering::SeqCst), 2);
    assert_eq!(
        guard.get_state("p1", "mod.cb", Some("c1")),
        CircuitBreakerState::Open
    );

    let err3 = ex
        .call(
            "mod.cb",
            json!({ "x": 1 }),
            Some(&make_ctx("p1", Some(clock.clone()))),
            None,
        )
        .await
        .expect_err("expected CIRCUIT_BREAKER_OPEN");
    assert_eq!(err3.wire_code(), "CIRCUIT_BREAKER_OPEN");
    assert_eq!(dispatched.load(Ordering::SeqCst), 2);

    // EX-02: Partition p2 is isolated
    *mode.lock().unwrap() = "ok".into();
    let out_p2 = ex
        .call(
            "mod.cb",
            json!({ "x": 7 }),
            Some(&make_ctx("p2", Some(clock.clone()))),
            None,
        )
        .await
        .expect("p2 allowed");
    assert_eq!(out_p2, json!({ "y": 7 }));

    // Recovery window -> HALF_OPEN -> success closes breaker
    clock.advance(120);
    assert_eq!(
        guard.get_state("p1", "mod.cb", Some("c1")),
        CircuitBreakerState::HalfOpen
    );
    let out_ok = ex
        .call(
            "mod.cb",
            json!({ "x": 9 }),
            Some(&make_ctx("p1", Some(clock.clone()))),
            None,
        )
        .await
        .expect("probe succeeds");
    assert_eq!(out_ok, json!({ "y": 9 }));
    assert_eq!(
        guard.get_state("p1", "mod.cb", Some("c1")),
        CircuitBreakerState::Closed
    );

    // EX-03: Intent audit failure does NOT trip breaker
    let guard2 = Arc::new(
        CircuitBreakerGuard::new(
            CircuitBreakerGuardConfig {
                open_threshold: 0.5,
                recovery_window_ms: 100,
                window_size: 4,
                min_samples: 1,
            },
            None,
            None,
        )
        .expect("valid circuit breaker config"),
    );
    let mut gov2 = GovernedConfig::default();
    gov2.authorizer = Some(Arc::new(AllowAuth));
    gov2.audit_sink = Some(Arc::new(FailSink));
    gov2.audit_failure_policy = AuditFailurePolicy::FailClosed;
    gov2.admission_guards = vec![guard2.clone()];
    let ex2 = Executor::in_memory_governed(Arc::clone(&reg), gov2);
    for _ in 0..3 {
        let e = ex2
            .call(
                "mod.cb",
                json!({ "x": 1 }),
                Some(&make_ctx("p1", None)),
                None,
            )
            .await
            .expect_err("expected AUDIT_RESERVATION_FAILED");
        assert_eq!(e.wire_code(), "AUDIT_RESERVATION_FAILED");
    }
    assert_eq!(
        guard2.get_state("p1", "mod.cb", Some("c1")),
        CircuitBreakerState::Closed
    );
}

#[tokio::test]
async fn w6_ex05_ex06_ex07_outer_retry_driver() {
    let clock = Arc::new(FakeClock::new(1000, None));
    let make_fail = |code: &str,
                     exec: ExecutionState,
                     audit: AuditStatus,
                     retryable: bool|
     -> InvocationOutcome<Value> {
        InvocationOutcome {
            invocation_id: "inv-1".into(),
            attempt_id: "att-1".into(),
            trace_id: "t1".into(),
            status: InvocationStatus::Failed,
            audit_id: if audit == AuditStatus::Disabled {
                None
            } else {
                Some("aud-1".into())
            },
            audit_status: audit,
            idempotency_key: None,
            execution_state: exec,
            executed: match exec {
                ExecutionState::NotExecuted => Some(false),
                ExecutionState::Executed => Some(true),
                ExecutionState::Unknown => None,
            },
            module_outcome: if exec == ExecutionState::NotExecuted {
                ModuleOutcome::Unknown
            } else {
                ModuleOutcome::Error
            },
            commit_state: CommitState::NotApplicable,
            module_error_code: None,
            retryable,
            output: None,
            error: Some(OutcomeError {
                code: code.into(),
                message: "err".into(),
            }),
            approval: None,
            recovery: Some(OutcomeRecovery {
                action: apcore::outcome::RecoveryAction::Retry,
            }),
            diagnostics: vec![],
        }
    };

    assert!(should_retry_outcome(&make_fail(
        "CIRCUIT_BREAKER_OPEN",
        ExecutionState::NotExecuted,
        AuditStatus::Recorded,
        true
    )));
    assert!(should_retry_outcome(&make_fail(
        "RESOURCE_ACQUISITION_FAILED",
        ExecutionState::NotExecuted,
        AuditStatus::Disabled,
        true
    )));
    assert!(!should_retry_outcome(&make_fail(
        "CIRCUIT_BREAKER_OPEN",
        ExecutionState::Executed,
        AuditStatus::Recorded,
        true
    )));
    assert!(!should_retry_outcome(&make_fail(
        "CIRCUIT_BREAKER_OPEN",
        ExecutionState::Unknown,
        AuditStatus::Recorded,
        true
    )));
    assert!(!should_retry_outcome(&make_fail(
        "CIRCUIT_BREAKER_OPEN",
        ExecutionState::NotExecuted,
        AuditStatus::ReservationFailed,
        true
    )));
    assert!(!should_retry_outcome(&make_fail(
        "ACL_DENIED",
        ExecutionState::NotExecuted,
        AuditStatus::Recorded,
        true
    )));

    let driver = OuterRetryDriver::new(
        OuterRetryConfig {
            max_retries: 2,
            strategy: OuterRetryStrategy::Fixed,
            base_delay_ms: 0,
            max_delay_ms: 0,
            jitter: false,
        },
        Some(clock.clone()),
    );

    let attempts = Arc::new(AtomicUsize::new(0));
    let a1 = Arc::clone(&attempts);
    let res = driver
        .run(
            move |attempt| {
                let a = Arc::clone(&a1);
                let f = make_fail(
                    "CIRCUIT_BREAKER_OPEN",
                    ExecutionState::NotExecuted,
                    AuditStatus::Recorded,
                    true,
                );
                async move {
                    a.fetch_add(1, Ordering::SeqCst);
                    if attempt < 2 {
                        f
                    } else {
                        InvocationOutcome {
                            invocation_id: "inv-1".into(),
                            attempt_id: format!("att-{attempt}"),
                            trace_id: "t1".into(),
                            status: InvocationStatus::Succeeded,
                            audit_id: Some("aud-ok".into()),
                            audit_status: AuditStatus::Recorded,
                            idempotency_key: None,
                            execution_state: ExecutionState::Executed,
                            executed: Some(true),
                            module_outcome: ModuleOutcome::Ok,
                            commit_state: CommitState::NotApplicable,
                            module_error_code: None,
                            retryable: false,
                            output: Some(json!({ "ok": true })),
                            error: None,
                            approval: None,
                            recovery: None,
                            diagnostics: vec![],
                        }
                    }
                }
            },
            None,
            false,
        )
        .await
        .unwrap();
    assert_eq!(res.status, InvocationStatus::Succeeded);
    assert_eq!(attempts.load(Ordering::SeqCst), 3);

    // EX-07: Single retry owner disables inner retries
    attempts.store(0, Ordering::SeqCst);
    let a2 = Arc::clone(&attempts);
    let res_single = driver
        .run(
            move |_| {
                let a = Arc::clone(&a2);
                let f = make_fail(
                    "CIRCUIT_BREAKER_OPEN",
                    ExecutionState::NotExecuted,
                    AuditStatus::Recorded,
                    true,
                );
                async move {
                    a.fetch_add(1, Ordering::SeqCst);
                    f
                }
            },
            None,
            true,
        )
        .await
        .unwrap();
    assert_eq!(res_single.status, InvocationStatus::Failed);
    assert_eq!(attempts.load(Ordering::SeqCst), 1);

    // Cancellable sleep aborts immediately
    let slow_driver = OuterRetryDriver::new(
        OuterRetryConfig {
            max_retries: 2,
            strategy: OuterRetryStrategy::Fixed,
            base_delay_ms: 500,
            max_delay_ms: 500,
            jitter: false,
        },
        Some(clock.clone()),
    );
    let tok = CancelToken::new();
    let entered = Arc::new(Notify::new());
    let e_clone = Arc::clone(&entered);
    let tok_cancel = tok.clone();
    tokio::spawn(async move {
        e_clone.notified().await;
        tokio::task::yield_now().await;
        tok_cancel.cancel();
    });
    attempts.store(0, Ordering::SeqCst);
    let a3 = Arc::clone(&attempts);
    let res_c = slow_driver
        .run(
            move |_| {
                let a = Arc::clone(&a3);
                let e = Arc::clone(&entered);
                let f = make_fail(
                    "CIRCUIT_BREAKER_OPEN",
                    ExecutionState::NotExecuted,
                    AuditStatus::Recorded,
                    true,
                );
                async move {
                    a.fetch_add(1, Ordering::SeqCst);
                    e.notify_one();
                    f
                }
            },
            Some(&tok),
            false,
        )
        .await
        .unwrap();
    assert_eq!(res_c.status, InvocationStatus::Failed);
    assert_eq!(attempts.load(Ordering::SeqCst), 1);
}
