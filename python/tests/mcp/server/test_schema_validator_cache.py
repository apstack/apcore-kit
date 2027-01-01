"""Reuse prepared MCP validators without reusing request data or decisions."""

import json
from copy import deepcopy

import jsonschema
import pytest
from mcp import types
from referencing.exceptions import Unresolvable

from apcore_kit.mcp._schema_validators import _cached, validate_input, validator_for
from apcore_kit.mcp.server.factory import _build_call_result
from tests.mcp.conformance_fixtures import load_fixture
from tests.mcp.server.test_structured_output import request_context


def test_schema_validator_cache_contract():
    schema = {}
    with request_context():
        for case in load_fixture("schema_validator_cache.json")["test_cases"]:
            schema.clear()
            schema.update(case["schema"])
            text = types.TextContent(type="text", text=json.dumps(case["value"]))
            result = _build_call_result([text], False, schema)
            assert result.is_error is not case["valid"], case["id"]
            assert result.structured_content == (case["value"] if case["valid"] else None), case["id"]


def test_cached_snapshot_is_detached_and_scoped_to_validation_policy():
    schema = {"type": "object", "properties": {"n": {"type": "integer"}}}
    original = deepcopy(schema)
    first = validator_for(schema, "output")
    assert validator_for(dict(reversed(original.items())), "output") is first
    schema["properties"]["n"]["type"] = "string"
    assert validator_for(schema, "output").is_valid({"n": "1"})
    assert not validator_for(original, "output").is_valid({"n": "1"})
    for purpose in ("input", "form"):
        prepared = validator_for(schema, purpose)
        assert prepared is not validator_for(schema, "output")
        assert validator_for(deepcopy(schema), purpose) is prepared
    legacy = {"$schema": "http://json-schema.org/draft-04/schema#", "type": "object"}
    assert validator_for(legacy, "input").is_valid({})
    with pytest.raises(ValueError, match="Unsupported output"):
        validator_for(legacy, "output")


def test_input_diagnostics_match_jsonschema_for_each_declaration_order():
    for required in (["x", "y"], ["y", "x"]):
        schema = {"type": "object", "required": required}
        with pytest.raises(jsonschema.ValidationError) as expected:
            jsonschema.validate({}, schema)
        with pytest.raises(jsonschema.ValidationError) as actual:
            validate_input(schema, {})
        assert actual.value.message == expected.value.message


def test_lru_refreshes_hits_and_skips_large_or_unresolved_schemas():
    _cached.cache_clear()
    for _ in range(2):
        with pytest.raises(Unresolvable, match="missing"):
            validator_for({"$ref": "#/missing"}, "output")
        assert not validator_for({"title": "x" * 65537, "required": ["x"]}, "output").is_valid({})
    assert _cached.cache_info().currsize == 0

    def load(index):
        return validator_for({"const": index}, "output")

    first, second = load(0), load(1)
    for index in range(2, 128):
        load(index)
    assert load(0) is first
    load(128)
    assert load(0) is first
    assert load(1) is not second
    assert _cached.cache_info().currsize == 128
