"""Kit-home drivers for ``config_defaults.json``, ``config_env.json``, and
``env_prefix_dispatch.json``."""

from __future__ import annotations

import os
from pathlib import Path
from typing import Any

import pytest
import yaml

import apcore_kit.config.config as config_module
from apcore.errors import ModuleError
from apcore_kit.config import Config
from tests._kit_fixtures import load_fixture

_DEFAULTS = load_fixture("config_defaults.json")


@pytest.mark.parametrize(
    "case", _DEFAULTS["test_cases"], ids=[c["id"] for c in _DEFAULTS["test_cases"]]
)
def test_config_defaults(case: dict[str, Any]) -> None:
    config = Config.from_defaults()
    assert config.get(case["key"]) == case["expected"]


_ENV = load_fixture("config_env.json")


@pytest.mark.parametrize("case", _ENV["test_cases"], ids=[c["id"] for c in _ENV["test_cases"]])
def test_config_env(case: dict[str, Any], monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(config_module, "_GLOBAL_NS_REGISTRY", {})
    monkeypatch.setattr(config_module, "_GLOBAL_ENV_MAP", {})
    monkeypatch.setattr(config_module, "_GLOBAL_ENV_MAP_CLAIMED", {})
    env_style = case.get("env_style", "auto")
    namespaces: list[str] = []
    for ns in _ENV["namespaces"]:
        if ns["name"] == "global" and "env_map" in ns:
            Config.env_map(ns["env_map"])
        else:
            Config.register_namespace(
                ns["name"],
                env_prefix=ns["env_prefix"],
                env_map=ns.get("env_map"),
                max_depth=ns.get("max_depth", 5),
                env_style=env_style,
            )
            namespaces.append(ns["name"])

    monkeypatch.setenv(case["env_var"], case["env_value"])
    with config_module._GLOBAL_NS_REGISTRY_LOCK:
        regs = list(config_module._GLOBAL_NS_REGISTRY.values())

    initial_data: dict[str, Any] = {"apcore": {}}
    for ns_name in namespaces:
        initial_data["apcore"][ns_name] = {}

    updated_data = config_module._apply_namespace_env_overrides(initial_data, regs)
    updated_data = config_module._apply_env_overrides(updated_data)
    config = Config(data=updated_data, env_style=case.get("env_style", "auto"))
    config._mode = "namespace"

    if case["expected_path"] is None:
        assert config.get(case["env_var"]) is None
    else:
        result = config.get(case["expected_path"])
        expected = case["expected_value"]
        if result is not None:
            result = str(result).lower()
        if expected is not None:
            expected = str(expected).lower()
        assert result == expected


_ENV_PREFIX = load_fixture("env_prefix_dispatch.json")


@pytest.mark.parametrize(
    "case", _ENV_PREFIX["test_cases"], ids=[c["id"] for c in _ENV_PREFIX["test_cases"]]
)
def test_env_prefix_dispatch(
    case: dict[str, Any], tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    expected = case["expected"]
    assert not set(expected) - {"register_error_code", "values", "absent"}
    monkeypatch.setattr(config_module, "_GLOBAL_NS_REGISTRY", {})
    monkeypatch.setattr(config_module, "_GLOBAL_ENV_MAP", {})
    monkeypatch.setattr(config_module, "_GLOBAL_ENV_MAP_CLAIMED", {})
    for name in os.environ:
        if name.startswith("APCORE"):
            monkeypatch.delenv(name)
    spec = case["input"]
    for index, namespace in enumerate(spec["namespaces"]):
        if "register_error_code" in expected and index == len(spec["namespaces"]) - 1:
            with pytest.raises(ModuleError) as caught:
                Config.register_namespace(**namespace)
            assert caught.value.code == expected["register_error_code"]
            return
        Config.register_namespace(**namespace)
    for name, value in spec["env"].items():
        monkeypatch.setenv(name, value)
    path = tmp_path / "apcore.yaml"
    path.write_text(yaml.safe_dump(spec["config_file"]), encoding="utf-8")
    config = Config.load(str(path))
    for name, value in expected.get("values", {}).items():
        assert config.get(name) == value
    for name in expected.get("absent", []):
        assert config.get(name) is None
