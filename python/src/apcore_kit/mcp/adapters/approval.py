"""ElicitationApprovalHandler: bridges MCP elicitation to apcore's approval system."""

from __future__ import annotations

import json
import logging
import re
import secrets
import uuid
from collections.abc import Iterator
from contextlib import contextmanager
from contextvars import ContextVar
from dataclasses import dataclass
from hashlib import sha256
from typing import Any, Protocol, TypeGuard

from apcore import Identity
from apcore.approval import (
    ApprovalBinding,
    ApprovalConsumeResult,
    ApprovalRequest,
    ApprovalResult,
    ApprovalVerification,
    ApprovalHandler,
)
from apcore.errors import ApprovalPendingError
from apcore.approval_scope import AuditGateConfirmResult

from apcore_kit.mcp.approval_store import ApprovalPrincipal, ApprovalScope, GovernedApprovalStore
from apcore_kit.mcp.helpers import MCP_ELICIT_KEY

logger = logging.getLogger(__name__)

# JSON Schema (MCP elicitation requestedSchema) for a yes/no approval prompt.
# Primitive-only per the elicitation spec; a boolean gives form-rendering
# clients (Cursor, Codex, ...) a concrete control to display. An empty schema is
# tolerated by minimal SDK clients but ignored/rejected by clients that render a
# form, so the request returns no response and the gate fails closed.
_APPROVAL_SCHEMA: dict[str, Any] = {
    "type": "object",
    "title": "Approval required",
    "properties": {
        "approve": {
            "type": "boolean",
            "title": "Approve this action?",
            "description": "Select yes to allow the operation to proceed.",
        }
    },
    "required": ["approve"],
}


class ElicitationApprovalHandler(ApprovalHandler):
    """Bridges MCP elicitation to apcore's approval system.

    Uses the MCP elicit callback (injected into Context.data) to present
    approval requests to the human user via the MCP client.
    """

    async def request_approval(self, request: ApprovalRequest) -> ApprovalResult:
        """Request approval via MCP elicitation.

        Extracts the elicit callback from ``request.context.data``, builds
        an approval message, and maps the elicit response to an
        ``ApprovalResult``.

        Args:
            request: The approval request containing module_id, description,
                arguments, and context.

        Returns:
            ApprovalResult with status "approved" or "rejected".
        """
        # Extract elicit callback from context
        context = request.context
        data = getattr(context, "data", None) if context is not None else None
        if data is None:
            return ApprovalResult(status="rejected", reason="No context available for elicitation")

        elicit_callback = data.get(MCP_ELICIT_KEY)
        if elicit_callback is None:
            return ApprovalResult(status="rejected", reason="No elicitation callback available")

        # Build approval message
        message = (
            f"Approval required for tool: {request.module_id}\n\n"
            f"{request.description}\n\n"
            f"Arguments: {json.dumps(request.arguments)}"
        )

        try:
            # Send a proper (non-empty) schema so form-rendering clients can
            # display an approve/deny control; an empty {} is silently dropped.
            result = await elicit_callback(message, _APPROVAL_SCHEMA)
        except Exception:
            logger.warning("Elicitation approval request failed", exc_info=True)
            return ApprovalResult(status="rejected", reason="Elicitation request failed")

        if result is None:
            return ApprovalResult(status="rejected", reason="Elicitation returned no response")

        action = result.get("action") if isinstance(result, dict) else getattr(result, "action", None)
        content = result.get("content") if isinstance(result, dict) else getattr(result, "content", None)

        if action != "accept":
            return ApprovalResult(status="rejected", reason=f"User action: {action}")

        # action == "accept": honor an explicit approve=False from the form;
        # clients that render no field send none, so accept itself means approval.
        approve = True
        if isinstance(content, dict) and "approve" in content:
            approve = bool(content["approve"])
        if not approve:
            return ApprovalResult(status="rejected", reason="User declined approval")
        return ApprovalResult(status="approved")

    async def verify_approval(self, credential: str, binding: ApprovalBinding, now_ms: int) -> ApprovalVerification:
        """Reject resume because an elicitation decision has no pending grant."""
        return ApprovalVerification(False, "rejected", "Elicitation does not issue resume credentials")

    async def consume_approval(self, credential: str, binding: ApprovalBinding, now_ms: int) -> ApprovalConsumeResult:
        """Reject consumption because an elicitation decision is immediate."""
        return ApprovalConsumeResult(False, "rejected", "Elicitation does not issue resume credentials")


def _store_failure_reason(exc: BaseException) -> str:
    """Classify an ApprovalStore failure into a contract reason string.

    The approval gate fails closed: a store that is momentarily unreachable
    must produce a rejected result, never an exception escaping the handler.
    ``ApprovalStore`` is a bare Protocol with no declared error hierarchy, so a
    capacity rejection can only be recognised by ``MemoryError`` or by the
    exception naming it — anything else is reported as a generic storage error.
    """
    if isinstance(exc, MemoryError):
        return "Store capacity exceeded"
    if "capacity" in f"{type(exc).__name__} {exc}".lower():
        return "Store capacity exceeded"
    return "Storage error"


_TOKEN_SECRET = re.compile(r"[A-Za-z0-9_-]{43}")
_NO_PHASE_B = "Scoped approval is unavailable for this call"


def _approval_principal(identity: Identity | None) -> ApprovalPrincipal:
    if not isinstance(identity, Identity):
        return None
    authority = getattr(identity, "authority_key", lambda: None)()
    return authority if authority is not None else (identity.type, identity.id)


def _is_public_approval_id(value: object) -> TypeGuard[str]:
    if not isinstance(value, str) or len(value) != 36:
        return False
    try:
        identifier = uuid.UUID(value)
        return identifier.version == 4 and str(identifier) == value
    except ValueError:
        return False


def _argument_snapshot(arguments: dict[str, Any]) -> str:
    return json.dumps(arguments, sort_keys=True, separators=(",", ":"), allow_nan=False)


def _scope_for(request: ApprovalRequest) -> ApprovalScope:
    binding = request.binding
    if (
        binding is None
        or binding.resolved_module_id != request.module_id
        or binding.caller_id != request.caller_id
        or binding.identity_projection != request.authority_key
        or binding.module_version != request.module_version
        or binding.canonical_args_digest != request.canonical_args_digest
    ):
        raise ValueError("Invalid governed approval binding")
    return ApprovalScope(
        _approval_principal(request.context.identity),
        request.caller_id,
        request.module_id,
        binding.canonical_args_digest,
        binding,
    )


class _ScopedMCPApprovalHandler(ApprovalHandler, Protocol):
    async def poll_approval(self, approval_id: str, principal: ApprovalPrincipal) -> ApprovalResult: ...


def _implements_mcp_scoped_approval(handler: object) -> TypeGuard[_ScopedMCPApprovalHandler]:
    return isinstance(handler, ApprovalHandler) and callable(getattr(handler, "poll_approval", None))


class StorageBackedApprovalHandler(ApprovalHandler):
    """Store a scoped approval with a public record ID and a separate private credential.

    Out-of-band notification receives the public ID, module ID and original
    business arguments. Only the pending approval result carries the credential.
    """

    def __init__(self, store: GovernedApprovalStore, *, notify_callback: Any | None = None) -> None:
        if not isinstance(store, GovernedApprovalStore):
            raise TypeError("Scoped MCP approvals require a GovernedApprovalStore")
        self._store = store
        self._notify = notify_callback

    async def request_approval(self, request: ApprovalRequest) -> ApprovalResult:
        try:
            snapshot = _argument_snapshot(request.arguments)
            scope = _scope_for(request)
        except (TypeError, ValueError, RecursionError):
            return ApprovalResult(status="rejected", reason="Approval requires JSON business arguments")
        approval_id = str(uuid.uuid4())
        credential = f"{approval_id}.{secrets.token_urlsafe(32)}"
        verifier = sha256(credential.encode("ascii")).hexdigest()
        try:
            if request.audit_required:
                save = getattr(self._store, "save_audited_pending", None)
                confirm = getattr(self._store, "confirm_approval_audit", None)
                if not callable(save) or not callable(confirm) or not request.attempt_id:
                    return ApprovalResult(status="rejected", reason="Approval store lacks required audit gating")
                await save(approval_id, json.loads(snapshot), scope, verifier, request.attempt_id)
            else:
                await self._store.save_scoped_pending(approval_id, json.loads(snapshot), scope, verifier)
        except Exception as exc:
            return self._storage_failure("save", exc)

        if self._notify is not None:
            try:
                await self._notify(approval_id, request.module_id, json.loads(snapshot))
            except Exception:
                logger.warning("Approval notification failed for record %s", approval_id)
        return ApprovalResult(status="pending", approval_id=credential, audit_id=approval_id)

    async def confirm_approval_audit(
        self, correlation_id: str, attempt_id: str, audit_id: str, receipt: str | None,
    ) -> AuditGateConfirmResult:
        confirm = getattr(self._store, "confirm_approval_audit", None)
        if not callable(confirm):
            return AuditGateConfirmResult(confirmed=False, gate_state="failed")
        return await confirm(correlation_id, attempt_id, audit_id, receipt)

    async def poll_approval(self, approval_id: str, principal: ApprovalPrincipal) -> ApprovalResult:
        if not _is_public_approval_id(approval_id):
            return ApprovalResult(status="rejected", reason=_NO_PHASE_B)
        try:
            record = await self._store.get_scoped_result(approval_id, principal)
        except Exception as exc:
            return self._storage_failure("poll", exc)
        return self._public_decision(record)

    async def verify_approval(
        self, credential: str, binding: ApprovalBinding, now_ms: int,
    ) -> ApprovalVerification:
        approval_id = await self._match_governed(credential, binding, consume=False)
        if approval_id is None:
            return ApprovalVerification(False, "mismatch")
        return ApprovalVerification(True, "approved", approval_correlation_id=approval_id)

    async def consume_approval(
        self, credential: str, binding: ApprovalBinding, now_ms: int,
    ) -> ApprovalConsumeResult:
        approval_id = await self._match_governed(credential, binding, consume=True)
        if approval_id is None:
            return ApprovalConsumeResult(False, "mismatch")
        return ApprovalConsumeResult(True, "consumed", approval_correlation_id=approval_id)

    async def _match_governed(self, credential: str, binding: ApprovalBinding, *, consume: bool) -> str | None:
        approval_id, _, secret = credential.partition(".")
        if not _is_public_approval_id(approval_id) or not _TOKEN_SECRET.fullmatch(secret):
            return None
        # Persistent grants use the store's own expiration clock. The Core
        # clock is monotonic from the perspective of the running executor.
        verifier = sha256(credential.encode("ascii")).hexdigest()
        operation = self._store.consume_governed if consume else self._store.verify_governed
        try:
            return approval_id if await operation(approval_id, binding, verifier) else None
        except Exception as exc:
            self._storage_failure("consume" if consume else "verify", exc)
            return None

    @staticmethod
    def _public_decision(record: dict[str, Any] | None) -> ApprovalResult:
        status = record.get("status") if record is not None else None
        if status == "approved":
            return ApprovalResult(status="approved")
        if status == "pending":
            return ApprovalResult(status="pending")
        return ApprovalResult(status="rejected", reason="Approval is unavailable for this invocation")

    @staticmethod
    def _storage_failure(operation: str, exc: Exception) -> ApprovalResult:
        reason = _store_failure_reason(exc)
        # Store exceptions may contain sensitive arguments or credentials.
        logger.warning("Approval store %s failed: %s", operation, reason)
        return ApprovalResult(status="rejected", reason=reason)


@dataclass
class _ApprovalDelivery:
    handler: _ScopedMCPApprovalHandler
    module_id: str
    active: bool = True
    pending: ApprovalResult | None = None
    metadata: dict[str, str] | None = None


_approval_delivery: ContextVar[_ApprovalDelivery | None] = ContextVar("mcp_approval_delivery", default=None)


@contextmanager
def _capture_approval_delivery(handler: _ScopedMCPApprovalHandler, module_id: str) -> Iterator[_ApprovalDelivery]:
    delivery = _ApprovalDelivery(handler, module_id)
    token = _approval_delivery.set(delivery)
    try:
        yield delivery
    finally:
        delivery.active = False
        _approval_delivery.reset(token)


def _pending_metadata(result: ApprovalResult) -> dict[str, str] | None:
    approval_id, credential = result.audit_id, result.approval_id
    if (
        _is_public_approval_id(approval_id)
        and isinstance(credential, str)
        and 0 < len(credential) <= 256
        and approval_id != credential
    ):
        return {"approvalId": approval_id, "resumeToken": credential}
    return None


def _capture_pending_error(error: ApprovalPendingError) -> None:
    delivery = _approval_delivery.get()
    if delivery is None or not delivery.active or delivery.pending is None:
        return
    if (
        error.result.approval_id is None
        and error.result.audit_id == delivery.pending.audit_id
        and error.module_id == delivery.module_id
    ):
        delivery.metadata = _pending_metadata(delivery.pending)


class _MCPScopedApprovalGate:
    """Allow credential issuance and consumption on MCP's scoped result path."""

    def __init__(self, handler: _ScopedMCPApprovalHandler) -> None:
        self._handler = handler

    def _governed_handler(self, binding: ApprovalBinding) -> ApprovalHandler | None:
        delivery = _approval_delivery.get()
        if (
            delivery is not None
            and delivery.active
            and delivery.handler is self._handler
            and binding.caller_id is None
            and binding.resolved_module_id == delivery.module_id
        ):
            return self._handler
        return None

    @staticmethod
    def _record_decision(
        result: ApprovalResult, delivery: _ApprovalDelivery,
    ) -> ApprovalResult:
        if result.status == "pending":
            metadata = _pending_metadata(result)
            if metadata is None:
                return ApprovalResult(status="rejected", reason="The provider returned an invalid pending approval")
            # Core audits reasons and approvers. A pending result only needs
            # the private credential and its separate public correlation ID.
            pending = ApprovalResult(
                status="pending", approval_id=metadata["resumeToken"], audit_id=metadata["approvalId"],
            )
            delivery.pending = pending
            return ApprovalResult(status="pending", audit_id=metadata["approvalId"])

        credentials = {result.approval_id} if isinstance(result.approval_id, str) and result.approval_id else set()

        def redact(value: str | None) -> str | None:
            if not isinstance(value, str):
                return None
            for secret in credentials:
                value = value.replace(secret, "[redacted]")
            return value

        return ApprovalResult(
            status=result.status,
            reason=redact(result.reason),
            approved_by=redact(result.approved_by),
            audit_id=(
                result.audit_id
                if _is_public_approval_id(result.audit_id) and result.audit_id not in credentials
                else None
            ),
        )

    async def request_approval(self, request: ApprovalRequest) -> ApprovalResult:
        delivery = _approval_delivery.get()
        if delivery is None or request.binding is None or self._governed_handler(request.binding) is None:
            return ApprovalResult(status="rejected", reason=_NO_PHASE_B)
        try:
            result = await self._handler.request_approval(request)
            return self._record_decision(result, delivery)
        except Exception:
            logger.warning("Scoped approval request failed")
            return ApprovalResult(status="rejected", reason=_NO_PHASE_B)

    async def confirm_approval_audit(
        self, correlation_id: str, attempt_id: str, audit_id: str, receipt: str | None,
    ) -> AuditGateConfirmResult:
        confirm = getattr(self._handler, "confirm_approval_audit", None)
        if not callable(confirm):
            return AuditGateConfirmResult(confirmed=False, gate_state="failed")
        return await confirm(correlation_id, attempt_id, audit_id, receipt)

    async def verify_approval(
        self, credential: str, binding: ApprovalBinding, now_ms: int,
    ) -> ApprovalVerification:
        handler = self._governed_handler(binding)
        if handler is not None:
            try:
                decision = await handler.verify_approval(credential, binding, now_ms)
                correlation = decision.approval_correlation_id
                return ApprovalVerification(
                    decision.valid, decision.status,
                    approval_correlation_id=correlation if _is_public_approval_id(correlation) else None,
                    expires_at_ms=decision.expires_at_ms,
                )
            except Exception:
                logger.warning("Scoped approval verification failed")
        return ApprovalVerification(False, "mismatch")

    async def consume_approval(
        self, credential: str, binding: ApprovalBinding, now_ms: int,
    ) -> ApprovalConsumeResult:
        handler = self._governed_handler(binding)
        if handler is not None:
            try:
                decision = await handler.consume_approval(credential, binding, now_ms)
                correlation = decision.approval_correlation_id
                return ApprovalConsumeResult(
                    decision.consumed, decision.status,
                    approval_correlation_id=correlation if _is_public_approval_id(correlation) else None,
                )
            except Exception:
                logger.warning("Scoped approval consumption failed")
        return ApprovalConsumeResult(False, "mismatch")
