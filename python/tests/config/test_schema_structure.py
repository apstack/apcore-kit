"""Canonical host schema structure assertions moved from Core.

Core keeps only ``module-schema.schema.json`` (plus the artifact and export
envelopes). The host configuration, ACL, binding, metadata, and system-module
schemas are owned by apcore-kit, so their structural invariants are verified
here.
"""

from __future__ import annotations

import json
from pathlib import Path


def _schema(name: str) -> dict:
    root = Path(__file__).resolve().parents[3] / "schemas"
    return json.loads((root / f"{name}.schema.json").read_text(encoding="utf-8"))


def test_acl_config_schema_structure() -> None:
    schema = _schema("acl-config")
    assert "rules" in schema["required"]
    assert "rules" in schema["properties"]
    assert "default_effect" in schema["properties"]
    assert "audit" in schema["properties"]


def test_apcore_config_required_fields_have_no_canonical_default() -> None:
    schema = _schema("apcore-config")
    assert sorted(schema["required"]) == ["project", "version"]
    defaults = set(_schema("defaults")["properties"])
    for key in schema["required"]:
        assert key not in defaults


def test_binding_schema_structure() -> None:
    schema = _schema("binding")
    assert "bindings" in schema["required"]
    entry = schema["$defs"]["BindingEntry"]
    assert "module_id" in entry["required"]
    assert "target" in entry["required"]


def test_module_meta_schema_structure() -> None:
    schema = _schema("module-meta")
    for key in ("description", "dependencies", "annotations", "version"):
        assert key in schema["properties"]


def test_defaults_schema_namespaces() -> None:
    schema = _schema("defaults")
    for namespace in ("extensions", "schema", "acl", "executor", "observability"):
        assert namespace in schema["properties"]


def test_system_module_output_schema_structure() -> None:
    cases = {
        "sys-control-update-config": ["success", "key", "old_value", "new_value"],
        "sys-control-reload-module": ["success", "module_id"],
        "sys-control-toggle-feature": ["success", "module_id", "enabled"],
        "sys-health-summary": ["project", "summary", "modules"],
        "sys-health-module": ["module_id", "status", "total_calls", "error_count", "error_rate"],
        "sys-manifest-module": ["module_id", "description"],
        "sys-manifest-full": ["project_name", "module_count", "modules"],
    }
    for name, expected in cases.items():
        assert set(expected) <= set(_schema(name)["required"]), name
