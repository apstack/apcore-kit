"""Conformance & unit tests for `apcore_kit.runtime`."""

from __future__ import annotations

import asyncio
import json
from pathlib import Path
from typing import Any

import pytest

from apcore.cancel import CancelToken
from apcore.clock import FakeClock
from apcore.context import Context
from apcore.errors import ErrorCodeRegistry, ModuleError
from apcore.outcome import InvocationOutcome, OutcomeError
from apcore.resources import AdmissionView, PermitOutcomeFacts
import apcore_kit.runtime as kit_runtime
from apcore_kit.runtime import CircuitBreakerOpenError
from apcore.registry.registry import Registry
from apcore_kit.runtime import (
    ApCoreEvent,
    AsyncTaskManager,
    CircuitBreakerGuard,
    CircuitBreakerState,
    EventEmitter,
    EventRetryConfig,
    ManagedReloader,
    RUNTIME_ERROR_CODES,
    ReloadTimeoutPolicy,
    TaskStatus,
    attach_event_emitter,
    register_runtime_error_codes,
    should_retry_outcome,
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
    fixture = json.loads((CONFORMANCE_CONFIG / "official_layer_error_codes.json").read_text(encoding="utf-8"))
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
    fixture = json.loads((CONFORMANCE_RUNTIME / "managed_reloader.json").read_text(encoding="utf-8"))

    for case in fixture["cases"]:
        scenario = case["scenario"]
        expected = case["expected"]

        registry = Registry()
        registry.register("demo.mod", _SimpleModule("v1"))
        initial_handle = registry.current_generation_handle("demo.mod")

        if scenario == "core_lifecycle_report":
            reloader = ManagedReloader(registry, lambda mid, slot: _SimpleModule("v2"))
            report = await reloader.as_module_reloader().reload("demo.mod")
            assert report.kind == expected["kind"]
            assert report.status == expected["status"]
            assert report.modules[0].outcome == expected["outcome"]
            assert bool(registry.get("demo.mod").value == "v2") is expected["new_impl_active"]

        elif scenario == "idle_replace":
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


def test_cancelled_probe_releases_the_next_probe() -> None:
    clock = FakeClock(0)
    breaker = CircuitBreakerGuard(min_samples=1, recovery_window_ms=10, clock=clock)
    view = AdmissionView(
        partition_id="default", module_id="test.probe", caller_id=None, attempt_id="a1", generation=1, remaining_ms=None
    )
    p1 = breaker.acquire(view)
    p1.record_outcome(
        PermitOutcomeFacts(
            dispatched=True,
            execution_state="executed",
            module_outcome="error",
            commit_state="not_applicable",
            audit_status="recorded",
            error_code="MODULE_EXECUTE_ERROR",
        )
    )
    p1.release_capacity()

    clock.advance(10)
    probe_permit = breaker.acquire(view)
    probe_permit.record_outcome(
        PermitOutcomeFacts(
            dispatched=False,
            execution_state="not_executed",
            module_outcome="cancelled",
            commit_state="not_applicable",
            audit_status="recorded",
            error_code="EXECUTION_CANCELLED",
        )
    )
    probe_permit.release_capacity()

    next_permit = breaker.acquire(view)
    next_permit.record_outcome(
        PermitOutcomeFacts(
            dispatched=True,
            execution_state="executed",
            module_outcome="ok",
            commit_state="not_applicable",
            audit_status="recorded",
        )
    )
    next_permit.release_capacity()
    assert breaker.get_state("test.probe") == CircuitBreakerState.CLOSED


@pytest.mark.asyncio
async def test_execution_scope_releases_an_unsettled_probe() -> None:
    clock = FakeClock(0)
    breaker = CircuitBreakerGuard(min_samples=1, recovery_window_ms=10, clock=clock)
    view = AdmissionView(
        partition_id="default", module_id="test.probe", caller_id=None, attempt_id="a1", generation=1, remaining_ms=None
    )
    p = breaker.acquire(view)
    p.record_outcome(
        PermitOutcomeFacts(
            dispatched=True,
            execution_state="executed",
            module_outcome="error",
            commit_state="not_applicable",
            audit_status="recorded",
            error_code="MODULE_EXECUTE_ERROR",
        )
    )
    p.release_capacity()
    clock.advance(10)

    first_probe = breaker.acquire(view)
    with pytest.raises(CircuitBreakerOpenError):
        breaker.acquire(view)
    first_probe.release_capacity()

    next_probe = breaker.acquire(view)
    next_probe.record_outcome(
        PermitOutcomeFacts(
            dispatched=True,
            execution_state="executed",
            module_outcome="ok",
            commit_state="not_applicable",
            audit_status="recorded",
        )
    )
    next_probe.release_capacity()
    assert breaker.get_state("test.probe") is CircuitBreakerState.CLOSED


def test_circuit_breaker_and_retry_execution_state_guard() -> None:
    clock = FakeClock(0)
    cb = CircuitBreakerGuard(
        open_threshold=0.5,
        recovery_window_ms=1000,
        window_size=4,
        min_samples=2,
        clock=clock,
    )
    view = AdmissionView(
        partition_id="default", module_id="m.op", caller_id="svc-a", attempt_id="a1", generation=1, remaining_ms=None
    )
    err_facts = PermitOutcomeFacts(
        dispatched=True,
        execution_state="executed",
        module_outcome="error",
        commit_state="not_applicable",
        audit_status="recorded",
        error_code="MODULE_EXECUTE_ERROR",
    )
    for _ in range(2):
        permit = cb.acquire(view)
        permit.record_outcome(err_facts)
        permit.release_capacity()

    assert cb.get_state("m.op", "svc-a") == CircuitBreakerState.OPEN
    with pytest.raises(CircuitBreakerOpenError):
        cb.acquire(view)

    clock.advance(1500)
    assert cb.get_state("m.op", "svc-a") == CircuitBreakerState.HALF_OPEN

    # OuterRetryDriver / should_retry_outcome MUST NOT retry executed / unknown states even if retryable=True
    executed_outcome = InvocationOutcome(
        invocation_id="inv-1",
        attempt_id="a1",
        trace_id="0" * 32,
        idempotency_key=None,
        audit_id="aud-1",
        status="failed",
        execution_state="executed",
        executed=True,
        module_outcome="error",
        commit_state="not_applicable",
        module_error_code="AUDIT_POST_COMMIT_FAILED",
        audit_status="recorded",
        retryable=True,
        error=OutcomeError(code="AUDIT_POST_COMMIT_FAILED", message="post commit failed"),
    )
    assert should_retry_outcome(executed_outcome) is False

    unknown_outcome = InvocationOutcome(
        invocation_id="inv-2",
        attempt_id="a2",
        trace_id="0" * 32,
        idempotency_key=None,
        audit_id="aud-2",
        status="failed",
        execution_state="unknown",
        executed=None,
        module_outcome="unknown",
        commit_state="not_applicable",
        module_error_code="MODULE_TIMEOUT",
        audit_status="recorded",
        retryable=True,
        error=OutcomeError(code="MODULE_TIMEOUT", message="timeout"),
    )
    assert should_retry_outcome(unknown_outcome) is False

    not_executed_outcome = InvocationOutcome(
        invocation_id="inv-3",
        attempt_id="a3",
        trace_id="0" * 32,
        idempotency_key=None,
        audit_id="aud-3",
        status="failed",
        execution_state="not_executed",
        executed=False,
        module_outcome="error",
        commit_state="not_applicable",
        module_error_code="CIRCUIT_BREAKER_OPEN",
        audit_status="recorded",
        retryable=True,
        error=OutcomeError(code="CIRCUIT_BREAKER_OPEN", message="transient"),
    )
    assert should_retry_outcome(not_executed_outcome) is True

    # Retired middleware exports are absent
    for name in ("CircuitBreakerMiddleware", "RetryMiddleware", "LoggingMiddleware", "builtin_middleware_factories"):
        assert not hasattr(kit_runtime, name)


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
async def test_reload_transfers_state_before_publishing_the_selected_version() -> None:
    registry = Registry()
    hooks = []

    class Retiring(_SimpleModule):
        def on_drain(self, context):
            assert context.module_id == "demo.reload"
            assert context.reason_kind == "reload"
            hooks.append("drain old")

        async def on_suspend(self):
            hooks.append("suspend old")
            return {"count": 7}

        def on_unload(self):
            hooks.append("unload old")

    class Replacement(_SimpleModule):
        async def on_resume(self, state):
            assert state == {"count": 7}
            assert registry.resolve_slot_snapshot("demo.reload", "1.0.0")[0] is old
            hooks.append("resume new")

    old = Retiring("old")
    replacement = Replacement("new")
    latest = _SimpleModule("latest")
    await registry.register_async("demo.reload", old, version="1.0.0")
    registry.register("demo.reload", latest, version="2.0.0")
    result = await ManagedReloader(registry, lambda *_: replacement).reload("demo.reload", version_slot="1.0.0")

    assert result.outcome == "reloaded"
    assert registry.resolve_slot_snapshot("demo.reload", "1.0.0")[0] is replacement
    assert registry.resolve_slot_snapshot("demo.reload", "2.0.0")[0] is latest
    assert hooks == ["drain old", "suspend old", "resume new", "unload old"]


@pytest.mark.asyncio
async def test_failed_resume_keeps_original_generation_and_cleans_up_candidate() -> None:
    registry = Registry()
    hooks = []

    class Replacement(_SimpleModule):
        def on_resume(self, _state):
            raise RuntimeError("cannot restore state")

        def on_unload(self):
            hooks.append("unload failed candidate")

    class Retiring(_SimpleModule):
        def on_suspend(self):
            return {}

        def on_drain_aborted(self, context):
            assert context.module_id == "demo.reload"
            assert context.abort_reason == "drain_error"
            hooks.append("compensate old")

    original = Retiring("original")
    registry.register("demo.reload", original)
    handle = registry.current_generation_handle("demo.reload")
    result = await ManagedReloader(registry, lambda *_: Replacement("new")).reload("demo.reload")

    assert result.outcome == "aborted"
    assert registry.current_generation_handle("demo.reload") == handle
    assert registry.admissions_open(handle)
    assert registry.get("demo.reload") is original
    assert hooks == ["unload failed candidate", "compensate old"]


@pytest.mark.asyncio
async def test_failed_readiness_recovery_retains_closed_admissions() -> None:
    registry = Registry()

    class Retiring(_SimpleModule):
        def on_suspend(self):
            return {}

        def on_drain_aborted(self, _context):
            raise RuntimeError("cannot restore readiness")

    class Replacement(_SimpleModule):
        def on_resume(self, _state):
            raise RuntimeError("cannot restore state")

    registry.register("demo.reload", Retiring("old"))
    handle = registry.current_generation_handle("demo.reload")
    result = await ManagedReloader(registry, lambda *_: Replacement("new")).reload("demo.reload")
    assert result.outcome == "aborted"
    assert registry.current_generation_handle("demo.reload") == handle
    assert not registry.admissions_open(handle)

    def unavailable_candidate(*_):
        raise RuntimeError("candidate unavailable")

    retry = await ManagedReloader(registry, unavailable_candidate).reload("demo.reload")
    assert retry.outcome == "aborted"
    assert not registry.admissions_open(handle)

    restored = await ManagedReloader(registry, lambda *_: _SimpleModule("ready")).reload("demo.reload")
    assert restored.outcome == "reloaded"
    assert registry.admissions_open(registry.current_generation_handle("demo.reload"))


@pytest.mark.asyncio
async def test_reload_signals_timed_out_drain_hook_and_waits_before_recovery() -> None:
    registry = Registry()
    clock = FakeClock()
    entered = asyncio.Event()
    signalled = asyncio.Event()
    settle = asyncio.Event()
    recovered = asyncio.Event()

    class Retiring(_SimpleModule):
        async def on_drain(self, context) -> None:
            assert context.remaining_ms() == 100
            entered.set()
            while not context.cancel_token.is_cancelled:
                await asyncio.sleep(0)
            assert context.remaining_ms() == 0
            signalled.set()
            await settle.wait()

        def on_drain_aborted(self, context) -> None:
            assert context.abort_reason == "drain_timeout"
            assert not context.cancel_token.is_cancelled
            recovered.set()

    await registry.register_async("demo.reload", Retiring("old"))
    handle = registry.current_generation_handle("demo.reload")
    reloader = ManagedReloader(registry, lambda *_: _SimpleModule("new"), clock=clock, drain_timeout_ms=100)
    reload = asyncio.create_task(reloader.reload("demo.reload"))
    try:
        await asyncio.wait_for(entered.wait(), timeout=1)
        clock.advance(100)
        await asyncio.wait_for(signalled.wait(), timeout=1)
        assert not recovered.is_set()
        assert not registry.admissions_open(handle)
        settle.set()
        result = await asyncio.wait_for(reload, timeout=1)
        assert result.drain_timed_out and result.abort_reason == "drain_timeout"
        assert recovered.is_set()
        assert registry.admissions_open(handle)
    finally:
        settle.set()
        if not reload.done():
            reload.cancel()
            await asyncio.gather(reload, return_exceptions=True)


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
