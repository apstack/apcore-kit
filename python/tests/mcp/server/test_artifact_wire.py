"""Exercise the opted-in artifact pilot through the MCP HTTP entry point."""

from __future__ import annotations

import base64
import json

import httpx
import pytest
from apcore import Executor, Identity, Registry
from apcore.audit import InMemoryAuditSink
from apcore_kit.config import ACL, ACLAuthorizer, ACLRule

from apcore_kit.mcp import APCoreMCP, MCPArtifactStore
from tests.mcp.server.test_scoped_approval_wire import _HttpSession


@pytest.mark.parametrize("artifact_mode", ["legacy", "reference", "downgrade"])
async def test_tool_link_and_binary_read_require_the_registered_authority(artifact_mode: str):
    owner = Identity("owner", "agent", issuer="test", scopes=("render",))
    guest = Identity("guest", "agent", issuer="test", scopes=("render",))
    store = MCPArtifactStore(max_bytes=1024)
    payload = b"image bytes"
    artifact_id = store.put(payload, name="preview.png", mime_type="image/png", owner=owner)
    downgrade_artifact = artifact_mode == "downgrade"
    reference_size = 1 if downgrade_artifact else len(payload)
    reference = {"id": artifact_id, "media_type": "image/png", "size_bytes": reference_size}

    class Authenticator:
        def authenticate(self, headers):
            return {"Bearer owner": owner, "Bearer guest": guest}.get(headers.get("authorization"))

    class Preview:
        description = "Return a generated preview"
        input_schema = {"type": "object", "properties": {}}
        output_schema = {
            "type": "object",
            "properties": {"artifact": {"type": "string", "x-mcp-artifact": True}},
            "required": ["artifact"],
        }
        if artifact_mode != "legacy":
            output_schema["properties"]["artifact"] = {
                "x-artifact-ref": True,
                "x-max-bytes": reference_size,
                "x-mcp-artifact": True,
            }

        async def execute(self, _inputs, _context):
            return {"artifact": artifact_id if artifact_mode in ("legacy", "downgrade") else reference}

    registry = Registry()
    registry.register("media.preview", Preview())
    acl = ACL(
        [ACLRule(callers=["@external"], targets=["media.preview"], effect="allow", conditions={"scopes": ["render"]})],
        default_effect="deny",
    )
    executor = Executor(registry, governed=True, authorizer=ACLAuthorizer(acl), audit_sink=InMemoryAuditSink())
    mcp = APCoreMCP(executor, authenticator=Authenticator(), artifact_store=store, async_tasks=False)
    async with mcp.async_serve() as app, httpx.AsyncClient(
        transport=httpx.ASGITransport(app=app), base_url="http://localhost",
    ) as client:
        owner_session = _HttpSession(client, "Bearer owner")
        guest_session = _HttpSession(client, "Bearer guest")
        await owner_session.initialize()
        await guest_session.initialize()
        call = {"name": "media.preview", "arguments": {}}
        result = await owner_session.request("tools/call", call)
        if downgrade_artifact:
            assert result["isError"]
            assert [item["type"] for item in result["content"]] == ["text"]
            assert "Schema validation failed" in result["content"][0]["text"]
            assert "/artifact" in result["content"][0]["text"]
            assert artifact_id not in json.dumps(result)
            return
        assert not result["isError"]
        expected = {"artifact": reference if artifact_mode == "reference" else artifact_id}
        assert result["structuredContent"] == expected
        assert json.loads(result["content"][0]["text"]) == expected
        link = result["content"][1]
        assert link["type"] == "resource_link"
        assert link["name"] == "preview.png"
        assert link["mimeType"] == "image/png"
        assert "blob" not in link

        read = {"uri": link["uri"]}
        binary = (await owner_session.request("resources/read", read))["contents"][0]
        assert binary["mimeType"] == "image/png"
        assert base64.b64decode(binary["blob"]) == payload

        guest_result = await guest_session.request("tools/call", call)
        assert [item["type"] for item in guest_result["content"]] == ["text"]
        denied = await client.post("/mcp/", headers=guest_session.headers, json={
            "jsonrpc": "2.0", "method": "resources/read", "params": read, "id": 99,
        })
        body = denied.json() if denied.headers["content-type"].startswith("application/json") else json.loads(
            next(line[6:] for line in denied.text.splitlines() if line.startswith("data: "))
        )
        assert "error" in body
        assert "blob" not in denied.text
