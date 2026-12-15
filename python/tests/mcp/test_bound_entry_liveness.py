"""MCP keeps BoundEntry liveness enforced after startup."""

from __future__ import annotations

from typing import Any

import pytest
from apcore.audit import InMemoryAuditSink
from apcore.entry import EntrySpec
from apcore.errors import ModuleError
from apcore.module import ModuleAnnotations

from apcore_kit._internal.surface_executor import BoundEntryExecutor
from apcore_kit.app import APCoreApp
from apcore_kit.mcp import APCoreMCP


class _Echo:
    description = "Echo"
    input_schema = {"type": "object", "properties": {"message": {"type": "string"}}}
    output_schema = {"type": "object", "properties": {"echo": {"type": "string"}}}
    annotations = ModuleAnnotations(readonly=True, open_world=False)

    def __init__(self) -> None:
        self.calls = 0

    async def execute(self, inputs: dict[str, Any], ctx: Any) -> dict[str, Any]:
        self.calls += 1
        return {"echo": inputs["message"]}


@pytest.mark.asyncio
async def test_mcp_bound_entry_blocks_new_calls_after_close() -> None:
    app = APCoreApp.local()
    module = _Echo()
    app.registry.register("demo.echo", module)
    entry = app.bind(
        EntrySpec(
            entry_id="mcp-bound",
            mode="public",
            remote=True,
            audit="best_effort",
            sink_present=True,
            public_catalogue_state="exact_public_readonly",
            public_open_world=False,
            allowed_targets=("demo.echo",),
        ),
        audit_sink=InMemoryAuditSink(),
    )
    mcp = APCoreMCP(entry)
    assert isinstance(mcp.executor, BoundEntryExecutor)
    assert await mcp.executor.call_async("demo.echo", {"message": "hi"}) == {"echo": "hi"}
    assert module.calls == 1

    await entry.close()
    with pytest.raises(ModuleError) as exc:
        await mcp.executor.call_async("demo.echo", {"message": "again"})
    assert exc.value.code == "EXECUTION_CANCELLED"
    assert module.calls == 1
    app.close()


@pytest.mark.asyncio
async def test_bound_adapter_preserves_manual_entry_scope() -> None:
    from apcore import Executor, Registry
    from apcore.entry import BoundEntry, compile_entry_scope

    registry = Registry()
    allowed, outside = _Echo(), _Echo()
    registry.register("demo.allowed", allowed)
    registry.register("demo.outside", outside)
    executor = Executor(registry, local_zero_config=True, audit_disabled=True)
    entry = BoundEntry(
        registry=registry,
        executor=executor,
        scope=compile_entry_scope(EntrySpec(allowed_targets=("demo.allowed",))),
    )
    surface = BoundEntryExecutor(entry)
    assert await surface.call_async("demo.allowed", {"message": "ok"}) == {"echo": "ok"}
    with pytest.raises(ModuleError, match="ACL_DENIED"):
        await surface.call_async("demo.outside", {"message": "denied"})
    outcome = await surface.invoke("demo.outside", {"message": "denied"}, invocation_id="explicit-id")
    assert outcome.invocation_id == "explicit-id"
    assert outcome.error is not None and outcome.error.code == "ACL_DENIED"
    assert not surface.validate("demo.outside", {"message": "denied"}).valid
    assert not (await surface.validate_async("demo.outside", {"message": "denied"})).valid
    with pytest.raises(ModuleError, match="ACL_DENIED"):
        async for _ in surface.stream("demo.outside", {"message": "denied"}):
            pytest.fail("scope-denied stream produced output")
    with pytest.raises(ValueError, match="remote-governance-ready"):
        async with APCoreMCP(entry).async_serve():
            pytest.fail("a manually scoped local entry was mounted remotely")
    assert outside.calls == 0
