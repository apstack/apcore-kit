"""Drive the circuit breaker cases in the Kit middleware hardening fixture via CircuitBreakerGuard."""

from __future__ import annotations

from typing import Any

import pytest

from apcore.clock import FakeClock
from apcore.resources import AdmissionView, PermitOutcomeFacts
from apcore_kit.runtime import CircuitBreakerGuard, CircuitBreakerOpenError, CircuitBreakerState
from tests._kit_fixtures import load_fixture

FIXTURE = load_fixture("middleware_hardening.json")
CASES = {case["id"]: case for case in FIXTURE["test_cases"]}


class _CapturingEmitter:
    def __init__(self) -> None:
        self.event_types: list[str] = []

    def emit(self, event: Any) -> None:
        self.event_types.append(event.event_type)


def _view(module_id: str, caller_id: str) -> AdmissionView:
    return AdmissionView(
        partition_id="default",
        module_id=module_id,
        caller_id=caller_id,
        attempt_id="att-test",
        generation=1,
        remaining_ms=None,
    )


def _ok_facts() -> PermitOutcomeFacts:
    return PermitOutcomeFacts(
        dispatched=True,
        execution_state="executed",
        module_outcome="ok",
        commit_state="not_applicable",
        audit_status="recorded",
    )


def _err_facts() -> PermitOutcomeFacts:
    return PermitOutcomeFacts(
        dispatched=True,
        execution_state="executed",
        module_outcome="error",
        commit_state="not_applicable",
        audit_status="recorded",
        error_code="MODULE_EXECUTE_ERROR",
    )


def _breaker_and_view(
    case: dict[str, Any],
    *,
    clock: FakeClock,
    emitter: _CapturingEmitter,
    open_threshold: float = 0.5,
    window_size: int = 10,
) -> tuple[CircuitBreakerGuard, AdmissionView, str, str]:
    breaker = CircuitBreakerGuard(
        open_threshold=case["input"].get("open_threshold", open_threshold),
        window_size=case["input"].get("window_size", window_size),
        recovery_window_ms=case["input"].get("recovery_window_ms", 30_000),
        min_samples=1,
        emitter=emitter,
        clock=clock,
    )
    module_id: str = case["input"]["module_id"]
    caller_id: str = case["input"]["caller_id"]
    return breaker, _view(module_id, caller_id), module_id, caller_id


def _drive_to_open(
    breaker: CircuitBreakerGuard,
    view: AdmissionView,
    *,
    errors: int,
    successes: int = 0,
) -> None:
    for _ in range(successes):
        permit = breaker.acquire(view)
        permit.record_outcome(_ok_facts())
        permit.release_capacity()
    for _ in range(errors):
        try:
            permit = breaker.acquire(view)
        except CircuitBreakerOpenError:
            break
        permit.record_outcome(_err_facts())
        permit.release_capacity()


def test_circuit_breaker_opens_at_threshold() -> None:
    case = CASES["circuit_breaker_opens_at_threshold"]
    emitter = _CapturingEmitter()
    breaker, view, module_id, caller_id = _breaker_and_view(case, clock=FakeClock(0), emitter=emitter)

    _drive_to_open(
        breaker,
        view,
        errors=case["input"]["errors_in_window"],
        successes=case["input"]["successes_in_window"],
    )

    state = breaker.get_state(module_id, caller_id)
    assert state.value == case["expected"]["circuit_state"]
    assert case["expected"]["event_emitted"] in emitter.event_types


def test_circuit_breaker_short_circuits_open() -> None:
    case = CASES["circuit_breaker_short_circuits_open"]
    clock = FakeClock(0)
    breaker, view, module_id, caller_id = _breaker_and_view(case, clock=clock, emitter=_CapturingEmitter())

    _drive_to_open(breaker, view, errors=10)
    assert breaker.get_state(module_id, caller_id) is CircuitBreakerState.OPEN

    clock.advance(case["input"]["ms_since_opened"])
    module_reached = False
    with pytest.raises(CircuitBreakerOpenError) as excinfo:
        breaker.acquire(view)
        module_reached = True

    assert excinfo.value.code == case["expected"]["error_code"]
    assert module_reached is case["expected"]["module_reached"]


def test_circuit_breaker_half_open_probe() -> None:
    case = CASES["circuit_breaker_half_open_probe"]
    clock = FakeClock(0)
    breaker, view, module_id, caller_id = _breaker_and_view(case, clock=clock, emitter=_CapturingEmitter())

    _drive_to_open(breaker, view, errors=10)
    clock.advance(case["input"]["ms_since_opened"])

    assert breaker.get_state(module_id, caller_id).value == case["expected"]["circuit_state"]

    probe_allowed = True
    held_permits = []
    try:
        held_permits.append(breaker.acquire(view))
    except CircuitBreakerOpenError:
        probe_allowed = False
    assert probe_allowed is case["expected"]["probe_call_allowed"]

    max_probes = case["expected"]["max_concurrent_probes"]
    admitted = 1 if probe_allowed else 0
    for _ in range(max_probes + 1 - admitted):
        try:
            held_permits.append(breaker.acquire(view))
        except CircuitBreakerOpenError:
            break
        admitted += 1
    assert admitted == max_probes
    for permit in held_permits:
        permit.release_capacity()


def test_circuit_breaker_closes_on_success() -> None:
    case = CASES["circuit_breaker_closes_on_success"]
    clock = FakeClock(0)
    emitter = _CapturingEmitter()
    breaker, view, module_id, caller_id = _breaker_and_view(
        case, clock=clock, emitter=emitter, open_threshold=0.5, window_size=10
    )

    _drive_to_open(breaker, view, errors=10)
    clock.advance(30_000)
    assert breaker.get_state(module_id, caller_id) is CircuitBreakerState.HALF_OPEN

    assert case["input"]["probe_result"] == "success"
    permit = breaker.acquire(view)
    permit.record_outcome(_ok_facts())
    permit.release_capacity()

    assert breaker.get_state(module_id, caller_id).value == case["expected"]["circuit_state"]
    assert case["expected"]["event_emitted"] in emitter.event_types
