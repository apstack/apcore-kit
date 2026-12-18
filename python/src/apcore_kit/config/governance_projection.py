"""Argument keys and JSON types used by Kit ACL conditions."""

from __future__ import annotations

from collections.abc import Mapping
from dataclasses import dataclass
from types import MappingProxyType
from typing import Any


def _json_type(value: Any) -> str:
    if value is None:
        return "null"
    if isinstance(value, bool):
        return "boolean"
    if isinstance(value, int):
        return "integer"
    if isinstance(value, float):
        return "number"
    if isinstance(value, str):
        return "string"
    if isinstance(value, (list, tuple)):
        return "array"
    if isinstance(value, Mapping):
        return "object"
    return "unknown"


@dataclass(frozen=True)
class GovernanceProjection:
    """A call's argument names and types, without argument values."""

    keys: frozenset[str]
    types: Mapping[str, str]

    @classmethod
    def of(cls, arguments: Mapping[str, Any] | None) -> GovernanceProjection:
        """Project top-level argument keys, excluding the approval credential."""
        types = {}
        if isinstance(arguments, Mapping):
            types = {
                key: _json_type(value)
                for key, value in arguments.items()
                if isinstance(key, str) and key != "_approval_token"
            }
        return cls(keys=frozenset(types), types=MappingProxyType(types))

    def has(self, key: str) -> bool:
        return key in self.keys

    def type_of(self, key: str) -> str | None:
        return self.types.get(key)
