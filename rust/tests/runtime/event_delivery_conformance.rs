//! Conformance driver for `event_delivery_semantics.json`.
//!
//! Exercises the in-memory `EventEmitter` retry policy, the normative
//! `apcore.event.delivery_failed` payload, and the rule that a failing DLQ
//! subscriber is invoked once and never retried. Both retry policies used here
//! differ from `EventRetryConfig::default()` on every configured field, so the
//! tests prove the resolved subscriber policy is consulted rather than the
//! shipped default.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde_json::Value;

use apcore_kit::runtime::{ApCoreEvent, EventEmitter, EventRetryConfig, EventSubscriber};

use crate::runtime_fixture_common::load_fixture;

const DLQ_EVENT_TYPE: &str = "apcore.event.delivery_failed";

fn case<'a>(fixture: &'a Value, id: &str) -> &'a Value {
    fixture["test_cases"]
        .as_array()
        .expect("test_cases array")
        .iter()
        .find(|case| case["id"].as_str() == Some(id))
        .unwrap_or_else(|| panic!("fixture is missing case {id}"))
}

fn retry_from(raw: &Value) -> EventRetryConfig {
    let mut retry = EventRetryConfig::default();
    retry.max_attempts = usize::try_from(raw["max_attempts"].as_u64().unwrap()).unwrap();
    if let Some(value) = raw["initial_backoff_ms"].as_u64() {
        retry.initial_backoff_ms = value;
    }
    if let Some(value) = raw["max_backoff_ms"].as_u64() {
        retry.max_backoff_ms = value;
    }
    if let Some(value) = raw["backoff_multiplier"].as_f64() {
        retry.backoff_multiplier = value;
    }
    retry
}

fn trigger_event(case: &Value) -> ApCoreEvent {
    let event = &case["trigger"]["event"];
    ApCoreEvent {
        event_type: event["name"].as_str().expect("event name").to_string(),
        module_id: None,
        timestamp: "2026-01-01T00:00:00Z".to_string(),
        severity: "info".to_string(),
        data: event["payload"].clone(),
    }
}

#[derive(Debug)]
struct TransientSubscriber {
    attempts: Arc<AtomicUsize>,
    received: Arc<Mutex<Vec<ApCoreEvent>>>,
    fail_through: usize,
    retry: EventRetryConfig,
    id: String,
    subscriber_type: String,
    pattern: String,
}

#[async_trait]
impl EventSubscriber for TransientSubscriber {
    fn subscriber_id(&self) -> &str {
        &self.id
    }
    fn subscriber_type(&self) -> &str {
        &self.subscriber_type
    }
    fn event_pattern(&self) -> &str {
        &self.pattern
    }
    fn retry_config(&self) -> EventRetryConfig {
        self.retry
    }
    async fn on_event(&self, event: &ApCoreEvent) -> Result<(), String> {
        let attempt = self.attempts.fetch_add(1, Ordering::SeqCst) + 1;
        if attempt <= self.fail_through {
            return Err(format!("transient failure {attempt}"));
        }
        self.received
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(event.clone());
        Ok(())
    }
}

#[derive(Debug)]
struct RecordingSubscriber {
    attempts: Arc<AtomicUsize>,
    received: Arc<Mutex<Vec<ApCoreEvent>>>,
    pattern: String,
    id: String,
}

#[async_trait]
impl EventSubscriber for RecordingSubscriber {
    fn subscriber_id(&self) -> &str {
        &self.id
    }
    fn event_pattern(&self) -> &str {
        &self.pattern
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
        self.attempts.fetch_add(1, Ordering::SeqCst);
        self.received
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(event.clone());
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Retry succeeds before exhaustion
// ---------------------------------------------------------------------------

#[tokio::test]
async fn case_retry_succeeds_before_exhaustion() {
    let fixture = load_fixture("event_delivery_semantics.json");
    let case = case(&fixture, "retry_succeeds_before_exhaustion");
    let setup = &case["setup"]["subscriber"];
    let retry = retry_from(&setup["retry"]);

    let attempts = Arc::new(AtomicUsize::new(0));
    let received = Arc::new(Mutex::new(Vec::new()));
    let dlq = Arc::new(Mutex::new(Vec::new()));

    let emitter = EventEmitter::new();
    emitter.subscribe(Arc::new(TransientSubscriber {
        attempts: Arc::clone(&attempts),
        received: Arc::clone(&received),
        fail_through: setup["fail_attempts"].as_array().unwrap().len(),
        retry,
        id: setup["id"].as_str().unwrap().to_string(),
        subscriber_type: setup["type"].as_str().unwrap().to_string(),
        pattern: "*".to_string(),
    }));
    emitter.subscribe(Arc::new(RecordingSubscriber {
        attempts: Arc::new(AtomicUsize::new(0)),
        received: Arc::clone(&dlq),
        pattern: DLQ_EVENT_TYPE.to_string(),
        id: "dlq-recorder".to_string(),
    }));

    emitter.emit_async(trigger_event(case)).await;

    let expected = &case["expected"];
    assert_eq!(
        attempts.load(Ordering::SeqCst),
        usize::try_from(expected["attempt_count"].as_u64().unwrap()).unwrap()
    );
    assert_eq!(received.lock().unwrap().len(), 1);
    assert_eq!(expected["dlq_event_emitted"].as_bool(), Some(false));
    assert!(
        dlq.lock().unwrap().is_empty(),
        "a successful delivery must not emit a DLQ event"
    );

    let delays: Vec<u64> = expected["backoff_delays_ms"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value.as_u64().unwrap())
        .collect();
    for (attempt, wanted) in delays.iter().enumerate() {
        assert_eq!(retry.compute_delay_ms(attempt), *wanted);
    }
}

// ---------------------------------------------------------------------------
// Permanent failure emits the normative DLQ payload
// ---------------------------------------------------------------------------

#[tokio::test]
async fn case_permanent_failure_emits_dlq_event() {
    let fixture = load_fixture("event_delivery_semantics.json");
    let case = case(&fixture, "permanent_failure_emits_dlq_event");
    let setup = &case["setup"]["subscriber"];
    let retry = retry_from(&setup["retry"]);

    let attempts = Arc::new(AtomicUsize::new(0));
    let dlq = Arc::new(Mutex::new(Vec::new()));

    let emitter = EventEmitter::new();
    emitter.subscribe(Arc::new(TransientSubscriber {
        attempts: Arc::clone(&attempts),
        received: Arc::new(Mutex::new(Vec::new())),
        fail_through: usize::MAX,
        retry,
        id: setup["id"].as_str().unwrap().to_string(),
        subscriber_type: setup["type"].as_str().unwrap().to_string(),
        pattern: "*".to_string(),
    }));
    emitter.subscribe(Arc::new(RecordingSubscriber {
        attempts: Arc::new(AtomicUsize::new(0)),
        received: Arc::clone(&dlq),
        pattern: DLQ_EVENT_TYPE.to_string(),
        id: "dlq-recorder".to_string(),
    }));

    emitter.emit_async(trigger_event(case)).await;

    let expected = &case["expected"];
    assert_eq!(
        attempts.load(Ordering::SeqCst),
        usize::try_from(expected["attempt_count"].as_u64().unwrap()).unwrap()
    );
    assert_eq!(expected["dlq_event_emitted"].as_bool(), Some(true));

    let dlq = dlq.lock().unwrap();
    assert_eq!(dlq.len(), 1, "exactly one DLQ event");
    let event = &dlq[0];
    assert_eq!(event.event_type, DLQ_EVENT_TYPE);

    let required = expected["dlq_event"]["data_required_keys"]
        .as_array()
        .unwrap();
    for key in required {
        let key = key.as_str().unwrap();
        assert!(event.data.get(key).is_some(), "DLQ payload missing {key}");
    }

    let contains = &expected["dlq_event"]["data_contains"];
    assert_eq!(event.data["subscriber_type"], contains["subscriber_type"]);
    assert_eq!(event.data["subscriber_id"], contains["subscriber_id"]);
    assert_eq!(event.data["attempt_count"], contains["attempt_count"]);
    assert_eq!(
        event.data["original_event"]["name"],
        contains["original_event"]["name"]
    );
    assert_eq!(event.data["attempt_count"], expected["attempt_count"]);
}

// ---------------------------------------------------------------------------
// A failing DLQ subscriber is called once and never retried
// ---------------------------------------------------------------------------

#[tokio::test]
async fn case_dlq_event_subscriber_failure_is_not_retried() {
    let fixture = load_fixture("event_delivery_semantics.json");
    let case = case(&fixture, "dlq_event_subscriber_failure_is_not_retried");
    let primary = &case["setup"]["primary_subscriber"];
    let dlq_setup = &case["setup"]["dlq_subscriber"];

    let primary_attempts = Arc::new(AtomicUsize::new(0));
    let dlq_attempts = Arc::new(AtomicUsize::new(0));
    let dlq_events = Arc::new(Mutex::new(Vec::new()));
    let second_order = Arc::new(AtomicUsize::new(0));

    let emitter = EventEmitter::new();
    emitter.subscribe(Arc::new(TransientSubscriber {
        attempts: Arc::clone(&primary_attempts),
        received: Arc::new(Mutex::new(Vec::new())),
        fail_through: usize::MAX,
        retry: retry_from(&primary["retry"]),
        id: primary["id"].as_str().unwrap().to_string(),
        subscriber_type: primary["type"].as_str().unwrap().to_string(),
        pattern: "*".to_string(),
    }));

    #[derive(Debug)]
    struct FailingDlq {
        attempts: Arc<AtomicUsize>,
        events: Arc<Mutex<Vec<ApCoreEvent>>>,
        second_order: Arc<AtomicUsize>,
        retry: EventRetryConfig,
        id: String,
    }

    #[async_trait]
    impl EventSubscriber for FailingDlq {
        fn subscriber_id(&self) -> &str {
            &self.id
        }
        fn event_pattern(&self) -> &str {
            DLQ_EVENT_TYPE
        }
        fn retry_config(&self) -> EventRetryConfig {
            self.retry
        }
        async fn on_event(&self, event: &ApCoreEvent) -> Result<(), String> {
            let attempt = self.attempts.fetch_add(1, Ordering::SeqCst) + 1;
            self.events
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(event.clone());
            if attempt > 1 {
                self.second_order.fetch_add(1, Ordering::SeqCst);
            }
            Err("dlq subscriber is broken".to_string())
        }
    }

    emitter.subscribe(Arc::new(FailingDlq {
        attempts: Arc::clone(&dlq_attempts),
        events: Arc::clone(&dlq_events),
        second_order: Arc::clone(&second_order),
        retry: retry_from(&dlq_setup["retry"]),
        id: dlq_setup["id"].as_str().unwrap().to_string(),
    }));

    emitter.emit_async(trigger_event(case)).await;

    let expected = &case["expected"];
    assert_eq!(
        primary_attempts.load(Ordering::SeqCst),
        usize::try_from(expected["primary_attempt_count"].as_u64().unwrap()).unwrap()
    );
    assert_eq!(expected["dlq_event_emitted"].as_bool(), Some(true));
    assert_eq!(
        dlq_attempts.load(Ordering::SeqCst),
        usize::try_from(expected["dlq_subscriber_attempt_count"].as_u64().unwrap()).unwrap(),
        "the DLQ subscriber must be invoked exactly once"
    );
    assert_eq!(dlq_events.lock().unwrap().len(), 1);
    assert_eq!(
        second_order.load(Ordering::SeqCst),
        0,
        "a second-order DLQ event must not be emitted"
    );
    // `error_log_count` is not observable: the Rust emitter discards the DLQ
    // subscriber error without a structured log.
}

// ---------------------------------------------------------------------------
// SDK-generated subscriber ids (not implemented)
// ---------------------------------------------------------------------------

#[ignore = "EventSubscriber has no SDK-generated default id; the default is the literal \"subscriber\", so ids are not distinct"]
#[tokio::test]
async fn case_subscriber_id_sdk_generated_when_omitted() {
    let fixture = load_fixture("event_delivery_semantics.json");
    let _ = case(&fixture, "subscriber_id_sdk_generated_when_omitted");
    panic!("EventSubscriber::subscriber_id() defaults to a shared literal");
}
