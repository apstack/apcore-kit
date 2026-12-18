"""Kit-home drivers for the binding error and binding YAML fixtures."""

from __future__ import annotations

import copy
from pathlib import Path
from typing import Any

import pytest
import yaml

from apcore.errors import ModuleError
from apcore.registry import Registry
from apcore_kit.toolkit import (
    BindingFileInvalidError,
    BindingInvalidTargetError,
    BindingLoader,
    BindingModuleNotFoundError,
    BindingSchemaInferenceFailedError,
    BindingSchemaModeConflictError,
)
from tests._kit_fixtures import fixture_path, load_fixture

_ERRORS = load_fixture("binding_errors.json")


@pytest.mark.parametrize(
    "case", _ERRORS["test_cases"], ids=[c["id"] for c in _ERRORS["test_cases"]]
)
def test_binding_errors(case: dict[str, Any]) -> None:
    error_code = case["error_code"]
    inp = case["input"]

    if error_code == "BINDING_FILE_INVALID":
        err = BindingFileInvalidError(file_path=inp["file_path"], reason=inp["reason"])
        if "expected_message" in case:
            assert err.message == case["expected_message"]
    elif error_code == "BINDING_SCHEMA_MODE_CONFLICT":
        err = BindingSchemaModeConflictError(
            module_id=inp["module_id"],
            modes_listed=inp["modes_listed"],
            file_path=inp["file_path"],
        )
        if "expected_message" in case:
            assert err.message == case["expected_message"]
    elif error_code == "BINDING_SCHEMA_INFERENCE_FAILED":
        err = BindingSchemaInferenceFailedError(
            target=inp["target"],
            module_id=inp["module_id"],
            file_path=inp["file_path"],
        )
        for substring in case.get("expected_message_contains", []):
            assert substring in err.message
    elif error_code == "PIPELINE_HANDLER_NOT_SUPPORTED":
        pytest.skip("PIPELINE_HANDLER_NOT_SUPPORTED is a Rust-only error code")
    elif error_code == "BINDING_INVALID_TARGET":
        err = BindingInvalidTargetError(target=inp["target"])
        for substring in case.get("expected_message_contains", []):
            assert substring in err.message
    elif error_code == "BINDING_MODULE_NOT_FOUND":
        err = BindingModuleNotFoundError(module_path=inp["module_path"])
        for substring in case.get("expected_message_contains", []):
            assert substring in err.message
    else:
        pytest.fail(f"[binding_errors :: {case['id']}] unknown error code {error_code!r}")


def test_binding_yaml_canonical() -> None:
    data = yaml.safe_load(fixture_path("binding_yaml_canonical.yaml").read_text(encoding="utf-8"))
    bindings = data.get("bindings", [])
    assert len(bindings) == 3
    ids = [entry["module_id"] for entry in bindings]
    assert ids == [
        "conformance.auto_permissive",
        "conformance.explicit_schema",
        "conformance.auto_strict",
    ]


_FILE_VALIDATION = load_fixture("binding_file_validation.json")


@pytest.mark.parametrize(
    "case",
    _FILE_VALIDATION["test_cases"],
    ids=[c["id"] for c in _FILE_VALIDATION["test_cases"]],
)
def test_binding_file_validation(case: dict[str, Any], tmp_path: Path) -> None:
    expected = case["expected"]
    assert not set(expected) - {"error_code", "module_ids"}
    document = copy.deepcopy(case["input"]["file"])
    for entry in document["bindings"]:
        entry["target"] = entry["target"].replace(
            "fixture_targets:", "tests.binding_helpers:"
        )
    path = tmp_path / "bindings.yaml"
    path.write_text(yaml.safe_dump(document), encoding="utf-8")
    registry = Registry()
    if "error_code" in expected:
        with pytest.raises(ModuleError) as caught:
            BindingLoader().load_bindings(str(path), registry)
        assert caught.value.code == expected["error_code"]
    else:
        BindingLoader().load_bindings(str(path), registry)
        assert sorted(registry.module_ids) == expected["module_ids"]
