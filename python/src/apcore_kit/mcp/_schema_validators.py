"""Bounded reuse of MCP schema validators across detached descriptors."""

from __future__ import annotations

import json
from functools import lru_cache
from typing import Any, Literal

import jsonschema  # type: ignore[import-untyped]
from referencing import Registry

from apcore_kit._internal.exact_numbers import has_exact_assertions as has_exact_assertions
from apcore_kit._schema_validation import prepare_output_validator, schema_validator

_Purpose = Literal["input", "output", "form"]
_MAX_SCHEMA_BYTES = 64 * 1024


def _prepare(document: str, purpose: _Purpose) -> Any:
    # Own a private snapshot. Later edits to a published tool cannot alter it.
    schema = json.loads(document)
    if purpose == "output":
        return prepare_output_validator(schema)
    if purpose == "input":
        validator = jsonschema.validators.validator_for(schema)
        validator.check_schema(schema)
    else:
        validator = jsonschema.Draft202012Validator
    return schema_validator(validator, schema)(schema, registry=Registry())


_cached = lru_cache(maxsize=128)(_prepare)


def validator_for(schema: dict[str, Any], purpose: _Purpose) -> Any:
    # Input error selection can depend on declaration order for tied errors.
    document = json.dumps(
        schema, sort_keys=purpose != "input", allow_nan=False, ensure_ascii=False, separators=(",", ":")
    )
    if len(document.encode("utf-8")) > _MAX_SCHEMA_BYTES:
        return _prepare(document, purpose)
    return _cached(document, purpose)


def validate_input(schema: dict[str, Any], arguments: Any) -> None:
    """Preserve jsonschema.validate's best-match diagnostics on the cached path."""
    validator = validator_for(schema, "input")
    error = jsonschema.exceptions.best_match(validator.iter_errors(arguments))
    if error is not None:
        raise error
