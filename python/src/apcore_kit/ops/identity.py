"""Contextual identity extraction and credential-safe redaction for ops audit events."""

from __future__ import annotations

from typing import Any

from apcore.context import Identity

__all__ = [
    "extract_caller_id",
    "extract_identity_dict",
    "audit_payload_extras",
]

_IDENTITY_SENSITIVE_SUBSTRINGS: tuple[str, ...] = (
    "token",
    "secret",
    "password",
    "passwd",
    "key",
    "auth",
    "credential",
    "cookie",
    "session",
    "bearer",
)

_IDENTITY_REDACTED_TOKEN: str = "<redacted>"
_IDENTITY_RESERVED_KEYS = frozenset(
    {"id", "type", "roles", "actor_id", "subject_id", "delegation_depth", "issuer", "scopes", "on_behalf_of"}
)


def extract_caller_id(context: Any) -> str:
    """Return `context.caller_id`, else `context.identity.id`, else `@external`."""
    if context is None:
        return "@external"
    caller_id = getattr(context, "caller_id", None)
    if caller_id:
        return str(caller_id)
    identity_id = getattr(getattr(context, "identity", None), "id", None)
    if identity_id:
        return str(identity_id)
    return "@external"


def _actor_id(context: Any) -> str:
    identity_id = getattr(getattr(context, "identity", None), "id", None)
    return identity_id or extract_caller_id(context)


def _identity_audit_fields(context: Any) -> dict[str, Any]:
    identity = getattr(context, "identity", None)
    if not isinstance(identity, Identity) or identity.scopes is None:
        return {}
    return {
        "actor_id": identity.id,
        "subject_id": identity.root_subject.id,
        "delegation_depth": identity.delegation_depth,
    }


def _redact_identity_attr(name: str, value: Any) -> Any:
    lower = name.lower()
    for substr in _IDENTITY_SENSITIVE_SUBSTRINGS:
        if substr in lower:
            return _IDENTITY_REDACTED_TOKEN
    return value


def _redact_nested(value: Any, ancestors: frozenset[int]) -> Any:
    if not isinstance(value, (dict, list, tuple)):
        return value
    if id(value) in ancestors:
        return _IDENTITY_REDACTED_TOKEN
    ancestors = ancestors | {id(value)}
    if isinstance(value, dict):
        return {key: _redact_nested(_redact_identity_attr(str(key), child), ancestors) for key, child in value.items()}
    children = [_redact_nested(child, ancestors) for child in value]
    return tuple(children) if isinstance(value, tuple) else children


def _identity_snapshot(identity: Any) -> dict[str, Any]:
    snapshot: dict[str, Any] = {
        "id": getattr(identity, "id", None),
        "type": getattr(identity, "type", None),
    }
    roles = list(getattr(identity, "roles", ()) or ())
    if roles:
        snapshot["roles"] = roles
    parent = identity.on_behalf_of if isinstance(identity, Identity) else None
    if isinstance(parent, Identity):
        snapshot["on_behalf_of"] = _identity_snapshot(parent)
    attrs = getattr(identity, "attrs", None) or {}
    if isinstance(attrs, dict):
        for key, value in attrs.items():
            if key in _IDENTITY_RESERVED_KEYS:
                continue
            snapshot[key] = _redact_nested(_redact_identity_attr(str(key), value), frozenset())
    return snapshot


def extract_identity_dict(context: Any) -> dict[str, Any] | None:
    """Return a redacted-safe dict view of `context.identity` or `None`."""
    if context is None:
        return None
    identity = getattr(context, "identity", None)
    if identity is None:
        return None
    return _identity_snapshot(identity)


def audit_payload_extras(context: Any) -> dict[str, Any]:
    """Build the `caller_id` (+ optional redacted `identity`) fragment for audit events."""
    extras: dict[str, Any] = {"caller_id": extract_caller_id(context), **_identity_audit_fields(context)}
    identity_dict = extract_identity_dict(context)
    if identity_dict is not None:
        extras["identity"] = identity_dict
    return extras
