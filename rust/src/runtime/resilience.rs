//! APCore Kit 0.3 resilience primitives: Step 8 `CircuitBreakerGuard` & Outer `OuterRetryDriver`.
//!
//! Implements Core's Step 8 pure-memory `AdmissionGuard` / `AdmissionPermit` traits
//! and an outer, default-off `OuterRetryDriver` obeying Core's five-dimension
//! `InvocationOutcome` retry invariants (EX-01..EX-10).

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use parking_lot::Mutex;

use crate::runtime::circuit_breaker::{CircuitBreakerState, circuit_breaker_open};
use crate::runtime::events::{ApCoreEvent, EventEmitter};
use apcore::audit::{AuditStatus, CommitState, ExecutionState, ModuleOutcome};
use apcore::cancel::CancelToken;
use apcore::clock::{Clock, SystemClock};
use apcore::errors::{ErrorCode, ModuleError};
use apcore::outcome::{InvocationOutcome, InvocationStatus, RETRYABLE_CANDIDATE_CODES};
use apcore::resources::{AdmissionGuard, AdmissionPermit, AdmissionView, PermitOutcomeFacts};

#[derive(Debug, Clone)]
pub struct CircuitBreakerGuardConfig {
    pub open_threshold: f64,
    pub recovery_window_ms: i64,
    pub window_size: usize,
    pub min_samples: usize,
}

impl Default for CircuitBreakerGuardConfig {
    fn default() -> Self {
        Self {
            open_threshold: 0.5,
            recovery_window_ms: 30_000,
            window_size: 20,
            min_samples: 5,
        }
    }
}

#[derive(Debug)]
struct BucketRecord {
    state: CircuitBreakerState,
    window: VecDeque<bool>,
    opened_at_ms: Option<i64>,
    probe_in_flight: bool,
}

impl BucketRecord {
    fn new() -> Self {
        Self {
            state: CircuitBreakerState::Closed,
            window: VecDeque::new(),
            opened_at_ms: None,
            probe_in_flight: false,
        }
    }

    fn error_rate(&self) -> f64 {
        if self.window.is_empty() {
            return 0.0;
        }
        let errors = self.window.iter().filter(|ok| !**ok).count();
        #[allow(clippy::cast_precision_loss)]
        {
            errors as f64 / self.window.len() as f64
        }
    }
}

#[derive(Debug)]
struct GuardShared {
    config: CircuitBreakerGuardConfig,
    clock: Arc<dyn Clock>,
    emitter: Option<Arc<EventEmitter>>,
    buckets: Mutex<HashMap<(String, String, String), Arc<Mutex<BucketRecord>>>>,
}

impl GuardShared {
    fn get_bucket(&self, key: &(String, String, String)) -> Arc<Mutex<BucketRecord>> {
        let mut map = self.buckets.lock();
        map.entry(key.clone())
            .or_insert_with(|| Arc::new(Mutex::new(BucketRecord::new())))
            .clone()
    }

    fn maybe_half_open(&self, rec: &mut BucketRecord) {
        if rec.state != CircuitBreakerState::Open {
            return;
        }
        if let Some(opened_at) = rec.opened_at_ms {
            if self.clock.monotonic_ms() - opened_at >= self.config.recovery_window_ms {
                rec.state = CircuitBreakerState::HalfOpen;
            }
        }
    }

    fn emit(
        &self,
        event_type: &str,
        key: &(String, String, String),
        error_rate: f64,
        severity: &str,
    ) {
        if let Some(emitter) = &self.emitter {
            let event = ApCoreEvent {
                event_type: event_type.to_string(),
                module_id: Some(key.1.clone()),
                timestamp: chrono::Utc::now().to_rfc3339(),
                severity: severity.to_string(),
                data: serde_json::json!({
                    "partition_id": key.0,
                    "module_id": key.1,
                    "caller_id": if key.2.is_empty() {
                        serde_json::Value::Null
                    } else {
                        serde_json::json!(key.2)
                    },
                    "error_rate": error_rate,
                }),
            };
            let _ = emitter.emit(event);
        }
    }
}

/// Step 8 pure-memory `AdmissionGuard` circuit breaker keyed by `(partition_id, module_id, caller_id)`.
#[derive(Debug, Clone)]
pub struct CircuitBreakerGuard {
    shared: Arc<GuardShared>,
}

impl CircuitBreakerGuard {
    #[must_use]
    pub fn new(
        mut config: CircuitBreakerGuardConfig,
        clock: Option<Arc<dyn Clock>>,
        emitter: Option<Arc<EventEmitter>>,
    ) -> Self {
        config.window_size = config.window_size.max(1);
        config.min_samples = config.min_samples.clamp(1, config.window_size);
        Self {
            shared: Arc::new(GuardShared {
                config,
                clock: clock.unwrap_or_else(|| Arc::new(SystemClock::new())),
                emitter,
                buckets: Mutex::new(HashMap::new()),
            }),
        }
    }

    #[must_use]
    pub fn get_state(
        &self,
        partition_id: &str,
        module_id: &str,
        caller_id: Option<&str>,
    ) -> CircuitBreakerState {
        let key = (
            if partition_id.is_empty() {
                "default"
            } else {
                partition_id
            }
            .to_string(),
            module_id.to_string(),
            caller_id.unwrap_or("").to_string(),
        );
        let bucket = self.shared.get_bucket(&key);
        let mut rec = bucket.lock();
        self.shared.maybe_half_open(&mut rec);
        rec.state
    }

    pub fn reset(&self, partition_id: &str, module_id: &str, caller_id: Option<&str>) {
        let key = (
            if partition_id.is_empty() {
                "default"
            } else {
                partition_id
            }
            .to_string(),
            module_id.to_string(),
            caller_id.unwrap_or("").to_string(),
        );
        let bucket = self.shared.get_bucket(&key);
        let mut rec = bucket.lock();
        rec.state = CircuitBreakerState::Closed;
        rec.window.clear();
        rec.opened_at_ms = None;
        rec.probe_in_flight = false;
    }
}

#[derive(Debug)]
struct CircuitBreakerPermit {
    shared: Arc<GuardShared>,
    key: (String, String, String),
    bucket: Arc<Mutex<BucketRecord>>,
    is_probe: bool,
    recorded: AtomicBool,
    released: AtomicBool,
}

impl AdmissionPermit for CircuitBreakerPermit {
    fn record_outcome(&self, facts: &PermitOutcomeFacts) {
        if self.recorded.swap(true, Ordering::AcqRel) {
            return;
        }
        if !facts.dispatched {
            // EX-03: Pre-dispatch aborts never pollute circuit breaker window/state.
            return;
        }
        let is_success = facts.module_outcome == ModuleOutcome::Ok
            && facts.error_code.is_none()
            && matches!(
                facts.commit_state,
                CommitState::Committed | CommitState::NotApplicable
            );

        let emit_info = {
            let mut rec = self.bucket.lock();
            rec.window.push_back(is_success);
            while rec.window.len() > self.shared.config.window_size {
                rec.window.pop_front();
            }
            let rate = rec.error_rate();
            if is_success {
                if rec.state == CircuitBreakerState::HalfOpen && self.is_probe {
                    rec.state = CircuitBreakerState::Closed;
                    rec.window.clear();
                    rec.opened_at_ms = None;
                    Some(("apcore.circuit.closed", 0.0, "info"))
                } else {
                    None
                }
            } else if rec.state == CircuitBreakerState::HalfOpen && self.is_probe {
                rec.state = CircuitBreakerState::Open;
                rec.opened_at_ms = Some(self.shared.clock.monotonic_ms());
                Some(("apcore.circuit.opened", rate, "warn"))
            } else if rec.state == CircuitBreakerState::Closed
                && rec.window.len() >= self.shared.config.min_samples
                && rate >= self.shared.config.open_threshold
            {
                rec.state = CircuitBreakerState::Open;
                rec.opened_at_ms = Some(self.shared.clock.monotonic_ms());
                Some(("apcore.circuit.opened", rate, "warn"))
            } else {
                None
            }
        };
        if let Some((ev, rate, sev)) = emit_info {
            self.shared.emit(ev, &self.key, rate, sev);
        }
    }

    fn release_capacity(&self) {
        if self.released.swap(true, Ordering::AcqRel) {
            return;
        }
        if self.is_probe {
            let mut rec = self.bucket.lock();
            rec.probe_in_flight = false;
        }
    }
}

impl AdmissionGuard for CircuitBreakerGuard {
    fn acquire(&self, view: &AdmissionView) -> Result<Box<dyn AdmissionPermit>, ModuleError> {
        let key = (
            if view.partition_id.is_empty() {
                "default".to_string()
            } else {
                view.partition_id.clone()
            },
            view.module_id.clone(),
            view.caller_id.clone().unwrap_or_default(),
        );
        let bucket = self.shared.get_bucket(&key);
        let is_probe = {
            let mut rec = bucket.lock();
            self.shared.maybe_half_open(&mut rec);
            if rec.state == CircuitBreakerState::Open {
                return Err(circuit_breaker_open(
                    &view.module_id,
                    view.caller_id.as_deref().unwrap_or(""),
                ));
            }
            if rec.state == CircuitBreakerState::HalfOpen {
                if rec.probe_in_flight {
                    return Err(circuit_breaker_open(
                        &view.module_id,
                        view.caller_id.as_deref().unwrap_or(""),
                    ));
                }
                rec.probe_in_flight = true;
                true
            } else {
                false
            }
        };
        Ok(Box::new(CircuitBreakerPermit {
            shared: Arc::clone(&self.shared),
            key,
            bucket,
            is_probe,
            recorded: AtomicBool::new(false),
            released: AtomicBool::new(false),
        }))
    }
}

// ---------------------------------------------------------------------------
// Outer Retry Driver (EX-05, EX-06, EX-07)
// ---------------------------------------------------------------------------

const EXTRA_RETRY_CODES: &[&str] = &[
    "CIRCUIT_BREAKER_OPEN",
    "CIRCUIT_OPEN",
    "RATE_LIMITED",
    "CONCURRENCY_LIMIT_EXCEEDED",
    "RESOURCE_ACQUISITION_FAILED",
    "TRANSACTION_BEGIN_FAILED",
    "DEPENDENCY_UNAVAILABLE",
    "SERVICE_UNAVAILABLE",
];

#[must_use]
pub fn should_retry_outcome<T>(outcome: &InvocationOutcome<T>) -> bool {
    if outcome.status == InvocationStatus::Succeeded {
        return false;
    }
    if outcome.execution_state != ExecutionState::NotExecuted {
        return false;
    }
    if !matches!(
        outcome.commit_state,
        CommitState::NotApplicable | CommitState::NotStarted
    ) {
        return false;
    }
    if !outcome.retryable {
        return false;
    }
    if !matches!(
        outcome.audit_status,
        AuditStatus::Recorded | AuditStatus::Disabled
    ) {
        return false;
    }
    let Some(err) = outcome.error.as_ref() else {
        return false;
    };
    RETRYABLE_CANDIDATE_CODES.contains(&err.code.as_str())
        || EXTRA_RETRY_CODES.contains(&err.code.as_str())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OuterRetryStrategy {
    Exponential,
    Fixed,
}

#[derive(Debug, Clone)]
pub struct OuterRetryConfig {
    pub max_retries: usize,
    pub strategy: OuterRetryStrategy,
    pub base_delay_ms: i64,
    pub max_delay_ms: i64,
}

impl Default for OuterRetryConfig {
    fn default() -> Self {
        Self {
            max_retries: 3,
            strategy: OuterRetryStrategy::Exponential,
            base_delay_ms: 100,
            max_delay_ms: 5000,
        }
    }
}

#[derive(Debug, Clone)]
pub struct OuterRetryDriver {
    config: OuterRetryConfig,
    clock: Arc<dyn Clock>,
}

impl OuterRetryDriver {
    #[must_use]
    pub fn new(config: OuterRetryConfig, clock: Option<Arc<dyn Clock>>) -> Self {
        Self {
            config,
            clock: clock.unwrap_or_else(|| Arc::new(SystemClock::new())),
        }
    }

    fn compute_delay_ms(&self, attempt_index: usize) -> i64 {
        let base = self.config.base_delay_ms.max(0);
        let cap = self.config.max_delay_ms.max(0);
        match self.config.strategy {
            OuterRetryStrategy::Fixed => base,
            OuterRetryStrategy::Exponential => {
                let shift = u32::try_from(attempt_index).unwrap_or(30).min(30);
                base.saturating_mul(1_i64 << shift).min(cap)
            }
        }
    }

    async fn sleep_cancellable(&self, delay_ms: i64, cancel_token: Option<&CancelToken>) -> bool {
        if delay_ms <= 0 {
            return !cancel_token.is_some_and(CancelToken::is_cancelled);
        }
        if cancel_token.is_some_and(CancelToken::is_cancelled) {
            return false;
        }
        let target_ms = self.clock.monotonic_ms().saturating_add(delay_ms);
        match cancel_token {
            Some(tok) => {
                tokio::select! {
                    biased;
                    () = tok.cancelled() => false,
                    () = self.clock.sleep_until_ms(target_ms) => !tok.is_cancelled(),
                }
            }
            None => {
                self.clock.sleep_until_ms(target_ms).await;
                true
            }
        }
    }

    pub async fn run<T, F, Fut>(
        &self,
        mut invoke_once: F,
        cancel_token: Option<&CancelToken>,
        external_retry_owner: bool,
    ) -> Result<InvocationOutcome<T>, ModuleError>
    where
        F: FnMut(usize) -> Fut,
        Fut: Future<Output = InvocationOutcome<T>>,
    {
        let max_attempts = if external_retry_owner {
            1
        } else {
            1 + self.config.max_retries
        };
        let mut last_outcome = None;
        for attempt in 0..max_attempts {
            if cancel_token.is_some_and(CancelToken::is_cancelled) {
                return Err(ModuleError::new(
                    ErrorCode::ExecutionCancelled,
                    "Retry cancelled before attempt",
                ));
            }
            let outcome = invoke_once(attempt).await;
            let retry = should_retry_outcome(&outcome);
            if !retry || attempt + 1 >= max_attempts {
                return Ok(outcome);
            }
            let delay_ms = self.compute_delay_ms(attempt);
            let completed_sleep = self.sleep_cancellable(delay_ms, cancel_token).await;
            if !completed_sleep {
                return Ok(outcome);
            }
            last_outcome = Some(outcome);
        }
        Ok(last_outcome.expect("at least one attempt ran"))
    }
}
