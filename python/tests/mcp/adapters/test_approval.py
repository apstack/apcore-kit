"""Tests for ElicitationApprovalHandler."""

from __future__ import annotations

from typing import Any
from unittest.mock import AsyncMock

import pytest
from apcore import Context
from apcore.approval import ApprovalBinding, ApprovalRequest
from apcore.approval_scope import ApprovalScope, canonicalize_authority_scope
from apcore.module import ModuleAnnotations

from apcore_kit.mcp.adapters.approval import ElicitationApprovalHandler
from apcore_kit.mcp.helpers import MCP_ELICIT_KEY

_DEFAULT_ANNOTATIONS = ModuleAnnotations(requires_approval=True)


class TestElicitationApprovalHandler:
    """Test suite for ElicitationApprovalHandler."""

    @pytest.fixture
    def handler(self) -> ElicitationApprovalHandler:
        return ElicitationApprovalHandler()

    def _make_request(
        self,
        context_data: dict[str, Any] | None = None,
        module_id: str = "test.module",
        description: str = "Test operation",
        arguments: dict[str, Any] | None = None,
    ) -> ApprovalRequest:
        ctx = Context.create(data=context_data or {})
        return ApprovalRequest(
            module_id=module_id,
            description=description,
            arguments=arguments or {},
            context=ctx,
            annotations=_DEFAULT_ANNOTATIONS,
        )

    async def test_request_approval_accept(self, handler: ElicitationApprovalHandler) -> None:
        """Elicit callback returning 'accept' -> ApprovalResult status 'approved'."""
        elicit_mock = AsyncMock(return_value={"action": "accept", "content": {}})
        request = self._make_request(context_data={MCP_ELICIT_KEY: elicit_mock})

        result = await handler.request_approval(request)

        assert result.status == "approved"
        assert result.reason is None
        elicit_mock.assert_called_once()

    async def test_request_approval_decline(self, handler: ElicitationApprovalHandler) -> None:
        """Elicit callback returning 'decline' -> ApprovalResult status 'rejected'."""
        elicit_mock = AsyncMock(return_value={"action": "decline", "content": None})
        request = self._make_request(context_data={MCP_ELICIT_KEY: elicit_mock})

        result = await handler.request_approval(request)

        assert result.status == "rejected"
        assert "decline" in result.reason

    async def test_request_approval_cancel(self, handler: ElicitationApprovalHandler) -> None:
        """Elicit callback returning 'cancel' -> ApprovalResult status 'rejected'."""
        elicit_mock = AsyncMock(return_value={"action": "cancel", "content": None})
        request = self._make_request(context_data={MCP_ELICIT_KEY: elicit_mock})

        result = await handler.request_approval(request)

        assert result.status == "rejected"
        assert "cancel" in result.reason

    async def test_request_approval_no_callback(self, handler: ElicitationApprovalHandler) -> None:
        """No elicit callback in context -> ApprovalResult status 'rejected'."""
        request = self._make_request(context_data={})

        result = await handler.request_approval(request)

        assert result.status == "rejected"
        assert "callback" in result.reason.lower()

    async def test_request_approval_elicit_returns_none(self, handler: ElicitationApprovalHandler) -> None:
        """Elicit callback returning None -> rejected."""
        elicit_mock = AsyncMock(return_value=None)
        request = self._make_request(context_data={MCP_ELICIT_KEY: elicit_mock})

        result = await handler.request_approval(request)

        assert result.status == "rejected"

    async def test_request_approval_elicit_raises(self, handler: ElicitationApprovalHandler) -> None:
        """Elicit callback raising exception -> rejected."""
        elicit_mock = AsyncMock(side_effect=RuntimeError("Connection lost"))
        request = self._make_request(context_data={MCP_ELICIT_KEY: elicit_mock})

        result = await handler.request_approval(request)

        assert result.status == "rejected"
        assert "failed" in result.reason.lower()

    async def test_elicitation_cannot_verify_or_consume_pending_approvals(self, handler: ElicitationApprovalHandler) -> None:
        binding = ApprovalBinding("registry", "test.module", "1.0.0", "default", 1, None, None, "a" * 64)
        assert (await handler.verify_approval("apr-123", binding, 0)).status == "rejected"
        assert (await handler.consume_approval("apr-123", binding, 0)).status == "rejected"

    async def test_approval_message_formatting(self, handler: ElicitationApprovalHandler) -> None:
        """Approval message includes module_id, description, and arguments."""
        received_messages: list[str] = []

        async def capture_elicit(message: str, schema: Any = None) -> dict[str, Any]:
            received_messages.append(message)
            return {"action": "accept", "content": {}}

        request = self._make_request(
            context_data={MCP_ELICIT_KEY: capture_elicit},
            module_id="file.delete",
            description="Delete a file permanently",
            arguments={"path": "/tmp/data.csv"},
        )

        await handler.request_approval(request)

        assert len(received_messages) == 1
        msg = received_messages[0]
        assert "file.delete" in msg
        assert "Delete a file permanently" in msg
        assert "/tmp/data.csv" in msg

    async def test_request_approval_sends_nonempty_schema(self, handler: ElicitationApprovalHandler) -> None:
        """Approval elicitation must carry a non-empty object schema; an empty {}
        breaks form-rendering clients (Cursor / Codex)."""
        received: list[Any] = []

        async def capture(message: str, schema: Any = None) -> dict[str, Any]:
            received.append(schema)
            return {"action": "accept", "content": {}}

        request = self._make_request(context_data={MCP_ELICIT_KEY: capture})
        await handler.request_approval(request)

        assert len(received) == 1
        schema = received[0]
        assert isinstance(schema, dict) and schema, "schema must be a non-empty dict"
        assert schema.get("type") == "object"
        assert "approve" in schema.get("properties", {})

    async def test_request_approval_accept_but_approve_false(self, handler: ElicitationApprovalHandler) -> None:
        """action=accept with content.approve=False -> rejected (explicit decline via form field)."""
        elicit_mock = AsyncMock(return_value={"action": "accept", "content": {"approve": False}})
        request = self._make_request(context_data={MCP_ELICIT_KEY: elicit_mock})

        result = await handler.request_approval(request)

        assert result.status == "rejected"

    async def test_request_approval_accept_with_approve_true(self, handler: ElicitationApprovalHandler) -> None:
        """action=accept with content.approve=True -> approved."""
        elicit_mock = AsyncMock(return_value={"action": "accept", "content": {"approve": True}})
        request = self._make_request(context_data={MCP_ELICIT_KEY: elicit_mock})

        result = await handler.request_approval(request)

        assert result.status == "approved"

    async def test_isinstance_check_passes(self) -> None:
        """ElicitationApprovalHandler passes isinstance check against ApprovalHandler protocol."""
        from apcore.approval import ApprovalHandler

        handler = ElicitationApprovalHandler()
        assert isinstance(handler, ApprovalHandler)


@pytest.mark.asyncio
async def test_storage_approval_binds_current_delegated_authority() -> None:
    from apcore import Context, Identity, ModuleAnnotations

    from apcore_kit.mcp.adapters.approval import StorageBackedApprovalHandler
    from apcore_kit.mcp.approval_store import InMemoryApprovalStore

    store = InMemoryApprovalStore()
    handler = StorageBackedApprovalHandler(store)
    root = Identity("subject", scopes=["read", "write"], issuer="issuer")
    actor = Identity("actor", issuer="issuer")
    original = root.delegate(actor, ["read", "write"])
    narrowed = root.delegate(actor, ["read"])

    def request(identity: Identity) -> ApprovalRequest:
        authority = identity.authority_key()
        scope = ApprovalScope("mcp", "default", canonicalize_authority_scope(), "test-policy")
        binding = ApprovalBinding("registry", "test.run", "1.0.0", "default", 1, None, authority, "a" * 64, scope=scope)
        return ApprovalRequest(
            "test.run", {}, Context.create(identity), ModuleAnnotations(requires_approval=True),
            authority_key=authority,
            module_version=binding.module_version,
            canonical_args_digest=binding.canonical_args_digest,
            binding=binding,
        )

    original_request, narrowed_request = request(original), request(narrowed)
    assert original_request.binding is not None and narrowed_request.binding is not None
    pending = await handler.request_approval(original_request)
    assert pending.approval_id is not None and pending.audit_id is not None
    assert await store.resolve(pending.audit_id, approved=True)
    assert not (await handler.verify_approval(pending.approval_id, narrowed_request.binding, 0)).valid
    assert (await handler.verify_approval(pending.approval_id, original_request.binding, 0)).valid
    assert (await handler.consume_approval(pending.approval_id, original_request.binding, 0)).consumed
