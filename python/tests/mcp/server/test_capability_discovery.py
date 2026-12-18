"""Caller-aware discovery through the actual MCP HTTP and in-memory transports."""

from __future__ import annotations

import asyncio
import json

import httpx
import pytest
from apcore import Executor, Identity, ModuleAnnotations, Registry
from apcore.audit import InMemoryAuditSink
from apcore.authorizer import AccessDecision, CallbackAuthorizer, VisibilityDecision
from apcore_kit.config import ACL, ACLRule

from apcore_kit.mcp import APCoreMCP, RegistryGovernance
from tests.mcp.server.test_scoped_approval_wire import _HttpSession
from tests.mcp.server.test_versioned_tool_wire import connected_client
from apcore_kit.config.authorizer import ACLAuthorizer


class Report:
    description = "Return a synthetic report"
    documentation = "Report documentation."
    input_schema = {
        "type": "object",
        "$defs": {"Count": {"type": "integer"}},
        "properties": {"count": {"$ref": "#/$defs/Count"}},
        "required": ["count"],
    }
    output_schema = {"type": "object"}

    def __init__(self) -> None:
        self.calls = 0

    async def execute(self, inputs, _context):
        self.calls += 1
        return inputs


async def test_discovery_is_bound_to_http_identity_and_does_not_weaken_execution() -> None:
    module_id = "fixture.report"
    registry = Registry()
    report = Report()
    registry.register(module_id, report, metadata={"documentation": Report.documentation})
    audit = InMemoryAuditSink()
    acl = ACL([
        ACLRule(callers=["@external"], targets=[module_id], effect="allow", conditions={"roles": ["reporter"]}),
    ])

    class Authenticator:
        def authenticate(self, headers):
            return {
                "Bearer reporter": Identity(id="reporter", roles=("reporter",)),
                "Bearer guest": Identity(id="guest", roles=("guest",)),
            }.get(headers.get("authorization"))

    mcp = APCoreMCP(
        registry,
        authenticator=Authenticator(),
        governance=RegistryGovernance(ACLAuthorizer(acl), audit),
        async_tasks=False,
    )
    async with mcp.async_serve() as app, httpx.AsyncClient(
        transport=httpx.ASGITransport(app=app), base_url="http://localhost",
    ) as client:
        reporter = _HttpSession(client, "Bearer reporter")
        guest = _HttpSession(client, "Bearer guest")
        await reporter.initialize()
        await guest.initialize()
        tools = (await reporter.request("tools/list", {}))["tools"]
        assert [tool["name"] for tool in tools] == [module_id]
        assert tools[0]["inputSchema"] == Report.input_schema
        assert (await guest.request("tools/list", {}))["tools"] == []
        uri = f"docs://{module_id}"
        assert [resource["uri"] for resource in (await reporter.request("resources/list", {}))["resources"]] == [uri]
        assert (await guest.request("resources/list", {}))["resources"] == []
        docs = await reporter.request("resources/read", {"uri": uri})
        assert docs["contents"][0]["text"] == Report.documentation
        denied = await client.post("/mcp/", headers=guest.headers, json={
            "jsonrpc": "2.0", "method": "resources/read", "params": {"uri": uri}, "id": 999,
        })
        body = denied.json() if denied.headers["content-type"].startswith("application/json") else json.loads(
            next(line[6:] for line in denied.text.splitlines() if line.startswith("data: "))
        )
        assert "error" in body
        assert Report.documentation not in denied.text
        assert not audit.records and report.calls == 0

        call = {"name": module_id, "arguments": {"count": 3}}
        await reporter.request("tools/list", {})
        denied_call = await guest.request("tools/call", {**call, "arguments": {"count": "invalid"}})
        assert denied_call["isError"]
        assert "Input validation error" not in denied_call["content"][0]["text"]
        assert not (await reporter.request("tools/call", call))["isError"]
        assert report.calls == 1
        denied, intent, succeeded = audit.records
        assert (denied.phase, denied.auth_phase, denied.auth_verdict) == ("outcome", "pre_execute", "deny")
        assert (denied.execution_state, denied.error_code) == ("not_executed", "ACL_DENIED")
        assert denied.redacted_inputs is None
        assert intent.phase == "intent" and intent.attempt_id == succeeded.attempt_id
        assert (succeeded.phase, succeeded.execution_state, succeeded.outcome) == ("outcome", "executed", "ok")


async def test_anonymous_mcp_listing_proves_public_access() -> None:
    registry = Registry()
    registry.register("fixture.report", Report(), metadata={"documentation": Report.documentation})
    acl = ACL([ACLRule(callers=["@external"], targets=["fixture.report"], effect="allow", conditions={
        "roles": ["reporter"],
    })])
    async with connected_client(Executor(registry, authorizer=ACLAuthorizer(acl), audit_sink=InMemoryAuditSink()), async_tasks=False) as session:
        assert (await session.list_tools()).tools == []
        assert (await session.list_resources()).resources == []



async def test_discovery_reads_the_current_same_version_registration() -> None:
    registry = Registry()
    module_id = "fixture.report"
    registry.register(module_id, Report(), version="1.0.0", metadata={"documentation": "Original content."})
    async with connected_client(registry, async_tasks=False) as session:
        existing = (await session.list_tools()).tools[0]
        assert existing.input_schema["required"] == ["count"]

        registry.unregister(module_id)
        replacement = Report()
        replacement_schema = {
            "type": "object",
            "properties": {"label": {"type": "string"}},
            "required": ["label"],
        }
        replacement.input_schema = replacement_schema
        replacement.output_schema = {
            "type": "object",
            "properties": {"label": {"type": "string", "x-sensitive": True}},
            "required": ["label"],
        }
        registry.register(module_id, replacement, version="1.0.0", metadata={"documentation": "Updated content."})

        current = (await session.list_tools()).tools[0]
        assert current.input_schema == replacement_schema
        resource = await session.read_resource(f"docs://{module_id}")
        assert resource.contents[0].text == "Updated content."
        result = await session.call_tool(module_id, {"label": "private fixture output"})
        assert not result.is_error
        assert result.structured_content is not None
        assert "private fixture output" not in result.model_dump_json()



@pytest.mark.parametrize("streaming", [False, True])
async def test_in_flight_replacement_withholds_unbound_output(streaming: bool) -> None:
    class StreamingReport(Report):
        annotations = ModuleAnnotations(streaming=True)

        async def stream(self, inputs, context):
            yield await self.execute(inputs, context)

    entered = asyncio.Event()
    resume = asyncio.Event()

    async def authorize(request):
        if request.phase == "post_validation":
            entered.set()
            await resume.wait()
        return AccessDecision(verdict="allow")

    module_id = "fixture.report"
    registry = Registry()
    report_class = StreamingReport if streaming else Report
    original = report_class()
    registry.register(module_id, original, version="1.0.0")
    audit = InMemoryAuditSink()
    executor = Executor(
        registry,
        authorizer=CallbackAuthorizer(authorize, lambda *_: VisibilityDecision(True, "allowed")),
        audit_sink=audit,
    )
    progress: list[str | None] = []

    async def record_progress(_progress, _total, message):
        progress.append(message)

    async with connected_client(executor, async_tasks=False) as session, asyncio.timeout(4):
        call = asyncio.create_task(session.call_tool(module_id, {"count": 3}, progress_callback=record_progress))
        try:
            await entered.wait()
            registry.unregister(module_id)
            replacement = report_class()
            replacement.output_schema = {
                "type": "object",
                "properties": {"count": {"type": "integer", "x-sensitive": True}},
            }
            registry.register(module_id, replacement, version="1.0.0")
        finally:
            resume.set()
        result = await call

    assert original.calls == 0 and replacement.calls == 0
    assert result.is_error
    assert result.structured_content is None
    assert progress == []
    assert audit.records[-1].phase == "outcome"
    assert audit.records[-1].execution_state == "not_executed"
    assert audit.records[-1].error_code == "MODULE_RELOAD_CONFLICT"


async def test_http_discovery_filters_conditional_and_hidden_and_marks_definite_approval() -> None:
    registry = Registry()
    registry.register("demo.conditional", Report(), metadata={"documentation": "Conditional example."})

    class Hidden(Report):
        annotations = ModuleAnnotations(discoverable=False)

    class Approval(Report):
        annotations = ModuleAnnotations(requires_approval=True)

    registry.register("demo.hidden", Hidden(), metadata={"documentation": "Hidden example."})
    registry.register("demo.approval", Approval())
    acl = ACL([
        ACLRule(callers=["@external"], targets=["demo.conditional"], effect="deny", conditions={
            "arguments": {"has_key": ["count"]},
        }),
        ACLRule(callers=["@external"], targets=["demo.*"], effect="allow"),
    ])

    class Authenticator:
        def authenticate(self, headers):
            return Identity(id="viewer") if headers.get("authorization") == "Bearer viewer" else None

    mcp = APCoreMCP(
        registry, authenticator=Authenticator(), async_tasks=False,
        governance=RegistryGovernance(ACLAuthorizer(acl), InMemoryAuditSink()),
    )
    async with mcp.async_serve() as app, httpx.AsyncClient(
        transport=httpx.ASGITransport(app=app), base_url="http://localhost",
    ) as client:
        session = _HttpSession(client, "Bearer viewer")
        await session.initialize()
        tools = (await session.request("tools/list", {}))["tools"]
        assert [tool["name"] for tool in tools] == ["demo.approval"]
        assert tools[0]["_meta"]["requiresApproval"] is True
        resources = (await session.request("resources/list", {}))["resources"]
        assert {resource["uri"] for resource in resources}.isdisjoint({"docs://demo.conditional", "docs://demo.hidden"})
