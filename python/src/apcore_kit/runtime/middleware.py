"""Resilience vocabulary for `apcore_kit.runtime`.

Legacy onion-model ``*Middleware`` classes (``CircuitBreakerMiddleware``,
``RetryMiddleware``, ``LoggingMiddleware``), ``Middleware``, ``RetrySignal``,
and ``builtin_middleware_factories`` are retired in APCore Kit 0.3. This
module keeps only the shared state/configuration vocabulary and the private
recovery-metadata helper used by ``runtime.async_task``.
"""

from __future__ import annotations

from dataclasses import dataclass
from enum import Enum
from typing import Literal

__all__ = [
    "CircuitBreakerState",
    "RetryConfig",
]


class CircuitBreakerState(Enum):
    CLOSED = "CLOSED"
    OPEN = "OPEN"
    HALF_OPEN = "HALF_OPEN"


@dataclass
class RetryConfig:
    """Configuration for retry behavior."""

    max_retries: int = 3
    strategy: Literal["exponential", "fixed"] = "exponential"
    base_delay_ms: int = 100
    max_delay_ms: int = 5000
    jitter: bool = True


def _extract_execution_state(error: Exception) -> str | None:
    """Inspect Core recovery metadata on *error* for execution_state."""
    state = getattr(error, "execution_state", None)
    if isinstance(state, str):
        return state
    recovery = getattr(error, "recovery", None)
    if isinstance(recovery, dict):
        rstate = recovery.get("execution_state")
        if isinstance(rstate, str):
            return rstate
    elif recovery is not None:
        rstate = getattr(recovery, "execution_state", None)
        if isinstance(rstate, str):
            return rstate
    details = getattr(error, "details", None)
    if isinstance(details, dict):
        dstate = details.get("execution_state")
        if isinstance(dstate, str):
            return dstate
        nested = details.get("recovery")
        if isinstance(nested, dict) and isinstance(nested.get("execution_state"), str):
            return nested["execution_state"]
    return None
