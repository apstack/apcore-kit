"""Control-plane and introspection system modules for `apcore_kit.ops`.

All modules operate purely in memory using public Core `Registry` and
`apcore.perception` APIs. Retired disk overrides and directory dependency-graph
magic are absent.
"""

from __future__ import annotations

import inspect
import logging
import time
import uuid
from dataclasses import asdict, replace
from datetime import datetime, timezone
from typing import Any

from apcore.errors import InvalidInputError, ModuleError, ModuleNotFoundError, ModuleReloadConflictError, ReloadFailedError, SchemaValidationError
from apcore_kit.config.errors import ConfigError
from apcore.module import ModuleAnnotations
from apcore.schema.annotations import governance_union
from apcore.utils.pattern import match_glob
from apcore_kit.ops.audit import AuditEntry, AuditStore
from apcore_kit.ops.errors import SysModuleRegistrationError
from apcore_kit.ops.identity import _actor_id, audit_payload_extras
from apcore_kit.ops.metrics import MetricsCollector
from apcore_kit.ops.toggle import ToggleFeatureModule, ToggleState, _emit_event
from apcore_kit.ops.update_config import UpdateConfigModule
from apcore_kit.ops.usage_collector import UsageCollector as KitUsageCollector
from apcore_kit.ops.usage_modules import UsageModule, UsageSummaryModule

__all__ = [
    "HealthModule",
    "HealthSummaryModule",
    "ManifestModule",
    "ManifestFullModule",
    "ManifestSearchModule",
    "UsageModule",
    "UsageSummaryModule",
    "ReloadModule",
    "register_sys_modules",
    "register_ops_modules",
]

_logger = logging.getLogger(__name__)
_DEFAULT_HEALTHY_THRESHOLD = 0.01
_ERROR_THRESHOLD = 0.10


def _iso_now() -> str:
    return datetime.now(timezone.utc).isoformat()


def _descriptor_to_dict(module_id: str, desc: Any) -> dict[str, Any]:
    if desc is None:
        return {
            "module_id": module_id,
            "description": "",
            "documentation": None,
            "source_path": None,
            "input_schema": None,
            "output_schema": None,
            "annotations": None,
            "tags": [],
            "dependencies": [],
            "metadata": None,
        }
    if isinstance(desc, dict):
        return {
            "module_id": desc.get("module_id", module_id),
            "description": desc.get("description", ""),
            "documentation": desc.get("documentation"),
            "source_path": desc.get("source_path"),
            "input_schema": desc.get("input_schema"),
            "output_schema": desc.get("output_schema"),
            "annotations": desc.get("annotations"),
            "tags": list(desc.get("tags") or ()),
            "dependencies": list(desc.get("dependencies") or ()),
            "metadata": desc.get("metadata"),
        }
    ann = getattr(desc, "annotations", None)
    ann_dict = None
    if ann is not None:
        if isinstance(ann, dict):
            ann_dict = dict(ann)
        elif hasattr(ann, "__dict__"):
            ann_dict = {k: v for k, v in vars(ann).items() if not k.startswith("_")}
    return {
        "module_id": getattr(desc, "module_id", module_id),
        "description": getattr(desc, "description", "") or "",
        "documentation": getattr(desc, "documentation", None),
        "source_path": getattr(desc, "source_path", None),
        "input_schema": getattr(desc, "input_schema", None),
        "output_schema": getattr(desc, "output_schema", None),
        "annotations": ann_dict,
        "tags": list(getattr(desc, "tags", ()) or ()),
        "dependencies": [
            asdict(dependency) if not isinstance(dependency, (dict, str)) else dependency
            for dependency in (getattr(desc, "dependencies", ()) or ())
        ],
        "metadata": getattr(desc, "metadata", None),
    }


_VALID_VISIBLE_HINTS = frozenset({"allowed", "requires_approval", "conditional"})


def _check_visibility(authorizer: Any | None, module_id: str, desc: Any, context: Any) -> tuple[bool, str]:
    if authorizer is None:
        return True, "allowed"
    check = getattr(authorizer, "check_visibility", None)
    if not callable(check):
        return False, "denied"
    try:
        decision = check(module_id, desc, context)
    except Exception:
        return False, "denied"
    visible = getattr(decision, "visible", None)
    hint = getattr(decision, "access_hint", None)
    if not isinstance(visible, bool) or not visible:
        return False, "denied"
    if not isinstance(hint, str) or hint not in _VALID_VISIBLE_HINTS:
        return False, "denied"
    return True, hint


def _visible_manifest_entry(registry: Any, authorizer: Any | None, module_id: str, context: Any) -> dict[str, Any]:
    module, desc, _ = registry.resolve_slot_snapshot(module_id)
    if desc is None:
        raise ModuleNotFoundError(module_id)
    visible, _ = _check_visibility(authorizer, module_id, desc, context)
    if not visible:
        raise ModuleNotFoundError(module_id)

    entry = _descriptor_to_dict(module_id, desc)
    declared = entry["annotations"]
    governance = governance_union(getattr(module, "annotations", None), declared)
    if governance is not None:
        entry["annotations"] = {
            **(declared or {}),
            "requires_approval": governance.requires_approval,
            "destructive": governance.destructive,
        }
    return entry


class HealthModule:
    """`system.health.module` — health details for a single registered module."""

    module_id = "system.health.module"
    description = "Inspect health metrics and error rate for a single registered module."
    input_schema: dict[str, Any] = {
        "type": "object",
        "required": ["module_id"],
        "additionalProperties": False,
        "properties": {"module_id": {"type": "string", "minLength": 1}},
    }
    output_schema: dict[str, Any] = {
        "type": "object",
        "required": ["module_id", "status", "error_rate", "total_calls", "error_calls"],
        "properties": {
            "module_id": {"type": "string"},
            "status": {"type": "string", "enum": ["healthy", "degraded", "error", "disabled"]},
            "error_rate": {"type": "number"},
            "total_calls": {"type": "integer"},
            "error_calls": {"type": "integer"},
            "avg_latency_ms": {"type": "number"},
        },
    }
    annotations = ModuleAnnotations(readonly=True, idempotent=True, open_world=False)

    def __init__(
        self,
        registry: Any,
        *,
        metrics_collector: MetricsCollector | None = None,
        toggle_state: ToggleState | None = None,
    ) -> None:
        self._registry = registry
        self._metrics = metrics_collector
        self._toggle_state = toggle_state

    def execute(self, inputs: dict[str, Any], context: Any = None) -> dict[str, Any]:
        return self._report(inputs.get("module_id"), _DEFAULT_HEALTHY_THRESHOLD)

    def _report(self, module_id: Any, healthy_threshold: float) -> dict[str, Any]:
        if not isinstance(module_id, str) or not module_id:
            raise InvalidInputError("module_id must be a non-empty string")
        if self._registry.get(module_id) is None:
            raise ModuleNotFoundError(module_id)

        disabled = self._toggle_state is not None and self._toggle_state.is_disabled(module_id)
        total, errors = self._metrics.get_call_counts(module_id) if self._metrics else (0, 0)
        avg_lat = self._metrics.get_avg_latency_ms(module_id) if self._metrics else 0.0
        error_rate = (errors / total) if total > 0 else 0.0
        if disabled:
            status = "disabled"
        elif error_rate == 0.0 or error_rate < min(healthy_threshold, _ERROR_THRESHOLD):
            status = "healthy"
        elif error_rate < _ERROR_THRESHOLD:
            status = "degraded"
        else:
            status = "error"
        return {
            "module_id": module_id,
            "status": status,
            "error_rate": error_rate,
            "total_calls": total,
            "error_calls": errors,
            "avg_latency_ms": avg_lat,
        }


class HealthSummaryModule:
    """`system.health.summary` — aggregated health summary across all registered modules."""

    module_id = "system.health.summary"
    description = "Return aggregated health status across all registered modules."
    input_schema: dict[str, Any] = {
        "type": "object",
        "additionalProperties": False,
        "properties": {
            "error_rate_threshold": {"type": "number", "minimum": 0, "maximum": 1},
            "include_healthy": {"type": "boolean"},
        },
    }
    output_schema: dict[str, Any] = {
        "type": "object",
        "required": [
            "overall_status", "project", "total_modules", "healthy", "degraded", "error", "disabled", "modules",
        ],
        "properties": {
            "project": {
                "type": "object",
                "required": ["name", "version"],
                "properties": {"name": {"type": "string"}, "version": {"type": ["string", "null"]}},
            },
        },
    }
    annotations = ModuleAnnotations(readonly=True, idempotent=True, open_world=False)

    def __init__(
        self, health_module: HealthModule, registry: Any, project_name: str = "apcore", *, project_version: str | None = None,
    ) -> None:
        self._health = health_module
        self._registry = registry
        self._project_name = project_name
        self._project_version = project_version

    def execute(self, inputs: dict[str, Any], context: Any = None) -> dict[str, Any]:
        module_ids = sorted(self._registry.list())
        healthy_threshold = inputs.get("error_rate_threshold", _DEFAULT_HEALTHY_THRESHOLD)
        include_healthy = inputs.get("include_healthy", True)
        counts = {"healthy": 0, "degraded": 0, "error": 0, "disabled": 0}
        details: list[dict[str, Any]] = []
        for mid in module_ids:
            info = self._health._report(mid, healthy_threshold)
            counts[info["status"]] += 1
            if include_healthy or info["status"] != "healthy":
                details.append(info)
        if counts["error"] > 0:
            overall = "error"
        elif counts["degraded"] > 0:
            overall = "degraded"
        else:
            overall = "healthy"
        return {
            "overall_status": overall,
            "project": {"name": self._project_name, "version": self._project_version},
            "project_name": self._project_name,
            "total_modules": len(module_ids),
            **counts,
            "modules": details,
        }


class ManifestModule:
    """`system.manifest.module` — descriptor view for a single module."""

    module_id = "system.manifest.module"
    description = "Return manifest descriptor metadata for a single module."
    input_schema: dict[str, Any] = {
        "type": "object",
        "required": ["module_id"],
        "additionalProperties": False,
        "properties": {"module_id": {"type": "string", "minLength": 1}},
    }
    output_schema: dict[str, Any] = {"type": "object", "required": ["module_id", "description"]}
    annotations = ModuleAnnotations(readonly=True, idempotent=True, open_world=False)

    def __init__(self, registry: Any, *, authorizer: Any | None = None) -> None:
        self._registry = registry
        self._authorizer = authorizer

    def execute(self, inputs: dict[str, Any], context: Any = None) -> dict[str, Any]:
        module_id = inputs.get("module_id")
        if not isinstance(module_id, str) or not module_id:
            raise InvalidInputError("module_id must be a non-empty string")
        return _visible_manifest_entry(self._registry, self._authorizer, module_id, context)


class ManifestFullModule:
    """`system.manifest.full` — manifest listing for all visible registered modules."""

    module_id = "system.manifest.full"
    description = "Return descriptors for all registered modules visible to the caller."
    input_schema: dict[str, Any] = {
        "type": "object",
        "additionalProperties": False,
        "properties": {
            "prefix": {"type": ["string", "null"]},
            "tags": {"type": ["array", "null"], "items": {"type": "string"}},
            "include_schemas": {"type": "boolean"},
            "include_source_paths": {"type": "boolean"},
        },
    }
    output_schema: dict[str, Any] = {
        "type": "object",
        "required": ["project_name", "module_count", "modules"],
        "additionalProperties": False,
        "properties": {
            "project_name": {"type": "string"},
            "module_count": {"type": "integer"},
            "modules": {"type": "array", "items": {"type": "object"}},
        },
    }
    annotations = ModuleAnnotations(readonly=True, idempotent=True, open_world=False)

    def __init__(
        self,
        registry: Any,
        *,
        authorizer: Any | None = None,
        project_name: str = "apcore",
    ) -> None:
        self._registry = registry
        self._authorizer = authorizer
        self._project_name = project_name or "apcore"

    def execute(self, inputs: dict[str, Any], context: Any = None) -> dict[str, Any]:
        modules: list[dict[str, Any]] = []
        module_ids = self._registry.list(prefix=inputs.get("prefix"), tags=inputs.get("tags"))
        for mid in sorted(module_ids):
            try:
                entry = _visible_manifest_entry(self._registry, self._authorizer, mid, context)
            except ModuleNotFoundError:
                continue
            if not inputs.get("include_schemas", True):
                entry["input_schema"] = entry["output_schema"] = None
            if not inputs.get("include_source_paths", True):
                entry["source_path"] = None
            modules.append(entry)
        return {
            "project_name": self._project_name,
            "module_count": len(modules),
            "modules": modules,
        }


class ManifestSearchModule:
    """`system.manifest.search` — search visible registered modules by query/tag/prefix."""

    module_id = "system.manifest.search"
    description = "Search registered modules visible to the caller by substring query, tag, or prefix."
    input_schema: dict[str, Any] = {
        "type": "object",
        "additionalProperties": False,
        "properties": {
            "query": {"type": "string"},
            "tag": {"type": "string"},
            "prefix": {"type": "string"},
            "tags": {"type": "array", "items": {"type": "string"}},
            "readonly": {"type": "boolean"},
            "limit": {"type": "integer", "minimum": 1, "maximum": 100},
            "cursor": {"type": "string"},
            "include_approval_required": {"type": "boolean"},
        },
    }
    output_schema: dict[str, Any] = {
        "type": "object",
        "required": ["items", "next_cursor"],
        "additionalProperties": False,
        "properties": {
            "items": {"type": "array", "items": {"type": "object"}},
            "next_cursor": {"type": ["string", "null"]},
        },
    }
    annotations = ModuleAnnotations(readonly=True, idempotent=True, open_world=False)

    def __init__(self, registry: Any, *, authorizer: Any | None = None) -> None:
        self._registry = registry
        self._authorizer = authorizer

    def execute(self, inputs: dict[str, Any], context: Any = None) -> dict[str, Any]:
        executor = getattr(context, "executor", None)
        if executor is not None and context.call_chain[-1:] == [self.module_id]:
            callers = context.call_chain[:-1]
            original = replace(context, call_chain=callers, caller_id=callers[-2] if len(callers) > 1 else None)
            filters = dict(inputs)
            if tag := filters.pop("tag", None):
                filters["tags"] = [tag, *filters.get("tags", ())]
            page = executor.list_callable(original, **filters)
            return {
                "items": [{**asdict(item), "tags": list(item.tags)} for item in page.items],
                "next_cursor": page.next_cursor,
            }

        if "cursor" in inputs:
            raise InvalidInputError("Manifest search cursors require a bound Executor")
        query = (inputs.get("query") or "").lower()
        required_tags = set(inputs.get("tags", ()))
        if tag := inputs.get("tag"):
            required_tags.add(tag)
        prefix = inputs.get("prefix")
        items: list[dict[str, Any]] = []
        for mid in sorted(self._registry.list()):
            if prefix and not mid.startswith(prefix):
                continue
            desc = self._registry.get_definition(mid)
            visible, hint = _check_visibility(self._authorizer, mid, desc, context)
            if not visible:
                continue
            tags = list(getattr(desc, "tags", ()) or ()) if desc is not None else []
            description = (getattr(desc, "description", "") or "") if desc is not None else ""
            version = str(getattr(desc, "version", "1.0.0") or "1.0.0") if desc is not None else "1.0.0"
            ann = getattr(desc, "annotations", None) if desc is not None else None
            readonly = bool(getattr(ann, "readonly", False)) if ann is not None else False
            if not required_tags.issubset(tags):
                continue
            if "readonly" in inputs and readonly != inputs["readonly"]:
                continue
            if not inputs.get("include_approval_required", True) and hint == "requires_approval":
                continue
            if query:
                haystack = f"{mid} {description}".lower()
                if query not in haystack:
                    continue
            items.append(
                {
                    "module_id": mid,
                    "version": version,
                    "description": description,
                    "tags": tags,
                    "readonly": readonly,
                    "access_hint": hint,
                }
            )
        return {"items": items[: inputs.get("limit")], "next_cursor": None}


class ReloadModule:
    """`system.control.reload_module` — single or glob-filtered reload delegating to an optional `ModuleReloader`."""

    module_id = "system.control.reload_module"
    description = "Reload one module or modules matching a glob path_filter."
    input_schema: dict[str, Any] = {
        "type": "object",
        "additionalProperties": False,
        "properties": {
            "module_id": {"type": "string", "minLength": 1},
            "path_filter": {"type": "string", "minLength": 1},
            "reason": {"type": "string"},
            "timeout_ms": {"type": "integer", "minimum": 0},
            "lifecycle": {
                "type": "object",
                "additionalProperties": False,
                "properties": {
                    "drain_timeout_ms": {"type": "integer", "minimum": 0, "maximum": 2_147_483_647},
                    "on_drain_timeout": {"enum": ["abort_reload", "continue_waiting"]},
                },
            },
        },
    }
    output_schema: dict[str, Any] = {
        "type": "object",
        "required": ["success", "module_id"],
        "additionalProperties": False,
        "properties": {
            "success": {"type": "boolean"},
            "module_id": {"type": ["string", "null"]},
            "previous_version": {"type": "string"},
            "new_version": {"type": "string"},
            "reload_duration_ms": {"type": "number"},
            "reloaded_modules": {"type": "array", "items": {"type": "string"}},
            "lifecycle_report": {"type": "object"},
        },
    }
    annotations = ModuleAnnotations(
        readonly=False,
        destructive=False,
        idempotent=True,
        requires_approval=True,
        open_world=False,
    )

    _ALLOWED_KEYS = frozenset({"module_id", "path_filter", "reason", "timeout_ms", "lifecycle"})

    def __init__(
        self,
        registry: Any,
        *,
        reloader: Any | None = None,
        audit_store: AuditStore | None = None,
        emitter: Any | None = None,
    ) -> None:
        self._registry = registry
        self._reloader = reloader
        self._audit_store = audit_store
        self._emitter = emitter

    async def execute(self, inputs: dict[str, Any], context: Any = None) -> dict[str, Any]:
        unknown = set(inputs.keys()) - self._ALLOWED_KEYS
        if unknown:
            raise SchemaValidationError(
                message=f"Unknown reload input field(s): {sorted(unknown)}",
                errors=[{"field": k, "message": "additional property not allowed"} for k in sorted(unknown)],
            )

        module_id = inputs.get("module_id")
        path_filter = inputs.get("path_filter")
        reason = inputs.get("reason", "")
        timeout_ms = inputs.get("timeout_ms")
        lifecycle = inputs.get("lifecycle")
        reload_options: dict[str, Any] = {"timeout_ms": timeout_ms}
        operation_id = None
        if "lifecycle" in inputs:
            if not isinstance(lifecycle, dict) or lifecycle.keys() - {"drain_timeout_ms", "on_drain_timeout"}:
                raise InvalidInputError("Invalid lifecycle reload options")
            timeout = lifecycle.get("drain_timeout_ms", 5_000)
            policy = lifecycle.get("on_drain_timeout", "abort_reload")
            if type(timeout) is not int or not 0 <= timeout <= 2_147_483_647 or policy not in ("abort_reload", "continue_waiting"):
                raise InvalidInputError("Invalid lifecycle reload options")
            if timeout_ms is not None:
                raise InvalidInputError("timeout_ms and lifecycle are mutually exclusive")
            operation_id = f"rld-{uuid.uuid4().hex}"
            reload_options = {
                "timeout_ms": timeout,
                "timeout_policy": "abort" if policy == "abort_reload" else "continue_waiting",
                "operation_id": operation_id,
            }

        if module_id is not None and path_filter is not None:
            raise ModuleReloadConflictError("module_id and path_filter are mutually exclusive")
        if module_id is None and path_filter is None:
            raise InvalidInputError("Either module_id or path_filter must be provided")

        if module_id is not None:
            if not isinstance(module_id, str) or not module_id:
                raise InvalidInputError("module_id must be a non-empty string")
            if module_id == self.module_id and self._registry.get(self.module_id) is not None:
                raise ReloadFailedError(module_id, "The reload control module cannot reload itself")
            if module_id.startswith("system."):
                raise InvalidInputError(f"System module '{module_id}' cannot be reloaded via reload_module")
            if self._registry.get(module_id) is None:
                raise ModuleNotFoundError(module_id)
            targets = [module_id]
            correlation_id = ""
        else:
            if not isinstance(path_filter, str) or not path_filter:
                raise InvalidInputError("path_filter must be a non-empty string")
            if match_glob(path_filter, self.module_id) and self._registry.get(self.module_id) is not None:
                raise ReloadFailedError(self.module_id, "The reload control module cannot reload itself")
            targets = sorted(
                mid for mid in self._registry.list() if not mid.startswith("system.") and match_glob(path_filter, mid)
            )
            correlation_id = f"rld-{uuid.uuid4().hex[:12]}" if targets else ""

        if self._reloader is None and (targets or operation_id is None):
            raise ReloadFailedError(
                str(module_id or path_filter or self.module_id),
                "No reloader is configured for system.control.reload_module",
            )

        started = time.monotonic()
        reloaded: list[str] = []
        rows: list[dict[str, Any]] = []
        version_slot: str | None = None
        correlation_id = operation_id or correlation_id
        for target in targets:
            try:
                res = self._reloader.reload(target, **reload_options)
                if inspect.isawaitable(res):
                    res = await res
            except ModuleError as exc:
                if operation_id is None:
                    raise
                rows.append({
                    "module_id": target,
                    "phase": "done",
                    "outcome": "absent" if isinstance(exc, ModuleNotFoundError) else "failed",
                    "error": {"code": exc.code, "phase": "pending"},
                })
                continue
            outcome = getattr(res, "outcome", None)
            if operation_id is not None:
                row: dict[str, Any] = {
                    "module_id": target,
                    "phase": "done",
                    "outcome": "reloaded" if outcome == "reloaded" else "failed",
                    "drain_timed_out": res.drain_timed_out,
                }
                if res.abort_reason is not None:
                    row["abort_reason"] = res.abort_reason
                    row["outcome"] = "retained_ready" if res.previous_ready else "retained_unavailable"
                elif outcome != "reloaded":
                    row["compensation"] = "restored" if res.previous_ready else "failed"
                if res.error_code is not None:
                    row["error"] = {"code": res.error_code, "phase": res.error_phase}
                rows.append(row)
            if outcome != "reloaded":
                if operation_id is not None:
                    continue
                raise ReloadFailedError(
                    target,
                    str(getattr(res, "reason", None) or f"Reload did not succeed for module '{target}' (outcome={outcome!r})"),
                )
            reloaded.append(target)
            version_slot = getattr(res, "version_slot", None)

            if self._audit_store is not None:
                identity = getattr(context, "identity", None)
                self._audit_store.append(
                    AuditEntry(
                        timestamp=_iso_now(),
                        action="reload_module",
                        target_module_id=target,
                        actor_id=_actor_id(context),
                        actor_type=getattr(identity, "type", "unknown") if identity is not None else "unknown",
                        trace_id=getattr(context, "trace_id", "") or "",
                        change={"reason": reason, "path_filter": path_filter},
                        correlation_id=correlation_id,
                    )
                )

            payload = {
                "module_id": target,
                "reason": reason,
                **audit_payload_extras(context),
            }
            if correlation_id:
                payload["correlation_id"] = correlation_id
            if operation_id is not None:
                payload["operation_id"] = operation_id
            _emit_event(self._emitter, "apcore.module.reloaded", target, "info", payload)

        duration_ms = round((time.monotonic() - started) * 1000.0, 3)
        success = len(reloaded) == len(targets)
        result: dict[str, Any] = {
            "success": success,
            "module_id": module_id,
            "reload_duration_ms": duration_ms,
        }
        if module_id is None:
            result["reloaded_modules"] = reloaded
        elif isinstance(version_slot, str):
            result.update(previous_version=version_slot, new_version=version_slot)
        if operation_id is not None:
            result["lifecycle_report"] = {
                "operation_id": operation_id,
                "kind": "reload",
                "status": "completed" if success else "failed",
                "modules": rows,
                "event_flush": "not_applicable",
            }
        return result


def _config_value(config: Any | None, path: str, default: Any = None) -> Any:
    if isinstance(config, dict) and path not in config:
        current: Any = config
        for segment in path.split("."):
            if not isinstance(current, dict) or segment not in current:
                return default
            current = current[segment]
        return current
    getter = getattr(config, "get", None)
    return getter(path, default) if callable(getter) else default


def _usage_retention_hours(config: Any | None) -> int:
    key = "sys_modules.usage.retention_hours"
    hours = _config_value(config, key, 168)
    if type(hours) is not int or hours < 1:
        raise ConfigError(message=f"{key} must be a positive integer")
    return hours


def _extract_config_sensitive_keys(config: Any | None, explicit: tuple[str, ...] | list[str] | set[str] | frozenset[str]) -> tuple[str, ...]:
    keys: list[str] = [k for k in explicit if isinstance(k, str) and k.strip()]
    paths = (
        "obs.redaction.sensitive_keys",
        "observability.redaction.sensitive_keys",
        "redaction.sensitive_keys",
        "logging.sensitive_keys",
    )
    for path in paths:
        value = _config_value(config, path)
        if isinstance(value, (list, tuple, set, frozenset)):
            keys.extend(item for item in value if isinstance(item, str) and item.strip())
    return tuple(dict.fromkeys(keys))


def register_sys_modules(
    registry: Any,
    *,
    config: Any | None = None,
    toggle_state: ToggleState | None = None,
    metrics_collector: MetricsCollector | None = None,
    usage_collector: Any | None = None,
    reloader: Any | None = None,
    authorizer: Any | None = None,
    sensitive_keys: tuple[str, ...] | list[str] | set[str] | frozenset[str] = (),
    audit_store: AuditStore | None = None,
    emitter: Any | None = None,
    include_control: bool = True,
    fail_on_error: bool = False,
) -> list[str]:
    """Register `apcore_kit.ops` system modules into *registry*.

    Returns successfully registered IDs. By default registration failures are
    logged and remaining modules are attempted; `fail_on_error` stops at the first error.
    """
    configured = getattr(config, "_get_configured", None)
    enabled = (
        configured("sys_modules.enabled", True) if callable(configured)
        else _config_value(config, "sys_modules.enabled", True)
    )
    if enabled is False:
        return []

    bucketing_key = "sys_modules.usage.bucketing_strategy"
    if _config_value(config, bucketing_key, "hourly") != "hourly":
        raise ConfigError(message=f"{bucketing_key} must be 'hourly'")
    retention_hours = _usage_retention_hours(config)

    state = toggle_state if toggle_state is not None else ToggleState()
    configured_name = _config_value(config, "project.name")
    configured_version = _config_value(config, "project.version")
    project_name = configured_name if isinstance(configured_name, str) and configured_name else "apcore"
    project_version = configured_version if isinstance(configured_version, str) else None

    resolved_sensitive = _extract_config_sensitive_keys(config, sensitive_keys)
    health = HealthModule(registry, metrics_collector=metrics_collector, toggle_state=state)
    modules: list[Any] = []
    if _config_value(config, "sys_modules.health.enabled", True):
        modules.extend([health, HealthSummaryModule(
            health, registry, project_name=project_name, project_version=project_version,
        )])
    if _config_value(config, "sys_modules.manifest.enabled", True):
        modules.extend([
            ManifestModule(registry, authorizer=authorizer),
            ManifestFullModule(registry, authorizer=authorizer, project_name=project_name),
            ManifestSearchModule(registry, authorizer=authorizer),
        ])
    if _config_value(config, "sys_modules.usage.enabled", True):
        resolved_usage = usage_collector if usage_collector is not None else KitUsageCollector(
            retention_hours=retention_hours,
        )
        modules.extend([UsageModule(registry, resolved_usage), UsageSummaryModule(resolved_usage)])
    if include_control and _config_value(config, "sys_modules.control.enabled", True):
        modules.extend(
            [
                ToggleFeatureModule(registry, state, audit_store=audit_store, emitter=emitter),
                UpdateConfigModule(config, audit_store=audit_store, emitter=emitter, sensitive_keys=resolved_sensitive),
                ReloadModule(registry, reloader=reloader, audit_store=audit_store, emitter=emitter),
            ]
        )

    registered: list[str] = []
    reg_fn = getattr(registry, "register_internal", registry.register)
    for mod in modules:
        try:
            reg_fn(mod.module_id, mod)
            registered.append(mod.module_id)
        except Exception as exc:
            if fail_on_error:
                raise SysModuleRegistrationError(module_id=mod.module_id, reason=str(exc)) from exc
            _logger.error("Failed to register system module %s: %s", mod.module_id, exc)
    return registered


register_ops_modules = register_sys_modules
