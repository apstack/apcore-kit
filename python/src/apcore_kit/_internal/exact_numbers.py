"""C1 isolated startup probe verifying Core runtime exact-numbers/v1 enforcement."""

from __future__ import annotations

from functools import lru_cache
from typing import Any

import apcore
from apcore import SchemaParseError, SchemaValidator
from apcore.schema.model import SchemaModelCompiler


def _probe_schema(maximum: str, *, version: int = 1) -> dict[str, Any]:
    # Isolated schema with NO pattern, enum, or const so regex/static checks cannot spoof support.
    return {
        "type": "object",
        "properties": {
            "value": {
                "type": "string",
                "format": "decimal",
                "x-apcore-exact": {
                    "version": version,
                    "precision": 5,
                    "scale": 2,
                    "scaleMode": "fixed",
                    "maximum": maximum,
                },
            }
        },
        "required": ["value"],
        "additionalProperties": False,
    }


def verify_exact_numbers_runtime() -> None:
    """Verify that the linked Core runtime truly enforces exact-numbers/v1.

    Raises RuntimeError if Core lacks the capability advertisement or fails any
    isolated dual-bound, negative-zero, scale, type, or unknown-version probe.
    """
    has_cap = getattr(apcore, "has_capability", None)
    if not callable(has_cap) or not has_cap("exact-numbers/v1"):
        raise RuntimeError("Core runtime does not advertise capability 'exact-numbers/v1'")

    compiler = SchemaModelCompiler()
    validator = SchemaValidator()

    # Probe 1: maximum "9.99"
    m1 = compiler.generate_model(_probe_schema("9.99"), "ExactProbeMax999")
    if not validator.validate({"value": "1.00"}, m1).valid:
        raise RuntimeError("Exact-numbers probe failed: rejected valid '1.00'")
    if not validator.validate({"value": "9.99"}, m1).valid:
        raise RuntimeError("Exact-numbers probe failed: rejected boundary '9.99'")
    for bad in (1, "1.0", "-0.00", "10.00"):
        if validator.validate({"value": bad}, m1).valid:
            raise RuntimeError(f"Exact-numbers probe failed: accepted invalid payload ({type(bad).__name__})")

    # Probe 2: tightened maximum "1.99" (defeats static regex / stale cache spoofing)
    m2 = compiler.generate_model(_probe_schema("1.99"), "ExactProbeMax199")
    if not validator.validate({"value": "1.99"}, m2).valid:
        raise RuntimeError("Exact-numbers probe failed: rejected boundary '1.99'")
    if validator.validate({"value": "2.00"}, m2).valid:
        raise RuntimeError("Exact-numbers probe failed: accepted '2.00' above tightened maximum '1.99'")

    # Probe 3: unknown version MUST be rejected at schema compile/load time
    try:
        compiler.generate_model(_probe_schema("9.99", version=2), "ExactProbeBadVersion")
    except SchemaParseError:
        pass
    else:
        raise RuntimeError("Exact-numbers probe failed: accepted unknown x-apcore-exact version 2")


def has_exact_assertions(schema: Any) -> bool:
    """Return True when *schema* contains any ``x-apcore-exact`` declaration in schema positions."""
    if not isinstance(schema, dict):
        return False
    # Scan strictly over JSON Schema positions (skipping properties maps
    # themselves and instance-data keywords like enum/const/default/examples).
    single_keys = (
        "items",
        "additionalItems",
        "contains",
        "additionalProperties",
        "unevaluatedProperties",
        "unevaluatedItems",
        "propertyNames",
        "not",
        "if",
        "then",
        "else",
        "contentSchema",
    )
    map_keys = ("properties", "patternProperties", "$defs", "definitions", "dependentSchemas", "dependencies")
    array_keys = ("allOf", "anyOf", "oneOf", "prefixItems", "items")
    pending: list[Any] = [schema]
    seen: set[int] = set()
    while pending:
        node = pending.pop()
        if not isinstance(node, dict) or id(node) in seen:
            continue
        seen.add(id(node))
        if "x-apcore-exact" in node:
            return True
        for k in single_keys:
            child = node.get(k)
            if isinstance(child, dict):
                pending.append(child)
        for k in map_keys:
            children = node.get(k)
            if isinstance(children, dict):
                pending.extend(child for child in children.values() if isinstance(child, dict))
        for k in array_keys:
            children = node.get(k)
            if isinstance(children, list):
                pending.extend(child for child in children if isinstance(child, dict))
    return False


@lru_cache(maxsize=1)
def ensure_exact_support() -> None:
    """Cache successful probes only. Unmarked modules never require a probe."""
    verify_exact_numbers_runtime()


def require_exact_runtime(descriptor: Any, executor: Any = None) -> bool:
    """Check both directions before publishing, replacing or dispatching a module."""
    from apcore_kit._internal.surface_executor import resolve_core_executor

    for attr in ("input_schema", "output_schema"):
        schema = descriptor.get(attr) if isinstance(descriptor, dict) else getattr(descriptor, attr, None)
        export = getattr(schema, "model_json_schema", None)
        if callable(export):
            from pydantic import PydanticUserError

            try:
                schema = export()
            except PydanticUserError:
                raise RuntimeError(f"Cannot verify exact-numbers/v1 for incomplete {attr}") from None
        if has_exact_assertions(schema):
            ensure_exact_support()
            if executor is not None and resolve_core_executor(executor) is None:
                raise RuntimeError("Cannot verify exact-numbers/v1 support for this executor")
            return True
    return False
