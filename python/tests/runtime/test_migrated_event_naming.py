"""Kit-home driver for ``event_naming.json`` registry cases.

Health-threshold naming is owned by Core's pure-memory ``perception`` layer,
which exposes an alert callback rather than the Kit in-memory event bus; those
cases are asserted in Core's perception suite.
"""

from __future__ import annotations

from typing import Any

import pytest

from apcore.registry import Registry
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


def test_health_event_naming_is_owned_by_core_perception() -> None:
    case_ids = {
        "glob_subscription_health",
        "health_threshold_canonical",
    }
    assert case_ids <= set(_CASES)
    pytest.skip("Core perception owns health alert callbacks; Kit does not re-emit them on the in-memory bus")
