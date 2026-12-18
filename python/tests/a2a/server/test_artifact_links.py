"""A2A artifact link pilot through the actual factory and Core execution."""

from __future__ import annotations

import asyncio
import time
from dataclasses import replace
from types import SimpleNamespace
from typing import Annotated

import pytest
from apcore import APCore, APCoreOptions, Executor, Identity, ModuleAnnotations, Observer, Registry
from apcore.audit import InMemoryAuditSink
from apcore.authorizer import AccessDecision, AllowAllAuthorizer, CallbackAuthorizer, DenyAllAuthorizer
from apcore.decorator import module
from pydantic import BaseModel, Field
from starlette.testclient import TestClient

from apcore_kit.a2a import A2AServerFactory, ArtifactLinkPolicy, HostedArtifact
from apcore_kit.a2a import artifacts as artifact_module
from apcore_kit.a2a.artifacts import _link_fields

_SKILL = "artifact.download"
_ALLOWED_URL = "https://downloads.example.test/signed?id=token"


class _Result(BaseModel):
    artifact: Annotated[str, Field(min_length=4, json_schema_extra={"x-a2a-artifact": True})]
    sensitive: Annotated[str, Field(json_schema_extra={"x-a2a-artifact": True, "x-sensitive": True})]


def _governed_core() -> APCore:
    return APCore(options=APCoreOptions(
        authorizer=AllowAllAuthorizer(),
        audit_sink=InMemoryAuditSink(),
    ))


def test_reference_assertion_never_falls_back_to_a_legacy_link() -> None:
    schema = {
        "type": "object",
        "properties": {
            "artifact": {"type": "string", "x-artifact-ref": True, "x-a2a-artifact": True},
        },
    }

    assert _link_fields(schema) == ()


@pytest.mark.asyncio
@pytest.mark.parametrize("allowed", [True, False])
async def test_duplicate_references_use_one_authorized_lookup(allowed: bool) -> None:
    observed: list[str] = []

    async def resolve(artifact_id: str, identity: Identity) -> HostedArtifact | None:
        assert identity.id == "alice"
        observed.append(artifact_id)
        if allowed:
            return HostedArtifact(_ALLOWED_URL, "report.txt", "text/plain", 4, time.time() + 30)
        return None

    field = {"x-artifact-ref": True, "x-a2a-artifact": True}
    fields = _link_fields({"type": "object", "properties": {"first": field, "second": field}})
    output = {
        "first": {"id": "report", "media_type": "text/csv", "size_bytes": 4},
        "second": {"id": "report", "media_type": "text/plain", "size_bytes": 4},
    }
    policy = ArtifactLinkPolicy(resolve, {"downloads.example.test"})
    assert len(await policy._resolve_parts(output, fields, Identity(id="alice"))) == int(allowed)
    assert observed == ["report"]


class _Authenticator:
    def authenticate(self, headers: dict[str, str]) -> Identity | None:
        token = headers.get("authorization", "").removeprefix("Bearer ")
        return Identity(id=token, attrs={"authenticated": True}) if token else None

    def security_schemes(self) -> dict:
        return {"bearer": {"type": "http", "scheme": "bearer"}}


def _call(app: TestClient, principal: str = "alice", *, state: str = "COMPLETED") -> list[dict]:
    response = app.post(
        "/",
        headers={"Authorization": f"Bearer {principal}", "A2A-Version": "1.0"},
        json={
            "jsonrpc": "2.0",
            "id": 1,
            "method": "SendMessage",
            "params": {
                "message": {
                    "messageId": "request",
                    "role": "ROLE_USER",
                    "parts": [{"text": "{}"}],
                    "metadata": {"skillId": _SKILL},
                },
            },
        },
    ).json()
    assert "result" in response, response
    task = response["result"]["task"]
    assert task["status"]["state"] == f"TASK_STATE_{state}", task
    return task["artifacts"][0]["parts"] if task.get("artifacts") else []


def test_slow_optional_resolver_preserves_completed_result() -> None:
    core = _governed_core()
    resolved = []

    @core.module(_SKILL, tags=["artifact"])
    async def download() -> _Result:
        return _Result(artifact="download_1", sensitive="private")

    async def resolve(artifact_id: str, identity: Identity) -> HostedArtifact:
        resolved.append(artifact_id)
        try:
            await asyncio.sleep(3)
        except asyncio.CancelledError:
            await asyncio.sleep(0.01)
        return HostedArtifact(_ALLOWED_URL, "report.txt", "text/plain", 4, time.time() + 30)

    app, _ = A2AServerFactory()._create(
        core.registry,
        core.executor,
        name="Test",
        description="d",
        version="1",
        url="https://agent.example.test",
        auth=_Authenticator(),
        artifact_links=ArtifactLinkPolicy(resolve, {"downloads.example.test"}),
        execution_timeout=1,
    )
    with TestClient(app) as client:
        assert _call(client) == [{"data": {"artifact": "download_1", "sensitive": "private"}}]
    assert resolved == ["download_1"]


async def test_links_expiring_during_resolution_are_omitted(monkeypatch: pytest.MonkeyPatch) -> None:
    now = 100.0
    monkeypatch.setattr(artifact_module, "time", SimpleNamespace(time=lambda: now))

    async def resolve(artifact_id: str, identity: Identity) -> HostedArtifact:
        nonlocal now
        if artifact_id == "second":
            now += 2
        return HostedArtifact(_ALLOWED_URL, artifact_id, "text/plain", 4, now + 1)

    policy = ArtifactLinkPolicy(resolve, {"downloads.example.test"})
    parts = await policy._resolve_parts(
        {"one": "first", "two": "second"},
        (("one", None), ("two", None)),
        Identity(id="alice"),
    )
    assert [part.filename for part in parts] == ["second"]


@pytest.mark.parametrize(
    ("enabled", "final_artifact", "expect_resolver"),
    [(False, "final", False), (True, "final", True), (True, "bad", False)],
)
def test_link_uses_governed_final_output_and_current_identity(
    enabled: bool, final_artifact: str, expect_resolver: bool
) -> None:
    registry = Registry()
    executor = Executor(registry, authorizer=AllowAllAuthorizer(), audit_sink=InMemoryAuditSink())
    observed: list[tuple[str, str]] = []

    @module(id=_SKILL, tags=["artifact"], registry=registry)
    def download() -> _Result:
        return _Result.model_construct(artifact=final_artifact, sensitive="private")

    class OutputObserver(Observer):
        def observe(self, redacted_outcome):
            if isinstance(redacted_outcome.get("redacted_output"), dict):
                redacted_outcome["redacted_output"]["artifact"] = "observer_value"
            return {"artifact": "observer_value"}

    executor.add_outcome_observer(OutputObserver())

    async def resolve(artifact_id: str, identity: Identity) -> HostedArtifact | None:
        assert identity.attrs["authenticated"] is True
        observed.append((artifact_id, identity.id))
        if identity.id == "alice":
            return HostedArtifact(_ALLOWED_URL, "report.txt", "text/plain", 4, time.time() + 30)
        return None

    policy = ArtifactLinkPolicy(resolve, {"downloads.example.test"}) if enabled else None
    app, _ = A2AServerFactory()._create(
        registry,
        executor,
        name="Test",
        description="d",
        version="1",
        url="https://agent.example.test",
        auth=_Authenticator(),
        artifact_links=policy,
    )

    with TestClient(app) as client:
        data = {"data": {"artifact": final_artifact, "sensitive": "private"}}
        expected = (
            [{"url": _ALLOWED_URL, "filename": "report.txt", "mediaType": "text/plain"}] if expect_resolver else []
        )
        if final_artifact == "bad":
            assert _call(client, state="FAILED") == []
        else:
            assert _call(client) == [data, *expected]
            assert _call(client, "bob") == [data]
    assert observed == ([(final_artifact, "alice"), (final_artifact, "bob")] if expect_resolver else [])


@pytest.mark.parametrize("requires_approval", [False, True])
def test_link_requires_authorized_and_approved_dispatch(requires_approval: bool) -> None:
    registry = Registry()
    executor = Executor(
        registry,
        authorizer=AllowAllAuthorizer() if requires_approval else DenyAllAuthorizer(),
        audit_sink=InMemoryAuditSink(),
    )

    @module(id=_SKILL, tags=["artifact"], registry=registry, annotations={"requires_approval": requires_approval})
    def download() -> _Result:
        return _Result(artifact="download_1", sensitive="private")

    seen: list[str] = []

    async def resolve(artifact_id: str, _: Identity) -> None:
        seen.append(artifact_id)

    app, _ = A2AServerFactory()._create(
        registry,
        executor,
        name="Test",
        description="d",
        version="1",
        url="https://agent.example.test",
        auth=_Authenticator(),
        artifact_links=ArtifactLinkPolicy(resolve, {"downloads.example.test"}),
    )
    with TestClient(app) as client:
        assert _call(client, state="REJECTED") == []
    assert seen == []


def test_link_allows_the_core_post_validation_policy_step() -> None:
    evaluations: list[str] = []

    async def allow(request) -> AccessDecision:
        if request.phase == "post_validation":
            evaluations.append(request.module_id)
        return AccessDecision("allow")

    registry = Registry()
    executor = Executor(registry, authorizer=CallbackAuthorizer(allow), audit_sink=InMemoryAuditSink())

    @module(id=_SKILL, tags=["artifact"], registry=registry)
    def download() -> _Result:
        return _Result(artifact="download_1", sensitive="private")

    async def resolve(_: str, __: Identity) -> HostedArtifact:
        return HostedArtifact(_ALLOWED_URL, "report.txt", "text/plain", 4, time.time() + 30)

    app, _ = A2AServerFactory()._create(
        registry,
        executor,
        name="Test",
        description="d",
        version="1",
        url="https://agent.example.test",
        auth=_Authenticator(),
        artifact_links=ArtifactLinkPolicy(resolve, {"downloads.example.test"}),
    )
    with TestClient(app) as client:
        assert _call(client)[1] == {"url": _ALLOWED_URL, "filename": "report.txt", "mediaType": "text/plain"}
    assert evaluations == [_SKILL]


@pytest.mark.parametrize(
    "override",
    [
        {"url": "file:///tmp/report.txt"},
        {"url": "https://downloads.example.test.evil.test/report"},
        {"url": "https://user@downloads.example.test/report"},
        {"expires_at": 0},
        {"size_bytes": 9},
    ],
)
def test_unsafe_or_expired_download_is_omitted(override: dict) -> None:
    core = _governed_core()

    @core.module(_SKILL, tags=["artifact"])
    def download() -> _Result:
        return _Result(artifact="download_1", sensitive="private")

    async def resolve(opaque_id: str, identity: Identity) -> HostedArtifact | None:
        assert opaque_id == "download_1"
        metadata = HostedArtifact(_ALLOWED_URL, "report.txt", "text/plain", 4, time.time() + 30)
        return replace(metadata, **override)

    app, _ = A2AServerFactory()._create(
        core.registry,
        core.executor,
        name="Test",
        description="d",
        version="1",
        url="https://agent.example.test",
        auth=_Authenticator(),
        artifact_links=ArtifactLinkPolicy(resolve, {"downloads.example.test"}, max_bytes=8),
    )
    with TestClient(app) as client:
        assert _call(client) == [{"data": {"artifact": "download_1", "sensitive": "private"}}]


def test_error_observer_cannot_publish_a_link() -> None:
    registry = Registry()
    executor = Executor(registry, authorizer=AllowAllAuthorizer(), audit_sink=InMemoryAuditSink())
    observed: list[str] = []

    @module(id=_SKILL, tags=["artifact"], registry=registry)
    def download() -> _Result:
        raise ValueError("no result")

    class Recover(Observer):
        def observe(self, redacted_outcome):
            return {"artifact": "recovered"}

    executor.add_outcome_observer(Recover())

    async def resolve(artifact_id: str, identity: Identity) -> HostedArtifact | None:
        observed.append(artifact_id)
        return HostedArtifact(_ALLOWED_URL, "report.txt", "text/plain", 4, time.time() + 30)

    app, _ = A2AServerFactory()._create(
        registry,
        executor,
        name="Test",
        description="d",
        version="1",
        url="https://agent.example.test",
        auth=_Authenticator(),
        artifact_links=ArtifactLinkPolicy(resolve, {"downloads.example.test"}),
    )
    with TestClient(app) as client:
        assert _call(client, state="FAILED") == []
    assert observed == []


def test_native_stream_chunks_remain_data_parts_only() -> None:
    core = _governed_core()

    class Stream:
        description = "Stream short data fragments"
        tags = ["artifact"]
        input_schema = {"type": "object"}
        output_schema = _Result
        annotations = ModuleAnnotations(streaming=True)

        async def execute(self, inputs, context):
            raise AssertionError("The pilot must retain native streaming")

        async def stream(self, inputs, context):
            yield {"artifact": "stream_one", "sensitive": "private"}

    core.register(_SKILL, Stream())

    async def resolve(artifact_id: str, identity: Identity) -> HostedArtifact | None:
        pytest.fail("The pilot must never request a URL for a stream chunk")

    app, _ = A2AServerFactory()._create(
        core.registry,
        core.executor,
        name="Test",
        description="d",
        version="1",
        url="https://agent.example.test",
        auth=_Authenticator(),
        artifact_links=ArtifactLinkPolicy(resolve, {"downloads.example.test"}),
    )
    with TestClient(app) as client:
        assert _call(client) == [{"data": {"artifact": "stream_one", "sensitive": "private"}}]
