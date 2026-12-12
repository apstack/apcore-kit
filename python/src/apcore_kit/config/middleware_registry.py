"""Host-supplied MiddlewareFactoryRegistry for declarative YAML middleware chains (0.3-layer-architecture.md §4.2.4).

Strictly decoupled from `apcore_kit.runtime` — `config` owns only schema parsing and the
factory registry interface; `runtime` exports dependency-free factory callbacks, and `app`
(or the host) wires them together at assembly time.
"""

from __future__ import annotations

from collections.abc import Callable, Sequence
from typing import Any

from apcore_kit.config.errors import ConfigError
from apcore.middleware.base import Middleware

__all__ = ["MiddlewareFactory", "MiddlewareFactoryRegistry"]

MiddlewareFactory = Callable[[dict[str, Any]], Middleware]


class MiddlewareFactoryRegistry:
    """Registry mapping declarative middleware `type` names to host-supplied builder callbacks."""

    def __init__(self) -> None:
        self._factories: dict[str, MiddlewareFactory] = {}

    def register(self, type_name: str, factory: MiddlewareFactory) -> None:
        """Register a factory callback for middleware `type_name`."""
        if not isinstance(type_name, str) or not type_name.strip():
            raise ConfigError("Middleware factory type_name must be a non-empty string")
        if not callable(factory):
            raise ConfigError(f"Middleware factory for '{type_name}' must be callable")
        self._factories[type_name.strip()] = factory

    def register_many(self, factories: dict[str, MiddlewareFactory]) -> None:
        """Register multiple middleware factories from a mapping."""
        for name, factory in factories.items():
            self.register(name, factory)

    def unregister(self, type_name: str) -> bool:
        """Unregister a middleware factory by type name."""
        return self._factories.pop(type_name, None) is not None

    def has(self, type_name: str) -> bool:
        """Return whether a factory is registered for `type_name`."""
        return type_name in self._factories

    def list_types(self) -> tuple[str, ...]:
        """Return sorted registered middleware type names."""
        return tuple(sorted(self._factories.keys()))

    def build(self, entry: dict[str, Any]) -> Middleware:
        """Instantiate a single Middleware from a declarative config entry `{type, ...}`."""
        if not isinstance(entry, dict):
            raise ConfigError("Middleware config entry must be a mapping")
        type_name = entry.get("type")
        if not isinstance(type_name, str) or not type_name.strip():
            raise ConfigError("Middleware config entry must specify a non-empty string 'type'")
        factory = self._factories.get(type_name.strip())
        if factory is None:
            raise ConfigError(
                f"Unknown middleware type '{type_name}'. Registered types: {list(self.list_types())}"
            )
        params = {k: v for k, v in entry.items() if k != "type"}
        return factory(params)

    def build_chain(self, entries: Sequence[dict[str, Any]]) -> list[Middleware]:
        """Instantiate an ordered chain of Middleware instances from declarative entries."""
        if not isinstance(entries, Sequence) or isinstance(entries, (str, bytes)):
            raise ConfigError("Middleware configuration must be a list of entry mappings")
        return [self.build(entry) for entry in entries]
