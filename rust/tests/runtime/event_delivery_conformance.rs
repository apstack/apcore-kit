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
use tracing::instrument::WithSubscriber;
use tracing_subscriber::prelude::*;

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

    struct ErrorCounter(Arc<AtomicUsize>);
    impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for ErrorCounter {
        fn on_event(
            &self,
            event: &tracing::Event<'_>,
            _: tracing_subscriber::layer::Context<'_, S>,
        ) {
            if *event.metadata().level() == tracing::Level::ERROR
                && event.metadata().target() == "apcore_kit::runtime::events"
            {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }
    }
    let error_logs = Arc::new(AtomicUsize::new(0));
    let subscriber = tracing_subscriber::registry().with(ErrorCounter(Arc::clone(&error_logs)));
    emitter
        .emit_async(trigger_event(case))
        .with_subscriber(subscriber)
        .await;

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
    assert_eq!(
        error_logs.load(Ordering::SeqCst) as u64,
        expected["error_log_count"].as_u64().unwrap(),
    );
}

// ---------------------------------------------------------------------------
// SDK-generated subscriber ids
// ---------------------------------------------------------------------------

#[tokio::test]
async fn case_subscriber_id_sdk_generated_when_omitted() {
    let fixture = load_fixture("event_delivery_semantics.json");
    let case = case(&fixture, "subscriber_id_sdk_generated_when_omitted");
    let expected = &case["expected"];
    let emitter = EventEmitter::new();
    let events = Arc::new(Mutex::new(Vec::new()));
    emitter.subscribe(Arc::new(RecordingSubscriber {
        attempts: Arc::new(AtomicUsize::new(0)),
        received: Arc::clone(&events),
        pattern: DLQ_EVENT_TYPE.to_owned(),
        id: "dlq-recorder".to_owned(),
    }));

    #[derive(Debug)]
    struct AnonymousSubscriber {
        subscriber_type: String,
        retry: EventRetryConfig,
    }

    #[async_trait]
    impl EventSubscriber for AnonymousSubscriber {
        fn subscriber_type(&self) -> &str {
            &self.subscriber_type
        }

        fn retry_config(&self) -> EventRetryConfig {
            self.retry
        }

        async fn on_event(&self, _: &ApCoreEvent) -> Result<(), String> {
            Err("anonymous subscriber failed".into())
        }
    }

    for setup in case["setup"]["subscribers"].as_array().unwrap() {
        emitter.subscribe(Arc::new(AnonymousSubscriber {
            subscriber_type: setup["type"].as_str().unwrap().to_owned(),
            retry: retry_from(&setup["retry"]),
        }));
    }
    emitter.emit_async(trigger_event(case)).await;

    let ids = || {
        events
            .lock()
            .unwrap()
            .drain(..)
            .map(|event| {
                event.data["subscriber_id"]
                    .as_str()
                    .filter(|id| !id.is_empty())
                    .unwrap()
                    .to_owned()
            })
            .collect::<Vec<_>>()
    };
    let first = ids();
    assert_eq!(
        first.len() as u64,
        expected["dlq_events_emitted"].as_u64().unwrap()
    );
    let distinct = first.iter().collect::<std::collections::HashSet<_>>().len() == first.len();
    assert_eq!(
        distinct,
        expected["subscriber_ids_distinct"].as_bool().unwrap()
    );

    emitter.emit_async(trigger_event(case)).await;
    assert_eq!(
        ids(),
        first,
        "generated subscriber IDs stay stable across deliveries"
    );
}

#[tokio::test]
async fn registry_event_from_sync_thread_retries_and_drains_to_dlq() {
    use apcore::{Context, Module, ModuleError, Registry};
    use apcore_kit::runtime::attach_registry_observer;
    use serde_json::json;

    struct Probe;

    #[async_trait]
    impl Module for Probe {
        fn input_schema(&self) -> Value {
            json!({"type": "object"})
        }

        fn output_schema(&self) -> Value {
            json!({"type": "object"})
        }

        fn description(&self) -> &str {
            "Registry observation probe"
        }

        async fn execute(
            &self,
            inputs: Value,
            _context: &Context<Value>,
        ) -> Result<Value, ModuleError> {
            Ok(inputs)
        }
    }

    let emitter = EventEmitter::new();
    let attempts = Arc::new(AtomicUsize::new(0));
    let errors = Arc::new(Mutex::new(Vec::new()));
    emitter.subscribe(Arc::new(TransientSubscriber {
        retry: EventRetryConfig {
            max_attempts: 2,
            initial_backoff_ms: 1,
            max_backoff_ms: 1,
            backoff_multiplier: 1.0,
        },
        fail_through: usize::MAX,
        attempts: Arc::clone(&attempts),
        received: Arc::new(Mutex::new(Vec::new())),
        id: "failing-host".into(),
        subscriber_type: "callback".into(),
        pattern: "apcore.registry.module_registered".into(),
    }));
    emitter.subscribe(Arc::new(RecordingSubscriber {
        attempts: Arc::new(AtomicUsize::new(0)),
        received: Arc::clone(&errors),
        pattern: DLQ_EVENT_TYPE.into(),
        id: "dlq".into(),
    }));
    let registry = Registry::new();
    let observer = attach_registry_observer(&registry, emitter.clone());
    std::thread::spawn(move || {
        registry
            .register_module("demo.probe", Box::new(Probe))
            .unwrap();
        assert!(registry.remove_observer(observer));
    })
    .join()
    .unwrap();

    emitter.shutdown();
    assert!(emitter.flush(1000).await);
    let events = errors.lock().unwrap();
    assert_eq!(attempts.load(Ordering::SeqCst), 2);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].data["subscriber_id"], "failing-host");
    assert_eq!(
        events[0].data["original_event"]["payload"]["module_id"],
        "demo.probe"
    );
}

#[tokio::test]
async fn subscription_handle_removes_one_registration_and_shutdown_stops_admission() {
    let emitter = EventEmitter::new();
    let attempts = Arc::new(AtomicUsize::new(0));
    let subscriber = Arc::new(RecordingSubscriber {
        attempts: Arc::clone(&attempts),
        received: Arc::new(Mutex::new(Vec::new())),
        pattern: "*".into(),
        id: "shared".into(),
    });
    let first = emitter.subscribe(subscriber.clone());
    emitter.subscribe(subscriber);
    assert!(emitter.unsubscribe_handle(first));
    assert!(!emitter.unsubscribe_handle(first));

    let fixture = load_fixture("event_delivery_semantics.json");
    let event = trigger_event(case(&fixture, "retry_succeeds_before_exhaustion"));
    emitter.emit(event.clone());
    emitter.shutdown();
    emitter.emit(event.clone());
    emitter.emit_async(event).await;
    assert!(emitter.flush(1000).await);
    assert_eq!(attempts.load(Ordering::SeqCst), 1);
}
