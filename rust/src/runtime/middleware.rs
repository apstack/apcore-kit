//! Resilience and logging middlewares for `apcore_kit::runtime`.
//!
//! Zero dependency on `apcore_kit::config` — exports plain dependency-free builder
//! callbacks via `builtin_middleware_factories()` for host / `app` registration.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use serde_json::{json, Value};

use apcore::clock::{Clock, SystemClock};
use apcore::context::Context;
use apcore::errors::{ErrorCode, ModuleError};
use apcore::middleware::{Middleware, OnErrorOutcome, RetrySignal};

use crate::runtime::events::{ApCoreEvent, EventEmitter};

pub const CTX_CIRCUIT_STATE: &str = "_apcore.mw.circuit.state";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CircuitBreakerState {
    Closed,
    Open,
    HalfOpen,
}

impl CircuitBreakerState {
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Closed => "CLOSED",
            Self::Open => "OPEN",
            Self::HalfOpen => "HALF_OPEN",
        }
    }
}

#[derive(Debug, Clone)]
pub struct CircuitBreakerOptions {
    pub open_threshold: f64,
    pub recovery_window_ms: i64,
    pub window_size: usize,
    pub min_samples: usize,
    pub priority: u16,
    pub emitter: Option<EventEmitter>,
    pub clock: Option<Arc<dyn Clock>>,
}

impl Default for CircuitBreakerOptions {
    fn default() -> Self {
        Self {
            open_threshold: 0.5,
            recovery_window_ms: 30_000,
            window_size: 20,
            min_samples: 5,
            priority: 100,
            emitter: None,
            clock: None,
        }
    }
}

#[derive(Debug, Default)]
struct CircuitRecord {
    state: Option<CircuitBreakerState>,
    window: VecDeque<bool>,
    opened_at_ms: Option<i64>,
    probe_trace_id: Option<String>,
}

impl CircuitRecord {
    fn state(&self) -> CircuitBreakerState {
        self.state.unwrap_or(CircuitBreakerState::Closed)
    }

    fn error_rate(&self) -> f64 {
        if self.window.is_empty() {
            return 0.0;
        }
        let errs = self.window.iter().filter(|ok| !**ok).count();
        #[allow(clippy::cast_precision_loss)]
        {
            errs as f64 / self.window.len() as f64
        }
    }
}

pub struct CircuitBreakerMiddleware {
    open_threshold: f64,
    recovery_window_ms: i64,
    window_size: usize,
    min_samples: usize,
    priority: u16,
    emitter: Option<EventEmitter>,
    clock: Arc<dyn Clock>,
    circuits: Mutex<HashMap<(String, String), CircuitRecord>>,
}

impl std::fmt::Debug for CircuitBreakerMiddleware {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CircuitBreakerMiddleware")
            .field("open_threshold", &self.open_threshold)
            .field("recovery_window_ms", &self.recovery_window_ms)
            .finish_non_exhaustive()
    }
}

impl CircuitBreakerMiddleware {
    #[must_use]
    pub fn new(options: CircuitBreakerOptions) -> Self {
        let window_size = options.window_size.max(1);
        let min_samples = options.min_samples.clamp(1, window_size);
        Self {
            open_threshold: options.open_threshold.clamp(0.0, 1.0),
            recovery_window_ms: options.recovery_window_ms.max(0),
            window_size,
            min_samples,
            priority: options.priority,
            emitter: options.emitter,
            clock: options
                .clock
                .unwrap_or_else(|| Arc::new(SystemClock::new())),
            circuits: Mutex::new(HashMap::new()),
        }
    }

    fn maybe_half_open(&self, rec: &mut CircuitRecord) {
        if rec.state() != CircuitBreakerState::Open {
            return;
        }
        if let Some(opened) = rec.opened_at_ms {
            if self.clock.monotonic_ms() - opened >= self.recovery_window_ms {
                rec.state = Some(CircuitBreakerState::HalfOpen);
                rec.probe_trace_id = None;
            }
        }
    }

    #[must_use]
    pub fn get_state(&self, module_id: &str, caller_id: Option<&str>) -> CircuitBreakerState {
        let mut guard = self
            .circuits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let rec = guard
            .entry((module_id.to_string(), caller_id.unwrap_or("").to_string()))
            .or_default();
        self.maybe_half_open(rec);
        rec.state()
    }

    pub fn reset(&self, module_id: &str, caller_id: Option<&str>) {
        let mut guard = self
            .circuits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.remove(&(module_id.to_string(), caller_id.unwrap_or("").to_string()));
    }

    fn emit_state(&self, event_type: &str, module_id: &str, caller_id: &str, rate: f64, sev: &str) {
        if let Some(emitter) = &self.emitter {
            emitter.emit(ApCoreEvent {
                event_type: event_type.to_string(),
                module_id: Some(module_id.to_string()),
                timestamp: Utc::now().to_rfc3339(),
                severity: sev.to_string(),
                data: json!({
                    "module_id": module_id,
                    "caller_id": if caller_id.is_empty() { Value::Null } else { Value::String(caller_id.to_string()) },
                    "error_rate": rate,
                }),
            });
        }
    }
}

#[async_trait]
impl Middleware for CircuitBreakerMiddleware {
    fn name(&self) -> &'static str {
        "circuit_breaker"
    }

    fn priority(&self) -> u16 {
        self.priority
    }

    async fn before(
        &self,
        module_id: &str,
        _inputs: Value,
        ctx: &Context<Value>,
    ) -> Result<Option<Value>, ModuleError> {
        let caller = ctx.caller_id.clone().unwrap_or_default();
        let mut guard = self
            .circuits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let rec = guard
            .entry((module_id.to_string(), caller.clone()))
            .or_default();
        self.maybe_half_open(rec);
        match rec.state() {
            CircuitBreakerState::Open => {
                ctx.data.write().insert(
                    CTX_CIRCUIT_STATE.to_string(),
                    json!(CircuitBreakerState::Open.as_str()),
                );
                Err(ModuleError::new(
                    ErrorCode::CircuitBreakerOpen,
                    format!("Circuit breaker OPEN for module '{module_id}'"),
                ))
            }
            CircuitBreakerState::HalfOpen => {
                if rec.probe_trace_id.is_some() {
                    ctx.data.write().insert(
                        CTX_CIRCUIT_STATE.to_string(),
                        json!(CircuitBreakerState::Open.as_str()),
                    );
                    return Err(ModuleError::new(
                        ErrorCode::CircuitBreakerOpen,
                        format!("Circuit breaker HALF_OPEN probe busy for '{module_id}'"),
                    ));
                }
                rec.probe_trace_id = Some(ctx.trace_id.clone());
                ctx.data.write().insert(
                    CTX_CIRCUIT_STATE.to_string(),
                    json!(CircuitBreakerState::HalfOpen.as_str()),
                );
                Ok(None)
            }
            CircuitBreakerState::Closed => {
                ctx.data.write().insert(
                    CTX_CIRCUIT_STATE.to_string(),
                    json!(CircuitBreakerState::Closed.as_str()),
                );
                Ok(None)
            }
        }
    }

    async fn after(
        &self,
        module_id: &str,
        _inputs: Value,
        _output: Value,
        ctx: &Context<Value>,
    ) -> Result<Option<Value>, ModuleError> {
        let caller = ctx.caller_id.clone().unwrap_or_default();
        let emit_closed = {
            let mut guard = self
                .circuits
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let rec = guard
                .entry((module_id.to_string(), caller.clone()))
                .or_default();
            rec.window.push_back(true);
            while rec.window.len() > self.window_size {
                rec.window.pop_front();
            }
            if rec.state() == CircuitBreakerState::HalfOpen
                && rec.probe_trace_id.as_deref() == Some(ctx.trace_id.as_str())
            {
                rec.state = Some(CircuitBreakerState::Closed);
                rec.window.clear();
                rec.opened_at_ms = None;
                rec.probe_trace_id = None;
                true
            } else {
                false
            }
        };
        if emit_closed {
            self.emit_state("apcore.circuit.closed", module_id, &caller, 0.0, "info");
        }
        Ok(None)
    }

    async fn on_error(
        &self,
        module_id: &str,
        _inputs: Value,
        error: &ModuleError,
        ctx: &Context<Value>,
    ) -> Result<Option<Value>, ModuleError> {
        if error.code == ErrorCode::CircuitBreakerOpen {
            return Ok(None);
        }
        let caller = ctx.caller_id.clone().unwrap_or_default();
        let opened_rate = {
            let mut guard = self
                .circuits
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let rec = guard
                .entry((module_id.to_string(), caller.clone()))
                .or_default();
            rec.window.push_back(false);
            while rec.window.len() > self.window_size {
                rec.window.pop_front();
            }
            let rate = rec.error_rate();
            let should_open = match rec.state() {
                CircuitBreakerState::HalfOpen => {
                    rec.probe_trace_id.as_deref() == Some(ctx.trace_id.as_str())
                }
                CircuitBreakerState::Closed => {
                    rec.window.len() >= self.min_samples && rate >= self.open_threshold
                }
                CircuitBreakerState::Open => false,
            };
            if should_open {
                rec.state = Some(CircuitBreakerState::Open);
                rec.opened_at_ms = Some(self.clock.monotonic_ms());
                rec.probe_trace_id = None;
                Some(rate)
            } else {
                None
            }
        };
        if let Some(rate) = opened_rate {
            self.emit_state("apcore.circuit.opened", module_id, &caller, rate, "warn");
        }
        Ok(None)
    }
}

#[derive(Debug, Clone)]
pub struct RetryConfig {
    pub max_retries: usize,
    pub strategy: String,
    pub base_delay_ms: u64,
    pub max_delay_ms: u64,
    pub jitter: bool,
}

impl Default for RetryConfig {
    fn default() -> Self {
        Self {
            max_retries: 3,
            strategy: "exponential".to_string(),
            base_delay_ms: 100,
            max_delay_ms: 5_000,
            jitter: false,
        }
    }
}

fn extract_execution_state(error: &ModuleError) -> Option<&str> {
    error
        .details
        .get("execution_state")
        .and_then(Value::as_str)
        .or_else(|| {
            error
                .details
                .get("recovery")
                .and_then(Value::as_object)
                .and_then(|r| r.get("execution_state"))
                .and_then(Value::as_str)
        })
}

/// RetryMiddleware refusing to redispatch attempts whose `execution_state` is
/// `"executed"` or `"unknown"` (Core Contracts §3.3 / Kit §4.3).
#[derive(Debug)]
pub struct RetryMiddleware {
    config: RetryConfig,
    priority: u16,
}

impl RetryMiddleware {
    #[must_use]
    pub fn new(config: RetryConfig, priority: u16) -> Self {
        Self { config, priority }
    }
}

#[async_trait]
impl Middleware for RetryMiddleware {
    fn name(&self) -> &'static str {
        "retry"
    }

    fn priority(&self) -> u16 {
        self.priority
    }

    async fn before(
        &self,
        _module_id: &str,
        _inputs: Value,
        _ctx: &Context<Value>,
    ) -> Result<Option<Value>, ModuleError> {
        Ok(None)
    }

    async fn after(
        &self,
        module_id: &str,
        _inputs: Value,
        _output: Value,
        ctx: &Context<Value>,
    ) -> Result<Option<Value>, ModuleError> {
        let key = format!("_apcore.mw.retry.count.{module_id}");
        ctx.data.write().remove(&key);
        Ok(None)
    }

    async fn on_error(
        &self,
        _module_id: &str,
        _inputs: Value,
        _error: &ModuleError,
        _ctx: &Context<Value>,
    ) -> Result<Option<Value>, ModuleError> {
        Ok(None)
    }

    async fn on_error_outcome(
        &self,
        module_id: &str,
        inputs: Value,
        error: &ModuleError,
        ctx: &Context<Value>,
    ) -> Result<Option<OnErrorOutcome>, ModuleError> {
        if let Some(state) = extract_execution_state(error) {
            if state == "executed" || state == "unknown" {
                return Ok(None);
            }
        }
        if error.retryable != Some(true) {
            return Ok(None);
        }

        let key = format!("_apcore.mw.retry.count.{module_id}");
        let count = {
            ctx.data
                .read()
                .get(&key)
                .and_then(Value::as_u64)
                .map_or(0usize, |n| usize::try_from(n).unwrap_or(usize::MAX))
        };
        if count >= self.config.max_retries {
            return Ok(None);
        }

        ctx.data.write().insert(key, json!(count + 1));
        let delay_ms = if self.config.strategy == "fixed" {
            self.config.base_delay_ms
        } else {
            let mult = 1u64
                .checked_shl(u32::try_from(count).unwrap_or(16))
                .unwrap_or(u64::MAX);
            self.config
                .base_delay_ms
                .saturating_mul(mult)
                .min(self.config.max_delay_ms)
        };
        if delay_ms > 0 {
            tokio::time::sleep(Duration::from_millis(delay_ms)).await;
        }
        Ok(Some(OnErrorOutcome::Retry(RetrySignal::new(inputs))))
    }
}

#[derive(Debug, Default)]
pub struct LoggingMiddleware {
    priority: u16,
}

impl LoggingMiddleware {
    #[must_use]
    pub fn new(priority: u16) -> Self {
        Self { priority }
    }
}

#[async_trait]
impl Middleware for LoggingMiddleware {
    fn name(&self) -> &'static str {
        "logging"
    }

    fn priority(&self) -> u16 {
        self.priority
    }

    async fn before(
        &self,
        module_id: &str,
        _inputs: Value,
        ctx: &Context<Value>,
    ) -> Result<Option<Value>, ModuleError> {
        tracing::info!(trace_id = %ctx.trace_id, module_id = %module_id, "START");
        Ok(None)
    }

    async fn after(
        &self,
        module_id: &str,
        _inputs: Value,
        _output: Value,
        ctx: &Context<Value>,
    ) -> Result<Option<Value>, ModuleError> {
        tracing::info!(trace_id = %ctx.trace_id, module_id = %module_id, "END");
        Ok(None)
    }

    async fn on_error(
        &self,
        module_id: &str,
        _inputs: Value,
        error: &ModuleError,
        ctx: &Context<Value>,
    ) -> Result<Option<Value>, ModuleError> {
        tracing::error!(trace_id = %ctx.trace_id, module_id = %module_id, error = %error, "ERROR");
        Ok(None)
    }
}

pub type RuntimeMiddlewareFactory =
    Box<dyn Fn(&Value) -> Result<Arc<dyn Middleware>, ModuleError> + Send + Sync>;

/// Return dependency-free runtime middleware builder callbacks for host / `app` registration
/// into `config::MiddlewareFactoryRegistry`. `runtime` never imports `config`.
#[must_use]
pub fn builtin_middleware_factories() -> HashMap<String, RuntimeMiddlewareFactory> {
    let mut map: HashMap<String, RuntimeMiddlewareFactory> = HashMap::new();
    map.insert(
        "circuit_breaker".to_string(),
        Box::new(|params: &Value| {
            let mut opts = CircuitBreakerOptions::default();
            if let Some(v) = params.get("open_threshold").and_then(Value::as_f64) {
                opts.open_threshold = v;
            }
            if let Some(v) = params.get("recovery_window_ms").and_then(Value::as_i64) {
                opts.recovery_window_ms = v;
            }
            if let Some(v) = params.get("window_size").and_then(Value::as_u64) {
                opts.window_size = usize::try_from(v).unwrap_or(20);
            }
            if let Some(v) = params.get("min_samples").and_then(Value::as_u64) {
                opts.min_samples = usize::try_from(v).unwrap_or(5);
            }
            if let Some(v) = params.get("priority").and_then(Value::as_u64) {
                opts.priority = u16::try_from(v).unwrap_or(100);
            }
            Ok(Arc::new(CircuitBreakerMiddleware::new(opts)))
        }),
    );
    map.insert(
        "retry".to_string(),
        Box::new(|params: &Value| {
            let mut cfg = RetryConfig::default();
            if let Some(v) = params.get("max_retries").and_then(Value::as_u64) {
                cfg.max_retries = usize::try_from(v).unwrap_or(3);
            }
            if let Some(v) = params.get("strategy").and_then(Value::as_str) {
                cfg.strategy = v.to_string();
            }
            if let Some(v) = params.get("base_delay_ms").and_then(Value::as_u64) {
                cfg.base_delay_ms = v;
            }
            if let Some(v) = params.get("max_delay_ms").and_then(Value::as_u64) {
                cfg.max_delay_ms = v;
            }
            let priority = params
                .get("priority")
                .and_then(Value::as_u64)
                .and_then(|v| u16::try_from(v).ok())
                .unwrap_or(100);
            Ok(Arc::new(RetryMiddleware::new(cfg, priority)))
        }),
    );
    map.insert(
        "logging".to_string(),
        Box::new(|params: &Value| {
            let priority = params
                .get("priority")
                .and_then(Value::as_u64)
                .and_then(|v| u16::try_from(v).ok())
                .unwrap_or(700);
            Ok(Arc::new(LoggingMiddleware::new(priority)))
        }),
    );
    map
}
