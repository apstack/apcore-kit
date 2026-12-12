use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use apcore::{
    module::{AsyncLifecycleModule, DrainableModule},
    APCore, Context, DrainAbortedContext, DrainContext, ErrorCode, Executor, LifecycleOperation,
    LifecycleStatus, Module, ModuleError, Registry,
};
use apcore_kit::{
    app::{APCoreApp, AppBuilder},
    runtime::ModuleReloader,
};
use async_trait::async_trait;
use serde_json::{json, Value};
use tokio::{sync::Notify, time::timeout};

const MODULE_ID: &str = "fixture.owned_reload";
const HOOK_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Default)]
struct Gate {
    entered: Notify,
    release: Notify,
}

impl Gate {
    async fn wait(&self) {
        timeout(HOOK_TIMEOUT, self.entered.notified())
            .await
            .unwrap();
    }

    async fn pause(&self) {
        self.entered.notify_one();
        self.release.notified().await;
    }
}

#[derive(Default)]
struct Probe {
    load: Option<Arc<Gate>>,
    unload: Option<Arc<Gate>>,
    recovery: Option<Arc<Gate>>,
    shutdown_peer: Option<Weak<APCore>>,
    callback_error: Arc<Mutex<Option<ErrorCode>>>,
}

#[async_trait]
impl Module for Probe {
    fn input_schema(&self) -> Value {
        json!({"type": "object"})
    }

    fn output_schema(&self) -> Value {
        json!({"type": "object"})
    }

    fn description(&self) -> &str {
        "Owned reload probe"
    }

    fn as_async_lifecycle(&self) -> Option<&dyn AsyncLifecycleModule> {
        Some(self)
    }

    fn as_drainable(&self) -> Option<&dyn DrainableModule> {
        Some(self)
    }

    async fn execute(&self, inputs: Value, _: &Context<Value>) -> Result<Value, ModuleError> {
        Ok(inputs)
    }
}

#[async_trait]
impl AsyncLifecycleModule for Probe {
    async fn on_load_async(&self) -> Result<(), ModuleError> {
        if let Some(gate) = &self.load {
            gate.pause().await;
        }
        Ok(())
    }

    async fn on_unload_async(&self) -> Result<(), ModuleError> {
        if let Some(peer) = self.shutdown_peer.as_ref().and_then(Weak::upgrade) {
            let shutdown = peer.start_shutdown(None)?;
            let response = timeout(HOOK_TIMEOUT, shutdown.wait(None)).await;
            *self.callback_error.lock().unwrap() =
                response.ok().and_then(Result::err).map(|error| error.code);
        }
        if let Some(gate) = &self.unload {
            gate.pause().await;
        }
        Ok(())
    }
}

#[async_trait]
impl DrainableModule for Probe {
    async fn on_drain(&self, _: &DrainContext) -> Result<(), ModuleError> {
        Ok(())
    }

    async fn on_drain_aborted(&self, _: &DrainAbortedContext) -> Result<(), ModuleError> {
        if let Some(gate) = &self.recovery {
            gate.pause().await;
        }
        Ok(())
    }
}

fn app_with_candidate(registry: Arc<Registry>, candidate: Arc<Probe>) -> APCoreApp {
    AppBuilder::new()
        .with_registry(registry)
        .with_sys_modules(false)
        .with_candidate_loader(Arc::new(move |_, _| Ok(candidate.clone())))
        .build()
        .unwrap()
}

async fn pending(operation: &LifecycleOperation) -> LifecycleStatus {
    operation.wait(Some(15)).await.unwrap().status
}

#[tokio::test]
async fn shutdown_joins_declined_candidate_unload_and_old_recovery() {
    let registry = Arc::new(Registry::new());
    let client = Arc::new(APCore::with_executor(Executor::new_default(
        registry.clone(),
    )));
    let load = Arc::new(Gate::default());
    let unload = Arc::new(Gate::default());
    let recovery = Arc::new(Gate::default());
    let candidate = Arc::new(Probe {
        load: Some(load.clone()),
        unload: Some(unload.clone()),
        shutdown_peer: Some(Arc::downgrade(&client)),
        ..Probe::default()
    });
    client
        .register_async(
            MODULE_ID,
            Box::new(Probe {
                recovery: Some(recovery.clone()),
                ..Probe::default()
            }),
        )
        .await
        .unwrap();
    let app = app_with_candidate(registry, candidate.clone());
    let reloader = app.reloader.unwrap();
    let reload = tokio::spawn(async move { reloader.reload(MODULE_ID, None, None).await });
    load.wait().await;
    let shutdown = client.start_shutdown(None).unwrap();
    let during_load = pending(&shutdown).await;
    load.release.notify_one();

    unload.wait().await;
    let during_unload = pending(&shutdown).await;
    reload.abort();
    assert!(reload.await.unwrap_err().is_cancelled());
    unload.release.notify_one();

    recovery.wait().await;
    let during_recovery = pending(&shutdown).await;
    recovery.release.notify_one();
    let report = timeout(HOOK_TIMEOUT, shutdown.wait(None))
        .await
        .unwrap()
        .unwrap();

    assert_eq!(during_load, LifecycleStatus::Pending);
    assert_eq!(during_unload, LifecycleStatus::Pending);
    assert_eq!(during_recovery, LifecycleStatus::Pending);
    assert_eq!(
        *candidate.callback_error.lock().unwrap(),
        Some(ErrorCode::GeneralInvalidInput)
    );
    assert_eq!(report.status, LifecycleStatus::Completed);
}

#[tokio::test]
async fn shutdown_joins_detached_post_commit_retirement() {
    let registry = Arc::new(Registry::new());
    let client = Arc::new(APCore::with_executor(Executor::new_default(
        registry.clone(),
    )));
    let unload = Arc::new(Gate::default());
    let callback_error = Arc::new(Mutex::new(None));
    client
        .register_async(
            MODULE_ID,
            Box::new(Probe {
                unload: Some(unload.clone()),
                shutdown_peer: Some(Arc::downgrade(&client)),
                callback_error: callback_error.clone(),
                ..Probe::default()
            }),
        )
        .await
        .unwrap();
    let previous = registry.current_generation_handle(MODULE_ID, None).unwrap();
    let app = app_with_candidate(registry.clone(), Arc::new(Probe::default()));
    let reloader = app.reloader.unwrap();
    let reload = tokio::spawn(async move { reloader.reload(MODULE_ID, None, None).await });
    unload.wait().await;

    let current = registry.current_generation_handle(MODULE_ID, None).ok();
    let shutdown = client.start_shutdown(None).unwrap();
    reload.abort();
    assert!(reload.await.unwrap_err().is_cancelled());
    let during_retirement = pending(&shutdown).await;
    unload.release.notify_one();
    let report = timeout(HOOK_TIMEOUT, shutdown.wait(None))
        .await
        .unwrap()
        .unwrap();

    assert_eq!(current.unwrap().generation, previous.generation + 1);
    assert_eq!(during_retirement, LifecycleStatus::Pending);
    assert_eq!(
        *callback_error.lock().unwrap(),
        Some(ErrorCode::GeneralInvalidInput)
    );
    assert_eq!(report.status, LifecycleStatus::Completed);
}
