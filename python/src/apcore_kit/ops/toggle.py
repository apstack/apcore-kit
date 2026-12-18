"""Pure in-memory ToggleState and `system.control.toggle_feature` module.

Zero disk persistence (retired `overrides` subsystem is not present in Kit 0.3).
Per-host-instance `ToggleState` isolation satisfies `toggle_state_isolation.json`.
"""

from __future__ import annotations

import threading
from datetime import datetime, timezone
from typing import Any

from apcore.errors import InvalidInputError, ModuleDisabledError, ModuleNotFoundError
from apcore.module import ModuleAnnotations
from apcore_kit.ops.audit import AuditEntry, AuditStore
from apcore_kit.ops.identity import _actor_id, audit_payload_extras

__all__ = [
    "ToggleState",
    "is_module_disabled",
    "check_module_disabled",
    "ToggleFeatureModule",
]


def _iso_now() -> str:
    return datetime.now(timezone.utc).isoformat()


def _emit_event(emitter: Any | None, event_type: str, module_id: str | None, severity: str, data: dict[str, Any]) -> None:
    if emitter is None:
        return
    try:
        from apcore_kit.runtime.events import ApCoreEvent

        emitter.emit(
            ApCoreEvent(
                event_type=event_type,
                module_id=module_id,
                timestamp=_iso_now(),
                severity=severity,
                data=data,
            )
        )
    except Exception:
        # Fallback for duck-typed emitters when `runtime` extra is absent.
        class _Event:
            def __init__(self) -> None:
                self.event_type = event_type
                self.module_id = module_id
                self.timestamp = _iso_now()
                self.severity = severity
                self.data = data

        emitter.emit(_Event())


class ToggleState:
    """Thread-safe, per-instance in-memory disabled-module state."""

    def __init__(self) -> None:
        self._lock = threading.Lock()
        self._disabled: dict[str, str] = {}

    def disable(self, module_id: str, reason: str = "") -> bool:
        """Disable *module_id* in memory. Returns previous enabled state."""
        with self._lock:
            was_enabled = module_id not in self._disabled
            self._disabled[module_id] = reason
            return was_enabled

    def enable(self, module_id: str) -> bool:
        """Re-enable *module_id* in memory. Returns previous enabled state."""
        with self._lock:
            was_enabled = module_id not in self._disabled
            self._disabled.pop(module_id, None)
            return was_enabled

    def is_disabled(self, module_id: str) -> bool:
        with self._lock:
            return module_id in self._disabled

    def reason(self, module_id: str) -> str | None:
        with self._lock:
            return self._disabled.get(module_id)

    def disabled_modules(self) -> frozenset[str]:
        with self._lock:
            return frozenset(self._disabled.keys())

    def snapshot(self) -> dict[str, str]:
        with self._lock:
            return dict(self._disabled)


def is_module_disabled(module_id: str, state: ToggleState) -> bool:
    """Return True when *module_id* is disabled in *state*."""
    return state.is_disabled(module_id)


def check_module_disabled(module_id: str, state: ToggleState) -> None:
    """Raise `ModuleDisabledError` if *module_id* is disabled in *state*."""
    if state.is_disabled(module_id):
        reason = state.reason(module_id) or "Disabled via system.control.toggle_feature"
        raise ModuleDisabledError(module_id=module_id, reason=reason)


class ToggleFeatureModule:
    """System module `system.control.toggle_feature` (pure in-memory)."""

    module_id = "system.control.toggle_feature"
    description = "Enable or disable a registered module in memory without modifying files on disk."
    input_schema: dict[str, Any] = {
        "type": "object",
        "required": ["module_id", "enabled", "reason"],
        "additionalProperties": False,
        "properties": {
            "module_id": {"type": "string", "minLength": 1},
            "enabled": {"type": "boolean"},
            "reason": {"type": "string", "minLength": 1},
        },
    }
    output_schema: dict[str, Any] = {
        "type": "object",
        "required": ["success", "module_id", "enabled"],
        "additionalProperties": False,
        "properties": {
            "success": {"type": "boolean"},
            "module_id": {"type": "string"},
            "enabled": {"type": "boolean"},
        },
    }
    annotations = ModuleAnnotations(
        readonly=False,
        destructive=True,
        idempotent=True,
        requires_approval=True,
        open_world=False,
    )

    def __init__(
        self,
        registry: Any,
        toggle_state: ToggleState,
        *,
        audit_store: AuditStore | None = None,
        emitter: Any | None = None,
    ) -> None:
        self._registry = registry
        self._toggle_state = toggle_state
        self._audit_store = audit_store
        self._emitter = emitter

    def execute(self, inputs: dict[str, Any], context: Any = None) -> dict[str, Any]:
        target_id = inputs.get("module_id")
        enabled = inputs.get("enabled")
        reason = inputs.get("reason")
        if not isinstance(target_id, str) or not target_id:
            raise InvalidInputError("module_id must be a non-empty string")
        if not isinstance(enabled, bool):
            raise InvalidInputError("enabled must be a boolean")
        if not isinstance(reason, str) or not reason:
            raise InvalidInputError("reason must be a non-empty string")
        if self._registry.get(target_id) is None:
            raise ModuleNotFoundError(target_id)
        if target_id == self.module_id:
            if not enabled:
                raise InvalidInputError("The toggle control module cannot disable itself")
            return {"success": True, "module_id": target_id, "enabled": True}

        if enabled:
            if hasattr(self._registry, "enable"):
                self._registry.enable(target_id)
            prev_enabled = self._toggle_state.enable(target_id)
        else:
            if hasattr(self._registry, "disable"):
                self._registry.disable(target_id)
            prev_enabled = self._toggle_state.disable(target_id, reason)

        if self._audit_store is not None:
            identity = getattr(context, "identity", None)
            self._audit_store.append(
                AuditEntry(
                    timestamp=_iso_now(),
                    action="toggle_feature",
                    target_module_id=target_id,
                    actor_id=_actor_id(context),
                    actor_type=getattr(identity, "type", "unknown") if identity is not None else "unknown",
                    trace_id=getattr(context, "trace_id", "") or "",
                    change={"before": prev_enabled, "after": enabled, "previous_state": prev_enabled, "new_state": enabled, "reason": reason},
                )
            )

        payload = {
            "module_id": target_id,
            "enabled": enabled,
            "previous_state": prev_enabled,
            "new_state": enabled,
            "reason": reason,
            **audit_payload_extras(context),
        }
        _emit_event(self._emitter, "apcore.module.toggled", target_id, "info", payload)

        return {
            "success": True,
            "module_id": target_id,
            "enabled": enabled,
        }
