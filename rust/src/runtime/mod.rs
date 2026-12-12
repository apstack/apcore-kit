//! APCore Kit `runtime` layer: AsyncTaskManager, resilience middlewares, minimal
//! in-memory EventEmitter, and ManagedReloader.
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
mod retry;

pub use async_task::{
    task_store_unavailable, AsyncTaskManager, InMemoryTaskStore, ReaperConfig, ReaperHandle,
    RetryConfig as AsyncRetryConfig, TaskExecutor, TaskInfo, TaskStatus, TaskStore,
};
pub use errors::{register_runtime_error_codes, RUNTIME_ERROR_CODES};
pub use events::{
    attach_executor_observer, attach_registry_observer, match_glob_a25, ApCoreEvent, EventEmitter,
    EventRetryConfig, EventSubscriber, SubscriberHandle,
};
pub use middleware::{
    builtin_middleware_factories, circuit_breaker_open, CircuitBreakerBuilder,
    CircuitBreakerConfig, CircuitBreakerMiddleware, CircuitBreakerOptions, CircuitBreakerState,
    LoggingMiddleware, RetryConfig, RetryMiddleware, RuntimeMiddlewareFactory, CTX_CIRCUIT_STATE,
    RETRY_COUNT_BASE,
};
pub use reloader::{
    CandidateLoader, ManagedReloadOptions, ManagedReloader, ModuleReloader, OnDrainAborted,
    ReloadFailurePhase, ReloadOutcome, ReloadResult, ReloadTimeoutPolicy,
};
