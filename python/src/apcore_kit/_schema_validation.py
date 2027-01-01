"""JSON Schema policy for file verification and advertised tool outputs."""

from __future__ import annotations

from collections.abc import Iterator
from fractions import Fraction
from functools import lru_cache
from typing import Any

import jsonschema  # type: ignore[import-untyped]
from referencing import Registry, Resource
from referencing.jsonschema import DRAFT7, DRAFT201909, DRAFT202012


def _decimal_multiple(validator: Any, divisor: Any, instance: Any, _schema: Any) -> Iterator[Any]:
    """Use the decimal wire representation rather than a binary float quotient."""
    if validator.is_type(instance, "number") and Fraction(str(instance)) % Fraction(str(divisor)):
        yield jsonschema.ValidationError("Expected an exact decimal multiple")


@lru_cache(maxsize=8)
def decimal_validator(validator: Any) -> Any:
    if "multipleOf" not in validator.VALIDATORS:
        return validator
    return jsonschema.validators.extend(validator, {"multipleOf": _decimal_multiple})


def _select_output_validator(schema: dict[str, Any]) -> Any:
    validator = jsonschema.validators.validator_for(
        schema, default=jsonschema.Draft202012Validator if "$schema" not in schema else None
    )
    supported = (jsonschema.Draft7Validator, jsonschema.Draft201909Validator, jsonschema.Draft202012Validator)
    if validator not in supported:
        raise ValueError("Unsupported output schema dialect")
    return validator


def prepare_output_validator(schema: dict[str, Any]) -> Any:
    """Validate a private schema snapshot without retrieving external resources."""
    validator = _select_output_validator(schema)
    validator.check_schema(schema)
    specification = {
        jsonschema.Draft7Validator: DRAFT7,
        jsonschema.Draft201909Validator: DRAFT201909,
        jsonschema.Draft202012Validator: DRAFT202012,
    }[validator]
    root = Resource.from_contents(schema, default_specification=specification)
    resolver = Registry().resolver_with_root(root)
    pending = [(root, resolver)]
    seen: set[int] = set()
    redeclarations = []
    while pending:
        resource, context = pending.pop()
        if id(resource.contents) in seen:
            continue
        seen.add(id(resource.contents))
        if isinstance(resource.contents, dict):
            if "$schema" in resource.contents and resource.contents is not schema:
                if _select_output_validator(resource.contents) is not validator:
                    raise ValueError("Mixed output schema dialects are unsupported")
                redeclarations.append(resource.contents)
            for keyword in ("$ref", "$dynamicRef", "$recursiveRef"):
                reference = resource.contents.get(keyword)
                if keyword in validator.VALIDATORS and isinstance(reference, str):
                    resolved = context.lookup(reference)
                    target = Resource.from_contents(resolved.contents, default_specification=specification)
                    pending.append((target, resolved.resolver))
        for child in resource.subresources():
            pending.append((child, context.in_subresource(child)))
    # jsonschema otherwise reverts to the stock validator in same-draft
    # subschemas, bypassing the decimal rule. Literal data remains opaque.
    for node in redeclarations:
        node.pop("$schema", None)
    return decimal_validator(validator)(schema, registry=Registry())
