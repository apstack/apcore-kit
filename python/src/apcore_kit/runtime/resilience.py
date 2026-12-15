"""APCore Kit 0.3 resilience primitives: Step 8 CircuitBreakerGuard & Outer RetryDriver.

Implements Core's Step 8 pure-memory AdmissionGuard / AdmissionPermit protocol
(never onion-model Middleware) and an outer, default-off RetryDriver that obeys
Core's five-dimension InvocationOutcome retry invariants (EX-01..EX-10).
"""

from __future__ import annotations

import asyncio
import logging
import random
import threading
from collections import deque
from collections.abc import Awaitable, Callable
from dataclasses import dataclass, field
from datetime import datetime, timezone
from typing import Any, Literal

from apcore.cancel import CancelToken, ExecutionCancelledError
from apcore.clock import Clock, SystemClock
from apcore.outcome import InvocationOutcome, RETRYABLE_CANDIDATE_CODES
from apcore.resources import AdmissionView, PermitOutcomeFacts
from apcore_kit.runtime.errors import CircuitBreakerOpenError
from apcore_kit.runtime.events import ApCoreEvent
from apcore_kit.runtime.middleware import CircuitBreakerState

__all__ = [
    "CircuitBreakerGuard",
    "CircuitBreakerPermit",
    "OuterRetryConfig",
    "OuterRetryDriver",
    "should_retry_outcome",
]

_logger = logging.getLogger(__name__)
_CANCEL_POLL_INTERVAL_S = 0.01
_CANCEL_SLEEP_SLICE_MS = 50


@dataclass
class _BucketRecord:
    state: CircuitBreakerState = CircuitBreakerState.CLOSED
    window: deque[bool] = field(default_factory=deque)
    opened_at_ms: int | None = None
    probe_in_flight: bool = False
    last_used_ms: int = 0
    lock: threading.Lock = field(default_factory=threading.Lock, compare=False, repr=False)

    def error_rate(self) -> float:
        if not self.window:
            return 0.0
        errors = sum(1 for ok in self.window if not ok)
        return errors / len(self.window)


class CircuitBreakerPermit:
    """Reversible Step 8 AdmissionPermit issued by CircuitBreakerGuard."""

    def __init__(
        self,
        guard: CircuitBreakerGuard,
        key: tuple[str, str, str],
        record: _BucketRecord,
        is_probe: bool,
    ) -> None:
        self._guard = guard
        self._key = key
        self._record = record
        self._is_probe = is_probe
        self._recorded = False
        self._released = False

    def record_outcome(self, facts: PermitOutcomeFacts) -> None:
        """Record settled business facts once during settle_once() without releasing probe capacity."""
        if self._recorded:
            return
        self._recorded = True
        if not facts.dispatched:
            # EX-03: Pre-dispatch abort (intent failure, another guard rejection)
            # must NOT pollute the rolling window or trip/close the breaker.
            return

        is_success = (
            facts.module_outcome == "ok"
            and facts.error_code is None
            and facts.commit_state in ("committed", "not_applicable")
        )
        emit_event: tuple[str, float, str] | None = None
        with self._record.lock:
            self._record.window.append(is_success)
            while len(self._record.window) > self._guard._window_size:
                self._record.window.popleft()
            rate = self._record.error_rate()

            if is_success:
                if self._record.state == CircuitBreakerState.HALF_OPEN and self._is_probe:
                    self._record.state = CircuitBreakerState.CLOSED
                    self._record.window.clear()
                    self._record.opened_at_ms = None
                    emit_event = ("apcore.circuit.closed", 0.0, "info")
            else:
                if self._record.state == CircuitBreakerState.HALF_OPEN and self._is_probe:
                    self._record.state = CircuitBreakerState.OPEN
                    self._record.opened_at_ms = self._guard._clock.monotonic_ms()
                    emit_event = ("apcore.circuit.opened", rate, "warn")
                elif (
                    self._record.state == CircuitBreakerState.CLOSED
                    and len(self._record.window) >= self._guard._min_samples
                    and rate >= self._guard._open_threshold
                ):
                    self._record.state = CircuitBreakerState.OPEN
                    self._record.opened_at_ms = self._guard._clock.monotonic_ms()
                    emit_event = ("apcore.circuit.opened", rate, "warn")
        if emit_event is not None:
            self._guard._emit(emit_event[0], self._key, emit_event[1], emit_event[2])

    def release_capacity(self) -> None:
        """Release half-open probe capacity once during release_once() after producer exits (EX-09)."""
        if self._released:
            return
        self._released = True
        if self._is_probe:
            with self._record.lock:
                self._record.probe_in_flight = False


class CircuitBreakerGuard:
    """Step 8 pure-memory AdmissionGuard circuit breaker keyed by `(partition_id, module_id, caller_id)`."""

    def __init__(
        self,
        *,
        open_threshold: float = 0.5,
        recovery_window_ms: int = 30_000,
        window_size: int = 20,
        min_samples: int = 5,
        emitter: Any | None = None,
        clock: Clock | None = None,
        max_buckets: int = 1024,
        bucket_idle_ttl_ms: int = 300_000,
    ) -> None:
        if not (0.0 <= open_threshold <= 1.0):
            raise ValueError(f"open_threshold must be in [0.0, 1.0], got {open_threshold}")
        if recovery_window_ms < 0:
            raise ValueError(f"recovery_window_ms must be >= 0, got {recovery_window_ms}")
        if window_size < 1:
            raise ValueError(f"window_size must be >= 1, got {window_size}")
        if min_samples < 1:
            raise ValueError(f"min_samples must be >= 1, got {min_samples}")
        if max_buckets < 1:
            raise ValueError(f"max_buckets must be >= 1, got {max_buckets}")
        if bucket_idle_ttl_ms < 0:
            raise ValueError(f"bucket_idle_ttl_ms must be >= 0, got {bucket_idle_ttl_ms}")
        self._open_threshold = open_threshold
        self._recovery_window_ms = recovery_window_ms
        self._window_size = window_size
        self._min_samples = min(min_samples, window_size)
        self._emitter = emitter
        self._clock: Clock = clock if clock is not None else SystemClock()
        self._max_buckets = max_buckets
        self._bucket_idle_ttl_ms = bucket_idle_ttl_ms
        self._buckets: dict[tuple[str, str, str], _BucketRecord] = {}
        self._registry_lock = threading.Lock()
        self._last_sweep_ms = self._clock.monotonic_ms()

    def _evict_buckets_locked(self, now_ms: int) -> None:
        if self._bucket_idle_ttl_ms > 0:
            expired = [
                existing_key
                for existing_key, record in self._buckets.items()
                if record.state == CircuitBreakerState.CLOSED
                and not record.probe_in_flight
                and now_ms - record.last_used_ms >= self._bucket_idle_ttl_ms
            ]
            for existing_key in expired:
                del self._buckets[existing_key]
        while len(self._buckets) >= self._max_buckets:
            candidates = [
                (record.last_used_ms, existing_key)
                for existing_key, record in self._buckets.items()
                if record.state == CircuitBreakerState.CLOSED and not record.probe_in_flight
            ]
            if not candidates:
                break
            candidates.sort(key=lambda item: item[0])
            del self._buckets[candidates[0][1]]

    def _get_bucket(self, key: tuple[str, str, str]) -> _BucketRecord:
        now_ms = self._clock.monotonic_ms()
        with self._registry_lock:
            rec = self._buckets.get(key)
            if rec is not None:
                rec.last_used_ms = now_ms
                return rec
            should_sweep = len(self._buckets) >= self._max_buckets or (
                self._bucket_idle_ttl_ms > 0
                and now_ms - self._last_sweep_ms >= self._bucket_idle_ttl_ms
            )
            if should_sweep:
                self._evict_buckets_locked(now_ms)
                self._last_sweep_ms = now_ms
            rec = _BucketRecord(last_used_ms=now_ms)
            self._buckets[key] = rec
            return rec

    def _lookup_bucket(self, key: tuple[str, str, str]) -> _BucketRecord | None:
        with self._registry_lock:
            rec = self._buckets.get(key)
            if rec is not None:
                rec.last_used_ms = self._clock.monotonic_ms()
            return rec

    def _maybe_half_open(self, rec: _BucketRecord) -> None:
        if rec.state != CircuitBreakerState.OPEN or rec.opened_at_ms is None:
            return
        if self._clock.monotonic_ms() - rec.opened_at_ms >= self._recovery_window_ms:
            rec.state = CircuitBreakerState.HALF_OPEN

    def get_state(
        self,
        module_id: str,
        caller_id: str | None = None,
        *,
        partition_id: str = "default",
    ) -> CircuitBreakerState:
        rec = self._lookup_bucket((partition_id, module_id, caller_id or ""))
        if rec is None:
            return CircuitBreakerState.CLOSED
        with rec.lock:
            self._maybe_half_open(rec)
            return rec.state

    def reset(
        self,
        module_id: str,
        caller_id: str | None = None,
        *,
        partition_id: str = "default",
    ) -> None:
        rec = self._lookup_bucket((partition_id, module_id, caller_id or ""))
        if rec is None:
            return
        with rec.lock:
            rec.state = CircuitBreakerState.CLOSED
            rec.window.clear()
            rec.opened_at_ms = None
            rec.probe_in_flight = False

    def acquire(self, view: AdmissionView) -> CircuitBreakerPermit:
        """Synchronously check breaker state and acquire a reversible AdmissionPermit (Step 8)."""
        key = (view.partition_id or "default", view.module_id, view.caller_id or "")
        rec = self._get_bucket(key)
        with rec.lock:
            self._maybe_half_open(rec)
            if rec.state == CircuitBreakerState.OPEN:
                raise CircuitBreakerOpenError(
                    module_id=view.module_id,
                    caller_id=view.caller_id,
                    retryable=True,
                )
            is_probe = False
            if rec.state == CircuitBreakerState.HALF_OPEN:
                if rec.probe_in_flight:
                    raise CircuitBreakerOpenError(
                        module_id=view.module_id,
                        caller_id=view.caller_id,
                        retryable=True,
                    )
                rec.probe_in_flight = True
                is_probe = True
        return CircuitBreakerPermit(self, key, rec, is_probe)

    def _emit(self, event_type: str, key: tuple[str, str, str], error_rate: float, severity: str) -> None:
        if self._emitter is None:
            return
        try:
            self._emitter.emit(
                ApCoreEvent(
                    event_type=event_type,
                    module_id=key[1],
                    timestamp=datetime.now(timezone.utc).isoformat(),
                    severity=severity,
                    data={
                        "partition_id": key[0],
                        "module_id": key[1],
                        "caller_id": key[2] or None,
                        "error_rate": error_rate,
                    },
                )
            )
        except Exception:  # noqa: BLE001
            _logger.warning("Circuit event emission failed for '%s'", event_type, exc_info=True)


# ---------------------------------------------------------------------------
# Outer Retry Driver (EX-05, EX-06, EX-07)
# ---------------------------------------------------------------------------

_ALLOWED_RETRY_CODES: frozenset[str] = RETRYABLE_CANDIDATE_CODES | frozenset(
    {
        "CIRCUIT_BREAKER_OPEN",
        "CIRCUIT_OPEN",
        "RATE_LIMITED",
        "CONCURRENCY_LIMIT_EXCEEDED",
        "RESOURCE_ACQUISITION_FAILED",
        "TRANSACTION_BEGIN_FAILED",
        "DEPENDENCY_UNAVAILABLE",
        "SERVICE_UNAVAILABLE",
    }
)


def should_retry_outcome(outcome: InvocationOutcome[Any]) -> bool:
    """Strictly evaluate the 5 mandatory 0.35 retry preconditions (EX-05, EX-06)."""
    if outcome.status == "succeeded":
        return False
    if outcome.execution_state != "not_executed":
        return False
    if outcome.commit_state not in ("not_applicable", "not_started"):
        return False
    if outcome.retryable is not True:
        return False
    if outcome.audit_status not in ("recorded", "disabled"):
        return False
    code = outcome.error.code if outcome.error is not None else None
    return code in _ALLOWED_RETRY_CODES


@dataclass(frozen=True)
class OuterRetryConfig:
    """Configuration for Kit's explicit outer RetryDriver (default off unless instantiated)."""

    max_retries: int = 3
    strategy: Literal["exponential", "fixed"] = "exponential"
    base_delay_ms: int = 100
    max_delay_ms: int = 5000
    jitter: bool = True


class OuterRetryDriver:
    """Outer retry loop sitting strictly outside Core's invocation boundary (EX-05..EX-07).

    Never runs inside Step 9 or on_error(), never blocks the event loop with time.sleep(),
    and refuses double retry when an outer owner (e.g. AsyncTaskManager) already owns retry.
    """

    def __init__(
        self,
        config: OuterRetryConfig | None = None,
        *,
        clock: Clock | None = None,
    ) -> None:
        cfg = config or OuterRetryConfig()
        if cfg.max_retries < 0:
            raise ValueError("max_retries must be >= 0")
        if cfg.base_delay_ms < 0 or cfg.max_delay_ms < 0:
            raise ValueError("delays must be >= 0")
        self._config = cfg
        self._clock: Clock = clock if clock is not None else SystemClock()

    def _compute_delay_ms(self, attempt_index: int) -> int:
        if self._config.strategy == "fixed":
            delay = self._config.base_delay_ms
        else:
            delay = min(self._config.base_delay_ms * (2**attempt_index), self._config.max_delay_ms)
        if self._config.jitter and delay > 0:
            delay = int(delay * (0.5 + random.random()))
        return max(0, delay)

    async def _sleep_cancellable(self, delay_ms: int, cancel_token: CancelToken | None) -> bool:
        """Sleep for `delay_ms` on `self._clock`; return False if cancelled during sleep.

        Polls the public ``CancelToken.is_cancelled`` property in short slices
        instead of subscribing through a private Core hook.
        """
        if delay_ms <= 0:
            return not (cancel_token is not None and cancel_token.is_cancelled)
        if cancel_token is None:
            await self._clock.sleep_until_ms(self._clock.monotonic_ms() + delay_ms)
            return True
        if cancel_token.is_cancelled:
            return False
        deadline_ms = self._clock.monotonic_ms() + delay_ms
        while True:
            now_ms = self._clock.monotonic_ms()
            if cancel_token.is_cancelled:
                return False
            if now_ms >= deadline_ms:
                return True
            slice_end_ms = min(deadline_ms, now_ms + _CANCEL_SLEEP_SLICE_MS)
            timer = asyncio.create_task(self._clock.sleep_until_ms(slice_end_ms))
            try:
                await asyncio.wait_for(asyncio.shield(timer), timeout=_CANCEL_POLL_INTERVAL_S)
            except TimeoutError:
                timer.cancel()
                try:
                    await timer
                except (asyncio.CancelledError, Exception):
                    pass
            except asyncio.CancelledError:
                timer.cancel()
                raise

    async def run(
        self,
        invoke_once: Callable[[int], Awaitable[InvocationOutcome[Any]]],
        *,
        cancel_token: CancelToken | None = None,
        external_retry_owner: bool = False,
    ) -> InvocationOutcome[Any]:
        """Run `invoke_once(attempt_index)` with strict 0.35 retry semantics.

        If `external_retry_owner=True` (e.g. AsyncTaskManager owns retries), executes
        exactly once to prevent multiplicative `m * n` retries (EX-07).
        """
        max_attempts = 1 if external_retry_owner else (1 + self._config.max_retries)
        last_outcome: InvocationOutcome[Any] | None = None
        for attempt in range(max_attempts):
            if cancel_token is not None and cancel_token.is_cancelled:
                raise ExecutionCancelledError(reason=cancel_token.reason)
            outcome = await invoke_once(attempt)
            last_outcome = outcome
            if not should_retry_outcome(outcome) or attempt + 1 >= max_attempts:
                return outcome
            delay_ms = self._compute_delay_ms(attempt)
            ok = await self._sleep_cancellable(delay_ms, cancel_token)
            if not ok:
                return outcome
        assert last_outcome is not None
        return last_outcome
