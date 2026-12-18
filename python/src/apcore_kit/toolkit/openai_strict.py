"""OpenAI structured-outputs strict-mode compatibility detection.

This lightweight, zero-heavy-dependency validator lives in ``apcore_kit.toolkit``
so both ``toolkit.BindingLoader`` (preserving ``BINDING_STRICT_SCHEMA_INCOMPATIBLE``
without any ``mcp`` dependency) and ``apcore_kit.mcp`` OpenAI converters share
the exact same implementation.

Detection **never rewrites** the schema. In particular, an author-written
``oneOf`` is reported rather than silently downgraded to ``anyOf``: the two
differ in exclusivity and apcore's validator relies on that distinction.
"""

from __future__ import annotations

from typing import Any

from apcore_kit.toolkit.errors import BindingStrictSchemaIncompatibleError

__all__ = [
    "SUPPORTED_FORMATS",
    "UNSUPPORTED_KEYWORDS",
    "assert_openai_strict_compatible",
    "detect_openai_strict_incompatibilities",
]

#: JSON Schema keywords OpenAI structured outputs rejects under ``strict: true``.
UNSUPPORTED_KEYWORDS: tuple[str, ...] = (
    # Composition — explicitly unsupported by OpenAI.
    "allOf",
    "dependentRequired",
    "dependentSchemas",
    "else",
    "if",
    "not",
    "then",
    # `oneOf` is absent from the supported list (only `anyOf` is named).
    "oneOf",
    # String constraints beyond `pattern` / `format`.
    "maxLength",
    "minLength",
    # Object keywords beyond `properties` / `required` / `additionalProperties`.
    "maxProperties",
    "minProperties",
    "patternProperties",
    "propertyNames",
    "unevaluatedProperties",
    # Array keywords beyond `items` / `minItems` / `maxItems`.
    "additionalItems",
    "contains",
    "maxContains",
    "minContains",
    "prefixItems",
    "unevaluatedItems",
    "uniqueItems",
)

#: The nine ``format`` values OpenAI accepts for strings.
SUPPORTED_FORMATS: frozenset[str] = frozenset(
    {
        "date-time",
        "time",
        "date",
        "duration",
        "email",
        "hostname",
        "ipv4",
        "ipv6",
        "uuid",
    }
)


def detect_openai_strict_incompatibilities(schema: Any) -> list[str]:
    """Return every feature OpenAI structured outputs rejects under ``strict: true``.

    Entries are JSON-path-like descriptors, sorted and deduplicated so Python,
    TypeScript, and Rust produce byte-identical lists:

    - ``$.tags.uniqueItems``   — unsupported keyword at that location
    - ``$.created.format=uri`` — unsupported ``format`` value
    - ``$.anyOf``              — ``anyOf`` at the root (the root must be an object)

    An empty list means the schema is compatible.
    """
    found: list[str] = []

    def walk(node: Any, path: str, is_root: bool) -> None:
        if not isinstance(node, dict):
            return

        for keyword in UNSUPPORTED_KEYWORDS:
            if keyword in node:
                found.append(f"{path}.{keyword}")

        # `anyOf` is supported, but not as the root schema.
        if is_root and "anyOf" in node:
            found.append(f"{path}.anyOf")

        fmt = node.get("format")
        if isinstance(fmt, str) and fmt not in SUPPORTED_FORMATS:
            found.append(f"{path}.format={fmt}")

        properties = node.get("properties")
        if isinstance(properties, dict):
            for key in sorted(properties):
                walk(properties[key], f"{path}.{key}", False)

        items = node.get("items")
        if isinstance(items, dict):
            walk(items, f"{path}[]", False)

        additional_properties = node.get("additionalProperties")
        if isinstance(additional_properties, dict):
            walk(additional_properties, f"{path}.additionalProperties", False)

        for combinator in ("anyOf", "oneOf"):
            branches = node.get(combinator)
            if isinstance(branches, list):
                for index, branch in enumerate(branches):
                    walk(branch, f"{path}.{combinator}[{index}]", False)

        for defs_key in ("$defs", "definitions"):
            defs = node.get(defs_key)
            if isinstance(defs, dict):
                for key in sorted(defs):
                    walk(defs[key], f"{path}.{defs_key}.{key}", False)

    walk(schema, "$", True)
    return sorted(set(found))


def assert_openai_strict_compatible(
    schema: dict[str, Any],
    *,
    module_id: str,
    side: str | None = None,
    file_path: str | None = None,
    line: int | None = None,
) -> None:
    """Raise :class:`BindingStrictSchemaIncompatibleError` for an incompatible schema.

    No-op for compatible schemas.
    """
    features = detect_openai_strict_incompatibilities(schema)
    if not features:
        return

    listed = features if side is None else [f"{side}:{feature}" for feature in features]
    raise BindingStrictSchemaIncompatibleError(
        module_id=module_id,
        features_listed=listed,
        file_path=file_path,
        line=line,
    )
