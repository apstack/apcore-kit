"""Minimal in-memory EventEmitter for `apcore_kit.runtime`.

Provides in-process pub/sub delivery with per-subscriber exponential retry and
DLQ emission (`apcore.event.delivery_failed`), plus a Core `Observer` bridge
(`attach_event_emitter`).

Retired in 0.3.0 (not included): webhook/file/stdout/filter subscribers,
subscriber factories, and duplicate event circuit breakers.
"""

from __future__ import annotations

import asyncio
import inspect
import logging
import threading
from collections import deque
from collections.abc import Awaitable, Callable, Mapping
from dataclasses import dataclass, fields
from datetime import datetime, timezone
from functools import partial
from time import monotonic
from typing import Any, Protocol, runtime_checkable
from weakref import finalize

from apcore.observer import ObservationEvent
from apcore.utils.pattern import match_glob

__all__ = [
    "ApCoreEvent",
    "EventRetryConfig",
    "EventSubscriber",
    "EventEmitter",
    "attach_event_emitter",
]

logger = logging.getLogger(__name__)

_DLQ_EVENT_TYPE = "apcore.event.delivery_failed"


def _iso_now() -> str:
    return datetime.now(timezone.utc).isoformat()


@dataclass(frozen=True)
class EventRetryConfig:
    """Retry policy for event delivery to a single subscriber."""

    max_attempts: int = 3
    initial_backoff_ms: int = 100
    max_backoff_ms: int = 30_000
    backoff_multiplier: float = 2.0

    def compute_delay_ms(self, attempt: int) -> int:
        return min(
            self.max_backoff_ms,
            int(self.initial_backoff_ms * (self.backoff_multiplier**attempt)),
        )


@dataclass(frozen=True)
class ApCoreEvent:
    """Immutable event emitted by the in-memory runtime event bus."""

    event_type: str
    module_id: str | None
    timestamp: str
    severity: str
    data: dict[str, Any]


@runtime_checkable
class EventSubscriber(Protocol):
    """Protocol for objects that can receive runtime events."""

    async def on_event(self, event: ApCoreEvent) -> None: ...


_id_counter_lock = threading.Lock()
_id_counters: dict[str, int] = {}


def _next_subscriber_id(type_name: str) -> str:
    with _id_counter_lock:
        count = _id_counters.get(type_name, 0)
        _id_counters[type_name] = count + 1
    return f"{type_name}-{count}"


def _get_subscriber_type(subscriber: Any) -> str:
    stype = getattr(subscriber, "subscriber_type", None)
    if isinstance(stype, str):
        return stype
    return type(subscriber).__name__.lower().replace("subscriber", "").lstrip("_")


def _ensure_subscriber_id(subscriber: Any) -> str:
    sid = getattr(subscriber, "subscriber_id", None)
    if isinstance(sid, str) and sid:
        return sid
    generated = _next_subscriber_id(_get_subscriber_type(subscriber) or "subscriber")
    try:
        subscriber.subscriber_id = generated
    except Exception:  # pragma: no cover - slots / frozen objects
        logger.debug("Could not cache generated subscriber_id on %s", type(subscriber).__name__)
    return generated


def _get_subscriber_id(subscriber: Any) -> str:
    sid = getattr(subscriber, "subscriber_id", None)
    if isinstance(sid, str) and sid:
        return sid
    return _ensure_subscriber_id(subscriber)


def _get_event_pattern(subscriber: Any) -> str:
    pattern = getattr(subscriber, "event_pattern", None)
    return pattern if isinstance(pattern, str) else "*"


def _get_retry_config(subscriber: Any) -> EventRetryConfig:
    retry = getattr(subscriber, "retry", None)
    if isinstance(retry, EventRetryConfig):
        return retry
    if isinstance(retry, Mapping):
        known = {f.name for f in fields(EventRetryConfig)}
        unknown = set(retry) - known
        if unknown:
            logger.warning(
                "Subscriber %r declares unknown retry key(s) %s — ignored; valid keys are %s",
                _get_subscriber_id(subscriber),
                sorted(unknown),
                sorted(known),
            )
        return EventRetryConfig(**{k: v for k, v in retry.items() if k in known})
    if retry is not None:
        logger.warning(
            "Subscriber %r declares a `retry` of type %s; expected EventRetryConfig or a "
            "mapping — falling back to the default policy",
            _get_subscriber_id(subscriber),
            type(retry).__name__,
        )
    return EventRetryConfig()


def _matches_event(subscriber: Any, event_type: str, *, is_dlq: bool) -> bool:
    pattern = _get_event_pattern(subscriber)
    if is_dlq and pattern == "*":
        return False
    return match_glob(pattern, event_type)


class _DeliveryWorker:
    """Run event batches in order on an owned daemon event loop."""

    def __init__(self) -> None:
        self.loop = asyncio.new_event_loop()
        self._condition = threading.Condition()
        self._queue: deque[Callable[[], Awaitable[None]]] = deque()
        self._thread: threading.Thread | None = None
        self._deadline: float | None = None
        self._closed = False
        self._submitted = 0
        self._completed = 0

    @property
    def closed(self) -> bool:
        with self._condition:
            return self._closed

    def drained(self) -> bool:
        with self._condition:
            return self._completed == self._submitted

    def is_delivery_thread(self) -> bool:
        return threading.current_thread() is self._thread

    def submit(self, deliver: Callable[[], Awaitable[None]]) -> None:
        with self._condition:
            if self._deadline is not None:
                return
            if self._thread is None:
                thread = threading.Thread(target=self._run, name="apcore-kit-event", daemon=True)
                thread.start()
                self._thread = thread
            self._queue.append(deliver)
            self._submitted += 1
            self._condition.notify_all()

    def flush(self, timeout: float) -> None:
        with self._condition:
            if threading.current_thread() is self._thread:
                return
            target = self._submitted
            self._condition.wait_for(
                lambda: self._completed >= target or self._closed,
                min(max(0.0, timeout), threading.TIMEOUT_MAX),
            )

    def stop(self, deadline: float) -> None:
        with self._condition:
            if self._closed:
                return
            self._deadline = deadline if self._deadline is None else min(self._deadline, deadline)
            if self._thread is None:
                self.loop.close()
                self._closed = True
            self._condition.notify_all()

    def wait_closed(self, deadline: float) -> None:
        thread = self._thread
        if thread is None or thread is threading.current_thread():
            return
        while thread.is_alive():
            remaining = deadline - monotonic()
            if remaining <= 0:
                break
            thread.join(min(remaining, threading.TIMEOUT_MAX))

    def _next_batch(self) -> Callable[[], Awaitable[None]] | None:
        with self._condition:
            self._condition.wait_for(lambda: bool(self._queue) or self._deadline is not None)
            if self._deadline is not None and monotonic() >= self._deadline:
                return None
            return self._queue.popleft() if self._queue else None

    def _run(self) -> None:
        try:
            while (deliver := self._next_batch()) is not None:
                try:
                    self.loop.run_until_complete(deliver())
                except Exception as error:
                    logger.warning("Event delivery failed: %s", type(error).__name__)
                finally:
                    with self._condition:
                        self._completed += 1
                        self._condition.notify_all()
                    del deliver
        finally:
            with self._condition:
                self._deadline = float("-inf")
                discarded, self._queue = self._queue, deque()
            discarded.clear()
            self.loop.close()
            with self._condition:
                self._closed = True
                self._condition.notify_all()


class EventEmitter:
    """Thread-safe minimal in-memory event bus with per-subscriber retry and DLQ."""

    def __init__(self, max_workers: int = 4) -> None:
        if max_workers <= 0:
            raise ValueError("max_workers must be greater than 0")
        self._subscribers: list[Any] = []
        self._lock = threading.Lock()
        self._shutdown = False
        self._start_worker()

    def _start_worker(self) -> None:
        self._worker = _DeliveryWorker()
        self._cleanup = finalize(self, self._worker.stop, float("-inf"))
        self._cleanup.atexit = False

    def subscribe(self, subscriber: Any) -> None:
        if not asyncio.iscoroutinefunction(getattr(subscriber, "on_event", None)):
            raise TypeError(
                f"Subscriber {subscriber!r} must define an async on_event(event) "
                "method; synchronous on_event is not supported."
            )
        _ensure_subscriber_id(subscriber)
        with self._lock:
            self._subscribers.append(subscriber)

    def unsubscribe(self, subscriber: Any) -> None:
        with self._lock:
            for index, registered in enumerate(self._subscribers):
                if registered is subscriber:
                    del self._subscribers[index]
                    break

    def emit(self, event: ApCoreEvent) -> None:
        with self._lock:
            if self._shutdown or not self._subscribers:
                return
            if self._worker.closed:
                self._cleanup.detach()
                self._start_worker()
            self._worker.submit(
                partial(
                    self._deliver_async,
                    list(self._subscribers),
                    event,
                    is_dlq=event.event_type == _DLQ_EVENT_TYPE,
                )
            )

    def flush(self, timeout: float = 5.0) -> None:
        with self._lock:
            if self._shutdown:
                return
            worker = self._worker
        worker.flush(timeout)

    async def _deliver_async(
        self,
        subscribers: list[Any],
        event: ApCoreEvent,
        *,
        is_dlq: bool,
    ) -> None:
        tasks = []
        for sub in subscribers:
            if not _matches_event(sub, event.event_type, is_dlq=is_dlq):
                continue
            if is_dlq:
                tasks.append(self._deliver_single_no_retry(sub, event))
            else:
                tasks.append(self._deliver_with_retry(sub, event))
        if tasks:
            await asyncio.gather(*tasks, return_exceptions=True)

    async def _deliver_with_retry(self, subscriber: Any, event: ApCoreEvent) -> None:
        retry = _get_retry_config(subscriber)
        last_error: Exception | None = None
        attempt_count = 0

        for attempt in range(retry.max_attempts):
            try:
                await subscriber.on_event(event)
                return
            except Exception as exc:
                last_error = exc
                attempt_count += 1
                if attempt + 1 < retry.max_attempts:
                    delay_s = retry.compute_delay_ms(attempt) / 1000.0
                    await asyncio.sleep(delay_s)

        await self._emit_dlq(subscriber, event, last_error, attempt_count)

        if hasattr(subscriber, "on_failure") and callable(subscriber.on_failure):
            try:
                result = subscriber.on_failure(event, last_error, attempt_count)
                if inspect.isawaitable(result):
                    await result
            except Exception:
                logger.exception("on_failure callback raised for subscriber %r", subscriber)

    async def _deliver_single_no_retry(self, subscriber: Any, event: ApCoreEvent) -> None:
        try:
            await subscriber.on_event(event)
        except Exception:
            logger.error(
                "Subscriber %r failed to handle DLQ event %s — discarded",
                subscriber,
                event.event_type,
            )

    async def _emit_dlq(
        self,
        subscriber: Any,
        original_event: ApCoreEvent,
        error: Exception | None,
        attempt_count: int,
    ) -> None:
        sub_type = _get_subscriber_type(subscriber)
        ts = _iso_now()
        dlq_event = ApCoreEvent(
            event_type=_DLQ_EVENT_TYPE,
            module_id=None,
            timestamp=ts,
            severity="error",
            data={
                "subscriber_type": sub_type,
                "subscriber_id": _get_subscriber_id(subscriber),
                "original_event": {
                    "name": original_event.event_type,
                    "payload": original_event.data,
                    "metadata": {
                        "module_id": original_event.module_id,
                        "timestamp": original_event.timestamp,
                    },
                },
                "error": {
                    "type": type(error).__name__ if error is not None else "Unknown",
                    "message": str(error) if error is not None else "",
                },
                "attempt_count": attempt_count,
                "timestamp": ts,
            },
        )

        with self._lock:
            snapshot = list(self._subscribers)

        dlq_subs = [s for s in snapshot if _matches_event(s, _DLQ_EVENT_TYPE, is_dlq=True)]
        if dlq_subs:
            await asyncio.gather(
                *[self._deliver_single_no_retry(s, dlq_event) for s in dlq_subs],
                return_exceptions=True,
            )

    def shutdown(self, timeout: float = 5.0) -> None:
        self._release_resources(timeout, terminal=True)

    def _shutdown_lifecycle(self, timeout_ms: int) -> bool:
        self.shutdown(timeout=timeout_ms / 1000)
        with self._lock:
            return self._worker.drained()

    def _is_delivery_thread(self) -> bool:
        with self._lock:
            return self._worker.is_delivery_thread()

    def close(self, timeout: float = 5.0) -> None:
        self._release_resources(timeout, terminal=False)

    def _release_resources(self, timeout: float, *, terminal: bool) -> None:
        deadline = monotonic() + max(0.0, timeout)
        with self._lock:
            self._shutdown = self._shutdown or terminal
            worker = self._worker
            worker.stop(deadline)
        worker.wait_closed(deadline)


_OBSERVATION_EVENT_MAP: dict[str, tuple[str, str]] = {
    "registry.register": ("apcore.registry.module_registered", "info"),
    "registry.registered": ("apcore.registry.module_registered", "info"),
    "registry.unregister": ("apcore.registry.module_unregistered", "info"),
    "registry.unregistered": ("apcore.registry.module_unregistered", "info"),
    "registry.disabled": ("apcore.module.disabled", "warn"),
    "registry.enabled": ("apcore.module.enabled", "info"),
    "executor.call_started": ("apcore.module.call.started", "info"),
    "executor.call_completed": ("apcore.module.call.completed", "info"),
    "executor.call_succeeded": ("apcore.module.call.completed", "info"),
    "executor.call_failed": ("apcore.module.call.failed", "error"),
    "executor.stream_started": ("apcore.module.stream.started", "info"),
    "executor.stream_completed": ("apcore.module.stream.completed", "info"),
    "executor.stream_failed": ("apcore.module.stream.failed", "error"),
    "executor.stream_post_validation_failed": ("apcore.stream.post_validation_failed", "error"),
}


def attach_event_emitter(
    emitter: EventEmitter,
    *,
    registry: Any | None = None,
    executor: Any | None = None,
) -> Callable[[], None]:
    """Bridge Core `Registry` / `Executor` public `Observer` hooks to an `EventEmitter`.

    Returns a zero-argument detach function that removes the installed observers.
    """

    def _observer(obs: ObservationEvent) -> None:
        mapped = _OBSERVATION_EVENT_MAP.get(obs.event_type)
        event_type, severity = mapped if mapped is not None else (f"apcore.{obs.event_type}", "info")
        payload = dict(obs.payload)
        if obs.module_id is not None:
            payload.setdefault("module_id", obs.module_id)
        emitter.emit(
            ApCoreEvent(
                event_type=event_type,
                module_id=obs.module_id,
                timestamp=_iso_now(),
                severity=obs.severity or severity,
                data=payload,
            )
        )

    attached: list[Any] = []
    if registry is not None:
        registry.add_observer(_observer)
        attached.append(registry)
    if executor is not None:
        executor.add_observer(_observer)
        attached.append(executor)

    def _detach() -> None:
        for target in attached:
            try:
                target.remove_observer(_observer)
            except Exception:
                logger.debug("Failed to detach observer from %r", target)

    return _detach
