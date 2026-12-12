//! Conformance driver for `middleware_hardening.json` (circuit-breaker cases).
//!
//! The fixture's tracing/context-namespace cases were retired in Kit 0.3; the
//! surviving cases pin the `CircuitBreakerMiddleware` state machine: open at
//! threshold, short-circuit while open, a single half-open probe, and close on
//! a successful probe. A `FakeClock` makes each transition deterministic.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde_json::{json, Value};

use apcore::clock::{Clock, FakeClock};
use apcore::context::Context;
use apcore::errors::{ErrorCode, ModuleError};
use apcore::middleware::Middleware;
use apcore_kit::runtime::{
    ApCoreEvent, CircuitBreakerMiddleware, CircuitBreakerOptions, CircuitBreakerState,
    EventEmitter, EventRetryConfig, EventSubscriber, CTX_CIRCUIT_STATE,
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

fn context_for(caller_id: &str) -> Context<Value> {
    let mut ctx = Context::anonymous();
    ctx.caller_id = Some(caller_id.to_string());
    ctx
}

fn breaker(
    emitter: Option<EventEmitter>,
    window_size: usize,
    min_samples: usize,
) -> (CircuitBreakerMiddleware, Arc<FakeClock>) {
    let clock = Arc::new(FakeClock::new(1_000, Some(1_000)));
    let middleware = CircuitBreakerMiddleware::new(CircuitBreakerOptions {
        open_threshold: 0.5,
        recovery_window_ms: 30_000,
        window_size,
        min_samples,
        priority: 100,
        emitter,
        clock: Some(Arc::clone(&clock) as Arc<dyn Clock>),
    });
    (middleware, clock)
}

/// Drive the circuit OPEN with the fixture's 4 successes + 6 errors against a
/// 10-sample window.
async fn drive_open(middleware: &CircuitBreakerMiddleware, module_id: &str, caller_id: &str) {
    let ctx = context_for(caller_id);
    for _ in 0..4 {
        middleware
            .before(module_id, json!({}), &ctx)
            .await
            .expect("closed circuit admits the call");
        middleware
            .after(module_id, json!({}), json!({}), &ctx)
            .await
            .expect("success recorded");
    }
    for _ in 0..6 {
        middleware
            .before(module_id, json!({}), &ctx)
            .await
            .expect("circuit still closed before the threshold");
        middleware
            .on_error(
                module_id,
                json!({}),
                &ModuleError::new(ErrorCode::ModuleExecuteError, "probe failure"),
                &ctx,
            )
            .await
            .expect("failure recorded");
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
    let emitter = EventEmitter::new();
    emitter.subscribe(Arc::new(EventRecorder {
        events: Arc::clone(&events),
    }));

    // The fixture does not carry `min_samples`; Python pins it to the window
    // size so the threshold is evaluated on a full window.
    let (middleware, _clock) = breaker(Some(emitter), window_size, window_size);
    drive_open(&middleware, module_id, caller_id).await;

    assert_eq!(
        middleware.get_state(module_id, Some(caller_id)),
        CircuitBreakerState::Open
    );
    assert_eq!(
        case["expected"]["circuit_state"].as_str(),
        Some(CircuitBreakerState::Open.as_str())
    );

    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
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
    let (middleware, clock) = breaker(None, 10, 10);
    drive_open(&middleware, module_id, caller_id).await;
    assert_eq!(
        middleware.get_state(module_id, Some(caller_id)),
        CircuitBreakerState::Open
    );

    // Still inside the recovery window.
    clock.advance(i64::try_from(input["ms_since_opened"].as_u64().unwrap()).unwrap());
    assert_eq!(
        middleware.get_state(module_id, Some(caller_id)),
        CircuitBreakerState::Open
    );

    let ctx = context_for(caller_id);
    let mut module_reached = false;
    let result = middleware.before(module_id, json!({}), &ctx).await;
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
    assert_eq!(
        ctx.data.read().get(CTX_CIRCUIT_STATE).cloned(),
        Some(json!("OPEN"))
    );
}

#[tokio::test]
async fn case_circuit_breaker_half_open_probe() {
    let fixture = load_fixture("middleware_hardening.json");
    let case = case(&fixture, "circuit_breaker_half_open_probe");
    let input = &case["input"];

    let module_id = input["module_id"].as_str().unwrap();
    let caller_id = input["caller_id"].as_str().unwrap();
    let (middleware, clock) = breaker(None, 10, 10);
    drive_open(&middleware, module_id, caller_id).await;

    clock.advance(i64::try_from(input["ms_since_opened"].as_u64().unwrap()).unwrap());
    assert_eq!(
        middleware.get_state(module_id, Some(caller_id)),
        CircuitBreakerState::HalfOpen
    );

    let first = context_for(caller_id);
    middleware
        .before(module_id, json!({}), &first)
        .await
        .expect("the single half-open probe is admitted");
    assert_eq!(case["expected"]["probe_call_allowed"].as_bool(), Some(true));

    // A concurrent second probe must be rejected while the first is in flight.
    let second = context_for(caller_id);
    let error = middleware
        .before(module_id, json!({}), &second)
        .await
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
    let emitter = EventEmitter::new();
    emitter.subscribe(Arc::new(EventRecorder {
        events: Arc::clone(&events),
    }));

    let (middleware, clock) = breaker(Some(emitter), 10, 10);
    drive_open(&middleware, module_id, caller_id).await;

    // Move past the recovery window so the probe is admitted.
    clock.advance(35_000);
    assert_eq!(
        middleware.get_state(module_id, Some(caller_id)),
        CircuitBreakerState::HalfOpen
    );

    let ctx = context_for(caller_id);
    middleware
        .before(module_id, json!({}), &ctx)
        .await
        .expect("half-open probe admitted");
    middleware
        .after(module_id, json!({}), json!({"ok": true}), &ctx)
        .await
        .expect("successful probe recorded");

    assert_eq!(
        middleware.get_state(module_id, Some(caller_id)),
        CircuitBreakerState::Closed
    );
    assert_eq!(
        case["expected"]["circuit_state"].as_str(),
        Some(CircuitBreakerState::Closed.as_str())
    );

    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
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
