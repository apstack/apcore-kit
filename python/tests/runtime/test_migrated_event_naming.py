"""Drive registry and host health events in the shared naming fixture."""

from __future__ import annotations

from typing import Any

import pytest

from apcore.registry import Registry
from apcore_kit.ops.metrics import MetricsCollector
from apcore_kit.ops.platform_notify import PlatformNotifyMiddleware
from apcore_kit.runtime import ApCoreEvent, EventEmitter, attach_event_emitter
from tests._kit_fixtures import load_fixture

_CASES = {case["id"]: case for case in load_fixture("event_naming.json")["test_cases"]}


class _Module:
    description = "probe"
    input_schema = {"type": "object", "properties": {}}
    output_schema = {"type": "object", "properties": {}}

    def execute(self, inputs: dict[str, Any], context: Any = None) -> dict[str, Any]:
        return {}


class _Sub:
    def __init__(self, pattern: str) -> None:
        self.event_pattern = pattern
        self.events: list[ApCoreEvent] = []

    async def on_event(self, event: ApCoreEvent) -> None:
        self.events.append(event)


def _drive(pattern: str, actions: list[dict[str, Any]]) -> list[ApCoreEvent]:
    emitter = EventEmitter()
    sub = _Sub(pattern)
    emitter.subscribe(sub)
    registry = Registry()
    # Seed targets that are only removed: an unregistration of a missing
    # module is a no-op in Core and emits nothing.
    seeded: set[str] = set()
    for action in actions:
        if action["action"] == "registry.register":
            seeded.add(action["target_id"])
    for action in actions:
        if action["action"] == "registry.unregister" and action["target_id"] not in seeded:
            registry.register(action["target_id"], _Module())
    detach = attach_event_emitter(emitter, registry=registry)
    try:
        for action in actions:
            if action["action"] == "registry.register":
                registry.register(action["target_id"], _Module())
            elif action["action"] == "registry.unregister":
                registry.unregister(action["target_id"])
    finally:
        emitter.flush(timeout=5)
        detach()
        emitter.shutdown(timeout=5)
    return sub.events


@pytest.mark.parametrize(
    "case_id",
    ["canonical_module_registered", "canonical_module_unregistered", "legacy_names_are_not_emitted"],
)
def test_canonical_registry_event_names(case_id: str) -> None:
    case = _CASES[case_id]
    events = _drive("apcore.registry.*", [case["trigger"]])
    expected = case["expected"]
    if "canonical_event" in expected:
        canonical = expected["canonical_event"]
        assert any(event.event_type == canonical["event_type"] for event in events)
        assert any(
            event.data.get("module_id") == canonical["data_contains"]["module_id"]
            for event in events
        )
    if "events" in expected:
        for wanted in expected["events"]:
            assert any(event.event_type == wanted["event_type"] for event in events)
    for forbidden in expected.get("forbidden_event_types", []):
        assert all(event.event_type != forbidden for event in events)


@pytest.mark.parametrize("case_id", ["glob_subscription_registry", "glob_does_not_match_other_subsystem"])
def test_registry_glob_subscription(case_id: str) -> None:
    case = _CASES[case_id]
    if "trigger_sequence" in case:
        events = _drive(case["subscription_pattern"], case["trigger_sequence"])
    else:
        emitter = EventEmitter()
        sub = _Sub(case["subscription_pattern"])
        emitter.subscribe(sub)
        emitter.emit(
            ApCoreEvent(
                event_type="apcore.health.error_threshold_exceeded",
                module_id="email.send",
                timestamp="2026-01-01T00:00:00Z",
                severity="warning",
                data={},
            )
        )
        emitter.flush(timeout=5)
        emitter.shutdown(timeout=5)
        events = sub.events
    assert [event.event_type for event in events] == case["expected"]["received_event_types"]


class _RecordingEmitter:
    """Captures every emitted event instead of fanning out to a thread pool."""

    def __init__(self) -> None:
        self.events: list[ApCoreEvent] = []

    def emit(self, event: ApCoreEvent) -> None:
        self.events.append(event)


# ---------------------------------------------------------------------------
# Triggers named by the fixture
# ---------------------------------------------------------------------------


def _unhealthy_middleware(emitter: _RecordingEmitter, module_id: str) -> PlatformNotifyMiddleware:
    """Middleware whose module sits above both thresholds the fixture names.

    Error rate is exactly 15/100 = 0.15 against a 0.10 threshold, so the fixture
    asserts that number verbatim through ``data_contains``.

    The p99 is asserted as ``data_at_least`` instead: every SDK estimates p99
    from histogram BUCKET BOUNDS and the bucket layout is not fixed by the spec,
    so apcore-rust's default buckets (no 6.0 s boundary) report 10000.0 for the
    same 6 s sample. The single 6.0 s bucket used here puts Python's estimate at
    6000.0 ms, above the 5000.0 ms threshold either way; the canonical event
    NAME is what this case exists to pin.
    """
    metrics = MetricsCollector(buckets=[6.0])
    for _ in range(85):
        metrics.record_call(module_id, duration_seconds=6.0)
    for _ in range(15):
        metrics.record_call(module_id, status="error", error_code="E", duration_seconds=6.0)
    return PlatformNotifyMiddleware(
        event_emitter=emitter,  # type: ignore[arg-type]
        metrics_collector=metrics,
        error_rate_threshold=0.10,
        latency_p99_threshold_ms=5000.0,
    )


def _run_trigger(
    emitter: _RecordingEmitter,
    trigger: dict[str, Any],
    middlewares: dict[str, PlatformNotifyMiddleware],
) -> None:
    """Apply one fixture trigger.

    ``middlewares`` is keyed by module id and shared across a trigger sequence:
    PlatformNotifyMiddleware carries per-module alert hysteresis, so recovery
    can only be observed on the same instance that raised the alert.
    """
    action = trigger["action"]
    module_id = trigger["target_id"]
    middleware = middlewares.setdefault(module_id, _unhealthy_middleware(emitter, module_id))
    if action == "platform_notify.error_threshold_crossed":
        middleware.on_error(module_id, {}, RuntimeError("boom"), None)
    elif action == "platform_notify.latency_threshold_crossed":
        middleware.after(module_id, {}, {}, None)
    elif action == "platform_notify.recovered":
        # Recovery fires only for an already-alerted module whose error rate has
        # fallen below half the threshold — swap in a clean metrics view.
        middleware._metrics_collector = MetricsCollector()
        middleware.after(module_id, {}, {}, None)
    else:
        pytest.fail(f"unhandled event_naming trigger action {action!r}")


def _triggers(case: dict[str, Any]) -> list[dict[str, Any]]:
    if "trigger_sequence" in case:
        return list(case["trigger_sequence"])
    return [case["trigger"]]


def _emitted(case: dict[str, Any]) -> list[ApCoreEvent]:
    emitter = _RecordingEmitter()
    middlewares: dict[str, PlatformNotifyMiddleware] = {}
    for trigger in _triggers(case):
        _run_trigger(emitter, trigger, middlewares)
    return emitter.events


def _assert_data_contains(case_id: str, event: ApCoreEvent, expected: dict[str, Any]) -> None:
    for key, value in expected.items():
        if key == "module_id":
            observed = event.data.get("module_id", event.module_id)
        else:
            assert (
                key in event.data
            ), f"[{case_id}] {event.event_type} payload is missing {key!r}; got keys {sorted(event.data)}"
            observed = event.data[key]
        assert observed == value, f"[{case_id}] {event.event_type} payload {key}: got {observed!r}, expected {value!r}"


def _assert_data_at_least(case_id: str, event: ApCoreEvent, expected: dict[str, Any]) -> None:
    """Assert numeric payload fields meet a lower bound rather than an exact value.

    Used for ``p99_latency_ms``: p99 is estimated from histogram bucket bounds
    and the bucket layout is implementation-defined, so an exact match would
    pin apcore-python's bucket choice rather than the spec's requirement.
    """
    for key, floor in expected.items():
        assert (
            key in event.data
        ), f"[{case_id}] {event.event_type} payload is missing {key!r}; got keys {sorted(event.data)}"
        observed = event.data[key]
        assert isinstance(observed, (int, float)) and not isinstance(
            observed, bool
        ), f"[{case_id}] {event.event_type} payload {key}: expected a number, got {observed!r}"
        assert observed >= floor, (
            f"[{case_id}] {event.event_type} payload {key}: got {observed!r}, " f"expected at least {floor!r}"
        )


def _assert_not_emitted(case_id: str, emitted_types: list[str], forbidden: list[str]) -> None:
    """Assert none of *forbidden* was emitted, and that the list is non-empty.

    The empty-list guard is the point: a `forbidden_event_types` entry only
    asserts something when the case's trigger could plausibly emit it, so the
    spec repo moved each name onto the case that can produce it. If a future
    edit drops the list from a case this driver claims to check, that must fail
    here rather than pass vacuously.
    """
    assert forbidden, (
        f"[{case_id}] the fixture no longer lists forbidden_event_types for this case; "
        f"the inverse assertion this driver claims to make would be vacuous"
    )
    leaked = sorted(set(emitted_types) & set(forbidden))
    assert not leaked, (
        f"[{case_id}] these pre-canonical names MUST NOT be emitted but were: {leaked}. " f"Emitted: {emitted_types}"
    )


def _received_types(pattern: str, events: list[ApCoreEvent]) -> list[str]:
    """Event types an in-memory subscriber on *pattern* receives."""
    received: list[str] = []

    class _Capture:
        async def on_event(self, event: ApCoreEvent) -> None:
            received.append(event.event_type)

    subscriber = _Capture()
    subscriber.event_pattern = pattern
    emitter = EventEmitter()
    emitter.subscribe(subscriber)
    try:
        for event in events:
            emitter.emit(event)
        emitter.flush()
    finally:
        emitter.close()
    return received


# ---------------------------------------------------------------------------
# Cases
# ---------------------------------------------------------------------------


def test_health_threshold_canonical() -> None:
    """Threshold events use apcore.health.*, and the retired aliases are gone.

    This is the only fixture case whose trigger can emit
    ``apcore.error.threshold_exceeded`` / ``apcore.latency.threshold_exceeded``,
    so it is where those forbidden names now live. The list is read from the
    fixture rather than hard-coded here, so a spec-side change to the retired
    set reaches this driver on the next run.
    """
    case = _CASES["health_threshold_canonical"]
    events = _emitted(case)
    types = [e.event_type for e in events]

    for expected in case["expected"]["events"]:
        matches = [e for e in events if e.event_type == expected["event_type"]]
        assert matches, (
            f"[{case['id']}] threshold events MUST use the apcore.health.* subsystem; "
            f"expected {expected['event_type']!r}, got {types}"
        )
        _assert_data_contains(case["id"], matches[0], expected["data_contains"])
        _assert_data_at_least(case["id"], matches[0], expected.get("data_at_least", {}))

    _assert_not_emitted(case["id"], types, case["expected"]["forbidden_event_types"])


@pytest.mark.parametrize(
    "case_id",
    ["glob_subscription_health"],
)
def test_glob_subscription(case_id: str) -> None:
    case = _CASES[case_id]
    events = _emitted(case)
    received = _received_types(case["subscription_pattern"], events)
    expected = case["expected"]["received_event_types"]

    if expected:
        assert received == expected, (
            f"[{case_id}] subscription {case['subscription_pattern']!r} received {received}, "
            f"expected {expected} (emitted: {[e.event_type for e in events]})"
        )
    else:
        assert received == [], (
            f"[{case_id}] subscription {case['subscription_pattern']!r} must not match "
            f"another subsystem's events, but received {received}"
        )


def test_emitter_rejects_sync_subscriber() -> None:
    """Guards the delivery model this driver relies on: subscribers are async."""
    with pytest.raises(TypeError):
        EventEmitter().subscribe(type("Sync", (), {"on_event": lambda self, e: None})())
