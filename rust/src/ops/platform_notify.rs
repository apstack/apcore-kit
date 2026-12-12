//! Optional host adapter for the canonical histogram-backed health events.

use std::collections::HashSet;
use std::sync::Arc;

use apcore::{Context, Middleware, ModuleError};
use async_trait::async_trait;
use chrono::Utc;
use parking_lot::Mutex;
use serde_json::{json, Value};

use crate::ops::metrics::MetricsCollector;
use crate::runtime::{ApCoreEvent, EventEmitter};

/// Publish health events using the host's metrics and event emitter.
#[derive(Debug)]
pub struct PlatformNotifyMiddleware {
    emitter: EventEmitter,
    metrics: Arc<MetricsCollector>,
    error_threshold: f64,
    latency_threshold_ms: f64,
    error_alerts: Mutex<HashSet<String>>,
    latency_alerts: Mutex<HashSet<String>>,
}

impl PlatformNotifyMiddleware {
    #[must_use]
    pub fn new(
        emitter: EventEmitter,
        metrics: Arc<MetricsCollector>,
        error_threshold: f64,
        latency_threshold_ms: f64,
    ) -> Self {
        Self {
            emitter,
            metrics,
            error_threshold,
            latency_threshold_ms,
            error_alerts: Mutex::default(),
            latency_alerts: Mutex::default(),
        }
    }

    #[allow(clippy::cast_precision_loss)]
    fn error_rate(&self, module_id: &str) -> f64 {
        let (total, errors) = self.metrics.get_call_counts(module_id);
        if total == 0 {
            0.0
        } else {
            errors as f64 / total as f64
        }
    }

    fn emit(&self, module_id: &str, event_type: &str, severity: &str, data: Value) {
        self.emitter.emit(ApCoreEvent {
            event_type: event_type.to_owned(),
            module_id: Some(module_id.to_owned()),
            timestamp: Utc::now().to_rfc3339(),
            severity: severity.to_owned(),
            data,
        });
    }
}

#[async_trait]
impl Middleware for PlatformNotifyMiddleware {
    fn name(&self) -> &'static str {
        "platform_notify"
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
        _ctx: &Context<Value>,
    ) -> Result<Option<Value>, ModuleError> {
        if let Some(p99_ms) = self.metrics.estimate_p99_latency_ms(module_id) {
            let raised = p99_ms >= self.latency_threshold_ms
                && self.latency_alerts.lock().insert(module_id.to_owned());
            if raised {
                self.emit(
                    module_id,
                    "apcore.health.latency_threshold_exceeded",
                    "warn",
                    json!({"p99_latency_ms": p99_ms, "threshold": self.latency_threshold_ms}),
                );
            }
        }
        let error_rate = self.error_rate(module_id);
        let recovered =
            error_rate < self.error_threshold * 0.5 && self.error_alerts.lock().remove(module_id);
        if recovered {
            self.emit(
                module_id,
                "apcore.health.recovered",
                "info",
                json!({"status": "recovered", "error_rate": error_rate}),
            );
        }
        Ok(None)
    }

    async fn on_error(
        &self,
        module_id: &str,
        _inputs: Value,
        _error: &ModuleError,
        _ctx: &Context<Value>,
    ) -> Result<Option<Value>, ModuleError> {
        let error_rate = self.error_rate(module_id);
        let raised = error_rate >= self.error_threshold
            && self.error_alerts.lock().insert(module_id.to_owned());
        if raised {
            self.emit(
                module_id,
                "apcore.health.error_threshold_exceeded",
                "error",
                json!({"error_rate": error_rate, "threshold": self.error_threshold}),
            );
        }
        Ok(None)
    }
}
