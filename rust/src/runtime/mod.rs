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
    task_store_unavailable, AsyncTaskManager, InMemoryTaskStore, ReaperConfig, ReaperHandle,
    RetryConfig as AsyncRetryConfig, TaskExecutor, TaskInfo, TaskStatus, TaskStore,
};
pub use errors::{register_runtime_error_codes, RUNTIME_ERROR_CODES};
pub use events::{
    attach_executor_observer, attach_registry_observer, match_glob_a25, ApCoreEvent, EventEmitter,
    EventRetryConfig, EventSubscriber, SubscriberHandle,
};
pub use middleware::{circuit_breaker_open, CircuitBreakerState};
pub use reloader::{
    CandidateLoader, ManagedReloadOptions, ManagedReloader, ModuleReloader, OnDrainAborted,
    ReloadFailurePhase, ReloadOutcome, ReloadResult, ReloadTimeoutPolicy,
};
pub use resilience::{
    should_retry_outcome, CircuitBreakerGuard, CircuitBreakerGuardConfig, OuterRetryConfig,
    OuterRetryDriver, OuterRetryStrategy,
};
