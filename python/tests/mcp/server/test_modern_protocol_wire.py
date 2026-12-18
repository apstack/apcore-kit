"""Exercise MCP 2026-07-28 against the actual Streamable HTTP transport."""

import json
from contextlib import asynccontextmanager
from socket import socket
from types import SimpleNamespace
from uuid import uuid4

import anyio
import httpx
import pytest
import uvicorn
from apcore import FunctionModule, Identity, Registry
from apcore.audit import InMemoryAuditSink
from mcp import ClientSession, types
from mcp.client.streamable_http import streamable_http_client
from mcp.shared.exceptions import MCPError
from mcp_types import CLIENT_CAPABILITIES_META_KEY, PROTOCOL_VERSION_META_KEY, SERVER_INFO_META_KEY

from apcore_kit.config import ACL, ACLRule
from apcore_kit.config.authorizer import ACLAuthorizer
from apcore_kit.mcp import APCoreMCP, RegistryGovernance


def governance_for(module_id: str) -> RegistryGovernance:
    acl = ACL([
        ACLRule(callers=["@external"], targets=[module_id], effect="allow", conditions={"roles": ["tool-caller"]}),
    ])
    return RegistryGovernance(ACLAuthorizer(acl), InMemoryAuditSink())


class FixtureAuthenticator:
    def __init__(self, identities: set[str]) -> None:
        self._identities = identities

    async def authenticate(self, headers):
        name = headers.get("authorization")
        return Identity(id=name, type="user", roles=("tool-caller",)) if name in self._identities else None


async def test_modern_discovery_and_two_independent_streamable_http_requests() -> None:
    registry = Registry()
    calls = 0

    def count() -> dict:
        nonlocal calls
        calls += 1
        return {"count": 2}

    module_id = "test.count"
    registry.register(module_id, FunctionModule(count, module_id=module_id))
    mcp = APCoreMCP(
        registry, governance=governance_for(module_id),
        authenticator=FixtureAuthenticator({"protocol-client"}),
    )
    version = "2026-07-28"
    async with (
        mcp.async_serve() as app,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://testserver") as http,
    ):
        async def request(method: str, arguments: dict, *, status: int = 200) -> dict:
            headers = {
                "Accept": "application/json, text/event-stream",
                "Authorization": "protocol-client",
                "MCP-Protocol-Version": version,
                "Mcp-Method": method,
            }
            if "name" in arguments:
                headers["Mcp-Name"] = arguments["name"]
            response = await http.post(
                "/mcp/",
                headers=headers,
                json={
                    "jsonrpc": "2.0",
                    "id": uuid4().hex,
                    "method": method,
                    "params": {
                        **arguments,
                        "_meta": {PROTOCOL_VERSION_META_KEY: version, CLIENT_CAPABILITIES_META_KEY: {}},
                    },
                },
            )
            assert response.status_code == status, response.text
            assert "mcp-session-id" not in response.headers
            if response.headers["content-type"].startswith("text/event-stream"):
                envelope = json.loads(next(line[6:] for line in response.text.splitlines() if line.startswith("data: ")))
            else:
                envelope = response.json()
            return envelope

        discover = (await request("server/discover", {}))["result"]
        assert SERVER_INFO_META_KEY in discover["_meta"]
        listed = (await request("tools/list", {}))["result"]
        assert listed["tools"][0]["name"] == "test.count"
        result = (await request("tools/call", {"name": "test.count", "arguments": {}}))["result"]
        assert result["structuredContent"] == {"count": 2}
        for continuation in ({"requestState": "unknown"}, {"inputResponses": {}}):
            continued = await request("tools/call", {"name": "test.count", "arguments": {}, **continuation}, status=400)
            assert continued["error"]["code"] == -32602
        assert calls == 1


@asynccontextmanager
async def live_server(mcp: APCoreMCP):
    async with mcp.async_serve() as app:
        with socket() as listener:
            listener.bind(("127.0.0.1", 0))
            url = f"http://127.0.0.1:{listener.getsockname()[1]}/mcp"
            server = uvicorn.Server(uvicorn.Config(app, lifespan="off", log_level="warning"))
            async with anyio.create_task_group() as nursery:
                nursery.start_soon(lambda: server.serve(sockets=[listener]))
                try:
                    with anyio.fail_after(5):
                        while not server.started:
                            await anyio.sleep(0.01)
                    yield url
                finally:
                    server.should_exit = True


async def test_live_multi_round_tool_and_resource_with_single_use_authority_bound_state(monkeypatch):
    from apcore_kit.mcp import MultiRound, MultiRoundComplete, MultiRoundInput
    from apcore_kit.mcp import multi_round as continuation_module

    clock = 10.0
    monkeypatch.setattr(continuation_module, "time", SimpleNamespace(monotonic=lambda: clock))

    called: list[str] = []

    def greet(name: str) -> dict:
        """Greeting resource."""
        called.append(name)
        return {"name": name}

    async def ask(request):
        if request.round == 0 or (request.state == "name" and "name" not in request.input_responses):
            return MultiRoundInput({"name": question("Name?")}, state="name")
        if request.state == "name":
            assert "unrequested" not in request.input_responses
            name = request.input_responses["name"].content["value"]
            return MultiRoundInput({"confirm": question("Confirm?")}, state=name)
        assert request.input_responses["confirm"].action == "accept"
        return MultiRoundComplete(arguments={"name": request.state})

    async def allow_resource(request):
        return MultiRoundInput({"confirm": question("Read?")}) if request.round == 0 else MultiRoundComplete()

    def question(message):
        return types.ElicitRequest(params=types.ElicitRequestFormParams(
            message=message, requested_schema={"type": "object", "properties": {"value": {"type": "string"}}},
        ))

    async def elicit(_ctx, params):
        name = {"value": "legacy name"} if params.message == "Name?" else None
        return types.ElicitResult(action="accept", content=name)

    registry = Registry()
    module_id = "test.greet"
    registry.register(module_id, FunctionModule(greet, module_id=module_id, documentation="Greeting docs"))
    multi_round = MultiRound(tools={module_id: ask}, resources={f"docs://{module_id}": allow_resource})
    mcp = APCoreMCP(
        registry, governance=governance_for(module_id),
        authenticator=FixtureAuthenticator({"alice", "bob"}), multi_round=multi_round,
    )
    async with live_server(mcp) as url:
        async with (
            httpx.AsyncClient(headers={"Authorization": "alice"}) as alice_http,
            httpx.AsyncClient(headers={"Authorization": "bob"}) as bob_http,
            streamable_http_client(url, http_client=alice_http) as (ar, aw),
            streamable_http_client(url, http_client=bob_http) as (br, bw),
            ClientSession(ar, aw, elicitation_callback=elicit) as alice,
            ClientSession(br, bw, elicitation_callback=elicit) as bob,
        ):
            await alice.discover()
            await bob.discover()
            first = await alice.call_tool("test.greet", {}, allow_input_required=True)
            assert isinstance(first, types.InputRequiredResult)
            assert not called
            name = {"name": types.ElicitResult(action="accept", content={"value": "小明"})}
            for session, arguments, token in ((bob, {}, first.request_state), (alice, {"name": "other"}, first.request_state),
                                               (alice, {}, first.request_state + "x")):
                with pytest.raises(MCPError) as invalid:
                    await session.call_tool("test.greet", arguments, input_responses=name, request_state=token)
                assert invalid.value.code == -32602
            retry = await alice.call_tool("test.greet", {}, request_state=first.request_state, allow_input_required=True)
            assert isinstance(retry, types.InputRequiredResult) and list(retry.input_requests) == ["name"]
            second = await alice.call_tool("test.greet", {}, input_responses={**name, "unrequested": name["name"]},
                                           request_state=retry.request_state,
                                           allow_input_required=True)
            confirm = {"confirm": types.ElicitResult(action="accept")}
            assert isinstance(second, types.InputRequiredResult) and not called

            outcomes = []

            async def resume():
                try:
                    result = await alice.call_tool("test.greet", {}, input_responses=confirm,
                                                   request_state=second.request_state)
                    outcomes.append(result.structured_content)
                except MCPError as error:
                    outcomes.append(error.code)

            async with anyio.create_task_group() as nursery:
                nursery.start_soon(resume)
                nursery.start_soon(resume)
            assert {"name": "小明"} in outcomes and -32602 in outcomes
            assert called == ["小明"]

            pending = await alice.read_resource("docs://test.greet", allow_input_required=True)
            assert isinstance(pending, types.InputRequiredResult)
            resource = await alice.read_resource("docs://test.greet", input_responses=confirm,
                                                 request_state=pending.request_state)
            assert resource.contents[0].text == "Greeting docs"

            expired = await alice.call_tool("test.greet", {}, allow_input_required=True)
            clock += 301
            with pytest.raises(MCPError) as invalid:
                await alice.call_tool("test.greet", {}, input_responses=name, request_state=expired.request_state)
            assert invalid.value.code == -32602

        async with (
            httpx.AsyncClient(headers={"Authorization": "alice"}) as http,
            streamable_http_client(url, http_client=http) as (read, write),
            ClientSession(read, write, elicitation_callback=elicit) as legacy,
        ):
            await legacy.initialize()
            result = await legacy.call_tool("test.greet", {})
            assert result.structured_content == {"name": "legacy name"}
            assert called == ["小明", "legacy name"]
