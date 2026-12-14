//! APCore Kit `runtime` layer: AsyncTaskManager, 0.35 resilience primitives
//! (`CircuitBreakerGuard`, `OuterRetryDriver`), minimal in-memory EventEmitter,
//! and ManagedReloader.
//!
//! Depends strictly on `apcore` (Core) — zero `config`, `ops`, `toolkit`, `packs`,
//! `app`, or caller surface imports.

#![allow(clippy::result_large_err)]

pub mod async_task {
    pub use crate::task_management::*;
}
mod circuit_breaker;
pub mod errors;
pub mod events;
pub mod middleware;
pub mod reloader;
pub mod resilience;

pub use async_task::{
    AsyncTaskManager, InMemoryTaskStore, ReaperConfig, ReaperHandle,
    RetryConfig as AsyncRetryConfig, TaskExecutor, TaskInfo, TaskStatus, TaskStore,
    task_store_unavailable,
};
pub use errors::{RUNTIME_ERROR_CODES, register_runtime_error_codes};
pub use events::{
    ApCoreEvent, EventEmitter, EventRetryConfig, EventSubscriber, SubscriberHandle,
    attach_executor_observer, attach_registry_observer, match_glob_a25,
};
pub use middleware::{CircuitBreakerState, circuit_breaker_open};
pub use reloader::{
    CandidateLoader, ManagedReloadOptions, ManagedReloader, ModuleReloader, OnDrainAborted,
    ReloadFailurePhase, ReloadOutcome, ReloadResult, ReloadTimeoutPolicy,
};
pub use resilience::{
    CircuitBreakerGuard, CircuitBreakerGuardConfig, OuterRetryConfig, OuterRetryDriver,
    OuterRetryStrategy, should_retry_outcome,
};
