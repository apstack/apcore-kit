//! APCore Kit 0.3 resilience primitives: Step 8 `CircuitBreakerGuard` & Outer `OuterRetryDriver`.
//!
//! Implements Core's Step 8 pure-memory `AdmissionGuard` / `AdmissionPermit` traits
//! and an outer, default-off `OuterRetryDriver` obeying Core's five-dimension
//! `InvocationOutcome` retry invariants (EX-01..EX-10).

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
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

/// Default cap on tracked `(partition, module, caller)` circuit buckets.
const DEFAULT_MAX_BUCKETS: usize = 10_000;
/// Default idle TTL (ms) after which a CLOSED bucket may be evicted.
const DEFAULT_BUCKET_IDLE_TTL_MS: i64 = 300_000;

#[derive(Debug)]
struct BucketRecord {
    state: CircuitBreakerState,
    window: VecDeque<bool>,
    opened_at_ms: Option<i64>,
    probe_in_flight: bool,
    last_touched_ms: i64,
}

impl BucketRecord {
    fn new(now_ms: i64) -> Self {
        Self {
            state: CircuitBreakerState::Closed,
            window: VecDeque::new(),
            opened_at_ms: None,
            probe_in_flight: false,
            last_touched_ms: now_ms,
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
    max_buckets: AtomicUsize,
    bucket_idle_ttl_ms: AtomicUsize,
}

impl GuardShared {
    fn get_bucket(&self, key: &(String, String, String)) -> Arc<Mutex<BucketRecord>> {
        let now = self.clock.monotonic_ms();
        let mut map = self.buckets.lock();
        if let Some(existing) = map.get(key) {
            let bucket = Arc::clone(existing);
            bucket.lock().last_touched_ms = now;
            return bucket;
        }
        let idle_ttl = i64::try_from(self.bucket_idle_ttl_ms.load(Ordering::Relaxed)).unwrap_or(i64::MAX);
        if idle_ttl > 0 {
            map.retain(|_, bucket| {
                let rec = bucket.lock();
                !(rec.state == CircuitBreakerState::Closed
                    && !rec.probe_in_flight
                    && now.saturating_sub(rec.last_touched_ms) >= idle_ttl)
            });
        }
        let max_buckets = self.max_buckets.load(Ordering::Relaxed);
        if max_buckets > 0 && map.len() >= max_buckets {
            let mut candidates: Vec<(bool, i64, (String, String, String))> = map
                .iter()
                .map(|(candidate_key, bucket)| {
                    let rec = bucket.lock();
                    (
                        rec.state != CircuitBreakerState::Closed,
                        rec.last_touched_ms,
                        candidate_key.clone(),
                    )
                })
                .collect();
            // Prefer evicting CLOSED buckets, least-recently-touched first.
            candidates.sort_by_key(|(not_closed, touched, _)| (*not_closed, *touched));
            let remove_count = map.len() - max_buckets + 1;
            for (_, _, candidate_key) in candidates.into_iter().take(remove_count) {
                map.remove(&candidate_key);
            }
        }
        let bucket = Arc::new(Mutex::new(BucketRecord::new(now)));
        map.insert(key.clone(), Arc::clone(&bucket));
        bucket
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
    /// Construct a circuit-breaker guard.
    ///
    /// # Errors
    ///
    /// Returns `CONFIG_INVALID` when `open_threshold` is outside `[0.0, 1.0]`,
    /// `recovery_window_ms` is negative, `window_size` is zero, or
    /// `min_samples` is zero.
    pub fn new(
        mut config: CircuitBreakerGuardConfig,
        clock: Option<Arc<dyn Clock>>,
        emitter: Option<Arc<EventEmitter>>,
    ) -> Result<Self, ModuleError> {
        let invalid = |message: String| {
            ModuleError::new(ErrorCode::official("CONFIG_INVALID"), message)
        };
        if !(0.0..=1.0).contains(&config.open_threshold) {
            return Err(invalid(format!(
                "open_threshold must be in [0.0, 1.0], got {}",
                config.open_threshold
            )));
        }
        if config.recovery_window_ms < 0 {
            return Err(invalid(format!(
                "recovery_window_ms must be >= 0, got {}",
                config.recovery_window_ms
            )));
        }
        if config.window_size == 0 {
            return Err(invalid("window_size must be >= 1, got 0".to_string()));
        }
        if config.min_samples == 0 {
            return Err(invalid("min_samples must be >= 1, got 0".to_string()));
        }
        config.min_samples = config.min_samples.clamp(1, config.window_size);
        Ok(Self {
            shared: Arc::new(GuardShared {
                config,
                clock: clock.unwrap_or_else(|| Arc::new(SystemClock::new())),
                emitter,
                buckets: Mutex::new(HashMap::new()),
                max_buckets: AtomicUsize::new(DEFAULT_MAX_BUCKETS),
                bucket_idle_ttl_ms: AtomicUsize::new(
                    usize::try_from(DEFAULT_BUCKET_IDLE_TTL_MS).unwrap_or(usize::MAX),
                ),
            }),
        })
    }

    /// Configure bucket-map eviction limits.
    ///
    /// `max_buckets == 0` disables the size cap; `bucket_idle_ttl_ms <= 0`
    /// disables idle eviction. Both default to a 10,000-bucket cap and a
    /// 300,000 ms idle TTL for CLOSED buckets.
    #[must_use]
    pub fn with_bucket_limits(self, max_buckets: usize, bucket_idle_ttl_ms: i64) -> Self {
        self.shared
            .max_buckets
            .store(max_buckets, Ordering::Relaxed);
        self.shared.bucket_idle_ttl_ms.store(
            usize::try_from(bucket_idle_ttl_ms.max(0)).unwrap_or(usize::MAX),
            Ordering::Relaxed,
        );
        self
    }

    /// Number of tracked circuit buckets (for diagnostics and tests).
    #[must_use]
    pub fn bucket_count(&self) -> usize {
        self.shared.buckets.lock().len()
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
        rec.last_touched_ms = self.shared.clock.monotonic_ms();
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
            rec.last_touched_ms = self.shared.clock.monotonic_ms();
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
            rec.last_touched_ms = self.shared.clock.monotonic_ms();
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
    /// Multiply each positive delay by a random factor in `[0.5, 1.5)`.
    pub jitter: bool,
}

impl Default for OuterRetryConfig {
    fn default() -> Self {
        Self {
            max_retries: 3,
            strategy: OuterRetryStrategy::Exponential,
            base_delay_ms: 100,
            max_delay_ms: 5000,
            jitter: true,
        }
    }
}

/// Return a uniform random factor in `[0.5, 1.5)` without adding a dependency.
fn jitter_multiplier() -> f64 {
    use std::sync::atomic::AtomicU64;
    use std::time::{SystemTime, UNIX_EPOCH};
    static STATE: AtomicU64 = AtomicU64::new(0x9E37_79B9_7F4A_7C15);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos() as u64)
        .unwrap_or(0);
    let state = STATE.fetch_add(0x9E37_79B9_7F4A_7C15, Ordering::Relaxed) ^ nanos;
    let mut z = state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^= z >> 31;
    #[allow(clippy::cast_precision_loss)]
    let unit = (z >> 11) as f64 / ((1_u64 << 53) as f64);
    0.5 + unit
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
        let delay = match self.config.strategy {
            OuterRetryStrategy::Fixed => base,
            OuterRetryStrategy::Exponential => {
                let shift = u32::try_from(attempt_index).unwrap_or(30).min(30);
                base.saturating_mul(1_i64 << shift).min(cap)
            }
        };
        if self.config.jitter && delay > 0 {
            #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
            {
                ((delay as f64) * jitter_multiplier()) as i64
            }
        } else {
            delay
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

#[cfg(test)]
mod tests {
    use super::*;
    use apcore::clock::FakeClock;

    fn test_clock(start: i64) -> Arc<FakeClock> {
        Arc::new(FakeClock::new(start, None))
    }

    fn guard_config(open_threshold: f64, recovery_window_ms: i64, window_size: usize, min_samples: usize) -> CircuitBreakerGuardConfig {
        CircuitBreakerGuardConfig {
            open_threshold,
            recovery_window_ms,
            window_size,
            min_samples,
        }
    }

    #[test]
    fn circuit_breaker_new_rejects_out_of_range_fields() {
        for (config, expected) in [
            (guard_config(1.5, 100, 4, 2), "open_threshold"),
            (guard_config(-0.1, 100, 4, 2), "open_threshold"),
            (guard_config(f64::NAN, 100, 4, 2), "open_threshold"),
            (guard_config(0.5, -1, 4, 2), "recovery_window_ms"),
            (guard_config(0.5, 100, 0, 2), "window_size"),
            (guard_config(0.5, 100, 4, 0), "min_samples"),
        ] {
            let err = CircuitBreakerGuard::new(config, None, None)
                .expect_err("invalid circuit breaker config must fail closed");
            assert_eq!(err.code, ErrorCode::official("CONFIG_INVALID"));
            assert!(err.message.contains(expected), "{}", err.message);
        }
    }

    #[test]
    fn circuit_breaker_evicts_idle_closed_buckets() {
        let clock = test_clock(0);
        let guard = CircuitBreakerGuard::new(
            guard_config(0.5, 100, 4, 2),
            Some(Arc::clone(&clock) as Arc<dyn Clock>),
            None,
        )
        .unwrap()
        .with_bucket_limits(100, 1_000);
        assert_eq!(guard.get_state("p", "m1", Some("c1")), CircuitBreakerState::Closed);
        clock.advance(500);
        assert_eq!(guard.get_state("p", "m2", Some("c1")), CircuitBreakerState::Closed);
        clock.advance(600);
        // Touch m2 so only m1 is idle beyond the TTL.
        assert_eq!(guard.get_state("p", "m2", Some("c1")), CircuitBreakerState::Closed);
        assert_eq!(guard.bucket_count(), 2);
        assert_eq!(guard.get_state("p", "m3", Some("c1")), CircuitBreakerState::Closed);
        assert_eq!(guard.bucket_count(), 2);
        assert_eq!(guard.get_state("p", "m2", Some("c1")), CircuitBreakerState::Closed);
    }

    #[test]
    fn circuit_breaker_bounds_tracked_bucket_count() {
        let guard = CircuitBreakerGuard::new(
            guard_config(0.5, 100, 4, 2),
            Some(test_clock(0) as Arc<dyn Clock>),
            None,
        )
        .unwrap()
        .with_bucket_limits(3, 0);
        for caller in 0..50 {
            let caller = format!("caller-{caller}");
            let _ = guard.get_state("p", "mod", Some(&caller));
        }
        assert_eq!(guard.bucket_count(), 3);
    }

    #[test]
    fn outer_retry_jitter_is_enabled_by_default_and_bounded() {
        let config = OuterRetryConfig::default();
        assert!(config.jitter);
        let driver = OuterRetryDriver::new(config, Some(test_clock(0) as Arc<dyn Clock>));
        for _ in 0..200 {
            let delay = driver.compute_delay_ms(0);
            assert!((50..=150).contains(&delay), "delay {delay} outside jitter bounds");
        }
        let capped = OuterRetryDriver::new(
            OuterRetryConfig {
                max_retries: 2,
                strategy: OuterRetryStrategy::Exponential,
                base_delay_ms: 100,
                max_delay_ms: 1000,
                jitter: true,
            },
            Some(test_clock(0) as Arc<dyn Clock>),
        );
        for _ in 0..200 {
            let delay = capped.compute_delay_ms(10);
            assert!((500..=1500).contains(&delay), "delay {delay} outside jitter bounds");
        }
        let deterministic = OuterRetryDriver::new(
            OuterRetryConfig {
                max_retries: 2,
                strategy: OuterRetryStrategy::Exponential,
                base_delay_ms: 100,
                max_delay_ms: 1000,
                jitter: false,
            },
            Some(test_clock(0) as Arc<dyn Clock>),
        );
        assert_eq!(deterministic.compute_delay_ms(0), 100);
        assert_eq!(deterministic.compute_delay_ms(10), 1000);
    }
}
