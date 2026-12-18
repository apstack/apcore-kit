//! Minimal in-memory `EventEmitter` and Core `Observer` bridge for `apcore_kit::runtime`.
//!
//! Retired in 0.3.0 (not included): webhook/file/stdout/filter subscribers,
//! subscriber factories, and duplicate event circuit breakers.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::runtime::{Handle, Runtime};
use tokio::sync::Notify;

use apcore::observer::{ObservationEvent, Observer};
use apcore::registry::Registry;

const DLQ_EVENT_TYPE: &str = "apcore.event.delivery_failed";

static DELIVERY_RUNTIME: OnceLock<std::io::Result<Runtime>> = OnceLock::new();

tokio::task_local! {
    static CURRENT_EMITTER: usize;
}

fn delivery_runtime() -> std::io::Result<Handle> {
    if let Ok(handle) = Handle::try_current() {
        return Ok(handle);
    }
    match DELIVERY_RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("apcore-kit-events")
            .enable_time()
            .build()
    }) {
        Ok(runtime) => Ok(runtime.handle().clone()),
        Err(error) => Err(std::io::Error::new(error.kind(), error.to_string())),
    }
}

/// Glob-dialect A25 matcher: `*` and `?` only; every other character is literal.
#[must_use]
pub fn match_glob_a25(pattern: &str, target: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = target.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star_idx: Option<usize> = None;
    let mut match_idx = 0usize;

    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_idx = Some(pi);
            match_idx = ti;
            pi += 1;
        } else if let Some(si) = star_idx {
            pi = si + 1;
            match_idx += 1;
            ti = match_idx;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApCoreEvent {
    pub event_type: String,
    pub module_id: Option<String>,
    pub timestamp: String,
    pub severity: String,
    pub data: Value,
}

#[derive(Debug, Clone, Copy)]
pub struct EventRetryConfig {
    pub max_attempts: usize,
    pub initial_backoff_ms: u64,
    pub max_backoff_ms: u64,
    pub backoff_multiplier: f64,
}

impl Default for EventRetryConfig {
    fn default() -> Self {
        Self {
            max_attempts: 3,
            initial_backoff_ms: 100,
            max_backoff_ms: 30_000,
            backoff_multiplier: 2.0,
        }
    }
}

impl EventRetryConfig {
    #[must_use]
    pub fn compute_delay_ms(&self, attempt: usize) -> u64 {
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            clippy::cast_precision_loss
        )]
        let raw = (self.initial_backoff_ms as f64) * self.backoff_multiplier.powi(attempt as i32);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let clamped = raw.max(0.0) as u64;
        clamped.min(self.max_backoff_ms)
    }
}

#[async_trait]
pub trait EventSubscriber: Send + Sync + std::fmt::Debug {
    /// An explicit subscription ID. An empty ID requests an emitter-generated ID.
    fn subscriber_id(&self) -> &str {
        ""
    }

    fn subscriber_type(&self) -> &str {
        "subscriber"
    }

    fn event_pattern(&self) -> &str {
        "*"
    }

    fn retry_config(&self) -> EventRetryConfig {
        EventRetryConfig::default()
    }

    async fn on_event(&self, event: &ApCoreEvent) -> Result<(), String>;
}

#[derive(Debug)]
struct RegisteredSubscriber {
    handle: SubscriberHandle,
    id: String,
    subscriber: Arc<dyn EventSubscriber>,
}

impl RegisteredSubscriber {
    async fn deliver_dlq(&self, event: &ApCoreEvent) {
        if self.subscriber.on_event(event).await.is_err() {
            tracing::error!(
                subscriber_id = %self.id,
                event_type = %event.event_type,
                "Subscriber failed to handle DLQ event; delivery discarded",
            );
        }
    }
}

/// Identifies a single subscription, including when IDs are shared.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SubscriberHandle(u64);

static NEXT_SUBSCRIPTION: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Default)]
struct DeliveryState {
    shutdown: bool,
    active: usize,
}

#[derive(Debug, Default)]
struct Deliveries {
    state: Mutex<DeliveryState>,
    completed: Notify,
}

impl Deliveries {
    fn begin(self: &Arc<Self>) -> Option<DeliveryGuard> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.shutdown {
            return None;
        }
        state.active += 1;
        Some(DeliveryGuard(Arc::clone(self)))
    }
}

struct DeliveryGuard(Arc<Deliveries>);

impl Drop for DeliveryGuard {
    fn drop(&mut self) {
        let mut state = self
            .0
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.active -= 1;
        if state.active == 0 {
            self.0.completed.notify_waiters();
        }
    }
}

#[derive(Default, Debug, Clone)]
pub struct EventEmitter {
    subscribers: Arc<Mutex<Vec<Arc<RegisteredSubscriber>>>>,
    deliveries: Arc<Deliveries>,
}

impl EventEmitter {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn subscribe(&self, subscriber: Arc<dyn EventSubscriber>) -> SubscriberHandle {
        let explicit_id = subscriber.subscriber_id();
        let mut subscriptions = self
            .subscribers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let id = if explicit_id.is_empty() {
            subscriptions
                .iter()
                .find(|entry| Arc::ptr_eq(&entry.subscriber, &subscriber))
                .map_or_else(
                    || uuid::Uuid::new_v4().to_string(),
                    |entry| entry.id.clone(),
                )
        } else {
            explicit_id.to_owned()
        };
        let handle = SubscriberHandle(NEXT_SUBSCRIPTION.fetch_add(1, Ordering::Relaxed));
        subscriptions.push(Arc::new(RegisteredSubscriber {
            handle,
            id,
            subscriber,
        }));
        handle
    }

    /// Remove one subscription by its registration handle.
    pub fn unsubscribe_handle(&self, handle: SubscriberHandle) -> bool {
        let removed = {
            let mut subscriptions = self
                .subscribers
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            subscriptions
                .iter()
                .position(|sub| sub.handle == handle)
                .map(|index| subscriptions.remove(index))
        };
        removed.is_some()
    }

    /// Stop accepting new events. Previously accepted deliveries can be flushed.
    pub fn shutdown(&self) {
        self.deliveries
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .shutdown = true;
    }

    fn matches(sub: &dyn EventSubscriber, event_type: &str, is_dlq: bool) -> bool {
        let pattern = sub.event_pattern();
        if is_dlq && pattern == "*" {
            return false;
        }
        match_glob_a25(pattern, event_type)
    }

    /// Deliver `event` to all matching subscribers asynchronously with per-subscriber retry and DLQ.
    pub async fn emit_async(&self, event: ApCoreEvent) {
        let Some(_delivery) = self.deliveries.begin() else {
            return;
        };
        CURRENT_EMITTER
            .scope(
                self.delivery_scope(),
                self.deliver(event, self.subscriber_snapshot()),
            )
            .await;
    }

    fn subscriber_snapshot(&self) -> Vec<Arc<RegisteredSubscriber>> {
        self.subscribers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn delivery_scope(&self) -> usize {
        Arc::as_ptr(&self.deliveries) as usize
    }

    async fn deliver(&self, event: ApCoreEvent, snapshot: Vec<Arc<RegisteredSubscriber>>) {
        let is_dlq = event.event_type == DLQ_EVENT_TYPE;

        for sub in &snapshot {
            let subscriber = sub.subscriber.as_ref();
            if !Self::matches(subscriber, &event.event_type, is_dlq) {
                continue;
            }
            if is_dlq {
                sub.deliver_dlq(&event).await;
                continue;
            }
            let retry = subscriber.retry_config();
            let mut last_err = String::new();
            let mut attempts = 0usize;
            let mut delivered = false;
            for attempt in 0..retry.max_attempts.max(1) {
                match subscriber.on_event(&event).await {
                    Ok(()) => {
                        delivered = true;
                        break;
                    }
                    Err(e) => {
                        last_err = e;
                        attempts += 1;
                        if attempt + 1 < retry.max_attempts {
                            let delay = retry.compute_delay_ms(attempt);
                            if delay > 0 {
                                tokio::time::sleep(Duration::from_millis(delay)).await;
                            }
                        }
                    }
                }
            }
            if !delivered {
                let ts = Utc::now().to_rfc3339();
                let dlq = ApCoreEvent {
                    event_type: DLQ_EVENT_TYPE.to_string(),
                    module_id: None,
                    timestamp: ts.clone(),
                    severity: "error".to_string(),
                    data: json!({
                        "subscriber_type": subscriber.subscriber_type(),
                        "subscriber_id": sub.id,
                        "original_event": {
                            "name": event.event_type,
                            "payload": event.data,
                            "metadata": {
                                "module_id": event.module_id,
                                "timestamp": event.timestamp,
                            }
                        },
                        "error": { "type": "Error", "message": last_err },
                        "attempt_count": attempts,
                        "timestamp": ts,
                    }),
                };
                for dlq_sub in &snapshot {
                    if Self::matches(dlq_sub.subscriber.as_ref(), DLQ_EVENT_TYPE, true) {
                        dlq_sub.deliver_dlq(&dlq).await;
                    }
                }
            }
        }
    }

    /// Schedule an event for delivery, including from synchronous host callbacks.
    pub fn emit(&self, event: ApCoreEvent) {
        let snapshot = self.subscriber_snapshot();
        if !snapshot.iter().any(|entry| {
            Self::matches(
                entry.subscriber.as_ref(),
                &event.event_type,
                event.event_type == DLQ_EVENT_TYPE,
            )
        }) {
            return;
        }
        let Some(delivery) = self.deliveries.begin() else {
            return;
        };
        let runtime = match delivery_runtime() {
            Ok(runtime) => runtime,
            Err(error) => {
                tracing::error!(%error, "Failed to initialize event delivery runtime");
                return;
            }
        };
        let emitter = self.clone();
        runtime.spawn(CURRENT_EMITTER.scope(self.delivery_scope(), async move {
            let _delivery = delivery;
            emitter.deliver(event, snapshot).await;
        }));
    }

    /// Wait for delivery to finish. Returns false when the timeout elapses.
    /// A zero timeout waits indefinitely.
    pub async fn flush(&self, timeout_ms: u64) -> bool {
        // A subscriber cannot wait on its own delivery.
        if CURRENT_EMITTER
            .try_with(|id| *id == self.delivery_scope())
            .unwrap_or(false)
        {
            return false;
        }
        let wait = async {
            loop {
                let pending = self.deliveries.completed.notified();
                tokio::pin!(pending);
                pending.as_mut().enable();
                if self
                    .deliveries
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .active
                    == 0
                {
                    return;
                }
                pending.await;
            }
        };
        if timeout_ms == 0 {
            wait.await;
            return true;
        }
        tokio::time::timeout(Duration::from_millis(timeout_ms), wait)
            .await
            .is_ok()
    }
}

fn map_observation(obs: &ObservationEvent) -> (String, &'static str) {
    match obs.event_type.as_str() {
        "registry.register" | "registry.registered" => {
            ("apcore.registry.module_registered".into(), "info")
        }
        "registry.unregister" | "registry.unregistered" => {
            ("apcore.registry.module_unregistered".into(), "info")
        }
        "registry.disabled" => ("apcore.module.disabled".into(), "warn"),
        "registry.enabled" => ("apcore.module.enabled".into(), "info"),
        "executor.call_started" => ("apcore.module.call.started".into(), "info"),
        "executor.call_completed" | "executor.call_succeeded" => {
            ("apcore.module.call.completed".into(), "info")
        }
        "executor.call_failed" => ("apcore.module.call.failed".into(), "error"),
        "executor.stream_started" => ("apcore.module.stream.started".into(), "info"),
        "executor.stream_completed" => ("apcore.module.stream.completed".into(), "info"),
        "executor.stream_failed" => ("apcore.module.stream.failed".into(), "error"),
        other => (format!("apcore.{other}"), "info"),
    }
}

/// Bridge Core `Registry`'s public `Observer` seam to an `EventEmitter`.
/// Returns the observer handle ID for removal via `registry.remove_observer(id)`.
pub fn attach_registry_observer(registry: &Registry, emitter: EventEmitter) -> u64 {
    let observer: Observer = Arc::new(move |obs: &ObservationEvent| {
        let (event_type, severity) = map_observation(obs);
        let mut payload = obs.payload.clone();
        if let (Some(module_id), Some(object)) = (obs.module_id.as_ref(), payload.as_object_mut()) {
            object
                .entry("module_id".to_string())
                .or_insert_with(|| serde_json::Value::String(module_id.clone()));
        }
        emitter.emit(ApCoreEvent {
            event_type,
            module_id: obs.module_id.clone(),
            timestamp: Utc::now().to_rfc3339(),
            severity: obs.severity.as_deref().unwrap_or(severity).to_string(),
            data: payload,
        });
    });
    registry.add_observer(observer)
}

/// Bridge Core `Executor`'s public `Observer` seam to an `EventEmitter`.
/// Returns the observer handle ID for removal via `executor.remove_observer(id)`.
pub fn attach_executor_observer(
    executor: &apcore::executor::Executor,
    emitter: EventEmitter,
) -> u64 {
    let observer: Observer = Arc::new(move |obs: &ObservationEvent| {
        let (event_type, severity) = map_observation(obs);
        let mut payload = obs.payload.clone();
        if let (Some(module_id), Some(object)) = (obs.module_id.as_ref(), payload.as_object_mut()) {
            object
                .entry("module_id".to_string())
                .or_insert_with(|| serde_json::Value::String(module_id.clone()));
        }
        emitter.emit(ApCoreEvent {
            event_type,
            module_id: obs.module_id.clone(),
            timestamp: Utc::now().to_rfc3339(),
            severity: obs.severity.as_deref().unwrap_or(severity).to_string(),
            data: payload,
        });
    });
    executor.add_observer(observer)
}
