"""End-to-end: an ACL-sourced approval requirement gates a real MCP tools/call.

Every other `approval` test in this repo stops at the Config Bus parsing layer —
they prove the key is *accepted*, not that it *does* anything. This module
closes that gap by driving a real `apcore.Executor` (real `ACL`, real approval
handler, real module) through `ExecutionRouter.handle_call`, which is the exact
path a `tools/call` takes.

What is pinned here is the claim this bridge's 0.19.0 CHANGELOG makes —
"gating the call on a human decision even though the ACL itself allows it" —
at the MCP boundary rather than inside apcore:

- the module's own `requires_approval` annotation is **false**, so the ACL rule
  is the only possible source of an approval requirement;
- the rule is argument-scoped (`conditions.arguments.has_key`), so the same
  module is gated or not depending on what the call carries.

Cross-language counterparts: `tests/acl-approval-gating-e2e.test.ts`
(TypeScript) and `tests/acl_approval_gating_e2e.rs` (Rust).
"""

from __future__ import annotations

from tests.mcp._request import request_handler

import json
from typing import Any

import anyio
import pytest
from apcore import Executor, Registry
from apcore_kit.config import ACL, ACLRule
from apcore.approval import ApprovalRequest, ApprovalResult, InMemoryGovernedApprovalHandler
from mcp import ClientSession
from mcp import types as mcp_types
from mcp.server.lowlevel import Server
from pydantic import BaseModel

from apcore_kit.mcp import APCoreMCP
from apcore_kit.mcp.server.factory import MCPServerFactory
from apcore_kit.mcp.server.router import ExecutionRouter
from apcore_kit.mcp.server.transport import TransportManager
from apcore_kit.config.authorizer import ACLAuthorizer
from apcore.audit import NoopAuditSink


class _Inputs(BaseModel):
    path: str
    recursive: bool | None = None


class _Outputs(BaseModel):
    deleted: str


class _DeleteModule:
    """A module that asks for no approval on its own account."""

    input_schema = _Inputs
    output_schema = _Outputs
    description = "Delete a path"
    # Deliberately false: any approval requirement observed in these tests can
    # only have come from the ACL rule, which is the whole point.
    annotations = {"requires_approval": False}

    def execute(self, inputs: dict[str, Any], context: Any) -> dict[str, Any]:
        return {"deleted": inputs["path"]}


class _RecordingApprovalHandler(InMemoryGovernedApprovalHandler):
    """Approves everything, but records what it was asked about."""

    def __init__(self) -> None:
        super().__init__()
        self.requests: list[ApprovalRequest] = []

    async def request_approval(self, request: ApprovalRequest) -> ApprovalResult:
        self.requests.append(request)
        return ApprovalResult(status="approved", approved_by="test", approval_id="test-approval")


def _build_executor() -> tuple[Executor, _RecordingApprovalHandler]:
    """A real executor whose only approval source is an argument-scoped ACL rule."""
    registry = Registry()
    registry.register("files.delete", _DeleteModule())

    acl = ACL(
        rules=[
            # Narrow rule first (first-match-wins, PROTOCOL_SPEC §6.3): a
            # recursive delete is allowed but must be put to a human.
            ACLRule(
                callers=["*"],
                targets=["files.delete"],
                effect="allow",
                approval="required",
                conditions={"arguments": {"has_key": ["recursive"]}},
            ),
            # Broad rule: everything else this caller does is allowed outright.
            ACLRule(callers=["*"], targets=["*"], effect="allow"),
        ],
        default_effect="deny",
    )

    handler = _RecordingApprovalHandler()
    executor = Executor(registry=registry, authorizer=ACLAuthorizer(acl), audit_sink=NoopAuditSink(), governed_approval_handler=handler)
    return executor, handler


@pytest.mark.asyncio
async def test_call_matching_the_argument_scoped_rule_is_gated() -> None:
    executor, handler = _build_executor()
    router = ExecutionRouter(executor)

    content, is_error, _trace = await router.handle_call("files.delete", {"path": "/tmp/x", "recursive": True})

    assert not is_error, f"approved call should succeed, got: {content}"
    assert len(handler.requests) == 1, (
        "a call carrying `recursive` matches the ACL rule's "
        "conditions.arguments.has_key and MUST reach the approval handler"
    )
    assert handler.requests[0].module_id == "files.delete"


@pytest.mark.asyncio
async def test_call_not_matching_the_rule_is_not_gated() -> None:
    executor, handler = _build_executor()
    router = ExecutionRouter(executor)

    content, is_error, _trace = await router.handle_call("files.delete", {"path": "/tmp/x"})

    assert not is_error, f"ungated call should succeed, got: {content}"
    assert handler.requests == [], (
        "a call without `recursive` does not match the approval rule and MUST NOT "
        "be put to a human — gating it would be the over-refusal §6.1.7 exists to prevent"
    )


@pytest.mark.parametrize("async_tasks", [True, False])
async def test_initialize_advertises_call_approval_preflight_when_available(async_tasks: bool) -> None:
    from apcore_kit.config import Config
    from apcore_kit.ops import register_sys_modules

    executor, handler = _build_executor()
    register_sys_modules(
        registry=executor.registry,
        config=Config(data={"sys_modules": {"enabled": True}}),
    )
    mcp = APCoreMCP(executor, async_tasks=async_tasks)
    server, _, _, init, _ = mcp._build_server_components()
    send_client, read_server = anyio.create_memory_object_stream(10)
    send_server, read_client = anyio.create_memory_object_stream(10)
    with anyio.fail_after(5):
        async with anyio.create_task_group() as group:
            group.start_soon(TransportManager()._run_scoped, server, read_server, send_server, init, "test")
            async with ClientSession(read_client, send_client) as session:
                initialized = await session.initialize()
                capabilities = initialized.capabilities.model_dump(exclude_none=True)
                extensions = capabilities["extensions"]
                assert "org.apstack/management" in extensions
                approval_preflight = extensions.get("org.apstack/approval-preflight")
                tools = {tool.name: tool for tool in (await session.list_tools()).tools}
                assert (tools["files.delete"].meta or {}).get("requiresApproval") is not True
                assert ("__apcore_module_preview" in tools) is async_tasks
                if async_tasks:
                    assert approval_preflight == {
                        "toolListApproval": "static",
                        "previewTool": "__apcore_module_preview",
                    }
                    for arguments, expected in [
                        ({"path": "/tmp/x", "recursive": True}, True),
                        ({"path": "/tmp/x"}, False),
                    ]:
                        result = await session.call_tool(
                            approval_preflight["previewTool"],
                            {"module_id": "files.delete", "arguments": arguments},
                        )
                        assert not result.is_error
                        assert json.loads(result.content[0].text)["requires_approval"] is expected
                else:
                    assert approval_preflight is None
                assert not handler.requests
            group.cancel_scope.cancel()


# ---------------------------------------------------------------------------
# The same enforcement must hold on the `resources/read` path, which is the
# claim apstack/apcore-mcp#15 makes: "Every `apcore://system.*` read
# dispatches through `ExecutionRouter.handle_call` -- never directly against
# the registry -- so ACL and audit apply identically to `tools/call` and
# `resources/read`."
#
# The shipped resource tests all drive a stub router, so they prove the read is
# *routed*; none of them proves the ACL actually *refuses*. A bypass here would
# be a management-surface disclosure, so it is asserted directly.
# ---------------------------------------------------------------------------


def _system_server(acl_effect: str) -> Server:
    """A real executor + real ACL, with the management resources registered."""
    from apcore_kit.config import Config
    from apcore_kit.ops import register_sys_modules

    registry = Registry()
    register_sys_modules(
        registry=registry,
        config=Config(data={"sys_modules": {"enabled": True, "events": {"enabled": True, "subscribers": []}}}),
    )
    acl = ACL(
        rules=[ACLRule(callers=["*"], targets=["system.*"], effect=acl_effect)],
        default_effect="deny",
    )
    executor = Executor(registry, authorizer=ACLAuthorizer(acl), audit_sink=NoopAuditSink())

    server = Server("acl-resource-read-test")
    MCPServerFactory().register_resource_handlers(server, registry, ExecutionRouter(executor))
    return server


async def _read(server: Server, uri: str) -> tuple[bool, str]:
    """Return (succeeded, rendered) for a `resources/read` of *uri*."""
    handler = request_handler(server, mcp_types.ReadResourceRequest)
    request = mcp_types.ReadResourceRequest(
        method="resources/read",
        params=mcp_types.ReadResourceRequestParams(uri=uri),
    )
    try:
        result = await handler(request)
    except Exception as exc:  # noqa: BLE001 - the refusal path raises
        return False, f"{type(exc).__name__}: {exc}"
    return True, str(result.root)


@pytest.mark.asyncio
async def test_acl_allows_management_resource_read() -> None:
    """Control: an ACL that permits `system.*` lets the read through.

    Without this, the denial test below would pass just as happily against an
    adapter that never served the resource at all.
    """
    ok, rendered = await _read(_system_server("allow"), "apcore://system.health.summary")

    assert ok, f"an allowed caller must reach the management resource, got: {rendered}"
    assert "project" in rendered, f"expected real health output, got: {rendered[:200]}"


@pytest.mark.asyncio
async def test_acl_denial_blocks_management_resource_read() -> None:
    ok, rendered = await _read(_system_server("deny"), "apcore://system.health.summary")

    assert not ok, (
        "an ACL that denies system.* MUST refuse the resource read — reading a "
        f"management resource must not bypass the gate a tools/call passes. Got: {rendered[:300]}"
    )
