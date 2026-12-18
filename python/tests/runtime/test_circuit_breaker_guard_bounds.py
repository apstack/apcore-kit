"""CircuitBreakerGuard eviction bounds and emission-error logging."""

from __future__ import annotations

import logging
from typing import Any

import pytest
from apcore.clock import FakeClock
from apcore.resources import AdmissionView, PermitOutcomeFacts

from apcore_kit.runtime import ApCoreEvent, CircuitBreakerGuard
from apcore_kit.runtime.errors import CircuitBreakerOpenError


def _view(module_id: str, caller_id: str = "c1", partition_id: str = "p1") -> AdmissionView:
    return AdmissionView(
        partition_id=partition_id,
        module_id=module_id,
        caller_id=caller_id,
        attempt_id="att-1",
        generation=1,
        remaining_ms=1000,
    )


def test_buckets_are_bounded_by_evicting_closed_records() -> None:
    guard = CircuitBreakerGuard(max_buckets=4, min_samples=1, window_size=1)
    for index in range(40):
        view = _view(f"m.{index}", caller_id=f"caller-{index}")
        guard.acquire(view).release_capacity()
    assert len(guard._buckets) <= 4


def test_get_state_and_reset_do_not_create_buckets() -> None:
    guard = CircuitBreakerGuard(max_buckets=4)
    for index in range(50):
        assert guard.get_state("missing.module", f"caller-{index}").value == "CLOSED"
        guard.reset("missing.module", f"caller-{index}")
    assert guard._buckets == {}


def test_closed_buckets_expire_after_idle_ttl() -> None:
    clock = FakeClock(0)
    guard = CircuitBreakerGuard(max_buckets=100, bucket_idle_ttl_ms=1000, clock=clock)
    guard.acquire(_view("old.module", caller_id="c1")).release_capacity()
    assert len(guard._buckets) == 1
    clock.advance(1500)
    guard.acquire(_view("new.module", caller_id="c2"))
    keys = list(guard._buckets)
    assert ("p1", "old.module", "c1") not in keys
    assert ("p1", "new.module", "c2") in keys


def test_circuit_event_emission_failure_is_logged(caplog: Any) -> None:
    class _BrokenEmitter:
        def emit(self, event: ApCoreEvent) -> None:
            raise RuntimeError("emitter down")

    guard = CircuitBreakerGuard(
        open_threshold=0.0,
        min_samples=1,
        window_size=1,
        emitter=_BrokenEmitter(),
    )
    permit = guard.acquire(_view("mod.fail"))
    facts = PermitOutcomeFacts(
        dispatched=True,
        execution_state="executed",
        module_outcome="error",
        commit_state="not_applicable",
        audit_status="recorded",
        error_code="MODULE_EXECUTE_ERROR",
    )
    with caplog.at_level(logging.WARNING, logger="apcore_kit.runtime.resilience"):
        permit.record_outcome(facts)
        permit.release_capacity()
    assert any("Circuit event emission failed" in record.message for record in caplog.records)
    assert guard.get_state("mod.fail", "c1", partition_id="p1").value == "OPEN"


def test_bucket_saturation_preserves_active_permit_and_open_state() -> None:
    clock = FakeClock(0)
    guard = CircuitBreakerGuard(max_buckets=1, min_samples=1, window_size=1, recovery_window_ms=100, clock=clock)
    primary = _view("module.echo")
    sibling = _view("module.elsewhere")
    permit = guard.acquire(primary)
    assert guard.get_state(sibling.module_id, sibling.caller_id, partition_id="p1").value == "CLOSED"
    with pytest.raises(CircuitBreakerOpenError):
        guard.acquire(sibling)

    permit.record_outcome(PermitOutcomeFacts(
        dispatched=True, execution_state="executed", module_outcome="error",
        commit_state="not_applicable", audit_status="recorded", error_code="MODULE_EXECUTE_ERROR",
    ))
    permit.release_capacity()
    assert guard.get_state(primary.module_id, primary.caller_id, partition_id="p1").value == "OPEN"
    with pytest.raises(CircuitBreakerOpenError):
        guard.acquire(sibling)

    clock.advance(100)
    probe = guard.acquire(primary)
    with pytest.raises(CircuitBreakerOpenError):
        guard.acquire(primary)
    probe.record_outcome(PermitOutcomeFacts(
        dispatched=True, execution_state="executed", module_outcome="ok",
        commit_state="not_applicable", audit_status="recorded", error_code=None,
    ))
    with pytest.raises(CircuitBreakerOpenError):
        guard.acquire(sibling)
    probe.release_capacity()
    guard.acquire(sibling).release_capacity()
