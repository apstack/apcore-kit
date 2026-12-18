"""Manifest search projects the originating caller's view through Kit App."""

import pytest

from apcore import AllowAllAuthorizer, InMemoryAuditSink, ModuleAnnotations, Registry
from apcore.errors import SchemaValidationError
from apcore_kit.app import create_app
from apcore_kit.config import ACL, ACLRule


class Module:
    input_schema = {"type": "object"}
    output_schema = {"type": "object"}
    description = "Test module"
    annotations = ModuleAnnotations()

    async def execute(self, inputs, context):
        pytest.fail("Discovery must not enter a module")


@pytest.mark.asyncio
async def test_manifest_search_preserves_originating_visibility() -> None:
    registry = Registry()
    for module_id in ("demo.visible", "demo.private"):
        registry.register(module_id, Module())
    acl = ACL([
        ACLRule(["@external"], ["system.manifest.search"], "allow"),
        ACLRule(["@external"], ["demo.visible"], "allow", conditions={"max_call_depth": 1}),
        ACLRule(["system.manifest.search"], ["demo.private"], "allow"),
    ])
    app = create_app(registry=registry, acl=acl, audit_sink=InMemoryAuditSink(), enable_sys_modules=True)
    try:
        result = await app.call_async("system.manifest.search", {"prefix": "demo."})
        assert [item["module_id"] for item in result["items"]] == ["demo.visible"]
        assert result["next_cursor"] is None
    finally:
        app.close()


@pytest.mark.asyncio
async def test_manifest_search_rejects_null_wire_options() -> None:
    app = create_app(authorizer=AllowAllAuthorizer(), audit_sink=InMemoryAuditSink(), enable_sys_modules=True)
    try:
        for name in ("query", "prefix", "tags", "readonly", "limit", "cursor", "include_approval_required"):
            with pytest.raises(SchemaValidationError):
                await app.call_async("system.manifest.search", {name: None})
        assert (await app.call_async("system.manifest.search", {}))["next_cursor"] is None
    finally:
        app.close()
