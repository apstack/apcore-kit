"""Tests for SchemaLoader."""

from __future__ import annotations

import logging
from pathlib import Path
from typing import Any

import pytest
import yaml
from pydantic import BaseModel, field_validator

from apcore.errors import SchemaNotFoundError, SchemaParseError
from apcore_kit.config import Config
from apcore_kit.toolkit.schema_loader import SchemaLoader
from apcore.schema.types import ResolvedSchema


def write_yaml(path: Path, data: dict[str, Any]) -> Path:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(yaml.dump(data, default_flow_style=False), encoding="utf-8")
    return path


def make_loader(schemas_dir: Path) -> SchemaLoader:
    config = Config(
        {
            "schema": {
                "root": str(schemas_dir),
                "strategy": "yaml_first",
                "max_ref_depth": 32,
            }
        }
    )
    return SchemaLoader(config, schemas_dir=schemas_dir)


def write_simple_schema(schemas_dir: Path, name: str = "simple") -> Path:
    return write_yaml(
        schemas_dir / f"{name}.schema.yaml",
        {
            "module_id": name,
            "description": f"A {name} schema",
            "input_schema": {
                "type": "object",
                "properties": {"table": {"type": "string"}},
                "required": ["table"],
            },
            "output_schema": {
                "type": "object",
                "properties": {"rows": {"type": "array", "items": {"type": "string"}}},
            },
        },
    )


class TestLoad:
    def test_load_valid_schema(self, tmp_path: Path) -> None:
        write_simple_schema(tmp_path)
        loader = make_loader(tmp_path)
        sd = loader.load("simple")
        assert sd.module_id == "simple"
        assert sd.description == "A simple schema"
        assert "table" in sd.input_schema["properties"]

    def test_module_id_dots_to_path(self, tmp_path: Path) -> None:
        write_yaml(
            tmp_path / "db" / "query.schema.yaml",
            {
                "module_id": "db.query",
                "description": "Query",
                "input_schema": {"type": "object"},
                "output_schema": {"type": "object"},
            },
        )
        loader = make_loader(tmp_path)
        sd = loader.load("db.query")
        assert sd.module_id == "db.query"

    def test_missing_schema_raises(self, tmp_path: Path) -> None:
        loader = make_loader(tmp_path)
        with pytest.raises(SchemaNotFoundError):
            loader.load("nonexistent.module")

    def test_invalid_yaml_raises(self, tmp_path: Path) -> None:
        bad = tmp_path / "bad.schema.yaml"
        bad.write_text("{{invalid: yaml: ---", encoding="utf-8")
        loader = make_loader(tmp_path)
        with pytest.raises(SchemaParseError):
            loader.load("bad")

    def test_missing_required_field_raises(self, tmp_path: Path) -> None:
        write_yaml(
            tmp_path / "incomplete.schema.yaml",
            {"module_id": "incomplete", "description": "No input"},
        )
        loader = make_loader(tmp_path)
        with pytest.raises(SchemaParseError, match="input_schema"):
            loader.load("incomplete")

    def test_empty_file_raises(self, tmp_path: Path) -> None:
        (tmp_path / "empty.schema.yaml").write_text("", encoding="utf-8")
        loader = make_loader(tmp_path)
        with pytest.raises(SchemaParseError):
            loader.load("empty")

    def test_defs_and_definitions_merge(self, tmp_path: Path) -> None:
        write_yaml(
            tmp_path / "merged.schema.yaml",
            {
                "module_id": "merged",
                "description": "Merged defs",
                "input_schema": {"type": "object"},
                "output_schema": {"type": "object"},
                "definitions": {
                    "Foo": {"type": "object", "properties": {"x": {"type": "string"}}},
                    "Bar": {"type": "integer"},
                },
                "$defs": {"Foo": {"type": "object", "properties": {"z": {"type": "boolean"}}}},
            },
        )
        loader = make_loader(tmp_path)
        sd = loader.load("merged")
        assert "Bar" in sd.definitions
        assert sd.definitions["Foo"]["properties"]["z"]["type"] == "boolean"

    def test_long_description_logs_warning(self, tmp_path: Path, caplog: pytest.LogCaptureFixture) -> None:
        write_yaml(
            tmp_path / "long.schema.yaml",
            {
                "module_id": "long",
                "description": "x" * 201,
                "input_schema": {"type": "object"},
                "output_schema": {"type": "object"},
            },
        )
        loader = make_loader(tmp_path)
        with caplog.at_level(logging.WARNING, logger="apcore_kit.toolkit.schema_loader"):
            sd = loader.load("long")
        assert sd is not None
        assert "200 characters" in caplog.text

    def test_caching(self, tmp_path: Path) -> None:
        write_simple_schema(tmp_path)
        loader = make_loader(tmp_path)
        sd1 = loader.load("simple")
        sd2 = loader.load("simple")
        assert sd1 is sd2


class TestResolve:
    def test_resolve_no_refs(self, tmp_path: Path) -> None:
        write_simple_schema(tmp_path)
        loader = make_loader(tmp_path)
        sd = loader.load("simple")
        input_rs, output_rs = loader.resolve(sd)
        assert input_rs.json_schema["properties"]["table"]["type"] == "string"
        assert input_rs.direction == "input"
        assert output_rs.direction == "output"

    def test_resolve_local_ref(self, tmp_path: Path) -> None:
        write_yaml(
            tmp_path / "withref.schema.yaml",
            {
                "module_id": "withref",
                "description": "With ref",
                "input_schema": {
                    "type": "object",
                    "properties": {"addr": {"$ref": "#/definitions/Address"}},
                    "definitions": {
                        "Address": {
                            "type": "object",
                            "properties": {"city": {"type": "string"}},
                        }
                    },
                },
                "output_schema": {"type": "object"},
            },
        )
        loader = make_loader(tmp_path)
        sd = loader.load("withref")
        input_rs, _ = loader.resolve(sd)
        assert "city" in input_rs.json_schema["properties"]["addr"]["properties"]

    def test_resolve_returns_tuple(self, tmp_path: Path) -> None:
        write_simple_schema(tmp_path)
        loader = make_loader(tmp_path)
        sd = loader.load("simple")
        result = loader.resolve(sd)
        assert isinstance(result, tuple)
        assert len(result) == 2
        assert isinstance(result[0], ResolvedSchema)
        assert isinstance(result[1], ResolvedSchema)


class TestGetSchema:
    def test_yaml_first_uses_yaml(self, tmp_path: Path) -> None:
        write_simple_schema(tmp_path)
        config = Config({"schema": {"root": str(tmp_path), "strategy": "yaml_first"}})
        loader = SchemaLoader(config, schemas_dir=tmp_path)
        input_rs, output_rs = loader.get_schema("simple")
        assert input_rs.module_id == "simple"

    def test_yaml_first_fallback_to_native(self, tmp_path: Path) -> None:
        class InputModel(BaseModel):
            name: str

        class OutputModel(BaseModel):
            result: str

        config = Config({"schema": {"root": str(tmp_path), "strategy": "yaml_first"}})
        loader = SchemaLoader(config, schemas_dir=tmp_path)
        input_rs, output_rs = loader.get_schema(
            "missing.module",
            native_input_schema=InputModel,
            native_output_schema=OutputModel,
        )
        assert input_rs.model is InputModel
        assert output_rs.model is OutputModel

    def test_yaml_first_neither_raises(self, tmp_path: Path) -> None:
        config = Config({"schema": {"root": str(tmp_path), "strategy": "yaml_first"}})
        loader = SchemaLoader(config, schemas_dir=tmp_path)
        with pytest.raises(SchemaNotFoundError):
            loader.get_schema("nonexistent")

    def test_native_first_uses_native(self, tmp_path: Path) -> None:
        write_simple_schema(tmp_path)

        class InputModel(BaseModel):
            x: int

        class OutputModel(BaseModel):
            y: str

        config = Config({"schema": {"root": str(tmp_path), "strategy": "native_first"}})
        loader = SchemaLoader(config, schemas_dir=tmp_path)
        input_rs, _ = loader.get_schema("simple", native_input_schema=InputModel, native_output_schema=OutputModel)
        assert input_rs.model is InputModel

    def test_native_first_fallback_to_yaml(self, tmp_path: Path) -> None:
        write_simple_schema(tmp_path)
        config = Config({"schema": {"root": str(tmp_path), "strategy": "native_first"}})
        loader = SchemaLoader(config, schemas_dir=tmp_path)
        input_rs, _ = loader.get_schema("simple")
        assert input_rs.module_id == "simple"

    def test_yaml_only_ignores_native(self, tmp_path: Path) -> None:
        write_simple_schema(tmp_path)

        class InputModel(BaseModel):
            x: int

        class OutputModel(BaseModel):
            y: str

        config = Config({"schema": {"root": str(tmp_path), "strategy": "yaml_only"}})
        loader = SchemaLoader(config, schemas_dir=tmp_path)
        input_rs, _ = loader.get_schema("simple", native_input_schema=InputModel, native_output_schema=OutputModel)
        assert input_rs.model is not InputModel

    def test_yaml_only_not_found_raises(self, tmp_path: Path) -> None:
        config = Config({"schema": {"root": str(tmp_path), "strategy": "yaml_only"}})
        loader = SchemaLoader(config, schemas_dir=tmp_path)
        with pytest.raises(SchemaNotFoundError):
            loader.get_schema("nonexistent")

    def test_native_preserves_validators(self, tmp_path: Path) -> None:
        class ValidatedInput(BaseModel):
            name: str

            @field_validator("name")
            @classmethod
            def name_must_not_be_empty(cls, v: str) -> str:
                if not v:
                    raise ValueError("name must not be empty")
                return v

        class OutputModel(BaseModel):
            ok: bool

        config = Config({"schema": {"root": str(tmp_path), "strategy": "native_first"}})
        loader = SchemaLoader(config, schemas_dir=tmp_path)
        input_rs, _ = loader.get_schema("test", native_input_schema=ValidatedInput, native_output_schema=OutputModel)
        assert input_rs.model is ValidatedInput


class TestContentAddressableCache:
    """Verify _store_in_cache deduplication: same content → one _content_cache entry."""

    def _make_schema_yaml(self, name: str, schema_body: dict) -> dict:
        return {
            "module_id": name,
            "description": f"Schema {name}",
            "input_schema": schema_body,
            "output_schema": {"type": "object"},
        }

    def test_same_content_shares_cache_entry(self, tmp_path: Path) -> None:
        identical_input = {
            "type": "object",
            "properties": {"name": {"type": "string"}},
            "required": ["name"],
        }
        write_yaml(
            tmp_path / "alpha.schema.yaml",
            self._make_schema_yaml("alpha", identical_input),
        )
        write_yaml(
            tmp_path / "beta.schema.yaml",
            self._make_schema_yaml("beta", identical_input),
        )

        loader = make_loader(tmp_path)
        alpha_input, _ = loader.get_schema("alpha")
        beta_input, _ = loader.get_schema("beta")
        assert (alpha_input.module_id, beta_input.module_id) == ("alpha", "beta")
        assert alpha_input.model is beta_input.model

        assert (
            len(loader._content_cache) == 1
        ), "Two modules with identical input+output schemas must share one _content_cache entry"

    def test_identical_native_json_schemas_keep_distinct_native_validators(self, tmp_path: Path) -> None:
        class First(BaseModel):
            value: int

            @field_validator("value")
            @classmethod
            def positive(cls, value: int) -> int:
                if value < 0:
                    raise ValueError("Expected positive value")
                return value

        class Second(BaseModel):
            value: int

        First.model_config["title"] = Second.model_config["title"] = "Native"
        assert First.model_json_schema() == Second.model_json_schema()
        loader = make_loader(tmp_path)
        first_input, _ = loader.get_schema("alpha", First, First)
        second_input, _ = loader.get_schema("beta", Second, Second)

        assert first_input.model is First
        assert second_input.module_id == "beta"
        assert second_input.model is Second
        assert loader.get_schema("beta", Second, Second)[0].model(value=-1).value == -1

    def test_different_content_produces_separate_entries(self, tmp_path: Path) -> None:
        write_yaml(
            tmp_path / "mod_a.schema.yaml",
            self._make_schema_yaml("mod_a", {"type": "object", "properties": {"x": {"type": "string"}}}),
        )
        write_yaml(
            tmp_path / "mod_b.schema.yaml",
            self._make_schema_yaml("mod_b", {"type": "object", "properties": {"y": {"type": "integer"}}}),
        )

        loader = make_loader(tmp_path)
        a_input, _ = loader.get_schema("mod_a")
        b_input, _ = loader.get_schema("mod_b")

        assert (
            len(loader._content_cache) == 2
        ), "Two modules with different schemas must produce separate _content_cache entries"
        assert a_input.model is not b_input.model


class TestClearCache:
    def test_clear_cache_invalidates(self, tmp_path: Path) -> None:
        write_simple_schema(tmp_path)
        loader = make_loader(tmp_path)
        sd1 = loader.load("simple")
        write_yaml(
            tmp_path / "simple.schema.yaml",
            {
                "module_id": "simple",
                "description": "Updated",
                "input_schema": {"type": "object"},
                "output_schema": {"type": "object"},
            },
        )
        loader.clear_cache()
        sd2 = loader.load("simple")
        assert sd2.description == "Updated"
        assert sd1 is not sd2
