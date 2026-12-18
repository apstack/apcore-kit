"""Pure in-memory schema reference resolution shared by caller surfaces and Toolkit."""

from __future__ import annotations

import logging
import re
from typing import Any, cast
from urllib.parse import unquote

logger = logging.getLogger("apcore_kit.toolkit")


_SCHEMA_ANNOTATIONS = frozenset({"title", "description", "default", "examples", "deprecated", "readOnly", "writeOnly"})


def _annotation_keyword(key: str) -> bool:
    return key in _SCHEMA_ANNOTATIONS or key.startswith("x-")


def _combine_schema_ref(target: dict[str, Any], siblings: dict[str, Any]) -> dict[str, Any]:
    # Annotation-only siblings can be copied without changing validation.
    if all(_annotation_keyword(key) for key in siblings):
        return {**target, **siblings}
    combined = {key: value for key, value in target.items() if _annotation_keyword(key)}
    combined.update(siblings)
    # CLI schema consumers use an explicit type to parse the argument. Keeping
    # either declared type at the surface is redundant with the intersection.
    schema_type = target.get("type")
    if schema_type is not None:
        combined.setdefault("type", schema_type)
    # Keep sibling keywords adjacent to the referenced evaluation. For
    # example, unevaluatedProperties can see properties evaluated by allOf.
    sibling_all_of = siblings.get("allOf")
    combined["allOf"] = [target, *(sibling_all_of if isinstance(sibling_all_of, list) else [])]
    return combined


def _walk_local_pointer(document: dict[str, Any], reference: str) -> Any:
    """Resolve an RFC 6901 local URI fragment to any JSON value."""
    if not reference.startswith("#"):
        raise ValueError("expected a same-document JSON Pointer")
    if re.search(r"%(?![0-9a-fA-F]{2})", reference):
        raise ValueError("invalid URI fragment encoding")
    try:
        pointer = unquote(reference[1:], errors="strict")
    except UnicodeError as error:
        raise ValueError("fragment is not valid UTF-8") from error
    if not pointer.startswith("/"):
        raise ValueError("expected a same-document JSON Pointer")
    current: Any = document
    for token in pointer[1:].split("/"):
        if re.search(r"~(?![01])", token):
            raise ValueError("invalid JSON Pointer escape")
        name = token.replace("~1", "/").replace("~0", "~")
        if isinstance(current, dict) and name in current:
            current = current[name]
        elif isinstance(current, list) and re.fullmatch(r"0|[1-9][0-9]*", name):
            # Bound the integer conversion by the size of the target array.
            if len(name) > len(str(len(current))) or int(name) >= len(current):
                raise ValueError("pointer does not identify an object")
            current = current[int(name)]
        else:
            raise ValueError("pointer does not identify an object")
    return current


def resolve_ref(ref_string: str, openapi_doc: dict[str, Any]) -> dict[str, Any]:
    """Resolve a JSON $ref pointer like ``#/components/schemas/Foo``.

    Args:
        ref_string: The ``$ref`` value (e.g., ``#/components/schemas/Foo``).
        openapi_doc: The full OpenAPI document dict.

    Returns:
        The resolved schema dict, or empty dict on failure.
    """
    resolved = _resolve_pointer(ref_string, openapi_doc)
    return resolved if isinstance(resolved, dict) else {}


def _resolve_pointer(ref_string: str, openapi_doc: dict[str, Any]) -> Any:
    if not ref_string.startswith("#/"):
        return {}
    # RFC 6901 §4 — decode `~1` to `/` BEFORE `~0` to `~` (order matters).
    parts = [p.replace("~1", "/").replace("~0", "~") for p in ref_string[2:].split("/")]
    current: Any = openapi_doc
    for part in parts:
        if not isinstance(current, dict):
            return {}
        current = current.get(part, {})
    return current


def resolve_schema(
    schema: dict[str, Any],
    openapi_doc: dict[str, Any] | None,
) -> dict[str, Any]:
    """If *schema* contains a ``$ref``, resolve it; otherwise return as-is.

    Args:
        schema: A JSON Schema dict (possibly containing ``$ref``).
        openapi_doc: The full OpenAPI document (needed for ref resolution).

    Returns:
        The resolved or original schema dict.
    """
    if openapi_doc and "$ref" in schema:
        return resolve_ref(schema["$ref"], openapi_doc)
    return schema


def _deep_resolve_refs(
    schema: dict[str, Any] | bool,
    openapi_doc: dict[str, Any],
    _depth: int = 0,
    *,
    boolean_refs: bool = False,
) -> dict[str, Any] | bool:
    """Recursively resolve all ``$ref`` pointers in a schema.

    Handles nested ``$ref``, ``allOf``, ``anyOf``, ``oneOf``, and ``items``.
    Depth-limited to 16 levels to prevent infinite recursion.
    """
    if isinstance(schema, bool):
        return schema
    if boolean_refs and not isinstance(schema, dict):
        return {}
    if _depth > 16:
        logger.warning(
            "_deep_resolve_refs: depth limit (16) reached — possible circular $ref chain near %r",
            schema.get("$ref", schema.get("title", "<unknown>")),
        )
        return schema

    def resolve(child: dict[str, Any] | bool, depth: int = _depth + 1) -> dict[str, Any] | bool:
        return _deep_resolve_refs(child, openapi_doc, depth, boolean_refs=boolean_refs)

    if "$ref" in schema:
        # Resolve the target, then merge back any keys that sat BESIDE the
        # `$ref`. Discarding them silently drops `x-sensitive`, which apcore
        # reads off the *resolved* schema to decide what to redact — a field
        # the OpenAPI document marked sensitive then reaches apcore carrying
        # nothing to redact on. apcore closed the same hole in its own
        # resolver as D-98 in 0.31.0; see docs/features/openapi.md.
        reference = schema["$ref"]
        if boolean_refs:
            try:
                target = _walk_local_pointer(openapi_doc, reference) if isinstance(reference, str) else {}
            except ValueError:
                target = {}
        else:
            target = _resolve_pointer(reference, openapi_doc)
        resolved = resolve(target if isinstance(target, dict) or (boolean_refs and isinstance(target, bool)) else {})
        siblings = {k: v for k, v in schema.items() if k != "$ref"}
        if not siblings:
            return resolved
        # Siblings are walked at the SAME depth: following the reference has
        # already consumed a level and they are not a second hop.
        resolved_siblings = cast(dict[str, Any], resolve(siblings, _depth))
        if resolved is True:
            return resolved_siblings
        if resolved is False:
            # Preserve sibling annotations while keeping the schema unsatisfiable.
            existing = resolved_siblings.get("allOf")
            return {**resolved_siblings, "allOf": [False, *(existing if isinstance(existing, list) else [])]}
        if boolean_refs:
            return _combine_schema_ref(resolved, resolved_siblings)
        return {**resolved, **resolved_siblings}

    result = dict(schema)

    # Resolve inside allOf/anyOf/oneOf
    for key in ("allOf", "anyOf", "oneOf"):
        if key in result and isinstance(result[key], list):
            result[key] = [resolve(item) for item in result[key]]

    # Resolve array items — dict form (single schema) or list form (tuple validation)
    if "items" in result:
        if isinstance(result["items"], dict):
            result["items"] = resolve(result["items"])
        elif isinstance(result["items"], list):
            result["items"] = [resolve(item) for item in result["items"] if isinstance(item, (dict, bool))]

    # Resolve nested properties
    if "properties" in result and isinstance(result["properties"], dict):
        result["properties"] = {k: resolve(v) for k, v in result["properties"].items()}

    # Resolve additionalProperties when it is a schema dict (not a boolean)
    if "additionalProperties" in result and isinstance(result["additionalProperties"], dict):
        result["additionalProperties"] = resolve(result["additionalProperties"])

    # Resolve schema values inside patternProperties.
    if "patternProperties" in result and isinstance(result["patternProperties"], dict):
        result["patternProperties"] = {
            pattern: resolve(sub_schema)
            for pattern, sub_schema in result["patternProperties"].items()
            if isinstance(sub_schema, (dict, bool))
        }

    # Resolve not / if / then / else keywords
    for key in ("not", "if", "then", "else"):
        if key in result and isinstance(result[key], dict):
            result[key] = resolve(result[key])

    # Resolve prefixItems (JSON Schema draft 2020-12 tuple validation)
    if "prefixItems" in result and isinstance(result["prefixItems"], list):
        result["prefixItems"] = [resolve(item) for item in result["prefixItems"] if isinstance(item, (dict, bool))]

    return result


def deep_resolve_refs(
    schema: dict[str, Any],
    openapi_doc: dict[str, Any],
    depth: int = 0,
) -> dict[str, Any]:
    """Recursively resolve all ``$ref`` pointers in a schema.

    Handles nested ``$ref``, ``allOf``, ``anyOf``, ``oneOf``, and ``items``.
    Depth-limited to 16 levels to prevent infinite recursion on circular refs.

    Args:
        schema: A JSON Schema dict (possibly containing ``$ref`` pointers).
        openapi_doc: The full OpenAPI document dict.
        depth: Current recursion depth (callers should not set this).

    Returns:
        A new schema dict with all ``$ref`` pointers resolved.
    """
    return cast(dict[str, Any], _deep_resolve_refs(schema, openapi_doc, depth))
