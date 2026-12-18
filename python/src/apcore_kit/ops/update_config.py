"""Pure in-memory `system.control.update_config` module (zero disk overrides).

Conforms to `schemas/sys-control-update-config.schema.json` and
`conformance/ops/in_memory_update_config.json`.
"""

from __future__ import annotations

import threading
from datetime import datetime, timezone
from typing import Any

from apcore.errors import InvalidInputError, ModuleError
from apcore_kit.config.errors import ConfigKeyRestrictedError
from apcore.module import ModuleAnnotations
from apcore.utils.redaction import REDACTED_VALUE
from apcore_kit.ops.audit import AuditEntry, AuditStore
from apcore_kit.ops.identity import _actor_id, audit_payload_extras
from apcore_kit.ops.toggle import _emit_event

__all__ = [
    "RESTRICTED_CONFIG_PREFIXES",
    "UpdateConfigModule",
    "is_restricted_config_key",
]

RESTRICTED_CONFIG_PREFIXES: tuple[str, ...] = (
    "apcore",
    "acl",
    "sys_modules",
    "extensions",
    "version",
    "project",
    "security",
    "audit",
    "toggle",
)

_SENSITIVE_KEY_SUBSTRINGS: tuple[str, ...] = (
    "secret",
    "password",
    "passwd",
    "token",
    "api_key",
    "apikey",
    "private_key",
    "credential",
    "auth",
    "bearer",
    "cookie",
    "session",
)


def _iso_now() -> str:
    return datetime.now(timezone.utc).isoformat()


def is_restricted_config_key(key: str) -> bool:
    """Return True when *key* targets a security/structural prefix restricted from runtime mutation."""
    normalized = key.strip().lower()
    if not normalized:
        return True
    parts = [p for p in normalized.split(".") if p]
    if not parts:
        return True
    first = parts[1] if parts[0] == "apcore" and len(parts) > 1 else parts[0]
    return parts[0] in RESTRICTED_CONFIG_PREFIXES or first in RESTRICTED_CONFIG_PREFIXES


def _is_sensitive_key(key: str) -> bool:
    lower = key.lower()
    return any(sub in lower for sub in _SENSITIVE_KEY_SUBSTRINGS)


def _redact_config_value(value: Any, path: str, sensitive_keys: frozenset[str]) -> Any:
    """Recursively redact sensitive fields within *value* at dot-path *path*."""
    lower_path = path.lower()
    leaf = lower_path.rsplit(".", 1)[-1]
    if lower_path in sensitive_keys or _is_sensitive_key(lower_path) or _is_sensitive_key(leaf):
        return REDACTED_VALUE if value is not None else None
    if isinstance(value, dict):
        return {
            k: _redact_config_value(v, f"{path}.{k}" if path else str(k), sensitive_keys)
            for k, v in value.items()
        }
    if isinstance(value, list):
        return [_redact_config_value(item, path, sensitive_keys) for item in value]
    return value


class UpdateConfigModule:
    """System module `system.control.update_config` operating strictly in memory.

    Accepts either a `Config` object (supporting `get(key)` / `set(key, value)` or
    in-memory overlay dict) or a plain mutable `dict[str, Any]` backing store.
    Never writes to disk.
    """

    module_id = "system.control.update_config"
    description = "Update a runtime configuration key in memory without mutating files on disk."
    input_schema: dict[str, Any] = {
        "type": "object",
        "required": ["key", "value"],
        "additionalProperties": False,
        "properties": {
            "key": {"type": "string", "minLength": 1},
            "value": {"type": ["string", "number", "boolean", "object", "array", "null"], "x-sensitive": True},
            "reason": {"type": "string"},
        },
    }
    output_schema: dict[str, Any] = {
        "type": "object",
        "required": ["success", "key", "old_value", "new_value"],
        "additionalProperties": False,
        "properties": {
            "success": {"type": "boolean"},
            "key": {"type": "string"},
            "old_value": {"type": ["string", "number", "boolean", "object", "array", "null"]},
            "new_value": {"type": ["string", "number", "boolean", "object", "array", "null"]},
        },
    }
    annotations = ModuleAnnotations(
        readonly=False,
        destructive=False,
        idempotent=True,
        requires_approval=True,
        open_world=False,
    )

    def __init__(
        self,
        config: Any | None = None,
        *,
        audit_store: AuditStore | None = None,
        emitter: Any | None = None,
        sensitive_keys: tuple[str, ...] | list[str] | set[str] | frozenset[str] = (),
    ) -> None:
        self._config = config
        self._lock = threading.Lock()
        self._memory_overrides: dict[str, Any] = {}
        self._audit_store = audit_store
        self._emitter = emitter
        self._sensitive_keys = frozenset(k.strip().lower() for k in sensitive_keys if isinstance(k, str) and k.strip())

    def get_value(self, key: str, default: Any = None) -> Any:
        """Read the effective in-memory value for *key*."""
        with self._lock:
            if key in self._memory_overrides:
                return self._memory_overrides[key]
        if isinstance(self._config, dict):
            return self._get_nested_dict(self._config, key, default)
        if self._config is not None and hasattr(self._config, "get"):
            return self._config.get(key, default)
        return default

    @staticmethod
    def _get_nested_dict(data: dict[str, Any], key: str, default: Any = None) -> Any:
        if key in data:
            return data[key]
        cur: Any = data
        for part in key.split("."):
            if isinstance(cur, dict) and part in cur:
                cur = cur[part]
            else:
                return default
        return cur

    @staticmethod
    def _set_nested_dict(data: dict[str, Any], key: str, value: Any) -> None:
        parts = key.split(".")
        cur = data
        for part in parts[:-1]:
            nxt = cur.get(part)
            if not isinstance(nxt, dict):
                nxt = {}
                cur[part] = nxt
            cur = nxt
        cur[parts[-1]] = value

    def execute(self, inputs: dict[str, Any], context: Any = None) -> dict[str, Any]:
        key = inputs.get("key")
        if not isinstance(key, str) or not key.strip():
            raise InvalidInputError("key must be a non-empty string")
        if "value" not in inputs:
            raise InvalidInputError("value is required")
        new_value = inputs["value"]
        reason = inputs.get("reason", "")

        if key == "extensions.root" and (not isinstance(new_value, str) or not new_value.strip()):
            raise ModuleError(code="CONFIG_INVALID", message="extensions.root must be a non-empty path", details={"key": key})
        if is_restricted_config_key(key):
            raise ConfigKeyRestrictedError(
                f"Configuration key '{key}' is restricted from runtime mutation",
                key=key,
            )

        with self._lock:
            old_value = self._read_unlocked(key)
            self._memory_overrides[key] = new_value
            if isinstance(self._config, dict):
                self._set_nested_dict(self._config, key, new_value)
            elif self._config is not None and hasattr(self._config, "set"):
                self._config.set(key, new_value)

        shown_old = _redact_config_value(old_value, key, self._sensitive_keys)
        shown_new = _redact_config_value(new_value, key, self._sensitive_keys)

        if self._audit_store is not None:
            identity = getattr(context, "identity", None)
            self._audit_store.append(
                AuditEntry(
                    timestamp=_iso_now(),
                    action="update_config",
                    target_module_id=self.module_id,
                    actor_id=_actor_id(context),
                    actor_type=getattr(identity, "type", "unknown") if identity is not None else "unknown",
                    trace_id=getattr(context, "trace_id", "") or "",
                    change={"key": key, "old_value": shown_old, "new_value": shown_new, "reason": reason},
                )
            )

        payload = {
            "key": key,
            "old_value": shown_old,
            "new_value": shown_new,
            "reason": reason,
            **audit_payload_extras(context),
        }
        _emit_event(self._emitter, "apcore.config.updated", self.module_id, "info", payload)

        return {
            "success": True,
            "key": key,
            "old_value": shown_old,
            "new_value": shown_new,
        }

    def _read_unlocked(self, key: str) -> Any:
        if key in self._memory_overrides:
            return self._memory_overrides[key]
        if isinstance(self._config, dict):
            return self._get_nested_dict(self._config, key, None)
        if self._config is not None and hasattr(self._config, "get"):
            return self._config.get(key, None)
        return None
