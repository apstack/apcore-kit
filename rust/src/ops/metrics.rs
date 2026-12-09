//! Pure in-memory `MetricsCollector`, `MetricsMiddleware`, and Prometheus text renderer.
//!
//! Zero `toolkit` / `prometheus-server` imports and zero external storage dependencies.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use async_trait::async_trait;
use serde_json::Value;

use apcore::context::Context;
use apcore::errors::ModuleError;
use apcore::middleware::Middleware;

const DEFAULT_BUCKETS: &[f64] = &[
    0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0,
];

fn escape_label(val: &str) -> String {
    val.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
}

#[derive(Debug, Default)]
struct MetricsState {
    calls: BTreeMap<(String, String), u64>,
    errors: BTreeMap<(String, String), u64>,
    dur_count: BTreeMap<String, u64>,
    dur_sum: BTreeMap<String, f64>,
    dur_buckets: BTreeMap<String, Vec<u64>>,
}

#[derive(Debug)]
pub struct MetricsCollector {
    buckets: Vec<f64>,
    state: Mutex<MetricsState>,
}

impl Default for MetricsCollector {
    fn default() -> Self {
        Self::new()
    }
}

impl MetricsCollector {
    #[must_use]
    pub fn new() -> Self {
        Self {
            buckets: DEFAULT_BUCKETS.to_vec(),
            state: Mutex::new(MetricsState::default()),
        }
    }

    pub fn record_call(
        &self,
        module_id: &str,
        status: &str,
        duration_seconds: Option<f64>,
        error_code: Option<&str>,
    ) {
        let mut st = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *st.calls
            .entry((module_id.to_string(), status.to_string()))
            .or_insert(0) += 1;
        if let Some(code) = error_code {
            *st.errors
                .entry((module_id.to_string(), code.to_string()))
                .or_insert(0) += 1;
        }
        if let Some(dur) = duration_seconds {
            if dur >= 0.0 {
                *st.dur_count.entry(module_id.to_string()).or_insert(0) += 1;
                *st.dur_sum.entry(module_id.to_string()).or_insert(0.0) += dur;
                let bcounts = st
                    .dur_buckets
                    .entry(module_id.to_string())
                    .or_insert_with(|| vec![0; self.buckets.len()]);
                for (idx, bound) in self.buckets.iter().enumerate() {
                    if dur <= *bound {
                        bcounts[idx] += 1;
                    }
                }
            }
        }
    }

    pub fn record_error(&self, module_id: &str, error_code: &str) {
        let mut st = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *st.errors
            .entry((module_id.to_string(), error_code.to_string()))
            .or_insert(0) += 1;
    }

    pub fn observe_duration(&self, module_id: &str, duration_seconds: f64) {
        if duration_seconds < 0.0 {
            return;
        }
        let mut st = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *st.dur_count.entry(module_id.to_string()).or_insert(0) += 1;
        *st.dur_sum.entry(module_id.to_string()).or_insert(0.0) += duration_seconds;
        let bcounts = st
            .dur_buckets
            .entry(module_id.to_string())
            .or_insert_with(|| vec![0; self.buckets.len()]);
        for (idx, bound) in self.buckets.iter().enumerate() {
            if duration_seconds <= *bound {
                bcounts[idx] += 1;
            }
        }
    }

    #[must_use]
    pub fn get_call_counts(&self, module_id: &str) -> (u64, u64) {
        let st = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let total: u64 = st
            .calls
            .iter()
            .filter(|((m, _), _)| m == module_id)
            .map(|(_, c)| *c)
            .sum();
        let errors: u64 = st
            .errors
            .iter()
            .filter(|((m, _), _)| m == module_id)
            .map(|(_, c)| *c)
            .sum();
        (total, errors)
    }

    #[must_use]
    pub fn get_avg_latency_ms(&self, module_id: &str) -> f64 {
        let st = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let count = st.dur_count.get(module_id).copied().unwrap_or(0);
        if count == 0 {
            return 0.0;
        }
        let sum = st.dur_sum.get(module_id).copied().unwrap_or(0.0);
        #[allow(clippy::cast_precision_loss)]
        {
            (sum / count as f64) * 1000.0
        }
    }

    #[must_use]
    pub fn export_prometheus(&self) -> String {
        let st = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut out = String::new();

        out.push_str("# HELP apcore_module_calls_total Total number of module calls.\n");
        out.push_str("# TYPE apcore_module_calls_total counter\n");
        for ((mid, status), count) in &st.calls {
            let _ = writeln!(
                out,
                "apcore_module_calls_total{{module_id=\"{}\",status=\"{}\"}} {count}",
                escape_label(mid),
                escape_label(status)
            );
        }

        out.push_str("# HELP apcore_module_errors_total Total number of module errors.\n");
        out.push_str("# TYPE apcore_module_errors_total counter\n");
        for ((mid, code), count) in &st.errors {
            let _ = writeln!(
                out,
                "apcore_module_errors_total{{module_id=\"{}\",error_code=\"{}\"}} {count}",
                escape_label(mid),
                escape_label(code)
            );
        }

        out.push_str(
            "# HELP apcore_module_duration_seconds Module execution duration in seconds.\n",
        );
        out.push_str("# TYPE apcore_module_duration_seconds histogram\n");
        for (mid, count) in &st.dur_count {
            let esc = escape_label(mid);
            if let Some(bcounts) = st.dur_buckets.get(mid) {
                for (bound, bval) in self.buckets.iter().zip(bcounts.iter()) {
                    let _ = writeln!(
                        out,
                        "apcore_module_duration_seconds_bucket{{module_id=\"{esc}\",le=\"{bound}\"}} {bval}"
                    );
                }
            }
            let _ = writeln!(
                out,
                "apcore_module_duration_seconds_bucket{{module_id=\"{esc}\",le=\"+Inf\"}} {count}"
            );
            let sum = st.dur_sum.get(mid).copied().unwrap_or(0.0);
            let _ = writeln!(
                out,
                "apcore_module_duration_seconds_sum{{module_id=\"{esc}\"}} {sum:.6}"
            );
            let _ = writeln!(
                out,
                "apcore_module_duration_seconds_count{{module_id=\"{esc}\"}} {count}"
            );
        }
        out
    }
}

#[derive(Debug)]
pub struct MetricsMiddleware {
    collector: Arc<MetricsCollector>,
    priority: u16,
    starts: Mutex<BTreeMap<String, Vec<Instant>>>,
}

impl MetricsMiddleware {
    #[must_use]
    pub fn new(collector: Arc<MetricsCollector>, priority: u16) -> Self {
        Self {
            collector,
            priority,
            starts: Mutex::new(BTreeMap::new()),
        }
    }

    fn pop_duration(&self, trace_id: &str) -> f64 {
        let mut map = self
            .starts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let dur = map
            .get_mut(trace_id)
            .and_then(Vec::pop)
            .map_or(0.0, |t| t.elapsed().as_secs_f64());
        if map.get(trace_id).is_some_and(Vec::is_empty) {
            map.remove(trace_id);
        }
        dur
    }
}

#[async_trait]
impl Middleware for MetricsMiddleware {
    fn name(&self) -> &'static str {
        "metrics"
    }

    fn priority(&self) -> u16 {
        self.priority
    }

    async fn before(
        &self,
        _module_id: &str,
        _inputs: Value,
        ctx: &Context<Value>,
    ) -> Result<Option<Value>, ModuleError> {
        self.starts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(ctx.trace_id.clone())
            .or_default()
            .push(Instant::now());
        Ok(None)
    }

    async fn after(
        &self,
        module_id: &str,
        _inputs: Value,
        _output: Value,
        ctx: &Context<Value>,
    ) -> Result<Option<Value>, ModuleError> {
        let dur = self.pop_duration(&ctx.trace_id);
        self.collector
            .record_call(module_id, "success", Some(dur), None);
        Ok(None)
    }

    async fn on_error(
        &self,
        module_id: &str,
        _inputs: Value,
        error: &ModuleError,
        ctx: &Context<Value>,
    ) -> Result<Option<Value>, ModuleError> {
        let dur = self.pop_duration(&ctx.trace_id);
        let code_str = serde_json::to_value(error.code)
            .ok()
            .and_then(|v| v.as_str().map(ToString::to_string))
            .unwrap_or_else(|| format!("{:?}", error.code));
        self.collector
            .record_call(module_id, "error", Some(dur), Some(&code_str));
        Ok(None)
    }
}

/// Render live metrics as Prometheus text exposition format.
#[must_use]
pub fn render_prometheus_metrics(collector: &MetricsCollector) -> String {
    collector.export_prometheus()
}
