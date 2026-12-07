"""Tests for PartConverter."""

import json

import pytest
from a2a.types import Artifact, Part
from google.protobuf import struct_pb2
from google.protobuf.json_format import MessageToDict, ParseDict

from apcore_kit.a2a.adapters.parts import PartConverter
from apcore_kit.a2a.adapters.schema import SchemaConverter


@pytest.fixture
def converter():
    return PartConverter(SchemaConverter())


class FakeDesc:
    pass


def _text_part(text: str) -> Part:
    return Part(text=text)


def _data_part(data: dict) -> Part:
    return Part(data=ParseDict(data, struct_pb2.Value()))


# parts_to_input


def test_text_part_returns_string(converter):
    parts = [_text_part("resize to 800x600")]
    result = converter.parts_to_input(parts, FakeDesc())
    assert result == "resize to 800x600"


def test_data_part_returns_dict(converter):
    parts = [_data_part({"width": 800, "height": 600})]
    result = converter.parts_to_input(parts, FakeDesc())
    # protobuf JSON converts ints to floats when using struct_pb2.Value
    assert result.get("width") == 800 or result.get("width") == 800.0
    assert result.get("height") == 600 or result.get("height") == 600.0


def test_empty_parts_raises(converter):
    with pytest.raises((ValueError, IndexError)):
        converter.parts_to_input([], FakeDesc())


def test_multiple_parts_raises(converter):
    parts = [_text_part("a"), _text_part("b")]
    with pytest.raises(ValueError):
        converter.parts_to_input(parts, FakeDesc())


# output_to_parts


def test_string_output_returns_artifact_with_text_part(converter):
    artifact = converter.output_to_parts("hello world")
    assert isinstance(artifact, Artifact)
    assert len(artifact.parts) == 1
    assert artifact.parts[0].WhichOneof("content") == "text"
    assert artifact.parts[0].text == "hello world"


def test_dict_output_returns_artifact_with_data_part(converter):
    artifact = converter.output_to_parts({"width": 800})
    assert isinstance(artifact, Artifact)
    assert len(artifact.parts) == 1
    assert artifact.parts[0].WhichOneof("content") == "data"
    result = MessageToDict(artifact.parts[0].data)
    assert result.get("width") == 800 or result.get("width") == 800.0


def test_none_output_returns_empty_artifact(converter):
    artifact = converter.output_to_parts(None)
    assert isinstance(artifact, Artifact)
    assert len(artifact.parts) == 0


def test_int_output_returns_text_part(converter):
    """A-D-007: int output emits its JSON form ("42"), matching TS/Rust."""
    artifact = converter.output_to_parts(42)
    assert artifact.parts[0].WhichOneof("content") == "text"
    assert artifact.parts[0].text == "42"


def test_bool_output_returns_json_literal_text_part(converter):
    """A-D-007: bool output must be the JSON literal "true"/"false",
    not Python's str(bool) ("True"/"False"), matching TS String(true) and
    Rust Value::to_string."""
    true_artifact = converter.output_to_parts(True)
    assert true_artifact.parts[0].WhichOneof("content") == "text"
    assert true_artifact.parts[0].text == "true"

    false_artifact = converter.output_to_parts(False)
    assert false_artifact.parts[0].text == "false"


def test_artifact_id_uses_task_id(converter):
    artifact = converter.output_to_parts("out", task_id="task-123")
    assert "task-123" in artifact.artifact_id


def test_list_output_returns_json_text_part(converter):
    """T3: list output must serialize as JSON, not Python repr."""
    artifact = converter.output_to_parts([1, 2, 3])
    assert isinstance(artifact, Artifact)
    assert len(artifact.parts) == 1
    part = artifact.parts[0]
    assert part.WhichOneof("content") == "text"
    assert json.loads(part.text) == [1, 2, 3]


def test_list_output_not_python_repr(converter):
    """list output must not contain Python repr brackets like \"[1, 2, 3]\" with spaces."""
    artifact = converter.output_to_parts(["a", "b"])
    text = artifact.parts[0].text
    # JSON uses double quotes; Python repr uses single quotes
    parsed = json.loads(text)
    assert parsed == ["a", "b"]
