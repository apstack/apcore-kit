"""Real A2A JSON-RPC factory requests with both supported protocol dialects."""

import asyncio
import json

import httpx
import pytest
from a2a.server.tasks.inmemory_task_store import InMemoryTaskStore
from a2a.types import TaskState
from apcore import APCore, APCoreOptions, AllowAllAuthorizer, Identity, InMemoryAuditSink, ModuleAnnotations
from apcore.audit import AuditAck, AuditRecord

from apcore_kit.a2a.server.factory import A2AServerFactory

SKILL = "wire.echo"


class _BearerAuthenticator:
    def authenticate(self, headers: dict[str, str]) -> Identity | None:
        token = headers.get("authorization", "").removeprefix("Bearer ")
        return Identity(id=token) if token else None

    def security_schemes(self) -> dict:
        return {"bearerAuth": {"type": "http", "scheme": "bearer"}}


def _app(sink=None, audit_failure_policy="fail_closed", *, task_store=None, wrap_executor=False):
    core = APCore(options=APCoreOptions(
        authorizer=AllowAllAuthorizer(),
        audit_sink=sink if sink is not None else InMemoryAuditSink(),
        audit_failure_policy=audit_failure_policy,
    ))
    calls: list[bool] = []
    waiting = asyncio.Event()

    @core.module(SKILL, tags=["wire"])
    async def echo(wait: bool = False) -> dict:
        calls.append(wait)
        if wait:
            waiting.set()
            await asyncio.Future()
        return {"echo": True}

    class DelegatingExecutor:
        def __init__(self, executor):
            self._executor = executor

        def __getattr__(self, name):
            return getattr(self._executor, name)

    executor = DelegatingExecutor(core.executor) if wrap_executor else core.executor
    app, _ = A2AServerFactory()._create(
        core.registry,
        executor,
        name="Interop",
        description="A2A echo",
        version="1",
        url="http://wire.test/",
        auth=_BearerAuthenticator(),
        task_store=task_store,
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


@pytest.mark.parametrize("legacy", [False, True])
@pytest.mark.parametrize("wrap_executor", [False, True])
@pytest.mark.parametrize(
    ("failure_policy", "phase", "state", "audit_status"),
    [
        ("fail_closed", "intent", "failed", "reservation_failed"),
        ("fail_closed", "outcome", "failed", "post_commit_failed"),
        ("fail_open", "outcome", "completed", "dropped_fail_open"),
    ],
)
async def test_terminal_audit_survives_send_and_get(legacy, failure_policy, phase, state, audit_status, wrap_executor):
    class Sink(InMemoryAuditSink):
        async def record(self, entry: AuditRecord) -> AuditAck:
            await super().record(entry)
            return AuditAck(entry.phase != phase, entry.audit_id)

    sink = Sink()
    app, calls, _ = _app(sink, failure_policy, wrap_executor=wrap_executor)
    message = _message("audit", legacy=legacy)
    message["metadata"]["apcore"] = {"idempotency_key": "wire-audit"}
    version = None if legacy else "1.0"
    send = "message/send" if legacy else "SendMessage"
    get = "tasks/get" if legacy else "GetTask"
    async with httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://wire.test") as client:
        sent = (await _rpc(client, send, {"message": message}, version=version))["result"]
        terminal = sent if legacy else sent["task"]
        assert terminal["status"]["state"] == (state if legacy else f"TASK_STATE_{state.upper()}")
        queried = (await _rpc(client, get, {"id": terminal["id"]}, version=version))["result"]
        foreign = await _rpc(client, get, {"id": terminal["id"]}, version=version, owner="another")
    assert "error" in foreign
    audit = terminal["metadata"]["apcore"]
    assert queried["metadata"]["apcore"] == audit
    if state == "completed":
        assert terminal["artifacts"]
    data = audit["audit_diagnostic" if state == "completed" else "recovery"]
    record = next(entry for entry in sink.records if entry.phase == phase)
    assert data == {
        **(
            {"error_code": "AUDIT_RESERVATION_FAILED" if phase == "intent" else "AUDIT_POST_COMMIT_FAILED"}
            if state == "failed" else {}
        ),
        "audit_id": record.audit_id,
        "attempt_id": record.attempt_id,
        "trace_id": record.trace_id,
        "idempotency_key": "wire-audit",
        "execution_state": "not_executed" if phase == "intent" else "executed",
        "commit_state": "not_applicable",
        "executed": phase != "intent",
        "audit_status": audit_status,
        "module_outcome": "unknown" if phase == "intent" else "ok",
        "module_error_code": None,
        "retryable": False,
    }
    assert len(calls) == int(phase != "intent")


@pytest.mark.parametrize("acknowledged", [False, True])
async def test_cancel_waits_for_audit_settlement_and_persists_unknown_state(acknowledged):
    settling = asyncio.Event()
    finish_audit = asyncio.Event()

    class Sink(InMemoryAuditSink):
        async def record(self, entry: AuditRecord) -> AuditAck:
            await super().record(entry)
            if entry.phase == "intent":
                return AuditAck(True, entry.audit_id)
            settling.set()
            await finish_audit.wait()
            return AuditAck(acknowledged, entry.audit_id)

    sink = Sink()
    app, calls, waiting = _app(sink)
    transport = httpx.ASGITransport(app=app)
    async with httpx.AsyncClient(transport=transport, base_url="http://wire.test") as client:
        message = _message("audit-cancel", wait=True)
        response = await _rpc(client, "SendMessage", {
            "message": message, "configuration": {"returnImmediately": True},
        })
        task_id = response["result"]["task"]["id"]
        await asyncio.wait_for(waiting.wait(), 2)
        cancellation = asyncio.create_task(_rpc(client, "CancelTask", {"id": task_id}))
        try:
            await asyncio.wait_for(settling.wait(), 2)
            assert not cancellation.done()
        finally:
            finish_audit.set()
        result = (await asyncio.wait_for(cancellation, 2))["result"]
        persisted = (await _rpc(client, "GetTask", {"id": task_id}))["result"]
    assert result["status"]["state"] == persisted["status"]["state"] == "TASK_STATE_CANCELED"
    recovery = result["metadata"]["apcore"]["recovery"]
    assert persisted["metadata"]["apcore"]["recovery"] == recovery
    assert recovery["error_code"] == ("EXECUTION_CANCELLED" if acknowledged else "AUDIT_POST_COMMIT_FAILED")
    assert recovery["audit_status"] == ("recorded" if acknowledged else "post_commit_failed")
    assert recovery["audit_id"] == sink.records[-1].audit_id
    assert recovery["execution_state"] == "unknown"
    assert recovery["executed"] is None
    assert recovery["module_outcome"] == "cancelled"
    assert recovery["retryable"] is False
    assert calls == [True]


@pytest.mark.parametrize("legacy", [False, True])
@pytest.mark.parametrize("streaming", [False, True])
async def test_audit_recovery_survives_jsonrpc_store_error(legacy, streaming):
    class Sink(InMemoryAuditSink):
        async def record(self, entry: AuditRecord) -> AuditAck:
            await super().record(entry)
            return AuditAck(entry.phase == "intent")

    class Store(InMemoryTaskStore):
        async def save(self, task, context):
            if task.status.state == TaskState.TASK_STATE_FAILED:
                raise OSError("private persistence detail")
            await super().save(task, context)

    sink = Sink()
    app, calls, _ = _app(sink, task_store=Store())
    message = _message("rpc-audit", legacy=legacy)
    transport = httpx.ASGITransport(app=app)
    async with httpx.AsyncClient(transport=transport, base_url="http://wire.test") as client:
        if streaming:
            headers = {"Authorization": "Bearer alice", "Accept": "application/json, text/event-stream"}
            if not legacy:
                headers["A2A-Version"] = "1.0"
            response = await client.post(
                "/",
                headers=headers,
                json={
                    "jsonrpc": "2.0", "id": 17,
                    "method": "message/stream" if legacy else "SendStreamingMessage",
                    "params": {"message": message},
                },
            )
            assert response.headers["content-type"].startswith("text/event-stream")
            frames = [json.loads(line[6:]) for line in response.text.splitlines() if line.startswith("data: ")]
            payload = next(frame for frame in frames if "error" in frame)
        else:
            payload = await _rpc(
                client, "message/send" if legacy else "SendMessage", {"message": message},
                version=None if legacy else "1.0", request_id=17,
            )
    assert payload["id"] == 17
    assert payload["error"]["code"] == -32603
    assert "private persistence detail" not in payload["error"]["message"]
    recovery = payload["error"]["data"]
    assert recovery["error_code"] == "AUDIT_POST_COMMIT_FAILED"
    assert recovery["audit_id"] == sink.records[-1].audit_id
    assert recovery["executed"] is True
    assert recovery["retryable"] is False
    assert len(calls) == 1


async def test_native_a2a_stream_emits_recovery_after_the_first_artifact():
    class Sink(InMemoryAuditSink):
        async def record(self, entry: AuditRecord) -> AuditAck:
            await super().record(entry)
            return AuditAck(entry.phase == "intent")

    class StreamSkill:
        description = "Return a partial artifact"
        annotations = ModuleAnnotations(streaming=True)
        input_schema = {"type": "object"}
        output_schema = {"type": "object", "properties": {"value": {"type": "integer"}}}

        async def execute(self, inputs, context):
            raise AssertionError("Expected to dispatch the stream")

        async def stream(self, inputs, context):
            yield {"value": 42}

    sink = Sink()
    core = APCore(options=APCoreOptions(authorizer=AllowAllAuthorizer(), audit_sink=sink))
    core.registry.register(SKILL, StreamSkill())
    app, _ = A2AServerFactory()._create(
        core.registry, core.executor, name="Interop", description="A2A stream", version="1",
        url="http://wire.test/", auth=_BearerAuthenticator(),
    )
    transport = httpx.ASGITransport(app=app)
    async with httpx.AsyncClient(transport=transport, base_url="http://wire.test") as client:
        response = await client.post(
            "/",
            headers={
                "Authorization": "Bearer alice", "A2A-Version": "1.0",
                "Accept": "application/json, text/event-stream",
            },
            json={"jsonrpc": "2.0", "id": 5, "method": "SendStreamingMessage",
                  "params": {"message": _message("native-stream")}},
        )
    frames = [json.loads(line[6:])["result"] for line in response.text.splitlines() if line.startswith("data: ")]
    assert frames[1]["artifactUpdate"]["artifact"]["parts"] == [{"data": {"value": 42}}]
    terminal = frames[-1]["statusUpdate"]
    assert terminal["status"]["state"] == "TASK_STATE_FAILED"
    recovery = terminal["metadata"]["apcore"]["recovery"]
    assert recovery["audit_id"] == sink.records[-1].audit_id
    assert recovery["error_code"] == "AUDIT_POST_COMMIT_FAILED"
    assert recovery["executed"] is True
    assert recovery["retryable"] is False
