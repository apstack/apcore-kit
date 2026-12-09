"""Control-plane and introspection system modules for `apcore_kit.ops`.

All modules operate purely in memory using public Core `Registry` and
`apcore.perception` APIs. Retired disk overrides and directory dependency-graph
magic are absent.
"""

from __future__ import annotations

import inspect
import time
import uuid
from datetime import datetime, timezone
from typing import Any

from apcore.errors import (
    InvalidInputError,
    ModuleNotFoundError,
    ModuleReloadConflictError,
    ReloadFailedError,
    SchemaValidationError,
    SysModuleRegistrationError,
)
from apcore.module import ModuleAnnotations
from apcore.utils.pattern import match_glob
from apcore_kit.ops.audit import AuditEntry, AuditStore
from apcore_kit.ops.identity import audit_payload_extras, extract_caller_id
from apcore_kit.ops.metrics import MetricsCollector
from apcore_kit.ops.toggle import ToggleFeatureModule, ToggleState, _emit_event
from apcore_kit.ops.update_config import UpdateConfigModule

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
        "dependencies": list(getattr(desc, "dependencies", ()) or ()),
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
    annotations = ModuleAnnotations(readonly=True, idempotent=True)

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
        module_id = inputs.get("module_id")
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
        elif error_rate >= 0.5:
            status = "error"
        elif error_rate > 0.0:
            status = "degraded"
        else:
            status = "healthy"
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
    input_schema: dict[str, Any] = {"type": "object", "additionalProperties": False, "properties": {}}
    output_schema: dict[str, Any] = {
        "type": "object",
        "required": ["overall_status", "total_modules", "healthy", "degraded", "error", "disabled", "modules"],
    }
    annotations = ModuleAnnotations(readonly=True, idempotent=True)

    def __init__(self, health_module: HealthModule, registry: Any, project_name: str = "apcore") -> None:
        self._health = health_module
        self._registry = registry
        self._project_name = project_name

    def execute(self, inputs: dict[str, Any], context: Any = None) -> dict[str, Any]:
        module_ids = sorted(self._registry.list())
        counts = {"healthy": 0, "degraded": 0, "error": 0, "disabled": 0}
        details: list[dict[str, Any]] = []
        for mid in module_ids:
            info = self._health.execute({"module_id": mid}, context)
            counts[info["status"]] += 1
            details.append(info)
        if counts["error"] > 0:
            overall = "error"
        elif counts["degraded"] > 0:
            overall = "degraded"
        else:
            overall = "healthy"
        return {
            "overall_status": overall,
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
        desc = self._registry.get_definition(module_id)
        if desc is None:
            raise ModuleNotFoundError(module_id)
        visible, _ = _check_visibility(self._authorizer, module_id, desc, context)
        if not visible:
            raise ModuleNotFoundError(module_id)
        return _descriptor_to_dict(module_id, desc)


class ManifestFullModule:
    """`system.manifest.full` — manifest listing for all visible registered modules."""

    module_id = "system.manifest.full"
    description = "Return descriptors for all registered modules visible to the caller."
    input_schema: dict[str, Any] = {"type": "object", "additionalProperties": False, "properties": {}}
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
        for mid in sorted(self._registry.list()):
            desc = self._registry.get_definition(mid)
            visible, _ = _check_visibility(self._authorizer, mid, desc, context)
            if not visible:
                continue
            modules.append(_descriptor_to_dict(mid, desc))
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
        query = (inputs.get("query") or "").lower()
        tag = inputs.get("tag")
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
            if tag and tag not in tags:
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
        return {"items": items, "next_cursor": None}


class UsageModule:
    """`system.usage.module` — usage metrics for a single module via Core `perception.UsageCollector`."""

    module_id = "system.usage.module"
    description = "Return usage summary for a single module."
    input_schema: dict[str, Any] = {
        "type": "object",
        "required": ["module_id"],
        "additionalProperties": False,
        "properties": {
            "module_id": {"type": "string", "minLength": 1},
            "period": {"type": "string"},
        },
    }
    output_schema: dict[str, Any] = {"type": "object", "required": ["module_id", "call_count", "error_count"]}
    annotations = ModuleAnnotations(readonly=True, idempotent=True)

    def __init__(self, registry: Any, usage_collector: Any | None = None) -> None:
        self._registry = registry
        self._usage = usage_collector

    def execute(self, inputs: dict[str, Any], context: Any = None) -> dict[str, Any]:
        module_id = inputs.get("module_id")
        if not isinstance(module_id, str) or not module_id:
            raise InvalidInputError("module_id must be a non-empty string")
        if self._registry.get(module_id) is None:
            raise ModuleNotFoundError(module_id)
        period = inputs.get("period", "24h")
        if self._usage is not None and hasattr(self._usage, "summary"):
            summary = self._usage.summary(module_id)
            return {
                "module_id": module_id,
                "call_count": getattr(summary, "total_calls", 0),
                "error_count": getattr(summary, "error_count", 0),
                "avg_latency_ms": getattr(summary, "avg_latency_ms", 0.0),
                "p99_latency_ms": getattr(summary, "p99_latency_ms", 0.0),
            }
        if self._usage is not None and hasattr(self._usage, "get_usage"):
            summary = self._usage.get_usage(module_id, period=period)
            return {
                "module_id": module_id,
                "call_count": getattr(summary, "call_count", 0),
                "error_count": getattr(summary, "error_count", 0),
                "avg_latency_ms": getattr(summary, "avg_latency_ms", 0.0),
                "p99_latency_ms": getattr(summary, "p99_latency_ms", 0.0),
            }
        return {
            "module_id": module_id,
            "call_count": 0,
            "error_count": 0,
            "avg_latency_ms": 0.0,
            "p99_latency_ms": 0.0,
        }


class UsageSummaryModule:
    """`system.usage.summary` — aggregated usage summary across modules."""

    module_id = "system.usage.summary"
    description = "Return aggregated usage statistics across all modules."
    input_schema: dict[str, Any] = {
        "type": "object",
        "additionalProperties": False,
        "properties": {"period": {"type": "string"}},
    }
    output_schema: dict[str, Any] = {"type": "object", "required": ["total_calls", "total_errors", "modules"]}
    annotations = ModuleAnnotations(readonly=True, idempotent=True)

    def __init__(self, registry: Any, usage_collector: Any | None = None) -> None:
        self._registry = registry
        self._usage = usage_collector

    def execute(self, inputs: dict[str, Any], context: Any = None) -> dict[str, Any]:
        period = inputs.get("period", "24h")
        per_module: list[dict[str, Any]] = []
        total_calls = 0
        total_errors = 0
        usage_mod = UsageModule(self._registry, self._usage)
        for mid in sorted(self._registry.list()):
            info = usage_mod.execute({"module_id": mid, "period": period}, context)
            total_calls += int(info["call_count"])
            total_errors += int(info["error_count"])
            per_module.append(info)
        return {
            "total_calls": total_calls,
            "total_errors": total_errors,
            "modules": per_module,
        }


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
        },
    }
    output_schema: dict[str, Any] = {
        "type": "object",
        "required": ["success", "module_id"],
        "additionalProperties": False,
        "properties": {
            "success": {"type": "boolean"},
            "module_id": {"type": ["string", "null"]},
            "reload_duration_ms": {"type": "number"},
            "reloaded_modules": {"type": "array", "items": {"type": "string"}},
        },
    }
    annotations = ModuleAnnotations(
        readonly=False,
        destructive=False,
        idempotent=True,
        requires_approval=True,
    )

    _ALLOWED_KEYS = frozenset({"module_id", "path_filter", "reason", "timeout_ms"})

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

        if module_id is not None and path_filter is not None:
            raise ModuleReloadConflictError("module_id and path_filter are mutually exclusive")
        if module_id is None and path_filter is None:
            raise InvalidInputError("Either module_id or path_filter must be provided")

        if module_id is not None:
            if not isinstance(module_id, str) or not module_id:
                raise InvalidInputError("module_id must be a non-empty string")
            if module_id.startswith("system."):
                raise InvalidInputError(f"System module '{module_id}' cannot be reloaded via reload_module")
            if self._registry.get(module_id) is None:
                raise ModuleNotFoundError(module_id)
            targets = [module_id]
            correlation_id = ""
        else:
            if not isinstance(path_filter, str) or not path_filter:
                raise InvalidInputError("path_filter must be a non-empty string")
            targets = sorted(
                mid for mid in self._registry.list() if not mid.startswith("system.") and match_glob(path_filter, mid)
            )
            correlation_id = f"rld-{uuid.uuid4().hex[:12]}" if targets else ""

        if self._reloader is None:
            raise ReloadFailedError(
                str(module_id or path_filter or self.module_id),
                "No reloader is configured for system.control.reload_module",
            )

        started = time.monotonic()
        reloaded: list[str] = []
        for target in targets:
            res = self._reloader.reload(target, timeout_ms=timeout_ms)
            if inspect.isawaitable(res):
                res = await res
            outcome = getattr(res, "outcome", None)
            if outcome != "reloaded":
                raise ReloadFailedError(
                    target,
                    str(getattr(res, "reason", None) or f"Reload did not succeed for module '{target}' (outcome={outcome!r})"),
                )
            reloaded.append(target)

            if self._audit_store is not None:
                identity = getattr(context, "identity", None)
                self._audit_store.append(
                    AuditEntry(
                        timestamp=_iso_now(),
                        action="reload_module",
                        target_module_id=target,
                        actor_id=extract_caller_id(context),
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
            _emit_event(self._emitter, "apcore.module.reloaded", target, "info", payload)

        duration_ms = round((time.monotonic() - started) * 1000.0, 3)
        if module_id is not None:
            return {
                "success": True,
                "module_id": module_id,
                "reload_duration_ms": duration_ms,
            }
        return {
            "success": True,
            "module_id": None,
            "reloaded_modules": reloaded,
            "reload_duration_ms": duration_ms,
        }


def _extract_config_sensitive_keys(config: Any | None, explicit: tuple[str, ...] | list[str] | set[str] | frozenset[str]) -> tuple[str, ...]:
    keys: list[str] = [k for k in explicit if isinstance(k, str) and k.strip()]
    paths = (
        "obs.redaction.sensitive_keys",
        "observability.redaction.sensitive_keys",
        "redaction.sensitive_keys",
        "logging.sensitive_keys",
    )
    if config is not None:
        if isinstance(config, dict):
            for path in paths:
                cur: Any = config
                if path in config:
                    cur = config[path]
                else:
                    for seg in path.split("."):
                        cur = cur.get(seg) if isinstance(cur, dict) else None
                if isinstance(cur, (list, tuple, set, frozenset)):
                    keys.extend(str(item) for item in cur if isinstance(item, str) and item.strip())
        elif callable(getattr(config, "get", None)):
            for path in paths:
                val = config.get(path, None)
                if isinstance(val, (list, tuple, set, frozenset)):
                    keys.extend(str(item) for item in val if isinstance(item, str) and item.strip())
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
) -> list[str]:
    """Register `apcore_kit.ops` system modules into *registry*.

    Returns the list of registered module IDs.
    """
    state = toggle_state if toggle_state is not None else ToggleState()
    project_name = "apcore"
    if config is not None:
        if hasattr(config, "get") and callable(config.get):
            cfg_name = config.get("project.name", None)
            if isinstance(cfg_name, str) and cfg_name:
                project_name = cfg_name
        elif isinstance(config, dict) and isinstance(config.get("project"), dict):
            cfg_name = config["project"].get("name")
            if isinstance(cfg_name, str) and cfg_name:
                project_name = cfg_name

    resolved_sensitive = _extract_config_sensitive_keys(config, sensitive_keys)
    health = HealthModule(registry, metrics_collector=metrics_collector, toggle_state=state)
    modules: list[Any] = [
        health,
        HealthSummaryModule(health, registry, project_name=project_name),
        ManifestModule(registry, authorizer=authorizer),
        ManifestFullModule(registry, authorizer=authorizer, project_name=project_name),
        ManifestSearchModule(registry, authorizer=authorizer),
        UsageModule(registry, usage_collector=usage_collector),
        UsageSummaryModule(registry, usage_collector=usage_collector),
    ]
    if include_control:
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
            raise SysModuleRegistrationError(module_id=mod.module_id, reason=str(exc)) from exc
    return registered


register_ops_modules = register_sys_modules
