"""Real A2A JSON-RPC factory requests with both supported protocol dialects."""

import asyncio

import httpx
import pytest
from apcore import APCore, Identity

from apcore_kit.a2a.server.factory import A2AServerFactory

SKILL = "wire.echo"


class _BearerAuthenticator:
    def authenticate(self, headers: dict[str, str]) -> Identity | None:
        token = headers.get("authorization", "").removeprefix("Bearer ")
        return Identity(id=token) if token else None

    def security_schemes(self) -> dict:
        return {"bearerAuth": {"type": "http", "scheme": "bearer"}}


def _app():
    core = APCore()
    calls: list[bool] = []
    waiting = asyncio.Event()

    @core.module(SKILL, tags=["wire"])
    async def echo(wait: bool = False) -> dict:
        calls.append(wait)
        if wait:
            waiting.set()
            await asyncio.Future()
        return {"echo": True}

    app, _ = A2AServerFactory().create(
        core.registry,
        core.executor,
        name="Interop",
        description="A2A echo",
        version="1",
        url="http://wire.test/",
        auth=_BearerAuthenticator(),
    )
    return app, calls, waiting


def _message(message_id: str, *, legacy: bool = False, wait: bool = False) -> dict:
    if legacy:
        role, part = "user", {"kind": "text", "text": "{}"}
    else:
        role, part = "ROLE_USER", {"data": {"wait": wait}}
    return {"messageId": message_id, "role": role, "parts": [part], "metadata": {"skillId": SKILL}}


async def _rpc(client, method, params, *, version="1.0", request_id=0, owner="alice"):
    headers = {"Authorization": f"Bearer {owner}"}
    if version is not None:
        headers["A2A-Version"] = version
    response = await client.post(
        "/",
        headers=headers,
        json={"jsonrpc": "2.0", "id": request_id, "method": method, "params": params},
    )
    assert response.status_code == 200
    return response.json()


@pytest.mark.parametrize("method", ["SendMessage", "message/send"])
@pytest.mark.parametrize("request_id", [0, "version-check"])
async def test_unsupported_version_keeps_id_without_execution_or_storage(method, request_id):
    app, calls, _ = _app()
    async with httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://wire.test") as client:
        response = await _rpc(
            client,
            method,
            {"message": _message("rejected", legacy=method == "message/send")},
            version="99.0",
            request_id=request_id,
        )
        assert response["id"] == request_id
        assert response["error"]["code"] == -32009
        listing = await _rpc(client, "ListTasks", {})
        assert listing["result"] == {"tasks": [], "pageSize": 50, "totalSize": 0, "nextPageToken": ""}
    assert calls == []


async def test_live_card_and_versioned_lifecycle_preserve_legacy_and_owner_isolation():
    app, calls, waiting = _app()
    async with httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://wire.test") as client:
        card_response = await client.get("/.well-known/agent-card.json")
        assert card_response.status_code == 200
        card = card_response.json()
        assert {"protocolBinding": "JSONRPC", "protocolVersion": "1.0", "url": "http://wire.test/"} in (
            card["supportedInterfaces"]
        )
        assert card["capabilities"]["streaming"]
        assert card["capabilities"]["extendedAgentCard"]
        extended = await _rpc(client, "GetExtendedAgentCard", {})
        assert extended["result"]["name"] == card["name"]

        completed = []
        for index, version in enumerate((None, "")):
            legacy = await _rpc(
                client,
                "message/send",
                {"message": _message(f"legacy-{index}", legacy=True)},
                version=version,
            )
            assert legacy["result"]["status"]["state"] == "completed"
            completed.append(legacy["result"]["id"])
            read_legacy = await _rpc(client, "tasks/get", {"id": completed[-1]}, version=version)
            assert read_legacy["result"]["id"] == completed[-1]

        response = await _rpc(client, "SendMessage", {"message": _message("v1-complete")})
        finished = response["result"]["task"]
        assert finished["status"]["state"] == "TASK_STATE_COMPLETED"
        completed.append(finished["id"])
        read = await _rpc(client, "GetTask", {"id": finished["id"]})
        assert read["result"]["id"] == finished["id"]
        await _rpc(client, "SendMessage", {"message": _message("bob-task")}, owner="bob")

        running = await _rpc(
            client,
            "SendMessage",
            {"message": _message("v1-running", wait=True), "configuration": {"returnImmediately": True}},
        )
        running_id = running["result"]["task"]["id"]
        await asyncio.wait_for(waiting.wait(), timeout=2)
        cancelled = await _rpc(client, "CancelTask", {"id": running_id})
        assert cancelled["result"]["status"]["state"] == "TASK_STATE_CANCELED"
        queried = await _rpc(client, "GetTask", {"id": running_id})
        assert queried["result"]["status"]["state"] == "TASK_STATE_CANCELED"

        first = (await _rpc(client, "ListTasks", {"pageSize": 2}))["result"]
        assert first["totalSize"] == 4
        assert len(first["tasks"]) == 2
        assert all("artifacts" not in task for task in first["tasks"])
        second = (await _rpc(client, "ListTasks", {"pageSize": 2, "pageToken": first["nextPageToken"]}))["result"]
        assert second["nextPageToken"] == ""
        assert {task["id"] for task in first["tasks"] + second["tasks"]} == {*completed, running_id}

        filtered = (
            await _rpc(
                client,
                "ListTasks",
                {"status": "TASK_STATE_COMPLETED", "contextId": finished["contextId"]},
            )
        )["result"]
        assert [task["id"] for task in filtered["tasks"]] == [finished["id"]]
        assert filtered["nextPageToken"] == ""
        assert filtered["pageSize"] == 50
    assert calls == [False, False, False, False, True]
