"""Pack envelope signing-input construction and Ed25519 verification."""

from __future__ import annotations

import base64
import binascii
import json
from typing import Any, Mapping

from cryptography.exceptions import InvalidSignature
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PublicKey

from apcore_kit.packs.canonical_json import PackError, canonicalize_json

__all__ = ["signing_input", "verify_envelope"]

_ROLE_PATH = {"catalog": "catalog", "pack": "pack", "release": "release"}
_DEFAULT_PURPOSE = "apcore-packs"


def _strict_b64(value: str) -> bytes:
    if not isinstance(value, str) or any(ch.isspace() for ch in value):
        raise PackError("PACK_SIGNATURE_INVALID", "invalid base64")
    try:
        decoded = base64.b64decode(value, validate=True)
    except (binascii.Error, ValueError) as exc:
        raise PackError("PACK_SIGNATURE_INVALID", "invalid base64") from exc
    if base64.b64encode(decoded).decode("ascii") != value:
        raise PackError("PACK_SIGNATURE_INVALID", "non-canonical base64")
    return decoded


def _strict_b64url(value: str) -> bytes:
    if not isinstance(value, str) or any(ch.isspace() for ch in value):
        raise PackError("PACK_SIGNATURE_INVALID", "invalid base64url")
    padded = value + "=" * ((4 - len(value) % 4) % 4)
    try:
        decoded = base64.urlsafe_b64decode(padded)
    except (binascii.Error, ValueError) as exc:
        raise PackError("PACK_SIGNATURE_INVALID", "invalid base64url") from exc
    if base64.urlsafe_b64encode(decoded).decode("ascii").rstrip("=") != value:
        raise PackError("PACK_SIGNATURE_INVALID", "non-canonical base64url")
    return decoded


def _payload(envelope: Mapping[str, Any]) -> dict[str, Any]:
    return {key: value for key, value in envelope.items() if key != "signature"}


def signing_input(
    envelope: Mapping[str, Any],
    role: str,
    *,
    scope: str | None = None,
    purpose: str = _DEFAULT_PURPOSE,
    key_id: str | None = None,
) -> bytes:
    role_path = _ROLE_PATH.get(role)
    if role_path is None:
        raise PackError("PACK_SIGNATURE_INVALID", "unknown role")
    signature = envelope.get("signature") or {}
    effective_scope = scope or envelope.get("scope") or "default"
    effective_key = key_id or signature.get("key_id") or ""
    prefix = f"{purpose}/{role_path}/v1/{effective_scope}/{effective_key}\n"
    payload = canonicalize_json(json.dumps(_payload(envelope), ensure_ascii=False, separators=(",", ":")))
    return (prefix + payload).encode("utf-8")


def verify_envelope(
    envelope: Mapping[str, Any],
    source_config: Mapping[str, Any],
    role: str,
    source_overrides: Mapping[str, Any] | None = None,
) -> str:
    """Verify *envelope* and return base64 of the signing input."""
    overrides = dict(source_overrides or {})
    keys = overrides.get("public_keys") or source_config.get("public_keys") or []
    revoked = set(source_config.get("revoked_key_ids") or [])
    signature = envelope.get("signature") or {}
    key_id = signature.get("key_id")
    if not isinstance(key_id, str) or not key_id:
        raise PackError("PACK_SIGNATURE_INVALID", "missing key id")

    if any(isinstance(key, dict) and key.get("d") for key in keys):
        raise PackError("PACK_SIGNATURE_INVALID", "private key material")

    key = next((item for item in keys if isinstance(item, dict) and item.get("kid") == key_id), None)
    if key is None:
        raise PackError("PACK_KEY_UNKNOWN", f"unknown key {key_id}")
    if key_id in revoked or key.get("revoked") is True:
        raise PackError("PACK_KEY_REVOKED", f"revoked key {key_id}")
    if signature.get("alg") != "Ed25519" or key.get("alg") != "Ed25519":
        raise PackError("PACK_SIGNATURE_INVALID", "unsupported algorithm")
    if key.get("kty") != "OKP" or key.get("crv") != "Ed25519":
        raise PackError("PACK_SIGNATURE_INVALID", "unsupported key type")

    public_bytes = _strict_b64url(key.get("x", ""))
    if len(public_bytes) != 32:
        raise PackError("PACK_SIGNATURE_INVALID", "invalid public key length")
    signature_bytes = _strict_b64(signature.get("sig", ""))
    if len(signature_bytes) != 64:
        raise PackError("PACK_SIGNATURE_INVALID", "invalid signature length")

    purpose = overrides.get("purpose_prefix", _DEFAULT_PURPOSE)
    scope = (
        overrides.get("scope")
        or envelope.get("scope")
        or source_config.get("scope")
        or "default"
    )
    message = signing_input(envelope, role, scope=scope, purpose=purpose, key_id=key_id)
    try:
        Ed25519PublicKey.from_public_bytes(public_bytes).verify(signature_bytes, message)
    except InvalidSignature as exc:
        raise PackError("PACK_SIGNATURE_INVALID", "signature verification failed") from exc
    return base64.b64encode(message).decode("ascii")
