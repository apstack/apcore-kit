//! Push-style `UsageExporter` consuming Core `apcore::perception::UsageCollector`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};

use crate::ops::usage::UsageCollector as OpsUsageCollector;
use apcore::perception::UsageCollector;

pub trait UsageExporter: Send + Sync + std::fmt::Debug {
    fn export(&self, summary: Value);
    fn shutdown(&self);
}

#[derive(Debug, Default)]
pub struct NoopUsageExporter;

impl UsageExporter for NoopUsageExporter {
    fn export(&self, _summary: Value) {}
    fn shutdown(&self) {}
}

pub type ModuleIdsProvider = Arc<dyn Fn() -> Vec<String> + Send + Sync>;

enum UsageSource {
    Perception {
        collector: Arc<UsageCollector>,
        module_ids_provider: ModuleIdsProvider,
    },
    Ops(Arc<OpsUsageCollector>),
}

pub struct PeriodicUsageExporter {
    source: UsageSource,
    exporter: Arc<dyn UsageExporter>,
    interval: Duration,
    handle: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl std::fmt::Debug for PeriodicUsageExporter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PeriodicUsageExporter")
            .field("interval", &self.interval)
            .finish_non_exhaustive()
    }
}

impl PeriodicUsageExporter {
    #[must_use]
    pub fn new(
        collector: Arc<UsageCollector>,
        exporter: Arc<dyn UsageExporter>,
        module_ids: Vec<String>,
        interval: Duration,
    ) -> Self {
        Self::with_provider(
            collector,
            exporter,
            Arc::new(move || module_ids.clone()),
            interval,
        )
    }

    #[must_use]
    pub fn with_provider(
        collector: Arc<UsageCollector>,
        exporter: Arc<dyn UsageExporter>,
        module_ids_provider: ModuleIdsProvider,
        interval: Duration,
    ) -> Self {
        assert!(!interval.is_zero(), "interval must be > 0");
        Self {
            source: UsageSource::Perception {
                collector,
                module_ids_provider,
            },
            exporter,
            interval,
            handle: Mutex::new(None),
        }
    }

    /// Create a periodic exporter over the Kit ops usage collector.
    #[must_use]
    pub fn new_ops(
        collector: Arc<OpsUsageCollector>,
        exporter: Arc<dyn UsageExporter>,
        interval: Duration,
    ) -> Self {
        assert!(!interval.is_zero(), "interval must be > 0");
        Self {
            source: UsageSource::Ops(collector),
            exporter,
            interval,
            handle: Mutex::new(None),
        }
    }

    pub fn start(&self) {
        let mut guard = self
            .handle
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.is_some() {
            return;
        }
        let source = match &self.source {
            UsageSource::Perception {
                collector,
                module_ids_provider,
            } => (
                Some(Arc::clone(collector)),
                Some(Arc::clone(module_ids_provider)),
            ),
            UsageSource::Ops(_) => (None, None),
        };
        let ops_collector = match &self.source {
            UsageSource::Ops(collector) => Some(Arc::clone(collector)),
            UsageSource::Perception { .. } => None,
        };
        let (perception_collector, provider) = source;
        let exporter = Arc::clone(&self.exporter);
        let interval = self.interval;
        *guard = Some(tokio::spawn(async move {
            let mut ticker = tokio::time::interval(interval);
            ticker.tick().await; // skip immediate first tick
            loop {
                ticker.tick().await;
                let payload = if let Some(collector) = &ops_collector {
                    serde_json::to_value(collector.get_all_summaries()).unwrap_or(Value::Null)
                } else {
                    let mut modules = HashMap::new();
                    if let (Some(collector), Some(provider)) =
                        (perception_collector.as_ref(), provider.as_ref())
                    {
                        for mid in provider() {
                            modules.insert(mid.clone(), collector.get_stats(&mid));
                        }
                    }
                    json!({ "modules": modules })
                };
                exporter.export(payload);
            }
        }));
    }

    pub async fn stop(&self) {
        let handle = {
            self.handle
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take()
        };
        let Some(h) = handle else {
            return;
        };
        h.abort();
        let _ = h.await;
        self.exporter.shutdown();
    }
}
