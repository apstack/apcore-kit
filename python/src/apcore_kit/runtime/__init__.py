"""APCore Kit `runtime` layer: AsyncTaskManager, resilience middlewares, minimal in-memory
EventEmitter, and ManagedReloader.

Depends strictly on `apcore` (Core) — zero `config`, `ops`, `toolkit`, `packs`, `app`, or surface imports.
"""

from __future__ import annotations

from apcore_kit.runtime.async_task import (
    AsyncTaskManager,
    BackoffStrategy,
    ExecutorProtocol,
    InMemoryTaskStore,
    ReaperHandle,
    RetryConfig as AsyncRetryConfig,
    RetryPolicy,
    TaskInfo,
    TaskStatus,
    TaskStore,
)
from apcore_kit.runtime.errors import (
    RUNTIME_ERROR_CODES,
    RUNTIME_ERROR_RECOVERY_METADATA,
    CircuitBreakerOpenError,
    CircuitOpenError,
    TaskLimitExceededError,
    TaskStoreError,
    register_runtime_error_codes,
)
from apcore_kit.runtime.events import (
    ApCoreEvent,
    EventEmitter,
    EventRetryConfig,
    EventSubscriber,
    attach_event_emitter,
)
from apcore_kit.runtime.middleware import (
    CTX_CIRCUIT_STATE,
    RETRY_COUNT_BASE,
    CircuitBreakerMiddleware,
    CircuitBreakerState,
    LoggingMiddleware,
    RetryConfig,
    RetryMiddleware,
    builtin_middleware_factories,
)
from apcore_kit.runtime.reloader import (
    CandidateLoader,
    ManagedReloader,
    ModuleReloader,
    ReloadOutcome,
    ReloadResult,
    ReloadTimeoutPolicy,
)

__all__ = [
    "ApCoreEvent",
    "AsyncRetryConfig",
    "AsyncTaskManager",
    "BackoffStrategy",
    "CTX_CIRCUIT_STATE",
    "CandidateLoader",
    "CircuitBreakerMiddleware",
    "CircuitBreakerOpenError",
    "CircuitBreakerState",
    "CircuitOpenError",
    "EventEmitter",
    "EventRetryConfig",
    "EventSubscriber",
    "ExecutorProtocol",
    "InMemoryTaskStore",
    "LoggingMiddleware",
    "ManagedReloader",
    "ModuleReloader",
    "RETRY_COUNT_BASE",
    "RUNTIME_ERROR_CODES",
    "RUNTIME_ERROR_RECOVERY_METADATA",
    "ReaperHandle",
    "ReloadOutcome",
    "ReloadResult",
    "ReloadTimeoutPolicy",
    "RetryConfig",
    "RetryMiddleware",
    "RetryPolicy",
    "TaskInfo",
    "TaskLimitExceededError",
    "TaskStatus",
    "TaskStore",
    "TaskStoreError",
    "attach_event_emitter",
    "builtin_middleware_factories",
    "register_runtime_error_codes",
]
