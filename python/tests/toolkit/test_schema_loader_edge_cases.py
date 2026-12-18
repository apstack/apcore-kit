"""Filesystem edge cases for Kit's schema loader."""

import shutil
from pathlib import Path

import pytest

from apcore.errors import SchemaParseError
from apcore_kit.config import Config
from apcore_kit.toolkit import SchemaLoader


@pytest.fixture
def schemas_dir(tmp_path: Path) -> Path:
    return Path(shutil.copytree(Path(__file__).with_name("schema_fixtures"), tmp_path / "schemas"))


@pytest.fixture
def schema_loader(schemas_dir: Path) -> SchemaLoader:
    return SchemaLoader(schemas_dir=schemas_dir)


class TestSchemaLoaderEdges:
    def test_empty_file_raises_parse_error(self, schema_loader: SchemaLoader) -> None:
        """Empty schema file (0 bytes) should raise SchemaParseError."""
        with pytest.raises(SchemaParseError):
            schema_loader.load("empty")

    def test_comment_only_file_raises(self, schemas_dir: Path) -> None:
        """Schema with only YAML comments raises SchemaParseError."""
        comment_file = schemas_dir / "comments_only.schema.yaml"
        comment_file.write_text("# This is a comment\n# Another comment\n", encoding="utf-8")
        config = Config(data={"schema": {"root": str(schemas_dir)}})
        loader = SchemaLoader(config=config, schemas_dir=schemas_dir)
        with pytest.raises(SchemaParseError):
            loader.load("comments_only")

    def test_deeply_nested_schema_loads(self, schema_loader: SchemaLoader) -> None:
        """Deeply nested schema (>4 levels) generates model successfully."""
        sd = schema_loader.load("nested_objects")
        input_rs, _ = schema_loader.resolve(sd)
        model = input_rs.model
        # Validate a deeply nested data dict
        instance = model.model_validate(
            {
                "config": {
                    "database": {
                        "connection": {
                            "host": "localhost",
                            "port": 5432,
                            "pool": {"min_size": 1, "max_size": 10},
                        },
                        "name": "testdb",
                    },
                    "cache_ttl": 300,
                }
            }
        )
        assert instance is not None

    def test_defs_overrides_definitions(self, schemas_dir: Path) -> None:
        """$defs entries override definitions entries with same name."""
        schema_file = schemas_dir / "dual_defs.schema.yaml"
        schema_file.write_text(
            "module_id: test.dual_defs\n"
            "description: Dual defs test\n"
            "definitions:\n"
            "  SharedType:\n"
            "    type: object\n"
            "    properties:\n"
            "      old_field: {type: string}\n"
            "$defs:\n"
            "  SharedType:\n"
            "    type: object\n"
            "    properties:\n"
            "      new_field: {type: integer}\n"
            "input_schema:\n"
            "  type: object\n"
            "  properties:\n"
            "    data: {type: string}\n"
            "output_schema:\n"
            "  type: object\n"
            "  properties:\n"
            "    result: {type: string}\n", encoding="utf-8"
        )
        config = Config(data={"schema": {"root": str(schemas_dir)}})
        loader = SchemaLoader(config=config, schemas_dir=schemas_dir)
        sd = loader.load("dual_defs")
        assert "new_field" in sd.definitions["SharedType"]["properties"]
