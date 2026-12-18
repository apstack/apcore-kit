"""Retired `mcp.middleware` config key guard (APCore Kit 0.3 §3.2).

Legacy declarative ``mcp.middleware`` chains are retired in APCore 0.35 / Kit 0.3.
Non-empty entries fail closed with ``CONFIG_INVALID`` naming the retired key and
its typed 0.3 replacements.
"""

from __future__ import annotations

from typing import Any

from apcore.errors import InvalidInputError


def build_middleware_from_config(entries: list[dict[str, Any]]) -> list[Any]:
    """Reject retired ``mcp.middleware`` configuration with ``CONFIG_INVALID``."""
    if not entries:
        return []
    raise InvalidInputError(
        code="CONFIG_INVALID",
        message=(
            "Retired configuration key 'mcp.middleware' is not supported in APCore Kit 0.3. "
            "Use typed extensions instead: admission_guards (CircuitBreakerGuard), "
            "OuterRetryDriver, resource_factories, and outcome_observers "
            "(LoggingObserver, MetricsObserver, ErrorHistoryObserver, UsageObserver)."
        ),
    )
