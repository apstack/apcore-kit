"""Official-layer error code registration for `apcore_kit.runtime`."""

from __future__ import annotations

from typing import Any

from apcore.errors import ErrorCodeRegistry, ModuleError, OfficialLayerToken

class TaskLimitExceededError(ModuleError):
    """Raised when ``AsyncTaskManager.submit`` is called at the task-slot limit.

    Callers that caught the prior ``RuntimeError("Task limit reached ...")``
    should either catch ``TaskLimitExceededError`` specifically or catch the
    ``ModuleError`` base. The typed form makes the failure dispatchable via
    ``error.code == "TASK_LIMIT_EXCEEDED"`` across language SDKs.
    """

    _default_retryable: bool | None = True

    def __init__(self, max_tasks: int, **kwargs: Any) -> None:
        super().__init__(
            code="TASK_LIMIT_EXCEEDED",
            message=f"Task limit reached ({max_tasks})",
            details={"max_tasks": max_tasks},
            **kwargs,
        )




__all__ = [
    "RUNTIME_ERROR_CODES",
    "RUNTIME_ERROR_RECOVERY_METADATA",
    "register_runtime_error_codes",
    "CircuitBreakerOpenError",
    "CircuitOpenError",
    "TaskLimitExceededError",
    "TaskStoreError",
]


class CircuitBreakerOpenError(ModuleError):
    """Raised when CircuitBreakerMiddleware rejects a call because the circuit is open.

    Canonical name and code per cross-language spec (sync A-001):
    Python/TypeScript/Rust converge on ``CircuitBreakerOpenError`` /
    ``CIRCUIT_BREAKER_OPEN``. The legacy :class:`CircuitOpenError` is
    retained as a backwards-compatible subclass alias.
    """

    _default_retryable: bool | None = True

    def __init__(self, module_id: str, caller_id: str | None = None, **kwargs: Any) -> None:
        kwargs.setdefault(
            "ai_guidance",
            f"Module '{module_id}' is temporarily unavailable (circuit open). "
            "The circuit will enter HALF_OPEN after the recovery window elapses. "
            "Retry the request after a short delay.",
        )
        # Allow subclasses (e.g. CircuitOpenError legacy alias) to override
        # the wire code via kwargs without breaking signature compatibility.
        code = kwargs.pop("code", "CIRCUIT_BREAKER_OPEN")
        super().__init__(
            code=code,
            message=f"Circuit open for module '{module_id}' — call rejected",
            details={"module_id": module_id, "caller_id": caller_id},
            **kwargs,
        )

    @property
    def module_id(self) -> str:
        """The module whose circuit is open."""
        return self.details["module_id"]

    @property
    def caller_id(self) -> str | None:
        """The caller whose (module_id, caller_id) circuit is open, if known."""
        return self.details.get("caller_id")


class CircuitOpenError(CircuitBreakerOpenError):
    """Deprecated alias for :class:`CircuitBreakerOpenError` (sync A-001).

    Kept as a subclass so existing ``except CircuitOpenError`` blocks continue
    to work. New code SHOULD raise and catch :class:`CircuitBreakerOpenError`
    directly. Will be removed in a future major release.

    Note: instances of this legacy class still emit the canonical
    ``CIRCUIT_BREAKER_OPEN`` error code on the wire — only the Python class
    name is retained for backwards compatibility.
    """


class TaskStoreError(ModuleError):
    """Raised when a task store refuses an operation or cannot be reached."""

    _default_retryable: bool | None = True

    def __init__(self, operation: str = "", reason: str = "", **kwargs: Any) -> None:
        detail = f"TaskStore operation '{operation}' failed" if operation else "TaskStore is unavailable"
        if reason:
            detail = f"{detail}: {reason}"
        details: dict[str, Any] = {}
        if operation:
            details["operation"] = operation
        if reason:
            details["reason"] = reason
        super().__init__(
            code="TASK_STORE_UNAVAILABLE",
            message=detail,
            details=details or None,
            **kwargs,
        )


RUNTIME_ERROR_CODES: frozenset[str] = frozenset(
    {
        "CIRCUIT_OPEN",
        "CIRCUIT_BREAKER_OPEN",
        "TASK_LIMIT_EXCEEDED",
        "TASK_STORE_UNAVAILABLE",
        "REAPER_ALREADY_RUNNING",
    }
)

RUNTIME_ERROR_RECOVERY_METADATA: dict[str, dict[str, Any]] = {
    "CIRCUIT_OPEN": {"retryable": True, "user_fixable": False},
    "CIRCUIT_BREAKER_OPEN": {"retryable": True, "user_fixable": False},
    "TASK_LIMIT_EXCEEDED": {"retryable": True, "user_fixable": False},
    "TASK_STORE_UNAVAILABLE": {"retryable": True, "user_fixable": False},
    "REAPER_ALREADY_RUNNING": {"retryable": False, "user_fixable": False},
}


def register_runtime_error_codes(
    registry: ErrorCodeRegistry,
    token: OfficialLayerToken,
) -> None:
    """Register all `runtime` official-layer error codes with Core's trusted ErrorCodeRegistry."""
    registry.register_official_layer(
        token,
        "runtime",
        RUNTIME_ERROR_CODES,
        recovery_metadata=RUNTIME_ERROR_RECOVERY_METADATA,
    )
