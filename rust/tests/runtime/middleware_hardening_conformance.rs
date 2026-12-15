//! Conformance driver for `middleware_hardening.json` (circuit-breaker cases).
//!
//! Migrated in Kit 0.3.0 §3.2 to Step 8 [`CircuitBreakerGuard`] (`AdmissionGuard` /
//! `AdmissionPermit`): open at threshold, short-circuit while open, a single
//! half-open probe, and close on a successful probe. A `FakeClock` makes each
//! transition deterministic.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde_json::{json, Value};

use apcore::audit::{AuditStatus, CommitState, ExecutionState, ModuleOutcome};
use apcore::clock::{Clock, FakeClock};
use apcore::errors::ErrorCode;
use apcore::resources::{AdmissionGuard, AdmissionView, PermitOutcomeFacts};
use apcore_kit::runtime::{
    ApCoreEvent, CircuitBreakerGuard, CircuitBreakerGuardConfig, CircuitBreakerState, EventEmitter,
    EventRetryConfig, EventSubscriber,
};

use crate::runtime_fixture_common::load_fixture;

fn case<'a>(fixture: &'a Value, id: &str) -> &'a Value {
    fixture["test_cases"]
        .as_array()
        .expect("test_cases array")
        .iter()
        .find(|case| case["id"].as_str() == Some(id))
        .unwrap_or_else(|| panic!("fixture is missing case {id}"))
}

#[derive(Debug)]
struct EventRecorder {
    events: Arc<Mutex<Vec<ApCoreEvent>>>,
}

#[async_trait]
impl EventSubscriber for EventRecorder {
    fn event_pattern(&self) -> &str {
        "apcore.circuit.*"
    }
    fn retry_config(&self) -> EventRetryConfig {
        EventRetryConfig {
            max_attempts: 1,
            initial_backoff_ms: 1,
            max_backoff_ms: 1,
            backoff_multiplier: 1.0,
        }
    }
    async fn on_event(&self, event: &ApCoreEvent) -> Result<(), String> {
        self.events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(event.clone());
        Ok(())
    }
}

fn view_for(module_id: &str, caller_id: &str) -> AdmissionView {
    AdmissionView {
        partition_id: "default".to_string(),
        module_id: module_id.to_string(),
        caller_id: Some(caller_id.to_string()),
        attempt_id: "att-1".to_string(),
        generation: 1,
        remaining_ms: None,
    }
}

fn ok_facts() -> PermitOutcomeFacts {
    PermitOutcomeFacts {
        dispatched: true,
        execution_state: ExecutionState::Executed,
        module_outcome: ModuleOutcome::Ok,
        commit_state: CommitState::NotApplicable,
        audit_status: AuditStatus::Recorded,
        error_code: None,
        timed_out: false,
        cancelled: false,
    }
}

fn err_facts() -> PermitOutcomeFacts {
    PermitOutcomeFacts {
        dispatched: true,
        execution_state: ExecutionState::Executed,
        module_outcome: ModuleOutcome::Error,
        commit_state: CommitState::NotApplicable,
        audit_status: AuditStatus::Recorded,
        error_code: Some("MODULE_EXECUTE_ERROR".to_string()),
        timed_out: false,
        cancelled: false,
    }
}

fn breaker(
    emitter: Option<Arc<EventEmitter>>,
    window_size: usize,
    min_samples: usize,
) -> (CircuitBreakerGuard, Arc<FakeClock>) {
    let clock = Arc::new(FakeClock::new(1_000, Some(1_000)));
    let guard = CircuitBreakerGuard::new(
        CircuitBreakerGuardConfig {
            open_threshold: 0.5,
            recovery_window_ms: 30_000,
            window_size,
            min_samples,
        },
        Some(Arc::clone(&clock) as Arc<dyn Clock>),
        emitter,
    )
    .expect("valid circuit breaker config");
    (guard, clock)
}

/// Drive the circuit OPEN with the fixture's 4 successes + 6 errors against a
/// 10-sample window.
fn drive_open(guard: &CircuitBreakerGuard, module_id: &str, caller_id: &str) {
    let view = view_for(module_id, caller_id);
    for _ in 0..4 {
        let permit = guard
            .acquire(&view)
            .expect("closed circuit admits the call");
        permit.record_outcome(&ok_facts());
        permit.release_capacity();
    }
    for _ in 0..6 {
        let permit = guard
            .acquire(&view)
            .expect("circuit still closed before the threshold");
        permit.record_outcome(&err_facts());
        permit.release_capacity();
    }
}

#[tokio::test]
async fn case_circuit_breaker_opens_at_threshold() {
    let fixture = load_fixture("middleware_hardening.json");
    let case = case(&fixture, "circuit_breaker_opens_at_threshold");
    let input = &case["input"];

    let module_id = input["module_id"].as_str().unwrap();
    let caller_id = input["caller_id"].as_str().unwrap();
    let window_size = usize::try_from(input["window_size"].as_u64().unwrap()).unwrap();

    let events = Arc::new(Mutex::new(Vec::new()));
    let emitter = Arc::new(EventEmitter::new());
    emitter.subscribe(Arc::new(EventRecorder {
        events: Arc::clone(&events),
    }));

    let (guard, _clock) = breaker(Some(Arc::clone(&emitter)), window_size, window_size);
    drive_open(&guard, module_id, caller_id);

    assert_eq!(
        guard.get_state("default", module_id, Some(caller_id)),
        CircuitBreakerState::Open
    );
    assert_eq!(
        case["expected"]["circuit_state"].as_str(),
        Some(CircuitBreakerState::Open.as_str())
    );

    assert!(emitter.flush(1000).await);
    let events = events.lock().unwrap();
    assert!(
        events
            .iter()
            .any(|event| event.event_type == "apcore.circuit.opened"),
        "opening the circuit must emit apcore.circuit.opened, got {:?}",
        events
            .iter()
            .map(|event| &event.event_type)
            .collect::<Vec<_>>()
    );
}

#[tokio::test]
async fn case_circuit_breaker_short_circuits_open() {
    let fixture = load_fixture("middleware_hardening.json");
    let case = case(&fixture, "circuit_breaker_short_circuits_open");
    let input = &case["input"];

    let module_id = input["module_id"].as_str().unwrap();
    let caller_id = input["caller_id"].as_str().unwrap();
    let (guard, clock) = breaker(None, 10, 10);
    drive_open(&guard, module_id, caller_id);
    assert_eq!(
        guard.get_state("default", module_id, Some(caller_id)),
        CircuitBreakerState::Open
    );

    // Still inside the recovery window.
    clock.advance(i64::try_from(input["ms_since_opened"].as_u64().unwrap()).unwrap());
    assert_eq!(
        guard.get_state("default", module_id, Some(caller_id)),
        CircuitBreakerState::Open
    );

    let view = view_for(module_id, caller_id);
    let mut module_reached = false;
    let result = guard.acquire(&view);
    if result.is_ok() {
        module_reached = true;
    }
    let error = result.expect_err("an OPEN circuit must short-circuit the call");
    assert_eq!(error.code, ErrorCode::official("CIRCUIT_BREAKER_OPEN"));
    assert_eq!(
        serde_json::to_value(error.code).unwrap(),
        json!(case["expected"]["error_code"].as_str().unwrap())
    );
    assert_eq!(case["expected"]["module_reached"].as_bool(), Some(false));
    assert!(!module_reached);
}

#[tokio::test]
async fn case_circuit_breaker_half_open_probe() {
    let fixture = load_fixture("middleware_hardening.json");
    let case = case(&fixture, "circuit_breaker_half_open_probe");
    let input = &case["input"];

    let module_id = input["module_id"].as_str().unwrap();
    let caller_id = input["caller_id"].as_str().unwrap();
    let (guard, clock) = breaker(None, 10, 10);
    drive_open(&guard, module_id, caller_id);

    clock.advance(i64::try_from(input["ms_since_opened"].as_u64().unwrap()).unwrap());
    assert_eq!(
        guard.get_state("default", module_id, Some(caller_id)),
        CircuitBreakerState::HalfOpen
    );

    let view = view_for(module_id, caller_id);
    let _first_permit = guard
        .acquire(&view)
        .expect("the single half-open probe is admitted");
    assert_eq!(case["expected"]["probe_call_allowed"].as_bool(), Some(true));

    // A concurrent second probe must be rejected while the first is in flight.
    let error = guard
        .acquire(&view)
        .expect_err("a second concurrent probe must be rejected");
    assert_eq!(error.code, ErrorCode::official("CIRCUIT_BREAKER_OPEN"));
    assert_eq!(case["expected"]["max_concurrent_probes"].as_u64(), Some(1));
}

#[tokio::test]
async fn case_circuit_breaker_closes_on_success() {
    let fixture = load_fixture("middleware_hardening.json");
    let case = case(&fixture, "circuit_breaker_closes_on_success");
    let input = &case["input"];

    let module_id = input["module_id"].as_str().unwrap();
    let caller_id = input["caller_id"].as_str().unwrap();
    assert_eq!(input["probe_result"].as_str(), Some("success"));

    let events = Arc::new(Mutex::new(Vec::new()));
    let emitter = Arc::new(EventEmitter::new());
    emitter.subscribe(Arc::new(EventRecorder {
        events: Arc::clone(&events),
    }));

    let (guard, clock) = breaker(Some(Arc::clone(&emitter)), 10, 10);
    drive_open(&guard, module_id, caller_id);

    // Move past the recovery window so the probe is admitted.
    clock.advance(35_000);
    assert_eq!(
        guard.get_state("default", module_id, Some(caller_id)),
        CircuitBreakerState::HalfOpen
    );

    let view = view_for(module_id, caller_id);
    let permit = guard.acquire(&view).expect("half-open probe admitted");
    permit.record_outcome(&ok_facts());
    permit.release_capacity();

    assert_eq!(
        guard.get_state("default", module_id, Some(caller_id)),
        CircuitBreakerState::Closed
    );
    assert_eq!(
        case["expected"]["circuit_state"].as_str(),
        Some(CircuitBreakerState::Closed.as_str())
    );

    assert!(emitter.flush(1000).await);
    let events = events.lock().unwrap();
    assert!(
        events
            .iter()
            .any(|event| event.event_type == "apcore.circuit.closed"),
        "closing the circuit must emit apcore.circuit.closed, got {:?}",
        events
            .iter()
            .map(|event| &event.event_type)
            .collect::<Vec<_>>()
    );
}
