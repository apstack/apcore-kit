"""APCore Kit 0.3 W6 conformance tests: CircuitBreakerGuard & OuterRetryDriver (EX-01..EX-10)."""

from __future__ import annotations

import asyncio
from typing import Any

import pytest

from apcore.audit import AuditRecord, InMemoryAuditSink
from apcore.authorizer import AccessDecision
from apcore.cancel import CancelToken
from apcore.clock import FakeClock
from apcore.context import Context, Identity
from apcore.errors import ModuleError, ModuleTimeoutError
from apcore.executor import Executor, ExecutorSettings
from apcore.module import ModuleAnnotations
from apcore.outcome import InvocationOutcome, OutcomeError, OutcomeRecovery
from apcore.registry import Registry
from apcore_kit.runtime.errors import CircuitBreakerOpenError
from apcore_kit.runtime.middleware import CircuitBreakerState
from apcore_kit.runtime.resilience import (
    CircuitBreakerGuard,
    OuterRetryConfig,
    OuterRetryDriver,
    should_retry_outcome,
)


class _AllowAuthorizer:
    async def authorize(self, request: Any) -> AccessDecision:
        return AccessDecision(verdict="allow", rule_id="test-allow")


def _ctx(partition_id: str = "p1", caller_id: str = "c1", clock: FakeClock | None = None) -> Context[Any]:
    ctx = Context.create(
        identity=Identity(id="u1", type="user", roles=("admin",), attrs={"partition_id": partition_id}),
        clock=clock,
    )
    ctx.caller_id = caller_id
    return ctx


class _FnModule:
    input_schema = {"type": "object", "properties": {"x": {"type": "integer"}}, "required": ["x"]}
    output_schema = {"type": "object", "properties": {"y": {"type": "integer"}}, "required": ["y"]}

    def __init__(self, fn: Any) -> None:
        self._fn = fn
        self.annotations = ModuleAnnotations()

    async def execute(self, inputs: dict[str, Any], context: Context[Any]) -> dict[str, Any]:
        return await self._fn(inputs, context)


@pytest.mark.asyncio
async def test_ex01_ex02_ex04_ex09_circuit_breaker_guard_end_to_end() -> None:
    clock = FakeClock(1000)
    dispatched = 0
    mode = "fail"
    probe_entered = asyncio.Event()
    probe_gate = asyncio.Event()

    async def handler(inputs: dict[str, Any], ctx: Context[Any]) -> dict[str, Any]:
        nonlocal dispatched
        dispatched += 1
        if mode == "fail":
            raise ModuleError(code="MODULE_EXECUTE_ERROR", message="boom")
        if mode == "hang":
            probe_entered.set()
            try:
                await probe_gate.wait()
            except asyncio.CancelledError:
                await probe_gate.wait()
            return {"y": 1}
        return {"y": inputs["x"]}

    reg = Registry()
    reg.register("mod.cb", _FnModule(handler))
    guard = CircuitBreakerGuard(
        open_threshold=0.5,
        min_samples=2,
        window_size=4,
        recovery_window_ms=100,
        clock=clock,
    )
    ex = Executor(
        reg,
        authorizer=_AllowAuthorizer(),
        audit_sink=InMemoryAuditSink(),
        admission_guards=[guard],
        clock=clock,
        settings=ExecutorSettings(default_timeout_ms=50),
    )

    # EX-01: Two failures open the breaker; 3rd call is rejected BEFORE dispatch (D stays 2!)
    for _ in range(2):
        with pytest.raises(ModuleError):
            await ex.call_async("mod.cb", {"x": 1}, context=_ctx("p1", "c1", clock))
    assert dispatched == 2
    assert guard.get_state("mod.cb", "c1", partition_id="p1") == CircuitBreakerState.OPEN

    with pytest.raises(CircuitBreakerOpenError):
        await ex.call_async("mod.cb", {"x": 1}, context=_ctx("p1", "c1", clock))
    assert dispatched == 2  # CRITICAL EX-01 invariant: open breaker MUST block before Step 9!

    # EX-02: Partition p2 is completely isolated from p1
    mode = "ok"
    out_p2 = await ex.call_async("mod.cb", {"x": 7}, context=_ctx("p2", "c1", clock))
    assert out_p2 == {"y": 7}
    assert guard.get_state("mod.cb", "c1", partition_id="p2") == CircuitBreakerState.CLOSED

    # EX-04 + EX-09: Advance past recovery_window -> HALF_OPEN; single probe times out while running
    clock.advance(120)
    assert guard.get_state("mod.cb", "c1", partition_id="p1") == CircuitBreakerState.HALF_OPEN
    mode = "hang"
    probe_task = asyncio.create_task(ex.call_async("mod.cb", {"x": 1}, context=_ctx("p1", "c1", clock)))
    await probe_entered.wait()
    await asyncio.sleep(0)

    # Second concurrent probe MUST be rejected while first probe is in flight (EX-04)
    with pytest.raises(CircuitBreakerOpenError):
        await ex.call_async("mod.cb", {"x": 2}, context=_ctx("p1", "c1", clock))

    # Advance clock to time out first probe while producer is STILL running (EX-09)
    clock.advance(60)
    with pytest.raises(ModuleTimeoutError):
        await probe_task
    assert guard.get_state("mod.cb", "c1", partition_id="p1") == CircuitBreakerState.OPEN

    # Even after another recovery window, probe capacity is STILL held until producer exits!
    clock.advance(120)
    assert guard.get_state("mod.cb", "c1", partition_id="p1") == CircuitBreakerState.HALF_OPEN
    with pytest.raises(CircuitBreakerOpenError):
        await ex.call_async("mod.cb", {"x": 3}, context=_ctx("p1", "c1", clock))

    # Release hanging producer -> release_capacity fires -> next probe succeeds and closes breaker!
    probe_gate.set()
    await ex.wait_for_active_attempts()
    if ex._governed_config._execution_cleanup_tasks:
        await asyncio.gather(*list(ex._governed_config._execution_cleanup_tasks), return_exceptions=True)

    mode = "ok"
    out_ok = await ex.call_async("mod.cb", {"x": 9}, context=_ctx("p1", "c1", clock))
    assert out_ok == {"y": 9}
    assert guard.get_state("mod.cb", "c1", partition_id="p1") == CircuitBreakerState.CLOSED


@pytest.mark.asyncio
async def test_ex03_intent_audit_failure_does_not_trip_circuit_breaker() -> None:
    class FailingSink:
        async def append(self, rec: AuditRecord) -> None:
            raise RuntimeError("audit down")

    reg = Registry()

    async def ok(inputs: dict[str, Any], ctx: Context[Any]) -> dict[str, Any]:
        return {"y": inputs["x"]}

    reg.register("mod.ok", _FnModule(ok))
    guard = CircuitBreakerGuard(open_threshold=0.5, min_samples=1, window_size=4)
    ex = Executor(
        reg,
        authorizer=_AllowAuthorizer(),
        audit_sink=FailingSink(),
        audit_failure_policy="fail_closed",
        admission_guards=[guard],
    )
    for _ in range(3):
        with pytest.raises(ModuleError) as exc:
            await ex.call_async("mod.ok", {"x": 1}, context=_ctx())
        assert exc.value.code == "AUDIT_RESERVATION_FAILED"
    assert guard.get_state("mod.ok", "c1", partition_id="p1") == CircuitBreakerState.CLOSED


@pytest.mark.asyncio
async def test_ex05_ex06_ex07_outer_retry_driver_invariants() -> None:
    clock = FakeClock(1000)

    def make_fail(
        *,
        code: str = "CIRCUIT_BREAKER_OPEN",
        execution_state: Any = "not_executed",
        commit_state: Any = "not_applicable",
        audit_status: Any = "recorded",
        retryable: bool = True,
    ) -> InvocationOutcome[Any]:
        return InvocationOutcome(
            invocation_id="inv-1",
            attempt_id="att-1",
            trace_id="t1",
            status="failed",
            audit_id="aud-1" if audit_status != "disabled" else None,
            audit_status=audit_status,
            idempotency_key=None,
            execution_state=execution_state,
            executed=False if execution_state == "not_executed" else (True if execution_state == "executed" else None),
            module_outcome="unknown" if execution_state == "not_executed" else "error",
            commit_state=commit_state,
            module_error_code=None if execution_state == "not_executed" else code,
            retryable=retryable,
            error=OutcomeError(code=code, message="err"),
            recovery=OutcomeRecovery(action="retry" if retryable else "stop"),
        )

    # EX-05 / EX-06 matrix checks
    assert should_retry_outcome(make_fail(code="CIRCUIT_BREAKER_OPEN")) is True
    assert should_retry_outcome(make_fail(code="RESOURCE_ACQUISITION_FAILED", audit_status="disabled")) is True
    assert should_retry_outcome(make_fail(execution_state="executed")) is False
    assert should_retry_outcome(make_fail(execution_state="unknown")) is False
    assert should_retry_outcome(make_fail(audit_status="reservation_failed")) is False
    assert should_retry_outcome(make_fail(audit_status="post_commit_failed")) is False
    assert should_retry_outcome(make_fail(code="ACL_DENIED", retryable=True)) is False
    assert should_retry_outcome(make_fail(retryable=False)) is False

    # Retries pre-dispatch failure and succeeds on attempt 2
    attempts = 0
    driver = OuterRetryDriver(
        OuterRetryConfig(max_retries=2, strategy="fixed", base_delay_ms=10),
        clock=clock,
    )

    async def invoke_once(attempt: int) -> InvocationOutcome[Any]:
        nonlocal attempts
        attempts += 1
        if attempt < 2:
            return make_fail(code="CIRCUIT_BREAKER_OPEN")
        return InvocationOutcome(
            invocation_id="inv-1",
            attempt_id=f"att-{attempt}",
            trace_id="t1",
            status="succeeded",
            audit_id="aud-ok",
            audit_status="recorded",
            idempotency_key=None,
            execution_state="executed",
            executed=True,
            module_outcome="ok",
            commit_state="not_applicable",
            module_error_code=None,
            retryable=False,
            output={"ok": True},
        )

    run_task = asyncio.create_task(driver.run(invoke_once))
    for _ in range(2):
        await asyncio.sleep(0)
        clock.advance(15)
        await asyncio.sleep(0)
    res = await run_task
    assert res.status == "succeeded"
    assert attempts == 3

    # EX-07: Single retry owner disables inner retries when external owner owns retry
    attempts = 0
    res_single = await driver.run(invoke_once, external_retry_owner=True)
    assert res_single.status == "failed"
    assert attempts == 1

    # Cancellable backoff sleep aborts cleanly when CancelToken fires
    tok = CancelToken()
    attempts = 0

    async def always_fail(attempt: int) -> InvocationOutcome[Any]:
        nonlocal attempts
        attempts += 1
        return make_fail(code="CIRCUIT_BREAKER_OPEN")

    cancel_task = asyncio.create_task(driver.run(always_fail, cancel_token=tok))
    await asyncio.sleep(0)
    tok.cancel("caller_cancelled")
    cancelled_res = await cancel_task
    assert cancelled_res.status == "failed"
    assert attempts == 1
