"""Regression tests for App assembly, audit declaration, task-manager shutdown, and BoundEntry liveness."""

from __future__ import annotations

import asyncio
from typing import Any

import pytest
from apcore import InjectKey
from apcore.audit import InMemoryAuditSink
from apcore.entry import EntrySpec
from apcore.errors import ModuleError
from apcore.module import ModuleAnnotations
from apcore.resources import CommitResult, RollbackResult

from apcore_kit.app import APCoreApp, create_app


class _Echo:
    input_schema = {"type": "object", "properties": {"name": {"type": "string"}}}
    output_schema = {"type": "object", "properties": {"msg": {"type": "string"}}}
    annotations = ModuleAnnotations(readonly=True, open_world=False)

    async def execute(self, inputs: dict[str, Any], ctx: Any) -> dict[str, Any]:
        return {"msg": f"hi {inputs.get('name', '')}"}


def _make_factories(events: list[str]) -> tuple[Any, Any]:
    class CfgFactory:
        inject_key = InjectKey("cfg", str)
        depends_on = ()

        async def open(self, scope: Any, resources: Any) -> Any:
            events.append("open:cfg")

            class Lease:
                value = "cfg"

                async def close(self, reason: str) -> None:
                    events.append(f"close:cfg:{reason}")

            return Lease()

    class DbFactory:
        inject_key = InjectKey("db", str)
        depends_on = (InjectKey("cfg", str),)

        async def open(self, scope: Any, resources: Any) -> Any:
            events.append("open:db")

            class Lease:
                value = "db"

                async def close(self, reason: str) -> None:
                    events.append(f"close:db:{reason}")

            return Lease()

    return DbFactory(), CfgFactory()


@pytest.mark.asyncio
async def test_create_app_orders_constructor_resource_factories() -> None:
    events: list[str] = []
    db_factory, cfg_factory = _make_factories(events)
    app = APCoreApp.local(resource_factories=[db_factory, cfg_factory])
    app.registry.register("demo.greet", _Echo())
    try:
        outcome = await app.invoke("demo.greet", {"name": "x"})
        assert outcome.status == "succeeded"
        assert events.index("open:cfg") < events.index("open:db")
    finally:
        app.close()


@pytest.mark.asyncio
async def test_create_app_rejects_cyclic_and_duplicate_constructor_factories() -> None:
    events: list[str] = []
    db_factory, cfg_factory = _make_factories(events)

    class CycleFactory:
        inject_key = InjectKey("a", str)
        depends_on = ()

        async def open(self, scope: Any, resources: Any) -> Any:
            return None

    cyc1 = CycleFactory()
    cyc2 = CycleFactory()
    cyc1.inject_key = InjectKey("a", str)
    cyc1.depends_on = (InjectKey("b", str),)
    cyc2.inject_key = InjectKey("b", str)
    cyc2.depends_on = (InjectKey("a", str),)
    with pytest.raises(ModuleError) as exc:
        APCoreApp.local(resource_factories=[cyc1, cyc2])
    assert exc.value.code == "CONFIG_INVALID"

    with pytest.raises(ModuleError) as exc_dup:
        APCoreApp.local(resource_factories=[cfg_factory, cfg_factory])
    assert exc_dup.value.code == "CONFIG_INVALID"


@pytest.mark.asyncio
async def test_create_app_rejects_missing_constructor_resource_dependency() -> None:
    events: list[str] = []
    db_factory, _ = _make_factories(events)
    with pytest.raises(ModuleError) as exc:
        APCoreApp.local(resource_factories=[db_factory])
    assert exc.value.code == "CONFIG_INVALID"


@pytest.mark.asyncio
async def test_required_audit_cannot_be_downgraded_by_fail_open_policy() -> None:
    called = 0

    class _CountMod:
        input_schema = {"type": "object"}
        output_schema = {"type": "object"}

        async def execute(self, inputs: dict[str, Any], ctx: Any) -> dict[str, Any]:
            nonlocal called
            called += 1
            return {"ok": True}

    refusing_sink = InMemoryAuditSink(acknowledge=False)
    app = create_app(
        audit="required",
        audit_sink=refusing_sink,
        audit_failure_policy="fail_open",
        enable_config=False,
        enable_ops=False,
        enable_toolkit=False,
        enable_runtime=False,
    )
    app.registry.register("demo.count", _CountMod())
    try:
        with pytest.raises(ModuleError) as exc:
            await app.call_async("demo.count", {})
        assert exc.value.code == "AUDIT_RESERVATION_FAILED"
        assert called == 0
    finally:
        app.close()


@pytest.mark.asyncio
async def test_required_audit_status_is_reported_not_failed_open() -> None:
    class _CountMod:
        input_schema = {"type": "object"}
        output_schema = {"type": "object"}

        async def execute(self, inputs: dict[str, Any], ctx: Any) -> dict[str, Any]:
            raise AssertionError("must not execute")

    app = create_app(
        audit="required",
        audit_sink=InMemoryAuditSink(acknowledge=False),
        audit_failure_policy="fail_open",
        enable_config=False,
        enable_ops=False,
        enable_toolkit=False,
        enable_runtime=False,
    )
    app.registry.register("demo.count", _CountMod())
    try:
        outcome = await app.invoke("demo.count", {})
        assert outcome.status == "failed"
        assert outcome.executed is False
        assert outcome.audit_status != "dropped_fail_open"
    finally:
        app.close()


@pytest.mark.asyncio
async def test_app_bind_inherits_registered_extensions() -> None:
    events: list[str] = []
    observed: list[dict[str, Any]] = []
    db_factory, cfg_factory = _make_factories(events)

    class Guard:
        def acquire(self, view: Any) -> Any:
            events.append("guard")

            class Permit:
                def record_outcome(self, facts: Any) -> None:
                    events.append("permit_outcome")

                def release_capacity(self) -> None:
                    events.append("permit_release")

            return Permit()

    class Uow:
        inject_key = InjectKey("tx", str)
        depends_on = (InjectKey("cfg", str),)

        async def begin(self, scope: Any, resources: Any) -> Any:
            events.append("uow_begin")

            class Tx:
                value = "tx"

                async def commit(self) -> CommitResult:
                    events.append("uow_commit")
                    return CommitResult(state="committed")

                async def rollback(self) -> RollbackResult:
                    events.append("uow_rollback")
                    return RollbackResult(state="rolled_back")

            return Tx()

    class Obs:
        def observe(self, snap: dict[str, Any]) -> None:
            observed.append(snap)
            events.append("observer")

    app = APCoreApp.local()
    app.registry.register("demo.greet", _Echo())
    app.use(Guard()).use(db_factory).use(cfg_factory).use(Uow()).use(Obs())
    app.use(lambda _module_id, inputs, _ctx: {**inputs, "name": inputs["name"].upper()})

    bound = app.bind(EntrySpec(entry_id="local-view", mode="local", audit="disabled"))
    try:
        outcome = await bound.invoke("demo.greet", {"name": "x"})
        assert outcome.status == "succeeded"
        assert outcome.output == {"msg": "hi X"}
        assert events[0] == "guard"
        assert "open:cfg" in events and "open:db" in events
        assert "uow_commit" in events
        assert "observer" in events and observed
    finally:
        app.close()


@pytest.mark.asyncio
async def test_public_executor_shares_assembly_and_freezes_on_direct_call() -> None:
    observed: list[dict[str, Any]] = []
    app = APCoreApp.local()
    executor = app.executor

    class Observer:
        def observe(self, outcome: dict[str, Any]) -> None:
            observed.append(outcome)

    try:
        app.registry.register("demo.greet", _Echo())
        app.use(Observer())
        assert app.executor is executor
        await executor.call_async("demo.greet", {"name": "fixture"})
        assert len(observed) == 1
        with pytest.raises(ModuleError, match="after execution or binding has started"):
            app.use(Observer())
        assert app.executor is executor
    finally:
        app.close()


@pytest.mark.asyncio
async def test_app_shutdown_drains_task_manager_and_stops_reaper() -> None:
    from apcore_kit.runtime import TaskStatus

    started = asyncio.Event()

    class _SlowMod:
        input_schema = {"type": "object"}
        output_schema = {"type": "object"}

        async def execute(self, inputs: dict[str, Any], ctx: Any) -> dict[str, Any]:
            started.set()
            token = ctx.cancel_token
            while token is None or not token.is_cancelled:
                await asyncio.sleep(0.01)
            token.check()
            return {}

    app = create_app(enable_task_manager=True, enable_ops=False, enable_toolkit=False)
    app.registry.register("demo.slow", _SlowMod())
    assert app.task_manager is not None
    handle = app.task_manager.start_reaper(ttl_seconds=3600, sweep_interval_ms=60_000)
    task_id = await app.task_manager.submit("demo.slow", {})
    await asyncio.wait_for(started.wait(), timeout=2)
    try:
        report = await app.shutdown()
        assert report.status == "completed"
        info = await app.task_manager.get_status_async(task_id)
        assert info is not None
        assert info.status == TaskStatus.CANCELLED
        assert not handle.is_running()
    finally:
        app.close()


@pytest.mark.asyncio
async def test_app_close_stops_task_manager_reaper() -> None:
    app = create_app(enable_task_manager=True, enable_ops=False, enable_toolkit=False)
    assert app.task_manager is not None
    handle = app.task_manager.start_reaper(ttl_seconds=3600, sweep_interval_ms=60_000)
    assert handle.is_running()
    app.close()
    assert not handle.is_running()
