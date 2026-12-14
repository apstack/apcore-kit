"""Tests for OuterRetryDriver and should_retry_outcome (successor to retired RetryMiddleware)."""

from __future__ import annotations

import pytest

import apcore_kit.runtime as kit_runtime
from apcore.cancel import CancelToken, ExecutionCancelledError
from apcore.clock import FakeClock
from apcore.outcome import InvocationOutcome, OutcomeError
from apcore_kit.runtime import OuterRetryConfig, OuterRetryDriver, RetryConfig, should_retry_outcome


def _outcome(
    *,
    status: str = "failed",
    execution_state: str = "not_executed",
    commit_state: str = "not_applicable",
    audit_status: str = "recorded",
    retryable: bool = True,
    error_code: str = "CIRCUIT_BREAKER_OPEN",
) -> InvocationOutcome[dict]:
    return InvocationOutcome(
        invocation_id="inv-1",
        attempt_id="att-1",
        trace_id="0" * 32,
        idempotency_key=None,
        audit_id="aud-1",
        status=status,  # type: ignore[arg-type]
        execution_state=execution_state,  # type: ignore[arg-type]
        executed=False if execution_state == "not_executed" else (True if execution_state == "executed" else None),
        module_outcome="ok" if status == "succeeded" else "error",
        commit_state=commit_state,  # type: ignore[arg-type]
        module_error_code=None if status == "succeeded" else error_code,
        audit_status=audit_status,  # type: ignore[arg-type]
        retryable=retryable,
        output={"ok": True} if status == "succeeded" else None,
        error=None if status == "succeeded" else OutcomeError(code=error_code, message="transient"),
    )


class TestRetryRetirementAndDefaults:
    def test_retired_retry_middleware_is_absent(self) -> None:
        assert not hasattr(kit_runtime, "RetryMiddleware")
        assert not hasattr(kit_runtime, "RETRY_COUNT_BASE")

    def test_default_config_values(self) -> None:
        cfg = OuterRetryConfig()
        assert cfg.max_retries == 3
        assert cfg.strategy == "exponential"
        assert cfg.base_delay_ms == 100
        assert cfg.max_delay_ms == 5000
        assert cfg.jitter is False

        legacy_cfg = RetryConfig()
        assert legacy_cfg.max_retries == 3


class TestShouldRetryOutcome:
    def test_allows_retry_when_all_five_preconditions_hold(self) -> None:
        assert should_retry_outcome(_outcome()) is True

    @pytest.mark.parametrize("execution_state", ["executed", "unknown"])
    def test_refuses_retry_after_dispatch(self, execution_state: str) -> None:
        assert should_retry_outcome(_outcome(execution_state=execution_state)) is False

    def test_refuses_retry_when_non_retryable(self) -> None:
        assert should_retry_outcome(_outcome(retryable=False)) is False

    def test_refuses_retry_on_succeeded(self) -> None:
        assert should_retry_outcome(_outcome(status="succeeded", retryable=False)) is False

    def test_refuses_retry_on_post_commit_audit_failure(self) -> None:
        assert should_retry_outcome(_outcome(audit_status="post_commit_failed")) is False

    def test_refuses_retry_for_disallowed_error_code(self) -> None:
        assert should_retry_outcome(_outcome(error_code="ACL_DENIED")) is False


class TestOuterRetryDriver:
    @pytest.mark.asyncio
    async def test_retries_until_success(self) -> None:
        attempts: list[int] = []

        async def invoke(attempt: int) -> InvocationOutcome[dict]:
            attempts.append(attempt)
            if attempt < 2:
                return _outcome()
            return _outcome(status="succeeded", execution_state="executed", retryable=False)

        driver = OuterRetryDriver(OuterRetryConfig(max_retries=3, base_delay_ms=0), clock=FakeClock(0))
        res = await driver.run(invoke)
        assert res.status == "succeeded"
        assert attempts == [0, 1, 2]

    @pytest.mark.asyncio
    async def test_stops_after_max_retries(self) -> None:
        attempts: list[int] = []

        async def invoke(attempt: int) -> InvocationOutcome[dict]:
            attempts.append(attempt)
            return _outcome()

        driver = OuterRetryDriver(OuterRetryConfig(max_retries=2, base_delay_ms=0), clock=FakeClock(0))
        res = await driver.run(invoke)
        assert res.status == "failed"
        assert attempts == [0, 1, 2]

    @pytest.mark.asyncio
    async def test_external_retry_owner_executes_once(self) -> None:
        attempts: list[int] = []

        async def invoke(attempt: int) -> InvocationOutcome[dict]:
            attempts.append(attempt)
            return _outcome()

        driver = OuterRetryDriver(OuterRetryConfig(max_retries=5, base_delay_ms=0), clock=FakeClock(0))
        await driver.run(invoke, external_retry_owner=True)
        assert attempts == [0]

    @pytest.mark.asyncio
    async def test_cancelled_token_aborts_immediately(self) -> None:
        token = CancelToken()
        token.cancel("caller_cancelled")
        driver = OuterRetryDriver(OuterRetryConfig(max_retries=3, base_delay_ms=0), clock=FakeClock(0))

        async def invoke(attempt: int) -> InvocationOutcome[dict]:
            raise AssertionError("should not invoke when cancelled")

        with pytest.raises(ExecutionCancelledError):
            await driver.run(invoke, cancel_token=token)
