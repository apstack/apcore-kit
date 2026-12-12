//! Resilience and logging middlewares for `apcore_kit::runtime`.
//!
//! Zero dependency on `apcore_kit::config` — exports plain dependency-free builder
//! callbacks via `builtin_middleware_factories()` for host / `app` registration.

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use serde_json::Value;

use apcore::context::Context;
use apcore::errors::ModuleError;
use apcore::middleware::Middleware;

pub use crate::runtime::circuit_breaker::{
    circuit_breaker_open, CircuitBreakerBuilder, CircuitBreakerConfig, CircuitBreakerMiddleware,
    CircuitBreakerOptions, CircuitBreakerState, CTX_CIRCUIT_STATE, DEFAULT_MIN_SAMPLES,
    DEFAULT_OPEN_THRESHOLD, DEFAULT_PRIORITY, DEFAULT_RECOVERY_WINDOW_MS, DEFAULT_WINDOW_SIZE,
};

pub use crate::runtime::retry::{RetryConfig, RetryMiddleware, RETRY_COUNT_BASE};

#[derive(Debug)]
pub struct LoggingMiddleware {
    priority: u16,
    log_inputs: bool,
    log_outputs: bool,
    log_errors: bool,
    timer: apcore::middleware::CallTimer,
}

impl Default for LoggingMiddleware {
    fn default() -> Self {
        Self::with_defaults()
    }
}

impl LoggingMiddleware {
    #[must_use]
    pub fn new(priority: u16) -> Self {
        Self::with_options(priority, true, true, true)
    }

    /// Configure which invocation events to emit.
    #[must_use]
    pub fn with_options(
        priority: u16,
        log_inputs: bool,
        log_outputs: bool,
        log_errors: bool,
    ) -> Self {
        Self {
            priority,
            log_inputs,
            log_outputs,
            log_errors,
            timer: apcore::middleware::CallTimer::default(),
        }
    }

    /// Enable all three logging hooks at the standard logging priority.
    #[must_use]
    pub fn with_defaults() -> Self {
        Self::new(700)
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
        self.timer.start(module_id, ctx);
        if self.log_inputs {
            tracing::info!(
                trace_id = %ctx.trace_id,
                module_id,
                caller_id = ?ctx.caller_id,
                inputs = ?ctx.redacted_inputs,
                "START {module_id}",
            );
        }
        Ok(None)
    }

    async fn after(
        &self,
        module_id: &str,
        _inputs: Value,
        _output: Value,
        ctx: &Context<Value>,
    ) -> Result<Option<Value>, ModuleError> {
        let elapsed = self.timer.finish(module_id, ctx);
        let duration_ms = ctx
            .execution_duration_ms()
            .unwrap_or_else(|| elapsed.map_or(0.0, |elapsed| elapsed.as_secs_f64() * 1000.0));
        if self.log_outputs {
            tracing::info!(
                trace_id = %ctx.trace_id,
                module_id,
                duration_ms,
                output = ?ctx.redacted_output,
                inputs = ?ctx.redacted_inputs.as_ref().filter(|_| self.log_inputs && ctx.execution_duration_ms().is_some()),
                "END {module_id}",
            );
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
        let elapsed = self.timer.finish(module_id, ctx);
        if self.log_errors {
            let duration_ms = ctx
                .execution_duration_ms()
                .unwrap_or_else(|| elapsed.map_or(0.0, |elapsed| elapsed.as_secs_f64() * 1000.0));
            tracing::error!(
                trace_id = %ctx.trace_id,
                module_id,
                error_code = %error.wire_code(),
                inputs = ?ctx.redacted_inputs.as_ref().filter(|_| self.log_inputs),
                duration_ms,
                "ERROR {module_id}",
            );
        }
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
            if let Some(v) = params.get("jitter").and_then(Value::as_bool) {
                cfg.jitter = v;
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
            Ok(Arc::new(LoggingMiddleware::with_options(
                priority,
                params
                    .get("log_inputs")
                    .and_then(Value::as_bool)
                    .unwrap_or(true),
                params
                    .get("log_outputs")
                    .and_then(Value::as_bool)
                    .unwrap_or(true),
                params
                    .get("log_errors")
                    .and_then(Value::as_bool)
                    .unwrap_or(true),
            )))
        }),
    );
    map
}
