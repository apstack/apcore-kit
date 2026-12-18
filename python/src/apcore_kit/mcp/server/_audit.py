"""MCP request correlation and terminal audit metadata."""

from __future__ import annotations

from typing import Any

from apcore.audit import AuditRecoveryPayload


def request_idempotency_key(meta: dict[str, Any] | None) -> str | None:
    apcore_metadata = meta.get("apcore") if meta is not None else None
    key = apcore_metadata.get("idempotency_key") if isinstance(apcore_metadata, dict) else None
    return key if isinstance(key, str) and key else None


def project_audit_metadata(
    response: dict[str, Any] | None, diagnostic: AuditRecoveryPayload | None, error_code: str | None = None
) -> None:
    if response is None or diagnostic is None:
        return
    if error_code is not None:
        response["_mcp_audit_metadata"] = {"recovery": {**diagnostic.to_dict(), "error_code": error_code}}
    elif diagnostic.audit_status == "dropped_fail_open":
        response["_mcp_audit_metadata"] = {"audit_diagnostic": diagnostic.to_dict()}
