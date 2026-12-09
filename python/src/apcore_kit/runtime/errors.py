"""Official-layer error code registration for `apcore_kit.runtime`."""

from __future__ import annotations

from typing import Any

from apcore.errors import (
    CircuitBreakerOpenError,
    CircuitOpenError,
    ErrorCodeRegistry,
    OfficialLayerToken,
    TaskLimitExceededError,
    TaskStoreError,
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
