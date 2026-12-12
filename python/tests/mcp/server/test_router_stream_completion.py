"""Real Executor acceptance for the MCP stream result boundary."""

from __future__ import annotations

import asyncio
import json
from collections.abc import AsyncIterator, Awaitable, Callable
from contextlib import closing
from typing import Any

import anyio
import pytest
from apcore import REDACTED_VALUE, APCore, Context, Executor, ExecutorSettings, ModuleAnnotations, ModuleExecuteError, Registry
from apcore.audit import AuditAck, AuditFailurePolicy, AuditPhase, AuditRecord, InMemoryAuditSink
from apcore.authorizer import AllowAllAuthorizer
from apcore.client import APCoreOptions
from apcore.builtin_steps import BuiltinOutputValidation
from apcore.middleware import Middleware
from mcp import ClientSession
from mcp.types import CallToolResult
from pydantic import BaseModel

from apcore_kit.config import Config, compile_executor_settings
from apcore_kit.mcp import APCoreMCP
from apcore_kit.mcp.helpers import report_progress
from apcore_kit.mcp.server.async_task_bridge import AsyncTaskBridge
from apcore_kit.mcp.server.factory import MCPServerFactory
from apcore_kit.mcp.server.router import ExecutionRouter
from apcore_kit.mcp.server.transport import TransportManager

_HAS_COMPLETION = callable(getattr(Executor, "stream_with_completion", None))


class _Inputs(BaseModel):
    pass


class _Output(BaseModel):
    value: int
    nested: dict[str, Any]
    parts: list[int]
    secret: str


class _StreamingTool:
    annotations = ModuleAnnotations(streaming=True)
    description = "Return two partial objects"
    input_schema = _Inputs
    output_schema = _Output

    def __init__(self, *, invalid: bool = False) -> None:
        self.invalid = invalid
        self.stream_calls = 0
        self.execute_calls = 0

    async def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
        self.execute_calls += 1
        return {"value": 100, "nested": {}, "parts": [], "secret": "hidden"}

    async def stream(self, inputs: dict[str, Any], context: Context) -> AsyncIterator[dict[str, Any]]:
        self.stream_calls += 1
        yield {"nested": {"level": {"left": True}}, "parts": [1], "secret": "hidden"}
        yield {"nested": {"level": {"right": True}}, "parts": [2], "value": "invalid" if self.invalid else 2}


def _setup(
    tool: _StreamingTool, executor_type: type[Executor] = Executor
) -> tuple[Registry, Executor, ExecutionRouter]:
    registry = Registry()
    registry.register("test.stream", tool)
    settings = compile_executor_settings(Config({"stream": {"max_merge_depth": 1}}))
    executor = executor_type(registry, settings=settings)
    router = ExecutionRouter(
        executor, output_schema_map={"test.stream": {"properties": {"secret": {"x-sensitive": True}}}}
    )
    return registry, executor, router


async def _call_wire_tool(
    registry: Registry,
    router: ExecutionRouter,
    module_id: str,
    progress_callback: Callable[[float, float | None, str | None], Awaitable[None]] | None,
    *,
    meta: dict[str, Any] | None = None,
) -> CallToolResult:
    factory = MCPServerFactory()
    server = factory.create_server()
    factory.register_handlers(server, factory.build_tools(registry), router)
    init = factory.build_init_options(server, "test", "1")
    send_client, read_server = anyio.create_memory_object_stream(10)
    send_server, read_client = anyio.create_memory_object_stream(10)

    with anyio.fail_after(5):
        async with anyio.create_task_group() as group:
            group.start_soon(TransportManager()._run_scoped, server, read_server, send_server, init, "test")
            async with ClientSession(read_client, send_client) as session:
                await session.initialize()
                kwargs = {"meta": meta} if meta is not None else {}
                result = await session.call_tool(module_id, {}, progress_callback=progress_callback, **kwargs)
            group.cancel_scope.cancel()
    return result


@pytest.mark.parametrize("streaming", [False, True])
@pytest.mark.parametrize(
    ("policy", "dropped_phase", "status", "executed", "outcome", "error_code"),
    [
        ("fail_closed", "intent", "reservation_failed", False, "unknown", "AUDIT_RESERVATION_FAILED"),
        ("fail_closed", "outcome", "post_commit_failed", True, "ok", "AUDIT_POST_COMMIT_FAILED"),
        ("fail_open", "intent", "dropped_fail_open", True, "ok", None),
        ("fail_open", "outcome", "dropped_fail_open", True, "ok", None),
    ],
)
async def test_wire_governed_audit_recovery(
    streaming: bool,
    policy: AuditFailurePolicy,
    dropped_phase: AuditPhase,
    status: str,
    executed: bool,
    outcome: str,
    error_code: str | None,
) -> None:
    class SelectiveSink(InMemoryAuditSink):
        async def record(self, entry: AuditRecord) -> AuditAck:
            await super().record(entry)
            return AuditAck(entry.phase != dropped_phase, entry.audit_id)

    class UnaryTool:
        input_schema = _Inputs
        output_schema = _Output
        description = "Return one complete object"
        execute_calls = 0
        stream_calls = 0

        async def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
            self.execute_calls += 1
            return {"value": 100, "nested": {}, "parts": [], "secret": "hidden"}

    tool = _StreamingTool() if streaming else UnaryTool()
    registry, sink = Registry(), SelectiveSink()
    registry.register("test.audit", tool)
    executor = Executor(
        registry, governed=True, authorizer=AllowAllAuthorizer(), audit_sink=sink, audit_failure_policy=policy
    )
    result = await _call_wire_tool(
        registry, ExecutionRouter(executor), "test.audit", None, meta={"apcore": {"idempotency_key": "audit-key"}}
    )
    assert result.is_error is (error_code is not None)
    key = "recovery" if error_code else "audit_diagnostic"
    assert result.meta is not None
    recovery = result.meta["apcore"][key]
    record = next(entry for entry in sink.records if entry.phase == dropped_phase)
    assert recovery == {
        **({"error_code": error_code} if error_code else {}),
        "audit_id": record.audit_id,
        "attempt_id": record.attempt_id,
        "trace_id": record.trace_id,
        "idempotency_key": "audit-key",
        "execution_state": "executed" if executed else "not_executed",
        "executed": executed,
        "audit_status": status,
        "module_outcome": outcome,
        "module_error_code": None,
        "retryable": False,
    }
    assert tool.stream_calls == int(executed and streaming)
    assert tool.execute_calls == int(executed and not streaming)
    if error_code is None:
        assert json.loads(result.content[0].text)["value"] == (2 if streaming else 100)


@pytest.mark.parametrize("first_chunk", [False, True])
@pytest.mark.parametrize("acknowledge", [False, True])
async def test_wire_stream_business_error_cannot_forge_audit_recovery(
    first_chunk: bool, acknowledge: bool
) -> None:
    class FailingTool(_StreamingTool):
        async def stream(self, inputs: dict[str, Any], context: Context) -> AsyncIterator[dict[str, Any]]:
            context.data["_apcore.audit_diagnostics"] = {"forged": {"audit_id": "forged"}}
            if first_chunk:
                yield {"value": 1}
            raise ModuleExecuteError(
                module_id="test.audit", message="Business error", retryable=True,
                details={"execution_state": "not_executed", "audit_id": "forged"},
            )

    registry = Registry()
    registry.register("test.audit", FailingTool())
    sink = InMemoryAuditSink(acknowledge=acknowledge)
    executor = Executor(
        registry, governed=True, authorizer=AllowAllAuthorizer(), audit_sink=sink, audit_failure_policy="fail_open"
    )
    result = await _call_wire_tool(registry, ExecutionRouter(executor), "test.audit", None)

    assert result.is_error
    if acknowledge:
        assert result.meta is None
    else:
        assert result.meta is not None
        recovery = result.meta["apcore"]["recovery"]
        assert recovery["audit_id"] == sink.records[-1].audit_id
        assert recovery["execution_state"] == "executed"
        assert recovery["module_outcome"] == "error"
        assert recovery["error_code"] == recovery["module_error_code"] == "MODULE_EXECUTE_ERROR"
        assert recovery["retryable"] is False


@pytest.mark.parametrize("terminal_status", ["completed", "failed", "cancelled"])
async def test_wire_background_task_retains_audit_diagnostic(terminal_status: str) -> None:
    entered = asyncio.Event()
    stopped = asyncio.Event()

    class BackgroundTool(_StreamingTool):
        async def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
            if terminal_status == "cancelled":
                entered.set()
                try:
                    await asyncio.Future()
                finally:
                    stopped.set()
            return await super().execute(inputs, context)

    closed = terminal_status == "failed"
    registry = Registry()
    registry.register("test.background", BackgroundTool(), metadata={"async": True})
    sink = InMemoryAuditSink(acknowledge=False)
    executor = Executor(
        registry,
        governed=True,
        authorizer=AllowAllAuthorizer(),
        audit_sink=sink,
        audit_failure_policy="fail_closed" if closed else "fail_open",
        settings=ExecutorSettings(default_timeout_ms=60_000),
    )
    bridge = AsyncTaskBridge.with_limits(executor)
    factory = MCPServerFactory()
    server = factory.create_server()
    factory.register_handlers(
        server, factory.build_tools(registry), ExecutionRouter(executor),
        async_bridge=bridge, descriptor_lookup=registry.get_definition,
    )
    init = factory.build_init_options(server, "test", "1")
    send_client, read_server = anyio.create_memory_object_stream(10)
    send_server, read_client = anyio.create_memory_object_stream(10)
    try:
        with anyio.fail_after(5):
            async with anyio.create_task_group() as group:
                group.start_soon(TransportManager()._run_scoped, server, read_server, send_server, init, "test")
                async with ClientSession(read_client, send_client) as session:
                    await session.initialize()
                    submitted = await session.call_tool(
                        "test.background", {}, meta={"apcore": {"idempotency_key": "background-key"}}
                    )
                    assert not submitted.is_error
                    args = {"task_id": json.loads(submitted.content[0].text)["task_id"]}
                    if terminal_status == "cancelled":
                        await entered.wait()
                        cancelled = await session.call_tool("__apcore_task_cancel", args)
                        assert json.loads(cancelled.content[0].text)["cancelled"] is True
                    while True:
                        polled = await session.call_tool("__apcore_task_status", args)
                        payload = json.loads(polled.content[0].text)
                        if payload["status"] in ("failed", "completed", "cancelled"):
                            break
                        await anyio.sleep(0.005)
                group.cancel_scope.cancel()
    finally:
        await bridge.shutdown()
    assert payload["status"] == terminal_status
    assert not polled.is_error
    assert polled.meta is not None
    diagnostic = polled.meta["apcore"]["audit_diagnostic" if terminal_status == "completed" else "recovery"]
    assert diagnostic["idempotency_key"] == "background-key"
    assert diagnostic["attempt_id"] == sink.records[-1].attempt_id
    assert diagnostic["retryable"] is False
    if closed:
        assert diagnostic["error_code"] == "AUDIT_RESERVATION_FAILED"
        assert diagnostic["executed"] is False
    elif terminal_status == "cancelled":
        assert stopped.is_set()
        assert diagnostic["error_code"] == "EXECUTION_CANCELLED"
        assert diagnostic["module_outcome"] == "cancelled"
        assert diagnostic["execution_state"] == "unknown"
        assert diagnostic["executed"] is None
    else:
        assert diagnostic["executed"] is True
        assert payload["result"]["value"] == 100


@pytest.mark.parametrize("send_progress", [False, True])
async def test_progress_keeps_unary_output_after_middleware(send_progress: bool) -> None:
    class UnaryTool:
        input_schema = _Inputs
        output_schema = {"type": "object", "properties": {"value": {"type": "integer"}}}
        description = "Return an ordinary result and report explicit progress"

        def __init__(self) -> None:
            self.calls = 0

        async def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, int]:
            self.calls += 1
            await report_progress(context, 1, 2, "halfway")
            return {"value": 1}

    class ChangeOutput(Middleware):
        def after(self, module_id: str, inputs: dict[str, Any], output: dict[str, Any], context: Context) -> None:
            output["value"] = 2

    tool = UnaryTool()
    registry = Registry()
    registry.register("test.unary", tool)
    executor = Executor(registry)
    executor.use(ChangeOutput())
    router = ExecutionRouter(executor)
    notices: list[tuple[float, float | None, str | None]] = []

    async def progress(count: float, total: float | None, text: str | None) -> None:
        notices.append((count, total, text))

    result = await _call_wire_tool(registry, router, "test.unary", progress if send_progress else None)
    assert not result.is_error
    assert json.loads(result.content[0].text) == {"value": 2}
    assert notices == ([(1, 2, "halfway")] if send_progress else [])
    assert tool.calls == 1


@pytest.mark.parametrize(("send_progress", "annotated"), [(True, True), (False, True), (False, False)])
@pytest.mark.skipif(not _HAS_COMPLETION, reason="run with the A2 wheel for the completion path")
async def test_real_mcp_final_result_uses_core_snapshot(send_progress: bool, annotated: bool) -> None:
    tool = _StreamingTool()
    if not annotated:
        tool.annotations = ModuleAnnotations()
    registry, _, router = _setup(tool)
    messages: list[dict[str, Any]] = []

    async def progress(_count: float, _total: float | None, text: str | None) -> None:
        assert text is not None
        messages.append(json.loads(text))

    result = await _call_wire_tool(registry, router, "test.stream", progress if send_progress else None)

    assert not result.is_error
    assert json.loads(result.content[0].text) == {
        "value": 2,
        "nested": {"level": {"right": True}},
        "parts": [2],
        "secret": REDACTED_VALUE,
    }
    assert len(messages) == (2 if send_progress else 0)
    if send_progress:
        assert messages[0]["secret"] == REDACTED_VALUE
    assert (tool.stream_calls, tool.execute_calls) == (1, 0)


@pytest.mark.parametrize("ignored", [False, True])
@pytest.mark.skipif(not _HAS_COMPLETION, reason="run with the A2 wheel for the completion path")
async def test_late_validation_failure_is_a_tool_error_even_if_ignored(ignored: bool) -> None:
    tool = _StreamingTool(invalid=True)
    _, executor, router = _setup(tool)
    if ignored:
        validation = BuiltinOutputValidation()
        validation.ignore_errors = True
        executor.current_strategy.configure_step("output_validation", validation)

    content, is_error, _ = await router.handle_call("test.stream", {})
    assert is_error
    assert "validation" in content[0]["text"].lower()
    assert "hidden" not in content[0]["text"]
    assert (tool.stream_calls, tool.execute_calls) == (1, 0)


@pytest.mark.skipif(not _HAS_COMPLETION, reason="run with the A2 wheel for the completion path")
async def test_failed_after_hook_prevents_mcp_success() -> None:
    class FailedAfter(Middleware):
        def after(self, module_id: str, inputs: dict[str, Any], output: dict[str, Any], context: Context) -> None:
            raise ModuleExecuteError(module_id, "private diagnostic")

    tool = _StreamingTool()
    _, executor, router = _setup(tool)
    executor.use(FailedAfter())
    content, is_error, _ = await router.handle_call("test.stream", {})
    assert is_error
    assert "private diagnostic" not in content[0]["text"]
    assert (tool.stream_calls, tool.execute_calls) == (1, 0)


async def test_old_core_selects_atomic_call_before_streaming() -> None:
    class LegacyExecutor(Executor):
        stream_with_completion = None  # type: ignore[assignment]

    tool = _StreamingTool()
    _, _, router = _setup(tool, LegacyExecutor)

    async def send_notification(_notification: dict[str, Any]) -> None:
        pytest.fail("ordinary execution must not emit a chunk notification")

    content, is_error, _ = await router.handle_call(
        "test.stream", {}, {"progress_token": 0, "send_notification": send_notification}
    )
    assert not is_error
    assert json.loads(content[0]["text"])["value"] == 100
    assert (tool.stream_calls, tool.execute_calls) == (0, 1)


async def test_core_facade_routes_streams_by_completion_capability() -> None:
    tool = _StreamingTool()
    tool.annotations = ModuleAnnotations()
    registry = Registry()
    registry.register("test.stream", tool)
    options = APCoreOptions(registry=registry, authorizer=AllowAllAuthorizer(), audit_sink=InMemoryAuditSink())
    with closing(APCore(options=options)) as client:
        router = ExecutionRouter(client)
        if _HAS_COMPLETION:
            content, failed, _ = await router.handle_call("test.stream", {})
            assert not failed
            assert json.loads(content[0]["text"])["value"] == 2
            assert (tool.stream_calls, tool.execute_calls) == (1, 0)
        else:
            async def unexpected_progress(notification: dict[str, Any]) -> None:
                pytest.fail("ordinary execution cannot publish native chunks")

            content, failed, _ = await router.handle_call(
                "test.stream", {}, {"progress_token": 0, "send_notification": unexpected_progress}
            )
            assert not failed
            assert json.loads(content[0]["text"])["value"] == 100
            assert (tool.stream_calls, tool.execute_calls) == (0, 1)


@pytest.mark.parametrize(("progress", "trace"), [(False, False), (True, False), (False, True)])
async def test_registered_version_controls_output_projection(progress: bool, trace: bool) -> None:
    class Versioned:
        description = "Return a synthetic field with version-dependent visibility"
        input_schema = {"type": "object"}

        def __init__(self, sensitive: bool) -> None:
            self.output_schema = {
                "type": "object",
                "properties": {"label": {"type": "string", "x-sensitive": sensitive}},
            }

        async def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
            return {"label": "synthetic"}

        async def stream(self, inputs: dict[str, Any], context: Context) -> AsyncIterator[dict[str, Any]]:
            yield {"label": "synthetic"}

    registry = Registry()
    registry.register("fixture.versioned", Versioned(True), version="1.0.0")
    registry.register("fixture.versioned", Versioned(False), version="2.0.0")
    if trace:
        class UnaryExecutor(Executor):
            stream_with_completion = None  # type: ignore[assignment]

        router = ExecutionRouter(UnaryExecutor(registry), redact_output=True, trace=True)
    else:
        _, router, _, _, _ = APCoreMCP(registry, redact_output=True)._build_server_components()
    messages: list[dict[str, Any]] = []

    async def notify(notification: dict[str, Any]) -> None:
        messages.append(json.loads(notification["params"]["message"]))

    extra: dict[str, Any] = {"_meta": {"apcore": {"version": "^1.0.0"}}}
    if progress:
        extra.update(progress_token=0, send_notification=notify)
    content, failed, _ = await router.handle_call("fixture.versioned", {}, extra)
    assert not failed
    assert json.loads(content[0]["text"]) == {"label": REDACTED_VALUE}
    assert messages == ([{"label": REDACTED_VALUE}] if progress and _HAS_COMPLETION else [])
    if trace:
        assert json.loads(content[-1]["text"])["strategy_name"] == "standard"
