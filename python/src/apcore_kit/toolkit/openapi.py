"""OpenAPI $ref resolution and schema extraction utilities.

Standalone functions extracted from django-apcore's BaseScanner so any
scanner can use them without subclassing.
"""

from __future__ import annotations

import logging
import re
from typing import Any

from apcore_kit._schema_refs import (
    _deep_resolve_refs as _deep_resolve_refs,
    _walk_local_pointer as _walk_local_pointer,
    deep_resolve_refs as deep_resolve_refs,
    resolve_ref as resolve_ref,
    resolve_schema as resolve_schema,
)

logger = logging.getLogger("apcore_kit.toolkit")

def extract_input_schema(
    operation: dict[str, Any],
    openapi_doc: dict[str, Any] | None = None,
) -> dict[str, Any]:
    """Extract input schema from an OpenAPI operation.

    Combines query/path parameters and request body properties into a
    single ``{"type": "object", "properties": ..., "required": ...}`` schema.

    Args:
        operation: An OpenAPI operation dict (e.g., from paths["/users"]["get"]).
        openapi_doc: The full OpenAPI document (for $ref resolution).

    Returns:
        A merged JSON Schema dict for all input parameters.
    """
    # Query/path parameters — guard against malformed OpenAPI docs where
    # `parameters` is present but not a list (e.g. an object). Mirrors the
    # TypeScript implementation's `Array.isArray` check + warning so the
    # three SDKs converge on the same crash-free behaviour.
    raw_parameters = operation.get("parameters", [])
    if not isinstance(raw_parameters, list):
        logger.warning(
            "extract_input_schema: operation.parameters is not a list (got %s); ignoring",
            type(raw_parameters).__name__,
        )
        raw_parameters = []
    body_schema = _extract_json_body_schema(operation, openapi_doc)
    return _extract_input_schema(raw_parameters, body_schema, openapi_doc)


def _extract_json_body_schema(operation: dict[str, Any], openapi_doc: dict[str, Any] | None) -> dict[str, Any]:
    # Request body — use `or {}` so an explicit `null` (e.g. `"requestBody": null`
    # or `"content": null` from real generators) falls back to an empty dict
    # rather than crashing on `None.get(...)`. A malformed but TRUTHY
    # non-dict value (e.g. `"requestBody": "multipart form"`) would sail
    # past the `or {}` — guard with `isinstance` so extraction degrades
    # gracefully instead of raising `AttributeError` on `.get()`.
    request_body = operation.get("requestBody") or {}
    if not isinstance(request_body, dict):
        logger.warning(
            "extract_input_schema: operation.requestBody is not a dict (got %s); ignoring",
            type(request_body).__name__,
        )
        request_body = {}
    content = request_body.get("content") or {}
    if not isinstance(content, dict):
        logger.warning(
            "extract_input_schema: requestBody.content is not a dict (got %s); ignoring",
            type(content).__name__,
        )
        content = {}
    json_content = {}
    for ct, ct_content in content.items():
        if ct.startswith("application/json") or ct == "application/vnd.api+json":
            json_content = ct_content
            break
    body_schema = json_content.get("schema") if isinstance(json_content, dict) else None
    return resolve_schema(body_schema, openapi_doc) if isinstance(body_schema, dict) else {}


def _extract_input_schema(
    parameters: list[Any],
    body_schema: dict[str, Any],
    openapi_doc: dict[str, Any] | None,
    *,
    boolean_refs: bool = False,
) -> dict[str, Any]:
    schema: dict[str, Any] = {"type": "object", "properties": {}, "required": []}
    for param in parameters:
        if not isinstance(param, dict) or param.get("in") not in ("query", "path"):
            continue
        name = param.get("name")
        if not name:
            continue
        param_schema = param.get("schema", {"type": "string"})
        if isinstance(param_schema, bool) or boolean_refs:
            schema["properties"][name] = param_schema
        else:
            schema["properties"][name] = resolve_schema(param_schema, openapi_doc)
        if param.get("required", False):
            schema["required"].append(name)

    if body_schema:
        for name, prop in (body_schema.get("properties") or {}).items():
            if name in schema["properties"]:
                logger.warning(
                    "extract_input_schema: body field %r conflicts with path/query param — body wins",
                    name,
                )
            schema["properties"][name] = prop
        for req in body_schema.get("required") or []:
            if req not in schema["required"]:
                schema["required"].append(req)

    # Recursively resolve $ref inside individual properties
    if openapi_doc:
        for prop_name, prop_schema in list(schema["properties"].items()):
            schema["properties"][prop_name] = _deep_resolve_refs(prop_schema, openapi_doc, boolean_refs=boolean_refs)

    return schema


def extract_output_schema(
    operation: dict[str, Any],
    openapi_doc: dict[str, Any] | None = None,
) -> dict[str, Any]:
    """Extract output schema from OpenAPI operation responses (any 2xx code).

    Args:
        operation: An OpenAPI operation dict.
        openapi_doc: The full OpenAPI document (for $ref resolution).

    Returns:
        The output JSON Schema dict, or a default empty object schema.
    """
    return _extract_output_schema(operation, openapi_doc, effective_parameters=False)


def _extract_output_schema(
    operation: dict[str, Any],
    openapi_doc: dict[str, Any] | None,
    *,
    effective_parameters: bool,
) -> dict[str, Any]:
    raw_responses = operation.get("responses") or {}
    # Normalize keys to strings before matching: some frameworks (e.g.
    # django-ninja) emit integer status-code keys like `{200: ...}` rather
    # than `"200"`, which would crash `re.match` (expects str) and `sorted()`
    # on a mixed int/str keyset. Mirrors the always-string keys the
    # TypeScript/Rust SDKs receive from JSON parsing.
    responses = {str(k): v for k, v in raw_responses.items()} if isinstance(raw_responses, dict) else {}
    for status_code in sorted(k for k in responses if re.match(r"^2\d\d$", k)):
        response = responses.get(status_code) or {}
        # Guard against a malformed but TRUTHY non-dict response value
        # (e.g. `"responses": {"200": "OK"}`) — `or {}` alone does not
        # substitute for a truthy string, so `.get()` on it would raise.
        if not isinstance(response, dict):
            logger.warning(
                "extract_output_schema: responses[%r] is not a dict (got %s); ignoring",
                status_code,
                type(response).__name__,
            )
            continue
        content = response.get("content") or {}
        if not isinstance(content, dict):
            continue
        json_content: dict[str, Any] = {}
        for ct, ct_content in content.items():
            if ct.startswith("application/json") or ct == "application/vnd.api+json":
                json_content = ct_content
                break
        schema = json_content.get("schema") if isinstance(json_content, dict) else None
        if not isinstance(schema, (dict, bool)):
            continue
        if isinstance(schema, dict) and not effective_parameters:
            schema = resolve_schema(schema, openapi_doc)
        if openapi_doc:
            schema = _deep_resolve_refs(schema, openapi_doc, boolean_refs=effective_parameters)
        if isinstance(schema, bool):
            return {} if schema else {"not": {}}
        return schema

    return {"type": "object", "properties": {}}
