//! Push-style `UsageExporter` consuming Core `apcore::perception::UsageCollector`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};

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

pub struct PeriodicUsageExporter {
    collector: Arc<UsageCollector>,
    exporter: Arc<dyn UsageExporter>,
    module_ids_provider: ModuleIdsProvider,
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
            collector,
            exporter,
            module_ids_provider,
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
        let collector = Arc::clone(&self.collector);
        let exporter = Arc::clone(&self.exporter);
        let provider = Arc::clone(&self.module_ids_provider);
        let interval = self.interval;
        *guard = Some(tokio::spawn(async move {
            let mut ticker = tokio::time::interval(interval);
            ticker.tick().await; // skip immediate first tick
            loop {
                ticker.tick().await;
                let mut modules = HashMap::new();
                for mid in provider() {
                    let stats = collector.get_stats(&mid);
                    modules.insert(mid, stats);
                }
                exporter.export(json!({ "modules": modules }));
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
