"""Verify Core callbacks through MCP, with legacy versions kept importable."""

from typing import Any

import anyio
import pytest
from apcore import Context, Executor, Registry
from mcp import ClientSession, types
from pydantic import BaseModel

from apcore_kit.mcp.server.async_task_bridge import AsyncTaskBridge
from apcore_kit.mcp.server.factory import MCPServerFactory
from apcore_kit.mcp.server.router import ExecutionRouter
from apcore_kit.mcp.server.transport import TransportManager
from apcore.authorizer import AllowAllAuthorizer
from apcore.audit import InMemoryAuditSink

pytestmark = pytest.mark.skipif(
    not hasattr(Context, "with_progress_reporter") or not hasattr(Context, "with_elicitation_handler"),
    reason="Installed Core has no native interaction callbacks",
)


class _Inputs(BaseModel):
    pass


@pytest.mark.asyncio
@pytest.mark.parametrize(
    ("capability", "supports_elicitation"),
    [
        (types.ElicitationCapability(form=types.FormElicitationCapability()), True),
        (types.ElicitationCapability(), True),
        (types.ElicitationCapability(url=types.UrlElicitationCapability()), False),
        (None, False),
    ],
)
@pytest.mark.parametrize("explicit_schema", [True, False])
async def test_core_progress_and_elicitation_on_mcp_wire(
    capability: types.ElicitationCapability | None, supports_elicitation: bool, explicit_schema: bool
) -> None:
    schema = {"type": "object", "properties": {"confirmed": {"type": "boolean"}}}
    expected_schema = schema if explicit_schema else {"type": "object", "properties": {}}
    accepted_content = {"confirmed": True} if explicit_schema else {}
    observed: list[tuple[float, float | None, str | None]] = []
    prompts: list[str] = []

    class Tool:
        description = "Report progress and request optional confirmation"
        input_schema = _Inputs
        output_schema = {"type": "object"}

        async def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
            await context.report_progress(1, 2, "Preparing")
            if explicit_schema:
                answer = await context.elicit("Confirm?", schema)
            else:
                answer = await context.elicit("Confirm?")
            confirmed = answer is not None and answer.action == "accept" and answer.content == accepted_content
            return {"confirmed": confirmed}

    async def elicit(context: Any, request: types.ElicitRequestParams) -> types.ElicitResult:
        assert isinstance(request, types.ElicitRequestFormParams)
        prompts.append(request.message)
        assert request.message == "Confirm?"
        assert request.requested_schema == expected_schema
        return types.ElicitResult(action="accept", content=accepted_content)

    async def progress(count: float, total: float | None, message: str | None) -> None:
        observed.append((count, total, message))

    registry = Registry()
    registry.register("test.interaction", Tool())
    router = ExecutionRouter(Executor(registry, authorizer=AllowAllAuthorizer(), audit_sink=InMemoryAuditSink()))
    factory = MCPServerFactory()
    server = factory.create_server()
    factory.register_handlers(server, factory.build_tools(registry), router)
    init = factory.build_init_options(server, "core-interaction", "1")
    send_client, read_server = anyio.create_memory_object_stream(10)
    send_server, read_client = anyio.create_memory_object_stream(10)

    with anyio.fail_after(5):
        async with anyio.create_task_group() as group:
            group.start_soon(TransportManager()._run_scoped, server, read_server, send_server, init, "test")
            async with ClientSession(read_client, send_client, elicitation_callback=elicit) as session:
                await session.send_request(
                    types.InitializeRequest(
                            params=types.InitializeRequestParams(
                                protocolVersion=types.LATEST_PROTOCOL_VERSION,
                                capabilities=types.ClientCapabilities(elicitation=capability),
                                clientInfo=types.Implementation(name="core-interaction-test", version="1"),
                            )
                    ),
                    types.InitializeResult,
                )
                await session.send_notification(types.InitializedNotification())
                result = await session.call_tool("test.interaction", {}, progress_callback=progress)
            group.cancel_scope.cancel()

    assert result.is_error is False
    assert result.structured_content == {"confirmed": supports_elicitation}
    assert observed == [(1, 2, "Preparing")]
    assert prompts == (["Confirm?"] if supports_elicitation else [])


@pytest.mark.asyncio
async def test_async_bridge_attaches_core_and_legacy_progress() -> None:
    class TaskManager:
        async def submit(self, module_id: str, arguments: dict[str, Any], context: Context) -> str:
            await context.report_progress(1, 2, "core")
            await context.data["_mcp_progress"](2, 2, "legacy")
            return "task-id"

    received: list[dict[str, Any]] = []

    async def send(notification: dict[str, Any]) -> None:
        received.append(notification)

    bridge = AsyncTaskBridge(TaskManager())  # type: ignore[arg-type]
    submitted = await bridge.submit("test.action", {}, Context.create(), progress_token="token", send_notification=send)
    assert submitted == {"task_id": "task-id", "status": "pending"}
    assert [(notice["params"]["progress"], notice["params"]["message"]) for notice in received] == [
        (1, "core"),
        (2, "legacy"),
    ]
