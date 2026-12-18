"""Shared rejection of retired declarative pipeline/middleware config keys.

Normative rule (docs/spec/0.3-layer-architecture.md §4.2): App and MCP startup
MUST reject any *declared* ``mcp.pipeline``, ``mcp.middleware``, ``pipeline``,
or ``middleware`` key with ``CONFIG_INVALID``. A declared empty array or
``null`` is still a declaration; a namespace default the host did not declare
MUST NOT fail startup.
"""

from __future__ import annotations

import types
from typing import Any

RETIRED_CONFIG_KEYS: tuple[tuple[str, str], ...] = (
    (
        "mcp.pipeline",
        "Core fixed 11-step governed pipeline with AdmissionGuard / ResourceFactory / OutcomeObserver",
    ),
    (
        "mcp.middleware",
        "typed extensions: admission_guards (CircuitBreakerGuard), OuterRetryDriver, resource_factories, outcome_observers",
    ),
    (
        "pipeline",
        "Core fixed 11-step governed pipeline with AdmissionGuard / ResourceFactory / OutcomeObserver",
    ),
    (
        "middleware",
        "typed extensions: admission_guards (CircuitBreakerGuard), OuterRetryDriver, resource_factories, outcome_observers",
    ),
)


def _declared_value(config: Any, key: str, missing: object) -> Any:
    """Return the declared value for *key*, or *missing* when not declared.

    Real ``Config`` instances expose ``_get_configured``, which excludes merged
    namespace defaults. Config-like implementations without that accessor fall
    back to the defaults-merged ``get`` surface (legacy semantics).
    """
    getter = getattr(config, "_get_configured", None)
    if isinstance(getter, types.MethodType):
        return getter(key, missing)
    value = config.get(key)
    if value is None:
        return missing
    if key.endswith("middleware") and value == []:
        return missing
    return value


def reject_retired_config_keys(
    config: Any,
    *,
    skip_keys: frozenset[str] = frozenset(),
) -> None:
    """Raise ``InvalidInputError(CONFIG_INVALID)`` for any declared retired key."""
    missing = object()
    for retired_key, replacement in RETIRED_CONFIG_KEYS:
        if retired_key in skip_keys:
            continue
        declared = _declared_value(config, retired_key, missing)
        if declared is not missing:
            from apcore.errors import InvalidInputError

            raise InvalidInputError(
                code="CONFIG_INVALID",
                message=(
                    f"Retired configuration key '{retired_key}' is not supported in APCore Kit 0.3. "
                    f"Use {replacement} instead."
                ),
            )
