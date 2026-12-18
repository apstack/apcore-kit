"""Run the migrated reload-control cases through Kit's public app."""

import asyncio
import json
from collections.abc import AsyncIterator
from typing import Any

import pytest
from jsonschema import Draft202012Validator

from apcore.approval import InMemoryApprovalHandler
from apcore.audit import InMemoryAuditSink
from apcore.authorizer import AllowAllAuthorizer
from apcore.errors import InvalidInputError, ModuleError, ModuleLoadError, ReloadFailedError
from apcore.module import ModuleAnnotations
from apcore_kit.app import create_app
from apcore_kit.runtime.events import ApCoreEvent
from tests._kit_fixtures import load_fixture, schemas_dir

_RELOAD = "system.control.reload_module"
_TARGET = "lifecycle.counter"
_HOST_CASES = {case["scenario"]: case for case in load_fixture("host_module_lifecycle.json")["test_cases"]}
_SELF_RELOAD_CASES = [
    case
    for case in load_fixture("reload_path_filter.json")["test_cases"]
    if case["id"].startswith("module_lifecycle.control.cannot_reload_self_")
]


class _Counter:
    description = "Counter with transferable state"
    input_schema = {"type": "object", "properties": {"hold": {"type": "boolean"}}}
    output_schema = {"type": "object", "properties": {"count": {"type": "integer"}}}

    def __init__(self, events: list[str]) -> None:
        self.events = events
        self.entered = asyncio.Event()
        self.release = asyncio.Event()
        self.count = 0

    async def execute(self, inputs: dict[str, Any], context: Any) -> dict[str, int]:
        if inputs.get("hold"):
            self.entered.set()
            await self.release.wait()
            self.count += 1
            self.events.append("finish")
        return {"count": self.count}

    def on_suspend(self) -> dict[str, int]:
        self.events.append("suspend")
        return {"count": self.count}

    def on_resume(self, state: dict[str, int]) -> None:
        self.events.append("resume")
        self.count = state["count"]

    def on_unload(self) -> None:
        self.events.append("unload")


def _app(loader, *, approval_handler=None):
    return create_app(
        candidate_loader=loader,
        authorizer=AllowAllAuthorizer(),
        approval_handler=approval_handler or InMemoryApprovalHandler(default_decision="approved"),
        audit_sink=InMemoryAuditSink(),
        enable_events=True,
        enable_sys_modules=True,
        enable_toolkit=False,
    )


@pytest.mark.parametrize(
    "case",
    [_HOST_CASES[op] for op in ("reload", "reload_bulk", "managed_reload_drain")],
    ids=lambda case: case["id"],
)
async def test_control_reload_transfers_drained_state(case: dict[str, Any]) -> None:
    selector = {"path_filter": "lifecycle.*"} if case["scenario"] == "reload_bulk" else {"module_id": _TARGET}
    managed = case["scenario"] == "managed_reload_drain"
    events: list[str] = []
    reload_events: list[ApCoreEvent] = []

    class Subscriber:
        event_pattern = "apcore.module.reloaded"

        async def on_event(self, event: ApCoreEvent) -> None:
            reload_events.append(event)

    old = _Counter(events)
    new = _Counter(events)
    app = _app(lambda *_: new)
    app.event_emitter.subscribe(Subscriber())
    app.registry.register(_TARGET, old)
    original = app.registry.current_generation_handle(_TARGET)
    active = asyncio.create_task(app.call_async(_TARGET, {"hold": True}))
    reload = None
    try:
        await asyncio.wait_for(old.entered.wait(), timeout=2)
        inputs: dict[str, Any] = {**selector, "reason": "conformance"}
        if managed:
            inputs["lifecycle"] = {"drain_timeout_ms": 0, "on_drain_timeout": "continue_waiting"}
        reload = asyncio.create_task(app.call_async(_RELOAD, inputs))
        async with asyncio.timeout(2):
            while app.registry.admissions_open(original):
                await asyncio.sleep(0.001)
        assert not reload.done()
        old.release.set()
        active_output = await active
        result = await asyncio.wait_for(reload, timeout=2)
        if "module_id" in selector:
            assert result["previous_version"] == result["new_version"] == "1.0.0"
        else:
            assert "previous_version" not in result and "new_version" not in result
        actual = {
            "active_output": active_output,
            "reload_succeeded": result["success"],
            "next_output": await app.call_async(_TARGET),
            "events": events,
        }
        app.event_emitter.flush()
        event, = reload_events
        assert event.module_id == _TARGET
        if managed:
            report = result["lifecycle_report"]
            assert report["modules"][0]["drain_timed_out"]
            assert event.data["operation_id"] == report["operation_id"]
            actual["report_status"] = report["status"]
            actual["outcomes"] = [row["outcome"] for row in report["modules"]]
        assert actual == case["expected"]
    finally:
        old.release.set()
        await asyncio.gather(*(task for task in (active, reload) if task is not None), return_exceptions=True)
        app.close()


@pytest.mark.parametrize("case", _SELF_RELOAD_CASES, ids=lambda case: case["id"])
async def test_control_rejects_self_reload_before_modifying_any_target(case: dict[str, Any]) -> None:
    candidates: list[str] = []
    emitted: list[str] = []

    class Subscriber:
        event_pattern = "apcore.module.reloaded"

        async def on_event(self, event) -> None:
            emitted.append(event.event_type)

    def load(module_id: str, _version_slot: str):
        candidates.append(module_id)
        return _Counter([])

    app = _app(load)
    for module_id in case["registered_modules"]:
        if module_id != _RELOAD:
            app.registry.register(module_id, _Counter([]))
    original = {mid: app.registry.current_generation_handle(mid) for mid in case["registered_modules"]}
    app.event_emitter.subscribe(Subscriber())
    try:
        with pytest.raises(ModuleError) as error:
            await app.call_async(_RELOAD, case["input"])
        assert candidates == []
        current = {mid: app.registry.current_generation_handle(mid) for mid in case["registered_modules"]}

        result = await app.call_async(_RELOAD, {"path_filter": "missing.*", "reason": "conformance"})
        assert result["reloaded_modules"] == []
        app.event_emitter.flush()
        assert {
            "error_code": error.value.code,
            "registrations_preserved": current == original,
            "control_usable": result["success"],
            "events": emitted,
        } == case["expected"]
    finally:
        app.close()


@pytest.mark.parametrize(
    "case",
    [_HOST_CASES[op] for op in (
        "managed_reload_no_match", "managed_reload_abort", "managed_reload_hook_failure",
        "managed_reload_replacement_failure",
    )],
    ids=lambda case: case["id"],
)
async def test_control_managed_reload_reports_terminal_status(case: dict[str, Any]) -> None:
    scenario = case["scenario"]
    events: list[str] = []

    class Old(_Counter):
        def on_drain(self, _context) -> None:
            if scenario == "managed_reload_hook_failure":
                raise RuntimeError("private drain diagnostics")

        def on_drain_aborted(self, _context) -> None:
            events.append("recovered")

    class Candidate(_Counter):
        def on_load(self) -> None:
            if scenario == "managed_reload_replacement_failure":
                raise ModuleLoadError(_TARGET, "private candidate diagnostics")

    app = _app(lambda *_: Candidate(events))
    old = Old(events)
    app.registry.register(_TARGET, old)
    original = app.registry.current_generation_handle(_TARGET)
    active = None
    try:
        if scenario == "managed_reload_abort":
            active = asyncio.create_task(app.call_async(_TARGET, {"hold": True}))
            await asyncio.wait_for(old.entered.wait(), timeout=2)
        selection = {"path_filter": "missing.*"} if scenario == "managed_reload_no_match" else {"module_id": _TARGET}
        result = await app.call_async(
            _RELOAD, {**selection, "reason": "conformance", "lifecycle": {"drain_timeout_ms": 0}}
        )
        validator = Draft202012Validator(json.loads((schemas_dir() / "sys-control-reload-module.schema.json").read_text(encoding="utf-8")))
        validator.validate(result)
        report = result["lifecycle_report"]
        if scenario == "managed_reload_no_match":
            actual = {
                "reload_succeeded": result["success"], "report_status": report["status"],
                "outcomes": [row["outcome"] for row in report["modules"]],
                "report_kind": report["kind"], "event_flush": report["event_flush"],
                "operation_id_present": bool(report["operation_id"]),
                "reloaded_modules": result["reloaded_modules"],
            }
        else:
            row, = report["modules"]
            assert row["module_id"] == _TARGET
            assert "private" not in json.dumps(result)
            old.release.set()
            if active is not None:
                await asyncio.wait_for(active, timeout=2)
            actual = {
                "reload_succeeded": result["success"], "report_status": report["status"],
                "outcome": row["outcome"],
                "generation_preserved": app.registry.current_generation_handle(_TARGET) == original,
                "admissions_open": app.registry.admissions_open(original),
                "abort_callback": "recovered" in events,
                "next_output": await app.call_async(_TARGET),
            }
            if scenario == "managed_reload_replacement_failure":
                assert row["error"]["phase"] == "loading"
                actual["compensation"] = row["compensation"]
                actual["primary_error"] = row["error"]["code"]
            else:
                actual["abort_reason"] = row["abort_reason"]
        assert actual == case["expected"]
    finally:
        old.release.set()
        if active is not None:
            await asyncio.gather(active, return_exceptions=True)
        app.close()


async def test_managed_reload_drains_stream_before_transferring_state() -> None:
    events: list[str] = []

    class StreamingCounter(_Counter):
        annotations = ModuleAnnotations(streaming=True)

        def on_drain(self, _context) -> None:
            events.append("drain")
            self.release.set()

        async def stream(self, inputs: dict[str, Any], context: Any) -> AsyncIterator[dict[str, int]]:
            self.entered.set()
            await self.release.wait()
            self.count += 1
            yield {"count": self.count}
            events.append("stream_finished")

    old = StreamingCounter(events)
    app = _app(lambda *_: _Counter(events))
    app.registry.register(_TARGET, old)

    async def collect():
        return [chunk async for chunk in app.executor.stream(_TARGET, {})]

    consumer = asyncio.create_task(collect())
    try:
        await asyncio.wait_for(old.entered.wait(), timeout=2)
        result = await app.call_async(_RELOAD, {"module_id": _TARGET, "lifecycle": {}, "reason": "conformance"})
        report = result["lifecycle_report"]
        assert {
            "reload_succeeded": result["success"], "report_status": report["status"],
            "outcomes": [row["outcome"] for row in report["modules"]],
            "chunks": await asyncio.wait_for(consumer, timeout=2),
            "next_output": await app.call_async(_TARGET), "events": events,
        } == _HOST_CASES["managed_reload_stream"]["expected"]
    finally:
        old.release.set()
        await asyncio.gather(consumer, return_exceptions=True)
        app.close()


async def test_reload_approval_denial_preserves_generation_without_lifecycle_events() -> None:
    observed: list[ApCoreEvent] = []
    lifecycle_calls: list[str] = []

    class Subscriber:
        event_pattern = "apcore.module.reloaded"

        async def on_event(self, event: ApCoreEvent) -> None:
            observed.append(event)

    def load(*_):
        lifecycle_calls.append("load")
        return _Counter(lifecycle_calls)

    app = _app(load, approval_handler=InMemoryApprovalHandler(default_decision="rejected"))
    app.event_emitter.subscribe(Subscriber())
    old = _Counter(lifecycle_calls)
    old.count = 1
    app.registry.register(_TARGET, old)
    original = app.registry.current_generation_handle(_TARGET)
    try:
        with pytest.raises(ModuleError) as failure:
            await app.call_async(_RELOAD, {"module_id": _TARGET, "lifecycle": {}, "reason": "conformance"})
        app.event_emitter.flush()
        assert {
            "control_error": failure.value.code,
            "next_output": await app.call_async(_TARGET),
            "lifecycle_event_count": len(observed), "events": lifecycle_calls,
            "generation_preserved": app.registry.current_generation_handle(_TARGET) == original,
        } == _HOST_CASES["managed_reload_denied"]["expected"]
    finally:
        app.close()


async def test_toggle_control_rejects_self_disable_and_remains_usable() -> None:
    toggle = "system.control.toggle_feature"
    app = _app(lambda *_: _Counter([]))
    events: list[str] = []

    class Subscriber:
        event_pattern = "apcore.*"

        async def on_event(self, event: ApCoreEvent) -> None:
            if event.event_type in {"apcore.module.toggled", "apcore.module.disabled", "apcore.module.enabled"}:
                events.append(event.event_type)

    app.event_emitter.subscribe(Subscriber())
    try:
        registered = app.registry.list()
        with pytest.raises(ModuleError) as failure:
            await app.call_async(toggle, {"module_id": toggle, "enabled": False, "reason": "conformance"})
        preserved = app.registry.list() == registered
        usable = await app.call_async(toggle, {"module_id": toggle, "enabled": True, "reason": "conformance"})
        app.event_emitter.flush()
        assert {
            "control_error": failure.value.code, "registrations_preserved": preserved,
            "control_usable": usable["success"], "events": events,
        } == _HOST_CASES["toggle_self"]["expected"]
    finally:
        app.close()


async def test_managed_bulk_reload_attempts_later_slots_after_a_draining_failure() -> None:
    events: list[str] = []

    class RefusesDrain(_Counter):
        def on_drain(self, _context) -> None:
            raise RuntimeError("drain refused")

        def on_drain_aborted(self, _context) -> None:
            events.append("recovered")

    first = RefusesDrain(events)
    second = _Counter(events)
    replacement = _Counter(events)
    app = _app(lambda *_: replacement)
    app.registry.register("lifecycle.first", first)
    app.registry.register("lifecycle.second", second)
    try:
        result = await app.call_async(_RELOAD, {"path_filter": "lifecycle.*", "lifecycle": {}})
        assert not result["success"]
        assert result["reloaded_modules"] == ["lifecycle.second"]
        assert [row["outcome"] for row in result["lifecycle_report"]["modules"]] == ["retained_ready", "reloaded"]
        assert app.registry.get("lifecycle.first") is first
        assert app.registry.get("lifecycle.second") is replacement
        assert events == ["recovered", "suspend", "resume", "unload"]
    finally:
        app.close()


@pytest.mark.parametrize("recovery_fails", [False, True])
async def test_bulk_reload_preserves_an_earlier_replacement_when_a_later_candidate_fails(
    recovery_fails: bool,
) -> None:
    events: list[str] = []
    first_id, second_id = "lifecycle.first", "lifecycle.second"

    class Original(_Counter):
        def on_load(self) -> None:
            events.append("original load")

        def on_drain_aborted(self, _context) -> None:
            events.append("recover original")
            if recovery_fails:
                raise RuntimeError("original readiness recovery refused")

    class RejectedCandidate(_Counter):
        def on_load(self) -> None:
            assert app.registry.get(second_id) is second
            assert not app.registry.admissions_open(original_generation)
            raise ModuleLoadError(second_id, "candidate refused")

    first, second, replacement = _Counter([]), Original(events), _Counter([])
    app = _app(lambda module_id, _: replacement if module_id == first_id else RejectedCandidate([]))
    app.registry.register(first_id, first)
    app.registry.register(second_id, second)
    original_generation = app.registry.current_generation_handle(second_id)
    try:
        result = await app.call_async(_RELOAD, {"path_filter": "lifecycle.*", "lifecycle": {}})
        assert not result["success"]
        assert result["reloaded_modules"] == [first_id]
        outcomes = {row["module_id"]: row for row in result["lifecycle_report"]["modules"]}
        assert outcomes[first_id]["outcome"] == "reloaded"
        assert outcomes[second_id]["compensation"] == ("failed" if recovery_fails else "restored")
        assert outcomes[second_id]["error"] == {"code": "MODULE_LOAD_ERROR", "phase": "loading"}
        assert app.registry.get(first_id) is replacement
        assert app.registry.get(second_id) is second
        assert app.registry.current_generation_handle(second_id) == original_generation
        assert app.registry.admissions_open(original_generation) is not recovery_fails
        assert events == ["original load", "suspend", "recover original"]
    finally:
        app.close()


async def test_shutdown_during_reload_recovery_never_reopens_admission() -> None:
    recovering = asyncio.Event()
    ready = asyncio.Event()
    events: list[str] = []

    class Original(_Counter):
        async def on_drain_aborted(self, _context) -> None:
            recovering.set()
            await ready.wait()

    original = Original(events)
    app = _app(lambda *_: _Counter(events))
    await app.registry.register_async(_TARGET, original)
    generation = app.registry.current_generation_handle(_TARGET)
    call = asyncio.create_task(app.call_async(_TARGET, {"hold": True}))
    reload = None
    shutdown = None
    try:
        await asyncio.wait_for(original.entered.wait(), timeout=2)
        reload = asyncio.create_task(
            app.call_async(_RELOAD, {"module_id": _TARGET, "lifecycle": {"drain_timeout_ms": 0}})
        )
        await asyncio.wait_for(recovering.wait(), timeout=2)
        shutdown = app.start_shutdown()
        assert shutdown.snapshot().status == "pending"
        ready.set()
        result = await asyncio.wait_for(reload, timeout=2)
        assert result["lifecycle_report"]["modules"][0]["outcome"] == "retained_unavailable"
        assert not app.registry.admissions_open(generation)
        assert events == []
        original.release.set()
        assert await call == {"count": 1}
        assert (await asyncio.wait_for(shutdown.wait(), timeout=2)).status == "completed"
        assert events == ["finish", "unload"]
    finally:
        ready.set()
        original.release.set()
        await asyncio.gather(*(task for task in (call, reload) if task is not None), return_exceptions=True)
        if shutdown is not None:
            await shutdown.wait()
        app.close()


async def test_shutdown_waits_for_declined_candidate_cleanup_without_self_wait() -> None:
    entered = asyncio.Event()
    release = asyncio.Event()
    cleaning = asyncio.Event()
    finish_cleanup = asyncio.Event()
    events: list[str] = []

    class Candidate(_Counter):
        async def on_load(self) -> None:
            entered.set()
            await release.wait()

        async def on_unload(self) -> None:
            with pytest.raises(InvalidInputError, match="cannot wait for its own operation"):
                await asyncio.wait_for(app.shutdown(), timeout=0.25)
            cleaning.set()
            await finish_cleanup.wait()
            events.append("candidate unloaded")

    app = _app(lambda *_: Candidate(events))
    await app.registry.register_async(_TARGET, _Counter(events))
    reloading = asyncio.create_task(app.call_async(_RELOAD, {"module_id": _TARGET, "lifecycle": {}}))
    try:
        await asyncio.wait_for(entered.wait(), timeout=2)
        shutdown = app.start_shutdown()
        release.set()
        await asyncio.wait_for(cleaning.wait(), timeout=2)
        assert shutdown.snapshot().status == "pending"
        assert "unload" not in events
        finish_cleanup.set()
        result = await asyncio.wait_for(reloading, timeout=2)
        assert not result["success"]
        assert result["lifecycle_report"]["modules"][0]["error"] == {
            "code": "MODULE_RELOAD_CONFLICT",
            "phase": "committing",
        }
        assert (await asyncio.wait_for(shutdown.wait(), timeout=2)).status == "completed"
        assert events[-2:] == ["candidate unloaded", "unload"]
    finally:
        release.set()
        finish_cleanup.set()
        await asyncio.gather(reloading, return_exceptions=True)
        await app.shutdown()


@pytest.mark.parametrize("selector", ["module_id", "path_filter"])
@pytest.mark.parametrize("reject_candidate", [False, True])
async def test_reload_runs_async_registration_hooks_on_the_host_loop(
    selector: str, reject_candidate: bool,
) -> None:
    events: list[str] = []
    host_loop = asyncio.get_running_loop()

    class Original(_Counter):
        async def on_load(self) -> None:
            assert asyncio.get_running_loop() is host_loop
            events.append("original load")

        async def on_unload(self) -> None:
            assert asyncio.get_running_loop() is host_loop
            events.append("original unload")

    class Candidate(_Counter):
        async def on_load(self) -> None:
            assert asyncio.get_running_loop() is host_loop
            assert app.registry.get(_TARGET) is original
            events.append("candidate load")
            if reject_candidate:
                raise RuntimeError("candidate rejected")

        async def on_unload(self) -> None:
            assert asyncio.get_running_loop() is host_loop
            events.append("candidate unload")

    original, candidate = Original(events), Candidate(events)
    app = _app(lambda *_: candidate)
    await app.registry.register_async(_TARGET, original)
    try:
        inputs = {selector: _TARGET, "reason": "verify async registration hooks"}
        if reject_candidate:
            with pytest.raises(ReloadFailedError):
                await app.call_async(_RELOAD, inputs)
            assert app.registry.get(_TARGET) is original
            assert events == ["original load", "suspend", "candidate load", "candidate unload"]
        else:
            result = await app.call_async(_RELOAD, inputs)
            assert result["success"]
            assert "lifecycle_report" not in result
            assert app.registry.get(_TARGET) is candidate
            assert events == ["original load", "suspend", "candidate load", "resume", "original unload"]
    finally:
        app.close()
