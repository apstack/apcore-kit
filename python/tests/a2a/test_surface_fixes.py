"""A2A surface governance posture, loopback local mode, and BoundEntry liveness."""

from __future__ import annotations

from typing import Any
from unittest.mock import AsyncMock

import httpx
import pytest
from apcore import Executor, Identity, Registry, ScopedApprovalStore
from apcore.audit import InMemoryAuditSink
from apcore.approval import (
    ApprovalConsumeResult,
    ApprovalHandler,
    ApprovalRequest,
    ApprovalResult,
    ApprovalVerification,
)
from apcore.authorizer import AllowAllAuthorizer, StaticAllowlistAuthorizer
from apcore.entry import EntrySpec
from apcore.module import ModuleAnnotations

from apcore_kit.app import APCoreApp
from apcore_kit.a2a import async_serve, serve


class _FixtureAuth:
    def authenticate(self, headers: dict[str, str]) -> Identity | None:
        return Identity(id="fixture") if headers.get("authorization") == "Bearer fixture" else None

    def security_schemes(self) -> dict[str, Any]:
        return {"fixture": {"type": "http", "scheme": "bearer"}}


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


def _send_request() -> dict[str, Any]:
    return {
        "jsonrpc": "2.0",
        "id": "echo",
        "method": "SendMessage",
        "params": {
            "message": {
                "messageId": "echo-message",
                "role": "ROLE_USER",
                "parts": [{"data": {"message": "hello"}}],
                "metadata": {"skillId": "demo.echo"},
            }
        },
    }


def test_loopback_serve_calls_real_async_serve_without_governance(monkeypatch: pytest.MonkeyPatch) -> None:
    registry = Registry()
    registry.register("demo.echo", _Echo())
    monkeypatch.setattr("uvicorn.Server.serve", AsyncMock(return_value=None))
    serve(registry, host="127.0.0.1", port=8000)


async def test_async_serve_accepts_remote_bound_entry_and_stops_after_close() -> None:
    app = APCoreApp.local()
    module = _Echo()
    app.registry.register("demo.echo", module)
    auth = _FixtureAuth()
    public = app.bind(
        EntrySpec(
            entry_id="a2a-public", mode="public", remote=True, audit="best_effort",
            public_catalogue_state="exact_public_readonly", public_open_world=False,
            allowed_targets=("demo.echo",),
        ),
        audit_sink=InMemoryAuditSink(),
    )
    with pytest.raises(ValueError, match="Public entries without transport"):
        await async_serve(public, name="Echo", url="http://test")
    entry = app.bind(
        EntrySpec(entry_id="a2a-bound", mode="authorized", remote=True, audit="required"),
        authorizer=StaticAllowlistAuthorizer([(None, "demo.echo")]),
        identity_source=auth,
        audit_sink=InMemoryAuditSink(),
    )
    server = await async_serve(entry, auth=auth, name="Echo", url="http://test")
    async with httpx.AsyncClient(transport=httpx.ASGITransport(app=server), base_url="http://test") as client:
        first = await client.post("/", json=_send_request(), headers={"A2A-Version": "1.0", "Authorization": "Bearer fixture"})
        assert first.json()["result"]["task"]["status"]["state"] == "TASK_STATE_COMPLETED"
        assert module.calls == 1

        await entry.close()
        second = await client.post("/", json=_send_request(), headers={"A2A-Version": "1.0", "Authorization": "Bearer fixture"})
        assert module.calls == 1
        body = second.json()
        state = body.get("result", {}).get("task", {}).get("status", {}).get("state")
        assert state != "TASK_STATE_COMPLETED"
    app.close()


async def test_async_serve_rejects_permissive_prebuilt_executor() -> None:
    registry = Registry()
    registry.register("demo.echo", _Echo())
    executor = Executor(
        registry,
        authorizer=AllowAllAuthorizer(),
        audit_sink=InMemoryAuditSink(),
    )
    with pytest.raises(ValueError, match="remote-governance-ready"):
        await async_serve(executor)


class _FlowVaneLikePublicExecutor:
    """Mimics a host projection wrapper exposing ``_executor`` and delegating attributes."""

    def __init__(self, executor: Any) -> None:
        self._executor = executor

    @property
    def registry(self) -> Any:
        return self._executor.registry

    def __getattr__(self, name: str) -> Any:
        return getattr(self._executor, name)


async def test_async_serve_rejects_unaudited_executor_wrapped_by_host_projection() -> None:
    registry = Registry()
    registry.register("demo.echo", _Echo())
    unaudited = Executor(
        registry,
        authorizer=StaticAllowlistAuthorizer([(None, "demo.echo")]),
        audit_disabled=True,
    )
    with pytest.raises(ValueError, match="remote-governance-ready"):
        await async_serve(_FlowVaneLikePublicExecutor(unaudited))


class _CaptureApprovalHandler(ApprovalHandler):
    def __init__(self) -> None:
        self.requests: list[ApprovalRequest] = []

    async def request_approval(self, request: ApprovalRequest) -> ApprovalResult:
        self.requests.append(request)
        return ApprovalResult(status="approved")

    async def verify_approval(self, credential: str, binding: Any, now_ms: int) -> ApprovalVerification:
        return ApprovalVerification(True, "approved")

    async def consume_approval(self, credential: str, binding: Any, now_ms: int) -> ApprovalConsumeResult:
        return ApprovalConsumeResult(True, "consumed")


class _ApprovalModule:
    description = "Approval-gated echo"
    input_schema = {"type": "object", "properties": {"message": {"type": "string"}}}
    output_schema = {"type": "object", "properties": {"echo": {"type": "string"}}}
    annotations = ModuleAnnotations(requires_approval=True)

    async def execute(self, inputs: dict[str, Any], ctx: Any) -> dict[str, Any]:
        return {"echo": inputs["message"]}


async def test_a2a_propagates_complete_nine_field_approval_binding() -> None:
    registry = Registry()
    registry.register("demo.approve", _ApprovalModule())
    handler = _CaptureApprovalHandler()
    server = await async_serve(
        registry, name="Approve", url="http://test",
        auth=_FixtureAuth(),
        authorizer=StaticAllowlistAuthorizer([(None, "demo.approve")]),
        audit_sink=InMemoryAuditSink(),
        approval_handler=handler,
    )
    request = _send_request()
    request["params"]["message"]["metadata"]["skillId"] = "demo.approve"
    async with httpx.AsyncClient(transport=httpx.ASGITransport(app=server), base_url="http://test") as client:
        response = await client.post(
            "/", json=request, headers={"A2A-Version": "1.0", "Authorization": "Bearer fixture"}
        )
    assert response.json()["result"]["task"]["status"]["state"] == "TASK_STATE_COMPLETED"
    assert len(handler.requests) == 1
    binding = handler.requests[0].binding
    assert binding is not None
    assert binding.registry_namespace
    assert binding.resolved_module_id == "demo.approve"
    assert binding.module_version
    assert binding.version_slot
    assert isinstance(binding.registration_generation, int)
    assert hasattr(binding, "caller_id")
    assert hasattr(binding, "identity_projection")
    assert binding.canonical_args_digest
    assert binding.digest_encoding_version


async def test_pending_approval_reference_reaches_the_authenticated_task() -> None:
    registry = Registry()
    registry.register("demo.approve", _ApprovalModule())
    approvals = ScopedApprovalStore()
    audit = InMemoryAuditSink()
    server = await async_serve(
        registry,
        name="Approve",
        url="http://test",
        auth=_FixtureAuth(),
        authorizer=StaticAllowlistAuthorizer([(None, "demo.approve")]),
        audit_sink=audit,
        approval_handler=approvals,
    )
    request = _send_request()
    request["params"]["message"]["metadata"]["skillId"] = "demo.approve"
    headers = {"A2A-Version": "1.0", "Authorization": "Bearer fixture"}
    async with httpx.AsyncClient(transport=httpx.ASGITransport(app=server), base_url="http://test") as client:
        response = await client.post("/", json=request, headers=headers)
        task = response.json()["result"]["task"]
        read_request = {"jsonrpc": "2.0", "id": "read", "method": "GetTask", "params": {"id": task["id"]}}
        read = await client.post("/", json=read_request, headers=headers)

    correlation = next(record.approval_correlation_id for record in audit.records if record.approval_status == "pending")
    credential = approvals.last_issued_credential
    assert credential and correlation and credential != correlation
    for projection in (task, read.json()["result"]):
        assert projection["status"]["state"] == "TASK_STATE_INPUT_REQUIRED"
        assert projection["status"]["message"]["parts"][0]["text"] == "Approval required"
        assert projection["metadata"]["apcore"] == {"approval_correlation_id": correlation}
    assert credential not in response.text
    assert credential not in read.text


def test_a2a_cli_serve_rejects_retired_config_keys(
    tmp_path: Any, monkeypatch: pytest.MonkeyPatch
) -> None:
    from argparse import Namespace

    from apcore.errors import InvalidInputError

    from apcore_kit.a2a.__main__ import _run_serve

    extensions = tmp_path / "extensions"
    extensions.mkdir()
    (tmp_path / "apcore.yaml").write_text("pipeline: {strategy: standard}\n", encoding="utf-8")
    monkeypatch.chdir(tmp_path)
    args = Namespace(
        extensions_dir=str(extensions),
        from_openapi=None,
        openapi_base_url=None,
        openapi_prefix=None,
        openapi_include=None,
        openapi_exclude=None,
        openapi_headers=None,
        openapi_no_deprecated=None,
        host="127.0.0.1",
        port=8000,
        name=None,
        description=None,
        agent_version=None,
        url=None,
        auth_type=None,
        auth_key=None,
        auth_issuer=None,
        auth_audience=None,
        audit_fail_open=False,
        push_notifications=False,
        explorer=False,
        cors_origins=None,
        execution_timeout=300,
        log_level="info",
    )
    with pytest.raises(InvalidInputError) as exc:
        _run_serve(args)
    assert exc.value.code == "CONFIG_INVALID"
    assert "pipeline" in str(exc.value)


def test_public_factory_rejects_an_unbound_core_executor() -> None:
    from apcore_kit.a2a.server.factory import A2AServerFactory

    registry = Registry()
    registry.register("demo.echo", _Echo())
    executor = Executor(
        registry,
        authorizer=StaticAllowlistAuthorizer([(None, "demo.echo")]),
        audit_sink=InMemoryAuditSink(),
    )
    with pytest.raises(ValueError, match="remote-governance-ready Core BoundEntry"):
        A2AServerFactory().create(
            registry, executor, name="echo", description="Echo", version="1", url="http://fixture"
        )
