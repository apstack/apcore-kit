"""Conformance & unit tests for `apcore_kit.runtime`."""

from __future__ import annotations

import asyncio
import json
from datetime import datetime, timedelta, timezone
from pathlib import Path
from typing import Any

import pytest

from apcore.cancel import CancelToken
from apcore.clock import FakeClock
from apcore.context import Context
from apcore.errors import CircuitBreakerOpenError, ErrorCodeRegistry, ModuleError
from apcore.registry.registry import Registry
from apcore_kit.runtime import (
    ApCoreEvent,
    AsyncTaskManager,
    CTX_CIRCUIT_STATE,
    CircuitBreakerMiddleware,
    CircuitBreakerState,
    EventEmitter,
    EventRetryConfig,
    ManagedReloader,
    RUNTIME_ERROR_CODES,
    ReloadTimeoutPolicy,
    RetryConfig,
    RetryMiddleware,
    TaskStatus,
    attach_event_emitter,
    builtin_middleware_factories,
    register_runtime_error_codes,
)

REPO_ROOT = Path(__file__).resolve().parents[3]
CONFORMANCE_RUNTIME = REPO_ROOT / "conformance" / "runtime"
CONFORMANCE_CONFIG = REPO_ROOT / "conformance" / "config"


class _SimpleModule:
    def __init__(self, value: str, *, input_schema: Any = None) -> None:
        self.value = value
        self.description = f"module-{value}"
        self.input_schema = input_schema or {"type": "object", "properties": {}}
        self.output_schema = {"type": "object", "properties": {"v": {"type": "string"}}}

    def execute(self, inputs: dict[str, Any], context: Any = None) -> dict[str, Any]:
        return {"v": self.value}


def test_official_layer_error_codes_runtime() -> None:
    fixture = json.loads((CONFORMANCE_CONFIG / "official_layer_error_codes.json").read_text())
    case = next(c for c in fixture["cases"] if c["layer_id"] == "runtime")

    registry, authority = ErrorCodeRegistry.with_authority()
    token = authority.issue("runtime")
    register_runtime_error_codes(registry, token)

    registered_codes = registry.all_codes
    for code in case["expected_codes"]:
        assert code in RUNTIME_ERROR_CODES
        assert code in registered_codes


@pytest.mark.asyncio
async def test_managed_reloader_conformance_fixture() -> None:
    fixture = json.loads((CONFORMANCE_RUNTIME / "managed_reloader.json").read_text())

    for case in fixture["cases"]:
        scenario = case["scenario"]
        expected = case["expected"]

        registry = Registry()
        registry.register("demo.mod", _SimpleModule("v1"))
        initial_handle = registry.current_generation_handle("demo.mod")

        if scenario == "idle_replace":
            reloader = ManagedReloader(registry, lambda mid, slot: _SimpleModule("v2"))
            result = await reloader.reload("demo.mod")
            assert result.outcome == expected["outcome"]
            assert result.new_generation == initial_handle.generation + 1
            assert registry.get("demo.mod").value == "v2"

        elif scenario == "candidate_load_error":
            def _failing_loader(mid: str, slot: str | None) -> Any:
                raise RuntimeError("boom loading candidate")

            reloader = ManagedReloader(registry, _failing_loader)
            result = await reloader.reload("demo.mod")
            assert result.outcome == expected["outcome"]
            assert registry.current_generation_handle("demo.mod").generation == initial_handle.generation
            assert registry.admissions_open(initial_handle) is True
            assert registry.get("demo.mod").value == "v1"

        elif scenario == "candidate_invalid_schema":
            reloader = ManagedReloader(
                registry,
                lambda mid, slot: _SimpleModule("v2-bad", input_schema={"type": "not_a_json_type"}),
            )
            result = await reloader.reload("demo.mod")
            assert result.outcome == expected["outcome"]
            assert registry.current_generation_handle("demo.mod").generation == initial_handle.generation
            assert registry.admissions_open(initial_handle) is True
            assert registry.get("demo.mod").value == "v1"

        elif scenario == "timeout_abort":
            clock = FakeClock(0)
            aborted_calls: list[tuple[Any, int]] = []
            token = CancelToken()
            reloader = ManagedReloader(
                registry,
                lambda mid, slot: _SimpleModule("v2"),
                drain_timeout_ms=100,
                timeout_policy=ReloadTimeoutPolicy.ABORT,
                on_drain_aborted=lambda h, n: aborted_calls.append((h, n)),
                clock=clock,
            )
            with registry.acquire_generation_lease(initial_handle, cancel_token=token):
                task = asyncio.create_task(reloader.reload("demo.mod"))
                await asyncio.sleep(0.02)
                clock.advance(150)
                result = await task
            assert result.outcome == expected["outcome"]
            assert len(aborted_calls) == 1
            assert token.is_cancelled is False
            assert registry.current_generation_handle("demo.mod").generation == initial_handle.generation
            assert registry.admissions_open(initial_handle) is True

        elif scenario == "timeout_cancel_and_drain":
            clock = FakeClock(0)
            token = CancelToken()
            reloader = ManagedReloader(
                registry,
                lambda mid, slot: _SimpleModule("v2"),
                drain_timeout_ms=50,
                timeout_policy=ReloadTimeoutPolicy.CANCEL_AND_DRAIN,
                cancel_reason="host_shutdown",
                post_cancel_timeout_ms=500,
                clock=clock,
            )

            async def _in_flight() -> None:
                with registry.acquire_generation_lease(initial_handle, cancel_token=token):
                    while not token.is_cancelled:
                        await asyncio.sleep(0.005)

            worker = asyncio.create_task(_in_flight())
            await asyncio.sleep(0.02)
            reload_task = asyncio.create_task(reloader.reload("demo.mod"))
            await asyncio.sleep(0.02)
            clock.advance(100)
            result = await reload_task
            await worker

            assert result.outcome == expected["outcome"]
            assert token.is_cancelled is True
            assert token.reason == expected["cancel_reason"]
            assert result.new_generation == initial_handle.generation + 1
            assert registry.get("demo.mod").value == "v2"


def test_circuit_breaker_and_retry_execution_state_guard() -> None:
    now = [datetime(2026, 1, 1, tzinfo=timezone.utc)]
    cb = CircuitBreakerMiddleware(
        open_threshold=0.5,
        recovery_window_ms=1000,
        window_size=4,
        min_samples=2,
        clock=lambda: now[0],
    )
    ctx = Context.create()
    ctx.caller_id = "svc-a"
    cb.before("m.op", {}, ctx)
    cb.on_error("m.op", {}, RuntimeError("err1"), ctx)
    cb.before("m.op", {}, ctx)
    cb.on_error("m.op", {}, RuntimeError("err2"), ctx)

    assert cb.get_state("m.op", "svc-a") == CircuitBreakerState.OPEN
    with pytest.raises(CircuitBreakerOpenError):
        cb.before("m.op", {}, ctx)
    assert ctx.data[CTX_CIRCUIT_STATE] == "OPEN"

    now[0] = now[0] + timedelta(milliseconds=1500)
    assert cb.get_state("m.op", "svc-a") == CircuitBreakerState.HALF_OPEN

    # RetryMiddleware MUST NOT retry executed / unknown states even if retryable=True
    retry_mw = RetryMiddleware(RetryConfig(max_retries=2, base_delay_ms=0, jitter=False))

    executed_err = ModuleError(
        code="AUDIT_POST_COMMIT_FAILED",
        message="post commit failed",
        retryable=True,
        details={"execution_state": "executed"},
    )
    assert retry_mw.on_error("m.op", {"a": 1}, executed_err, Context.create()) is None

    unknown_err = ModuleError(
        code="MODULE_TIMEOUT",
        message="timeout",
        retryable=True,
        details={"execution_state": "unknown"},
    )
    assert retry_mw.on_error("m.op", {"a": 1}, unknown_err, Context.create()) is None

    not_executed_err = ModuleError(
        code="MODULE_UNAVAILABLE",
        message="transient",
        retryable=True,
        details={"execution_state": "not_executed"},
    )
    sig = retry_mw.on_error("m.op", {"a": 1}, not_executed_err, Context.create())
    assert sig is not None

    # Dependency-free factories
    factories = builtin_middleware_factories()
    assert set(factories.keys()) == {"circuit_breaker", "retry", "logging"}
    assert isinstance(factories["circuit_breaker"]({"min_samples": 3}), CircuitBreakerMiddleware)


def test_event_emitter_delivery_dlq_and_observer_bridge() -> None:
    emitter = EventEmitter()
    received: list[ApCoreEvent] = []
    dlq_received: list[ApCoreEvent] = []

    class _GoodSub:
        event_pattern = "apcore.registry.*"

        async def on_event(self, event: ApCoreEvent) -> None:
            received.append(event)

    class _FailingSub:
        event_pattern = "apcore.registry.*"
        retry = EventRetryConfig(max_attempts=2, initial_backoff_ms=1, max_backoff_ms=2)

        async def on_event(self, event: ApCoreEvent) -> None:
            raise RuntimeError("delivery failure")

    class _DlqSub:
        event_pattern = "apcore.event.delivery_failed"

        async def on_event(self, event: ApCoreEvent) -> None:
            dlq_received.append(event)

    emitter.subscribe(_GoodSub())
    emitter.subscribe(_FailingSub())
    emitter.subscribe(_DlqSub())

    registry = Registry()
    detach = attach_event_emitter(emitter, registry=registry)
    registry.register("demo.evt", _SimpleModule("v1"))
    emitter.flush(timeout=2.0)
    detach()
    emitter.shutdown(timeout=2.0)

    assert any(e.event_type == "apcore.registry.module_registered" and e.module_id == "demo.evt" for e in received)
    assert len(dlq_received) >= 1
    assert dlq_received[0].data["attempt_count"] == 2


@pytest.mark.asyncio
async def test_async_task_manager_basic_lifecycle() -> None:
    class _FakeExecutor:
        async def call_async(
            self,
            module_id: str,
            inputs: dict[str, Any] | None = None,
            context: Context | None = None,
            version_hint: str | None = None,
        ) -> dict[str, Any]:
            return {"echo": inputs or {}, "module_id": module_id}

    mgr = AsyncTaskManager(_FakeExecutor())
    task_id = await mgr.submit("demo.echo", {"k": "v"})
    for _ in range(50):
        info = mgr.get_status(task_id)
        if info and info.status == TaskStatus.COMPLETED:
            break
        await asyncio.sleep(0.01)
    info = mgr.get_status(task_id)
    assert info is not None
    assert info.status == TaskStatus.COMPLETED
    assert info.result == {"echo": {"k": "v"}, "module_id": "demo.echo"}


@pytest.mark.asyncio
async def test_managed_reloader_cancellation_releases_reservation_and_admissions() -> None:
    registry = Registry()
    registry.register("demo.cancel", _SimpleModule("v1"))
    initial_handle = registry.current_generation_handle("demo.cancel")

    # 1. Cancel during candidate loading
    load_started = asyncio.Event()

    async def _slow_loader(mid: str, slot: str | None) -> Any:
        load_started.set()
        await asyncio.sleep(10)
        return _SimpleModule("v2")

    reloader = ManagedReloader(registry, _slow_loader)
    task = asyncio.create_task(reloader.reload("demo.cancel"))
    await load_started.wait()
    task.cancel()
    with pytest.raises(asyncio.CancelledError):
        await task

    assert registry.admissions_open(initial_handle) is True
    # Follow-up reload must succeed (no MODULE_RELOAD_CONFLICT)
    reloader2 = ManagedReloader(registry, lambda mid, slot: _SimpleModule("v2"))
    res = await reloader2.reload("demo.cancel")
    assert res.outcome == "reloaded"
    assert registry.get("demo.cancel").value == "v2"

    # 2. Cancel during drain wait
    handle2 = registry.current_generation_handle("demo.cancel")
    clock = FakeClock(0)
    token = CancelToken()
    reloader3 = ManagedReloader(
        registry,
        lambda mid, slot: _SimpleModule("v3"),
        drain_timeout_ms=5000,
        clock=clock,
    )
    with registry.acquire_generation_lease(handle2, cancel_token=token):
        drain_task = asyncio.create_task(reloader3.reload("demo.cancel"))
        await asyncio.sleep(0.02)
        drain_task.cancel()
        with pytest.raises(asyncio.CancelledError):
            await drain_task
    assert registry.admissions_open(handle2) is True
    res3 = await reloader3.reload("demo.cancel")
    assert res3.outcome == "reloaded"
    assert registry.get("demo.cancel").value == "v3"


@pytest.mark.asyncio
async def test_async_task_manager_never_retries_executed_or_unknown_state() -> None:
    from apcore_kit.runtime import AsyncRetryConfig

    attempts = [0]

    class _SettledFailExecutor:
        async def call_async(
            self,
            module_id: str,
            inputs: dict[str, Any] | None = None,
            context: Context | None = None,
            version_hint: str | None = None,
        ) -> dict[str, Any]:
            attempts[0] += 1
            raise ModuleError(
                code="MODULE_EXECUTE_ERROR",
                message="side effect already happened",
                retryable=True,
                details={"execution_state": "executed"},
            )

    mgr = AsyncTaskManager(_SettledFailExecutor())
    tid = await mgr.submit("demo.settled", {}, retry_policy=AsyncRetryConfig(max_retries=3, retry_delay_ms=1))
    for _ in range(50):
        info = mgr.get_status(tid)
        if info and info.status == TaskStatus.FAILED:
            break
        await asyncio.sleep(0.01)
    assert attempts[0] == 1
    assert mgr.get_status(tid).status == TaskStatus.FAILED


def test_observer_bridge_maps_executor_call_completed() -> None:
    from apcore.observer import ObservationEvent

    emitter = EventEmitter()
    captured: list[ApCoreEvent] = []

    class _Sub:
        event_pattern = "apcore.module.*"

        async def on_event(self, evt: ApCoreEvent) -> None:
            captured.append(evt)

    emitter.subscribe(_Sub())

    class _FakeExec:
        def __init__(self) -> None:
            self.observers: list[Any] = []

        def add_observer(self, obs: Any) -> None:
            self.observers.append(obs)

        def remove_observer(self, obs: Any) -> None:
            self.observers.remove(obs)

    fake_exec = _FakeExec()
    detach = attach_event_emitter(emitter, executor=fake_exec)
    fake_exec.observers[0](
        ObservationEvent(event_type="executor.call_completed", module_id="math.add", payload={"duration_ms": 5})
    )
    emitter.flush(timeout=2.0)
    detach()
    emitter.shutdown(timeout=2.0)

    assert any(e.event_type == "apcore.module.call.completed" and e.module_id == "math.add" for e in captured)
