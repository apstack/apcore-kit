"""Resilience and logging middlewares for `apcore_kit.runtime`.

Zero dependency on `apcore_kit.config` — exports plain dependency-free builder
callbacks via `builtin_middleware_factories()` for host/`app` registration.
"""

from __future__ import annotations

import logging
import random
import threading
import time
from collections import deque
from collections.abc import Callable
from dataclasses import dataclass, field
from datetime import datetime, timezone
from enum import Enum
from typing import Any, Literal

from apcore.context import Context
from apcore.context_key import ContextKey
from apcore.context_keys import invocation_middleware_data
from apcore_kit.runtime.errors import CircuitBreakerOpenError
from apcore_kit.runtime.events import ApCoreEvent


@dataclass(frozen=True)
class RetrySignal:
    """Kit retry driver signal carrying inputs for the next independent attempt."""

    inputs: dict[str, Any]


class Middleware:
    """Internal Kit compatibility base for resilience components."""

    priority: int = 100

    def __init__(self, *, priority: int = 100) -> None:
        if not (0 <= priority <= 1000):
            raise ValueError(f"priority must be between 0 and 1000, got {priority}")
        self.priority = priority

__all__ = [
    "CTX_CIRCUIT_STATE",
    "CircuitBreakerState",
    "CircuitBreakerMiddleware",
    "RETRY_COUNT_BASE",
    "RetryConfig",
    "RetryMiddleware",
    "LoggingMiddleware",
    "builtin_middleware_factories",
]

_logger = logging.getLogger(__name__)

CTX_CIRCUIT_STATE = "_apcore.mw.circuit.state"
RETRY_COUNT_BASE: ContextKey[int] = ContextKey("_apcore.mw.retry.count")
_LOGGING_START = "_apcore.mw.logging.start_time"


class CircuitBreakerState(Enum):
    CLOSED = "CLOSED"
    OPEN = "OPEN"
    HALF_OPEN = "HALF_OPEN"


@dataclass
class _CircuitRecord:
    state: CircuitBreakerState = CircuitBreakerState.CLOSED
    window: deque[bool] = field(default_factory=deque)
    opened_at: datetime | None = None
    probe_context: Context[Any] | None = None
    lock: threading.Lock = field(default_factory=threading.Lock, compare=False, repr=False)

    def error_rate(self) -> float:
        if not self.window:
            return 0.0
        errors = sum(1 for ok in self.window if not ok)
        return errors / len(self.window)


class CircuitBreakerMiddleware(Middleware):
    """Rolling-window circuit breaker keyed by `(module_id, caller_id)`."""

    def __init__(
        self,
        *,
        open_threshold: float = 0.5,
        recovery_window_ms: int = 30_000,
        window_size: int = 20,
        min_samples: int = 5,
        emitter: Any | None = None,
        priority: int = 100,
        clock: Callable[[], datetime] | None = None,
    ) -> None:
        super().__init__(priority=priority)
        if not (0.0 <= open_threshold <= 1.0):
            raise ValueError(f"open_threshold must be in [0.0, 1.0], got {open_threshold}")
        if recovery_window_ms < 0:
            raise ValueError(f"recovery_window_ms must be >= 0, got {recovery_window_ms}")
        if window_size < 1:
            raise ValueError(f"window_size must be >= 1, got {window_size}")
        if min_samples < 1:
            raise ValueError(f"min_samples must be >= 1, got {min_samples}")
        if min_samples > window_size:
            _logger.warning(
                "min_samples (%d) exceeds window_size (%d); clamping min_samples to window_size.",
                min_samples,
                window_size,
            )
            min_samples = window_size

        self._open_threshold = open_threshold
        self._recovery_window_ms = recovery_window_ms
        self._window_size = window_size
        self._min_samples = min_samples
        self._emitter = emitter
        self._clock: Callable[[], datetime] = clock or (lambda: datetime.now(timezone.utc))
        self._circuits: dict[tuple[str, str], _CircuitRecord] = {}
        self._registry_lock = threading.Lock()

    def get_state(self, module_id: str, caller_id: str | None = None) -> CircuitBreakerState:
        record = self._get_record((module_id, caller_id or ""))
        with record.lock:
            self._maybe_transition_to_half_open(record, module_id)
            return record.state

    def reset(self, module_id: str, caller_id: str | None = None) -> None:
        record = self._get_record((module_id, caller_id or ""))
        with record.lock:
            record.state = CircuitBreakerState.CLOSED
            record.window.clear()
            record.opened_at = None
            record.probe_context = None

    def before(self, module_id: str, inputs: dict[str, Any], context: Context) -> dict[str, Any] | None:
        key = self._key_of(module_id, context)
        record = self._get_record(key)
        with record.lock:
            self._maybe_transition_to_half_open(record, module_id)

            if record.state == CircuitBreakerState.OPEN:
                self._write_state(context, CircuitBreakerState.OPEN)
                raise CircuitBreakerOpenError(module_id=module_id, caller_id=key[1] or None)

            if record.state == CircuitBreakerState.HALF_OPEN:
                if record.probe_context is not None:
                    probe_token = getattr(record.probe_context, "cancel_token", None)
                    if probe_token is None or not probe_token.is_cancelled:
                        self._write_state(context, CircuitBreakerState.OPEN)
                        raise CircuitBreakerOpenError(module_id=module_id, caller_id=key[1] or None)
                record.probe_context = context
                if isinstance(context, Context):
                    context.on_execution_exit(lambda: self._release_probe(record, context))

            self._write_state(context, record.state)
        return None

    def after(
        self,
        module_id: str,
        inputs: dict[str, Any],
        output: dict[str, Any],
        context: Context,
    ) -> dict[str, Any] | None:
        key = self._key_of(module_id, context)
        record = self._get_record(key)
        emit_closed = False
        with record.lock:
            record.window.append(True)
            self._trim(record)
            if record.state == CircuitBreakerState.HALF_OPEN and record.probe_context is context:
                record.state = CircuitBreakerState.CLOSED
                record.window.clear()
                record.opened_at = None
                record.probe_context = None
                emit_closed = True
        if emit_closed:
            self._emit("apcore.circuit.closed", key, 0.0, "info")
        return None

    def on_error(
        self,
        module_id: str,
        inputs: dict[str, Any],
        error: Exception,
        context: Context,
    ) -> dict[str, Any] | RetrySignal | None:
        if isinstance(error, CircuitBreakerOpenError):
            return None

        key = self._key_of(module_id, context)
        record = self._get_record(key)
        emit_opened = False
        rate = 0.0
        with record.lock:
            record.window.append(False)
            self._trim(record)
            rate = record.error_rate()

            if record.state == CircuitBreakerState.HALF_OPEN:
                opens = record.probe_context is context
            elif record.state == CircuitBreakerState.CLOSED:
                opens = len(record.window) >= self._min_samples and rate >= self._open_threshold
            else:
                opens = False

            if opens:
                record.state = CircuitBreakerState.OPEN
                record.opened_at = self._clock()
                record.probe_context = None
                emit_opened = True
        if emit_opened:
            self._emit("apcore.circuit.opened", key, rate, "warn")
        return None

    @staticmethod
    def _release_probe(record: _CircuitRecord, context: Context[Any]) -> None:
        with record.lock:
            if record.probe_context is context:
                record.probe_context = None

    def _key_of(self, module_id: str, context: Context) -> tuple[str, str]:
        caller_id = getattr(context, "caller_id", None)
        return (module_id, caller_id or "")

    def _get_record(self, key: tuple[str, str]) -> _CircuitRecord:
        with self._registry_lock:
            record = self._circuits.get(key)
            if record is None:
                record = _CircuitRecord()
                self._circuits[key] = record
            return record

    def _trim(self, record: _CircuitRecord) -> None:
        while len(record.window) > self._window_size:
            record.window.popleft()

    def _maybe_transition_to_half_open(self, record: _CircuitRecord, module_id: str) -> None:
        if record.state != CircuitBreakerState.OPEN or record.opened_at is None:
            return
        elapsed_ms = (self._clock() - record.opened_at).total_seconds() * 1000
        if elapsed_ms >= self._recovery_window_ms:
            record.state = CircuitBreakerState.HALF_OPEN
            record.probe_context = None

    def _write_state(self, context: Context, state: CircuitBreakerState) -> None:
        data = getattr(context, "data", None)
        if isinstance(data, dict):
            data[CTX_CIRCUIT_STATE] = state.value

    def _emit(self, event_type: str, key: tuple[str, str], error_rate: float, severity: str) -> None:
        if self._emitter is None:
            return
        event = ApCoreEvent(
            event_type=event_type,
            module_id=key[0],
            timestamp=datetime.now(timezone.utc).isoformat(),
            severity=severity,
            data={
                "module_id": key[0],
                "caller_id": key[1] or None,
                "error_rate": error_rate,
            },
        )
        try:
            self._emitter.emit(event)
        except Exception:  # noqa: BLE001
            _logger.warning("Circuit event emission failed for '%s'", event_type, exc_info=True)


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


class RetryMiddleware(Middleware):
    """Request retry only for retryable calls confirmed to have stopped before dispatch."""

    def __init__(self, config: RetryConfig | None = None, *, priority: int = 100) -> None:
        super().__init__(priority=priority)
        self._config = config or RetryConfig()

    def on_error(
        self,
        module_id: str,
        inputs: dict[str, Any],
        error: Exception,
        context: Context,
    ) -> RetrySignal | None:
        if _extract_execution_state(error) != "not_executed":
            return None

        if getattr(error, "retryable", None) is not True:
            return None

        retry_key = RETRY_COUNT_BASE.scoped(module_id)
        retry_count: int = retry_key.get(context, default=0)

        if retry_count >= self._config.max_retries:
            _logger.warning(
                "Max retries (%d) exceeded for module '%s'",
                self._config.max_retries,
                module_id,
            )
            return None

        delay_ms = self._calculate_delay(retry_count)
        retry_key.set(context, retry_count + 1)

        _logger.info(
            "Retrying module '%s' (attempt %d/%d) after %dms",
            module_id,
            retry_count + 1,
            self._config.max_retries,
            delay_ms,
        )

        if delay_ms > 0:
            time.sleep(delay_ms / 1000.0)
        return RetrySignal(inputs=dict(inputs))

    def after(
        self,
        module_id: str,
        inputs: dict[str, Any],
        output: dict[str, Any],
        context: Context,
    ) -> dict[str, Any] | None:
        RETRY_COUNT_BASE.scoped(module_id).delete(context)
        return None

    def _calculate_delay(self, attempt: int) -> float:
        if self._config.strategy == "fixed":
            delay = float(self._config.base_delay_ms)
        else:
            delay = min(
                self._config.base_delay_ms * (2**attempt),
                self._config.max_delay_ms,
            )

        if self._config.jitter:
            delay *= random.uniform(0.5, 1.5)  # noqa: S311

        return delay


class LoggingMiddleware(Middleware):
    """Structured logging middleware logging only redacted inputs/outputs."""

    def __init__(
        self,
        logger: logging.Logger | None = None,
        log_inputs: bool = True,
        log_outputs: bool = True,
        log_errors: bool = True,
        priority: int = 700,
    ) -> None:
        super().__init__(priority=priority)
        self._logger = logger or logging.getLogger("apcore_kit.runtime.logging")
        self._log_inputs = log_inputs
        self._log_outputs = log_outputs
        self._log_errors = log_errors

    def before(self, module_id: str, inputs: dict[str, Any], context: Context) -> None:
        invocation_middleware_data(context)[_LOGGING_START] = time.monotonic()
        if self._log_inputs:
            self._logger.info(
                f"[{context.trace_id}] START {module_id}",
                extra={
                    "trace_id": context.trace_id,
                    "module_id": module_id,
                    "caller_id": context.caller_id,
                    "inputs": context.redacted_inputs,
                },
            )
        return None

    def after(
        self,
        module_id: str,
        inputs: dict[str, Any],
        output: dict[str, Any],
        context: Context,
    ) -> None:
        start_time = invocation_middleware_data(context).pop(_LOGGING_START, None)
        duration_ms = getattr(context, "execution_duration_ms", None)
        if duration_ms is None:
            duration_ms = 0.0 if start_time is None else (time.monotonic() - start_time) * 1000
        include_inputs = start_time is None and self._log_inputs and context.redacted_inputs is not None
        if self._log_outputs or include_inputs:
            fields: dict[str, Any] = {
                "trace_id": context.trace_id,
                "module_id": module_id,
                "duration_ms": duration_ms,
            }
            if include_inputs:
                fields["inputs"] = context.redacted_inputs
            if self._log_outputs:
                fields["output"] = context.redacted_output
            self._logger.info(
                f"[{context.trace_id}] END {module_id} ({duration_ms:.2f}ms)",
                extra=fields,
            )
        return None

    def on_error(self, module_id: str, inputs: dict[str, Any], error: Exception, context: Context) -> None:
        invocation_middleware_data(context).pop(_LOGGING_START, None)
        if self._log_errors:
            self._logger.error(
                f"[{context.trace_id}] ERROR {module_id}: {error}",
                extra={
                    "trace_id": context.trace_id,
                    "module_id": module_id,
                    "error": str(error),
                    "inputs": context.redacted_inputs,
                },
                exc_info=True,
            )
        return None


def _build_circuit_breaker(entry: dict[str, Any]) -> Middleware:
    kwargs: dict[str, Any] = {}
    for key in ("open_threshold", "recovery_window_ms", "window_size", "min_samples", "priority"):
        if key in entry:
            kwargs[key] = entry[key]
    return CircuitBreakerMiddleware(**kwargs)


def _build_retry(entry: dict[str, Any]) -> Middleware:
    cfg_kwargs: dict[str, Any] = {}
    for key in ("max_retries", "strategy", "base_delay_ms", "max_delay_ms", "jitter"):
        if key in entry:
            cfg_kwargs[key] = entry[key]
    priority = entry.get("priority", 100)
    return RetryMiddleware(RetryConfig(**cfg_kwargs), priority=priority)


def _build_logging(entry: dict[str, Any]) -> Middleware:
    kwargs: dict[str, Any] = {}
    for key in ("log_inputs", "log_outputs", "log_errors", "priority"):
        if key in entry:
            kwargs[key] = entry[key]
    return LoggingMiddleware(**kwargs)


def builtin_middleware_factories() -> dict[str, Callable[[dict[str, Any]], Middleware]]:
    """Return dependency-free runtime middleware builder callbacks.

    Host code or `apcore_kit.app` registers these into `config.MiddlewareFactoryRegistry`;
    `runtime` itself never imports `config`.
    """
    return {
        "circuit_breaker": _build_circuit_breaker,
        "retry": _build_retry,
        "logging": _build_logging,
    }
