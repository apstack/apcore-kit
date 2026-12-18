"""Verify reuse of an identity-bound media store through Python MCP and A2A.

With compatible apcore and apcore-kit[mcp,a2a] installed, run
`python scripts/verify-media-pilots.py`. The A2A URL is fixture metadata;
both protocol requests run in process and the URL is never fetched.
Use `--artifact-ref` with the matching Core candidate to verify the typed reference.
"""

import argparse
import asyncio
import base64
import time
from collections.abc import AsyncIterator
from contextlib import asynccontextmanager
from typing import Annotated, Any

import httpx
from apcore import APCore, APCoreOptions, Identity
from apcore.audit import InMemoryAuditSink
from apcore_kit._internal.surface_executor import compile_authenticated_entry
from apcore_kit.a2a import A2AServerFactory, ArtifactLinkPolicy, HostedArtifact
from apcore_kit.config import ACL, ACLAuthorizer, ACLRule
from apcore_kit.mcp import APCoreMCP, MCPArtifactStore
from apcore_kit.mcp.artifacts import ARTIFACT_URI_PREFIX
from mcp.client.session import ClientSession
from mcp.client.streamable_http import streamable_http_client
from mcp.shared.exceptions import MCPError
from mcp.types import BlobResourceContents, ResourceLink
from pydantic import BaseModel, Field, WithJsonSchema
from starlette.types import ASGIApp

MODULE_ID = "media.preview"
HOST = "downloads.example.test"
PAYLOAD = b"an authorized preview\n"
FILENAME = "preview.txt"
MEDIA_TYPE = "text/plain"
OWNER = Identity("viewer", "agent", issuer="fixture-issuer", scopes=("render",))
FOREIGN = Identity("viewer", "agent", issuer="other-issuer", scopes=("render",))


class Authenticator:
    def authenticate(self, headers: dict[str, str]) -> Identity | None:
        return {"Bearer owner": OWNER, "Bearer foreign": FOREIGN}.get(
            headers.get("authorization", "")
        )

    def security_schemes(self) -> dict[str, dict[str, str]]:
        return {"bearer": {"type": "http", "scheme": "bearer"}}


class Preview(BaseModel):
    artifact: Annotated[
        str, Field(json_schema_extra={"x-mcp-artifact": True, "x-a2a-artifact": True})
    ]


class ReferencePreview(BaseModel):
    artifact: Annotated[
        dict[str, Any],
        WithJsonSchema(
            {
                "type": "object",
                "x-artifact-ref": True,
                "x-media-types": [MEDIA_TYPE],
                "x-max-bytes": 1024,
                "x-mcp-artifact": True,
                "x-a2a-artifact": True,
            }
        ),
    ]


@asynccontextmanager
async def mcp_session(app: ASGIApp, credential: str) -> AsyncIterator[ClientSession]:
    async with (
        httpx.AsyncClient(
            transport=httpx.ASGITransport(app=app),
            headers={"Authorization": f"Bearer {credential}"},
        ) as http_client,
        streamable_http_client(
            "http://localhost/mcp/", http_client=http_client, terminate_on_close=False
        ) as (read, write),
        ClientSession(read, write) as session,
    ):
        await session.initialize()
        yield session


async def check_mcp(
    mcp: APCoreMCP, expected: dict[str, Any], *, uri: str, project_link: bool
) -> None:
    async with mcp.async_serve() as app:
        async with mcp_session(app, "owner") as session:
            result = await session.call_tool(MODULE_ID, {})
            assert not result.is_error and result.structured_content == expected
            links = [part for part in result.content if isinstance(part, ResourceLink)]
            if project_link:
                (link,) = links
                assert str(link.uri) == uri
                assert (link.name, link.mime_type, link.size) == (
                    FILENAME,
                    MEDIA_TYPE,
                    len(PAYLOAD),
                )
                (resource,) = (await session.read_resource(uri)).contents
                assert isinstance(resource, BlobResourceContents)
                assert (
                    resource.mime_type == MEDIA_TYPE
                    and base64.b64decode(resource.blob) == PAYLOAD
                )
            else:
                assert not links
        async with mcp_session(app, "foreign") as session:
            result = await session.call_tool(MODULE_ID, {})
            assert not result.is_error and result.structured_content == expected
            assert not any(isinstance(part, ResourceLink) for part in result.content)
            try:
                await session.read_resource(uri)
            except MCPError as error:
                assert "Artifact not found" in error.error.message
            else:
                raise AssertionError("The foreign authority read the MCP resource")


async def a2a_parts(client: httpx.AsyncClient, credential: str) -> list[dict[str, Any]]:
    response = await client.post(
        "/",
        headers={"Authorization": f"Bearer {credential}", "A2A-Version": "1.0"},
        json={
            "jsonrpc": "2.0",
            "id": 1,
            "method": "SendMessage",
            "params": {
                "message": {
                    "messageId": "request",
                    "role": "ROLE_USER",
                    "parts": [{"text": "{}"}],
                    "metadata": {"skillId": MODULE_ID},
                }
            },
        },
    )
    response.raise_for_status()
    body = response.json()
    assert "result" in body, body
    return body["result"]["task"]["artifacts"][0]["parts"]


async def main(*, canonical: bool, mismatch: bool) -> None:
    auth = Authenticator()
    ttl = 60
    expires_at = time.time() + ttl
    store = MCPArtifactStore(max_bytes=1024, ttl_seconds=ttl)
    artifact_id = store.put(PAYLOAD, name=FILENAME, mime_type=MEDIA_TYPE, owner=OWNER)
    url = f"https://{HOST}/previews/{artifact_id}"
    resolved: list[tuple[str, Identity]] = []
    reference = None
    if canonical:
        from apcore.artifacts import ArtifactRef, read_artifact

        reference = ArtifactRef(
            id=artifact_id, media_type=MEDIA_TYPE, size_bytes=len(PAYLOAD)
        )

    async def resolve(opaque_id: str, identity: Identity) -> HostedArtifact | None:
        resolved.append((opaque_id, identity))
        if reference is not None:
            if opaque_id != reference.id:
                return None
            content = await read_artifact(reference, identity, store, max_bytes=1024)
            if content is None:
                return None
            assert content.content == PAYLOAD
            return HostedArtifact(
                url,
                FILENAME,
                content.ref.media_type,
                content.ref.size_bytes,
                expires_at,
            )
        artifact = store.read_uri(ARTIFACT_URI_PREFIX + opaque_id, identity)
        if artifact is None:
            return None
        return HostedArtifact(
            url, artifact.name, artifact.mime_type, len(artifact.content), expires_at
        )

    rules = [
        ACLRule(
            callers=["@external"],
            targets=[MODULE_ID],
            effect="allow",
            conditions={"scopes": ["render"]},
        ),
        # Advertise the capability publicly. The store still requires the bound authority.
        ACLRule(callers=["@external"], targets=[MODULE_ID], effect="allow"),
    ]
    authorizer = ACLAuthorizer(ACL(rules, default_effect="deny"))
    audit = InMemoryAuditSink()
    core = APCore(options=APCoreOptions(authorizer=authorizer, audit_sink=audit))

    if reference is not None:
        declared = (
            reference.model_copy(update={"size_bytes": len(PAYLOAD) + 1})
            if mismatch
            else reference
        )
        typed_preview = ReferencePreview(artifact=declared.model_dump())
        if mismatch:
            assert await read_artifact(declared, OWNER, store) is None

        @core.module(
            MODULE_ID, description="Return an authorized preview", tags=["media"]
        )
        def typed() -> ReferencePreview:
            return typed_preview

        expected = typed_preview.model_dump()
    else:

        @core.module(
            MODULE_ID, description="Return an authorized preview", tags=["media"]
        )
        def preview() -> Preview:
            return Preview(artifact=artifact_id)

        expected = {"artifact": artifact_id}

    entry = compile_authenticated_entry(
        core.registry, authorizer=authorizer, audit_sink=audit, authenticator=auth
    )
    try:
        async with asyncio.timeout(15):
            mcp = APCoreMCP(
                entry,
                authenticator=auth,
                artifact_store=store,
                async_tasks=False,
            )
            await check_mcp(
                mcp,
                expected,
                uri=ARTIFACT_URI_PREFIX + artifact_id,
                project_link=not mismatch,
            )
            a2a, _ = A2AServerFactory().create(
                core.registry,
                entry,
                name="Media fixture",
                description="Local fixture",
                version="1",
                url="https://agent.example.test",
                auth=auth,
                artifact_links=ArtifactLinkPolicy(resolve, {HOST}, max_bytes=1024),
            )
            async with (
                a2a.router.lifespan_context(a2a),
                httpx.AsyncClient(
                    transport=httpx.ASGITransport(app=a2a), base_url="http://localhost"
                ) as client,
            ):
                data = {"data": expected}
                owner_parts = [data]
                if not mismatch:
                    owner_parts.append(
                        {"url": url, "filename": FILENAME, "mediaType": MEDIA_TYPE}
                    )
                assert await a2a_parts(client, "owner") == owner_parts
                assert await a2a_parts(client, "foreign") == [data]
            assert resolved == [(artifact_id, OWNER), (artifact_id, FOREIGN)]
    finally:
        await entry.close()
        await core.shutdown()
    if mismatch:
        print(
            "MCP and A2A withheld links for mismatched artifact metadata and kept the structured result."
        )
    else:
        print(
            "MCP read the authorized bytes and A2A emitted an authorized link from one identity-bound store."
        )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--artifact-ref", action="store_true", help="Use the Core reference contract"
    )
    parser.add_argument(
        "--mismatch", action="store_true", help="Check metadata mismatch handling"
    )
    options = parser.parse_args()
    if options.mismatch and not options.artifact_ref:
        parser.error("--mismatch requires --artifact-ref")
    asyncio.run(main(canonical=options.artifact_ref, mismatch=options.mismatch))
