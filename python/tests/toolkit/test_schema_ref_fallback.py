"""Local references use the containing schema file and its own schema node."""

import pytest
import yaml


# ---------------------------------------------------------------------------
# D-104 — a local `#/…` ref resolves against the file root, then the schema node
# ---------------------------------------------------------------------------


_LAYOUT_A = """\
module_id: demo.a
description: Layout A — definitions at the top level of the FILE
input_schema:
  type: object
  properties:
    user:
      $ref: "#/definitions/User"
output_schema:
  type: object
definitions:
  User:
    type: object
    properties:
      name:
        type: string
"""

_LAYOUT_B = """\
module_id: demo.b
description: Layout B — $defs nested inside input_schema
input_schema:
  type: object
  properties:
    user:
      $ref: "#/$defs/User"
  $defs:
    User:
      type: object
      properties:
        name:
          type: string
output_schema:
  type: object
"""


def _loader(tmp_path):
    from apcore_kit.toolkit import SchemaLoader

    return SchemaLoader(schemas_dir=tmp_path)


class TestLocalRefResolvesAgainstFileRootThenSchemaNode:
    def test_layout_a_file_root_definitions(self, tmp_path):
        """The spec's own §4.11 example: `definitions:` beside `input_schema`."""
        (tmp_path / "demo").mkdir()
        (tmp_path / "demo" / "a.schema.yaml").write_text(_LAYOUT_A, encoding="utf-8")

        loader = _loader(tmp_path)
        resolved_input, _ = loader.resolve(loader.load("demo.a"))

        assert resolved_input.json_schema["properties"]["user"]["properties"]["name"] == {"type": "string"}

    def test_layout_b_schema_node_defs_still_resolves(self, tmp_path):
        """The fallback keeps the layout two of three SDKs already accept."""
        (tmp_path / "demo").mkdir()
        (tmp_path / "demo" / "b.schema.yaml").write_text(_LAYOUT_B, encoding="utf-8")

        loader = _loader(tmp_path)
        resolved_input, _ = loader.resolve(loader.load("demo.b"))

        assert resolved_input.json_schema["properties"]["user"]["properties"]["name"] == {"type": "string"}

    def test_file_root_wins_when_the_schema_node_has_the_same_pointer(self, tmp_path):
        document = yaml.safe_load(_LAYOUT_A)
        document["module_id"] = "overlap"
        document["input_schema"]["definitions"] = {"User": {"type": "number"}}
        (tmp_path / "overlap.schema.yaml").write_text(yaml.safe_dump(document), encoding="utf-8")

        resolved_input, _ = _loader(tmp_path).get_schema("overlap")

        assert resolved_input.json_schema["properties"]["user"]["type"] == "object"

    def test_schema_definition_carries_its_source_file(self, tmp_path):
        (tmp_path / "demo").mkdir()
        (tmp_path / "demo" / "a.schema.yaml").write_text(_LAYOUT_A, encoding="utf-8")

        sd = _loader(tmp_path).load("demo.a")

        assert sd.source_path == (tmp_path / "demo" / "a.schema.yaml")

        # `definitions` is collected from the file's top level and is now live.
        assert "User" in sd.definitions

    def test_an_unresolvable_local_ref_still_raises(self, tmp_path):
        from apcore.errors import SchemaNotFoundError

        (tmp_path / "demo").mkdir()
        (tmp_path / "demo" / "c.schema.yaml").write_text(
            _LAYOUT_A.replace("#/definitions/User", "#/definitions/Missing"), encoding="utf-8"
        )

        loader = _loader(tmp_path)
        with pytest.raises(SchemaNotFoundError):
            loader.resolve(loader.load("demo.c"))


_CALLER_REACHING_OUT = """\
module_id: demo.caller
description: Caller with a local $defs the external document must not reach
input_schema:
  type: object
  $defs:
    Shared:
      type: object
      properties:
        local_marker:
          type: string
  properties:
    thing:
      $ref: "./ext.schema.yaml#/$defs/Thing"
output_schema:
  type: object
"""

# The external document's `#/$defs/Shared` does NOT exist here. This document
# has never heard of the caller's `$defs`.
_EXT_DANGLING = """\
$defs:
  Thing:
    type: object
    properties:
      inner:
        $ref: "#/$defs/Shared"
"""

# The control: `Shared` defined locally, with a marker that tells the two
# documents apart in the resolved output.
_EXT_RESOLVABLE = """\
$defs:
  Shared:
    type: object
    properties:
      external_marker:
        type: string
  Thing:
    type: object
    properties:
      inner:
        $ref: "#/$defs/Shared"
"""


class TestNodeFallbackIsScopedToItsOwnDocument:
    """D-104 settled WHICH two bases a local pointer tries, not how far the
    second one travels — and the answer was "everywhere".

    The node fallback lived on the resolver and was consulted for every local
    pointer, including ones resolved after following a reference into another
    file. So an external schema's `#/$defs/X`, for a definition that document
    does not have, fell back to the CALLING module's schema node and bound to
    whatever happened to share the name.

    Three things go wrong, in increasing order of cost: an invalid reference
    reports success where it owes ``SCHEMA_NOT_FOUND``; the resolved schema
    then validates against a contract the external author never wrote; and
    §10.6 reads ``x-sensitive`` off the RESOLVED schema, so a field the
    external document marks sensitive can be replaced by a local definition
    that does not and be logged in plaintext — the same class of leak as
    dropping ``$ref`` sibling keys (SCH-001).

    All three SDKs had it. apcore-rust was found first, in review; the peers
    were checked by direct reproduction rather than by reading the code.
    """

    def _write(self, tmp_path, ext_source):
        (tmp_path / "demo").mkdir()
        (tmp_path / "demo" / "caller.schema.yaml").write_text(_CALLER_REACHING_OUT, encoding="utf-8")
        (tmp_path / "demo" / "ext.schema.yaml").write_text(ext_source, encoding="utf-8")

    def test_external_dangling_local_ref_does_not_fall_back_to_the_caller(self, tmp_path):
        from apcore.errors import SchemaNotFoundError

        self._write(tmp_path, _EXT_DANGLING)
        loader = _loader(tmp_path)

        with pytest.raises(SchemaNotFoundError):
            loader.resolve(loader.load("demo.caller"))

    def test_external_documents_own_local_ref_still_resolves_in_that_document(self, tmp_path):
        """The control — the fix must scope the fallback, not disable it."""
        self._write(tmp_path, _EXT_RESOLVABLE)
        loader = _loader(tmp_path)

        resolved_input, _ = loader.resolve(loader.load("demo.caller"))
        inner = resolved_input.json_schema["properties"]["thing"]["properties"]["inner"]

        assert inner["properties"] == {"external_marker": {"type": "string"}}, (
            "the external document's own $defs/Shared must be the one inlined, "
            "and the caller's same-named definition must not be"
        )

    def test_the_callers_own_nested_defs_still_resolve(self, tmp_path):
        """Layout B is unaffected: a document always falls back to its own node."""
        self._write(tmp_path, _EXT_RESOLVABLE)
        loader = _loader(tmp_path)

        resolved_input, _ = loader.resolve(loader.load("demo.caller"))

        assert "Shared" in resolved_input.json_schema["$defs"]
