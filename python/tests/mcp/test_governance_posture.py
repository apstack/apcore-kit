"""MCP network surfaces reject permissive prebuilt executors, including wrapped ones."""

from __future__ import annotations

from typing import Any

import pytest
from apcore import Executor, Registry
from apcore.audit import InMemoryAuditSink
from apcore.authorizer import AllowAllAuthorizer, StaticAllowlistAuthorizer

from apcore_kit.mcp import APCoreMCP


class _Echo:
    description = "Echo"
    input_schema = {"type": "object", "properties": {}}
    output_schema = {"type": "object", "properties": {}}

    async def execute(self, inputs: dict[str, Any], ctx: Any) -> dict[str, Any]:
        return {}


def _registry() -> Registry:
    registry = Registry()
    registry.register("demo.echo", _Echo())
    return registry


@pytest.mark.asyncio
async def test_async_serve_rejects_prebuilt_allow_all_executor() -> None:
    executor = Executor(
        _registry(),
        authorizer=AllowAllAuthorizer(),
        audit_sink=InMemoryAuditSink(),
    )
    mcp = APCoreMCP(executor)
    with pytest.raises(ValueError, match="remote-governance-ready"):
        async with mcp.async_serve():
            pass


def test_streamable_http_serve_rejects_audit_disabled_prebuilt_executor() -> None:
    executor = Executor(
        _registry(),
        authorizer=StaticAllowlistAuthorizer([(None, "demo.echo")]),
        audit_disabled=True,
    )
    mcp = APCoreMCP(executor)
    with pytest.raises(ValueError, match="remote-governance-ready"):
        mcp.serve(transport="streamable-http", host="127.0.0.1", port=0)


@pytest.mark.asyncio
async def test_async_serve_rejects_unaudited_executor_behind_wrapper() -> None:
    class _Wrapper:
        def __init__(self, executor: Any) -> None:
            self._executor = executor

        def __getattr__(self, name: str) -> Any:
            return getattr(self._executor, name)

    executor = Executor(
        _registry(),
        authorizer=StaticAllowlistAuthorizer([(None, "demo.echo")]),
        audit_disabled=True,
    )
    mcp = APCoreMCP(_Wrapper(executor))
    with pytest.raises(ValueError, match="remote-governance-ready"):
        async with mcp.async_serve():
            pass


@pytest.mark.asyncio
async def test_embedded_multitenant_entry_requires_partition_from_authenticator() -> None:
    from apcore import Identity
    from apcore.entry import EntrySpec, compile_bound_entry
    from httpx import ASGITransport, AsyncClient

    class _Authenticator:
        def authenticate(self, headers: dict[str, str]) -> Identity:
            attrs = {"partition_id": "tenant-a"} if headers.get("authorization") == "Bearer verified" else {}
            return Identity(id="caller", attrs=attrs)

    authenticator = _Authenticator()
    entry = compile_bound_entry(
        _registry(),
        EntrySpec(mode="authorized", remote=True, multi_tenant=True, has_partition_source=True),
        audit_sink=InMemoryAuditSink(),
        authorizer=StaticAllowlistAuthorizer([(None, "demo.echo")]),
        identity_source=authenticator,
    )
    async with APCoreMCP(entry, authenticator=authenticator).async_serve() as app:
        async with AsyncClient(transport=ASGITransport(app=app), base_url="http://fixture") as client:
            assert (await client.post("/mcp/", headers={"Authorization": "Bearer missing"})).status_code == 401
            assert (await client.post("/mcp/", headers={"Authorization": "Bearer verified"})).status_code != 401
