"""$ref resolution and schema composition (FE-02)."""

from __future__ import annotations

import copy
from typing import Any

_COMPOSITION_KEYS = ("allOf", "anyOf", "oneOf")


class RefResolverError(Exception):
    """Base class for $ref resolution errors."""


class CircularRefError(RefResolverError):
    """Raised when a circular $ref is detected."""


class UnresolvableRefError(RefResolverError):
    """Raised when a $ref target cannot be found."""


class MaxDepthExceededError(RefResolverError):
    """Raised when $ref resolution depth exceeds the configured maximum."""


def resolve_refs(schema: dict, max_depth: int = 32, module_id: str = "") -> dict:
    """Resolve all $ref references in a JSON Schema.

    Returns a fully inlined schema with $defs/definitions removed.
    """
    defs = schema.get("$defs", schema.get("definitions", {}))
    result = _resolve_node(
        copy.deepcopy(schema), defs, visited=set(), depth=0, max_depth=max_depth, module_id=module_id, root=schema
    )

    # Remove definition keys
    result.pop("$defs", None)
    result.pop("definitions", None)
    return result


def _lookup_ref_target(root: dict, defs: dict, ref_path: str) -> Any:
    """Resolve a local JSON Pointer (RFC 6901) against *root*.

    For ``#/`` pointers, resolution is strictly authoritative against *root* (no
    silent fallback to root ``$defs`` when a nested pointer target is missing).
    """
    if ref_path == "#":
        return root
    if ref_path.startswith("#/"):
        current: Any = root
        for raw_segment in ref_path[2:].split("/"):
            segment = raw_segment.replace("~1", "/").replace("~0", "~")
            if isinstance(current, dict) and segment in current:
                current = current[segment]
            elif (
                isinstance(current, list)
                and len(segment) <= len(str(len(current)))
                and segment.isascii()
                and segment.isdigit()
                and (segment == "0" or not segment.startswith("0"))
                and int(segment) < len(current)
            ):
                current = current[int(segment)]
            else:
                return None
        return current
    key = ref_path.replace("~1", "/").replace("~0", "~")
    return defs.get(key)


def _carry_sensitivity(target: dict, source: dict) -> None:
    """Keep CLI projection precedence while honoring sensitivity on siblings."""
    if source.get("x-sensitive") is True:
        target["x-sensitive"] = True
    props = target.get("properties", {})
    for name, prop in source.get("properties", {}).items():
        if isinstance(prop, dict) and prop.get("x-sensitive") is True and isinstance(props.get(name), dict):
            props[name] = {**props[name], "x-sensitive": True}


def _resolve_node(
    node: Any,
    defs: dict,
    visited: set,
    depth: int,
    max_depth: int,
    module_id: str = "",
    root: dict | None = None,
) -> Any:
    """Recursively resolve $ref, allOf, anyOf, oneOf in a schema node."""
    if not isinstance(node, dict):
        return node
    if root is None:
        root = node

    # Handle $ref
    if "$ref" in node:
        ref_path = node["$ref"]

        if depth >= max_depth:
            raise MaxDepthExceededError(
                f"$ref resolution depth exceeded maximum of {max_depth} for module '{module_id}'."
            )

        if ref_path in visited:
            raise CircularRefError(f"Circular $ref detected in schema for module '{module_id}' at path '{ref_path}'.")

        target = _lookup_ref_target(root, defs, ref_path)
        if target is None:
            raise UnresolvableRefError(f"Unresolvable $ref '{ref_path}' in schema for module '{module_id}'.")

        # D11-002: per-chain mutable visited set (matching Rust). Add on the
        # way down, remove on the way out so sibling subtrees that reference
        # the same $def don't see a stale "already visited" entry.
        visited.add(ref_path)
        try:
            resolved = _resolve_node(copy.deepcopy(target), defs, visited, depth + 1, max_depth, module_id, root=root)
        finally:
            visited.discard(ref_path)
        if isinstance(resolved, dict):
            for key in ("default", "x-cli-positional"):
                if key in node:
                    resolved[key] = node[key]
            for key in ("properties", "x-sensitive", *_COMPOSITION_KEYS):
                if key in node:
                    sibling = _resolve_node({key: node[key]}, defs, visited, depth, max_depth, module_id, root=root)
                    _carry_sensitivity(resolved, sibling)
        return resolved

    for keyword in _COMPOSITION_KEYS:
        if keyword not in node:
            continue
        # Resolve sibling properties just like branch properties. A $ref at
        # either site may hide the only sensitivity marker.
        properties = {
            name: _resolve_node(prop, defs, visited, depth, max_depth, module_id, root=root)
            for name, prop in node.get("properties", {}).items()
        }
        branches = [
            _resolve_node(branch, defs, visited, depth + 1, max_depth, module_id, root=root)
            for branch in node[keyword]
            if isinstance(branch, dict)
        ]
        # Later definitions win. Apply annotations only after choosing the
        # final definitions, so an intervening branch cannot clear a marker.
        merged = {k: v for k, v in node.items() if k != keyword}
        merged["properties"] = properties.copy()
        for branch in branches:
            merged["properties"].update(branch.get("properties", {}))
        _carry_sensitivity(merged, {"properties": properties})
        for branch in branches:
            _carry_sensitivity(merged, branch)
        for key in _COMPOSITION_KEYS:
            if key != keyword and key in node:
                sibling = _resolve_node({key: node[key]}, defs, visited, depth, max_depth, module_id, root=root)
                _carry_sensitivity(merged, sibling)
        required = list(node["required"]) if isinstance(node.get("required"), list) else []
        if keyword == "allOf":
            for branch in branches:
                required.extend(branch.get("required", []))
        else:
            required_sets = [set(b["required"]) for b in branches if "required" in b]
            if required_sets:
                required.extend(set.intersection(*required_sets))
        merged["required"] = list(dict.fromkeys(required))

        if keyword != "allOf" and "type" not in merged:
            branch_types: list[Any] = []
            for branch in branches:
                branch_type = branch.get("type")
                branch_types.extend(branch_type if isinstance(branch_type, list) and branch_type else [branch_type])
            non_null = next((t for t in branch_types if isinstance(t, str) and t != "null"), None)
            if non_null is not None:
                if all(t in ("object", "array", "null") for t in branch_types) or (
                    "null" in branch_types and all(t in (non_null, "null") for t in branch_types)
                ):
                    # Preserve null for local validation. Click maps the non-null type to the flag.
                    types = list(dict.fromkeys(branch_types))
                    merged["type"] = types if len(types) > 1 else types[0]
                else:
                    # Preserve the existing flag type for scalar compositions.
                    merged["type"] = non_null
        return merged

    # Recursively process every dict-valued child of this node.
    # Audit D11-001 (2026-05-12): previously only `properties` was walked, leaving
    # $ref unresolved under `items`, `additionalProperties`, `patternProperties`,
    # `if`/`then`/`else`, `not`, `contains`, `propertyNames`, etc. Cross-SDK
    # parity with TypeScript ref-resolver.ts:210 and Rust ref_resolver.rs:343,
    # both of which iterate every object child.
    #
    # Audit D11-NEW-003 (2026-05-08): max_depth counts $ref hops only — plain
    # nested-schema recursion does NOT increment `depth`. Previously
    # incrementing here caused valid deeply-nested schemas to be rejected even
    # when no $ref chain existed. Aligned with Rust's interpretation of the
    # spec ("Maximum $ref resolution recursion depth", schema-parser.md
    # §Contract).
    for k, v in node.items():
        if k in ("$ref", "allOf", "anyOf", "oneOf"):
            continue
        if isinstance(v, dict):
            node[k] = _resolve_node(v, defs, visited, depth, max_depth, module_id, root=root)

    return node
