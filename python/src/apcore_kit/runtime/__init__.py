"""APCore Kit `runtime` layer: AsyncTaskManager, resilience guards/drivers, minimal in-memory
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
    CircuitBreakerState,
    RetryConfig,
)
from apcore_kit.runtime.reloader import (
    CandidateLoader,
    ManagedReloader,
    ModuleReloader,
    ReloadOutcome,
    ReloadResult,
    ReloadTimeoutPolicy,
)
from apcore_kit.runtime.resilience import (
    CircuitBreakerGuard,
    CircuitBreakerPermit,
    OuterRetryConfig,
    OuterRetryDriver,
    should_retry_outcome,
)

__all__ = [
    "ApCoreEvent",
    "AsyncRetryConfig",
    "AsyncTaskManager",
    "BackoffStrategy",
    "CandidateLoader",
    "CircuitBreakerGuard",
    "CircuitBreakerOpenError",
    "CircuitBreakerPermit",
    "CircuitBreakerState",
    "CircuitOpenError",
    "EventEmitter",
    "EventRetryConfig",
    "EventSubscriber",
    "ExecutorProtocol",
    "InMemoryTaskStore",
    "ManagedReloader",
    "ModuleReloader",
    "OuterRetryConfig",
    "OuterRetryDriver",
    "RUNTIME_ERROR_CODES",
    "RUNTIME_ERROR_RECOVERY_METADATA",
    "ReaperHandle",
    "ReloadOutcome",
    "ReloadResult",
    "ReloadTimeoutPolicy",
    "RetryConfig",
    "RetryPolicy",
    "TaskInfo",
    "TaskLimitExceededError",
    "TaskStatus",
    "TaskStore",
    "TaskStoreError",
    "attach_event_emitter",
    "register_runtime_error_codes",
    "should_retry_outcome",
]
