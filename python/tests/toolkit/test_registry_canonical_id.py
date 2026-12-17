"""Canonical IDs and file boundaries for explicit filesystem discovery."""

from __future__ import annotations

import textwrap
from pathlib import Path

import pytest

from apcore import Registry
from apcore_kit.toolkit import DefaultDiscoverer

_SOURCE = textwrap.dedent(
    """
    from typing import Any

    from pydantic import BaseModel


    class _Input(BaseModel):
        value: int = 0


    class _Output(BaseModel):
        value: int = 0


    class RefundModule:
        input_schema = _Input
        output_schema = _Output
        description = "canonical ID probe"

        def execute(self, inputs: dict[str, Any], context: Any) -> dict[str, Any]:
            return {"value": inputs.get("value", 0)}
    """
)


def _write(path: Path) -> Path:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(_SOURCE, encoding="utf-8")
    return path


class TestDiscoveryCanonicalId:
    @pytest.mark.parametrize("relative_path", ["_excluded/probe.py", "system/probe.py"])
    def test_ineligible_source_is_not_passed_to_the_loader(self, tmp_path: Path, relative_path: str) -> None:
        _write(tmp_path / relative_path)
        seen: list[Path] = []
        registry = Registry()

        assert DefaultDiscoverer([tmp_path], module_loader=lambda path, _: seen.append(path)).register_into(registry) == 0

        assert seen == []
        assert registry.module_ids == []

    def test_ignored_source_is_not_passed_to_the_loader(self, tmp_path: Path) -> None:
        _write(tmp_path / "ignored.py")
        seen: list[Path] = []
        registry = Registry()

        assert DefaultDiscoverer([tmp_path], ignore_patterns=["ignored.py"], module_loader=lambda path, _: seen.append(path)).register_into(registry) == 0

        assert seen == []
        assert registry.module_ids == []

    @pytest.mark.parametrize("follow_symlinks", [False, True])
    def test_outside_symlink_is_not_passed_to_the_loader(self, tmp_path: Path, follow_symlinks: bool) -> None:
        root = tmp_path / "extensions"
        root.mkdir()
        alias = root / "probe.py"
        alias.symlink_to(_write(tmp_path / "probe.py"))
        seen: list[Path] = []
        registry = Registry()

        assert DefaultDiscoverer([root], follow_symlinks=follow_symlinks, module_loader=lambda path, _: seen.append(path)).register_into(registry) == 0

        assert seen == []
        assert registry.module_ids == []

    def test_new_file_registers_under_path_derived_id(self, tmp_path: Path) -> None:
        root = tmp_path / "extensions"
        _write(root / "billing" / "refund.py")
        registry = Registry()

        assert DefaultDiscoverer([root]).register_into(registry) == 1

        assert registry.has("billing.refund")
        assert not registry.has("refund")

    def test_new_file_under_namespaced_root_gets_namespace_prefix(self, tmp_path: Path) -> None:
        root = tmp_path / "ext_a"
        _write(root / "billing" / "refund.py")
        registry = Registry()

        assert DefaultDiscoverer([{"root": root, "namespace": "pay"}]).register_into(registry) == 1

        assert registry.has("pay.billing.refund")


def test_discovery_refuses_reserved_ephemeral_ids(tmp_path: Path) -> None:
    from apcore.errors import InvalidInputError

    from tests._kit_fixtures import load_fixture

    (case,) = load_fixture("discovery_ephemeral_modules.json")["test_cases"]
    registry = Registry()
    for operation in case["input"]["operations"]:
        _write(tmp_path / (operation["file"] + ".py"))
    with pytest.raises(InvalidInputError) as caught:
        DefaultDiscoverer([tmp_path]).register_into(registry)
    assert caught.value.code == case["expected"]["error_code"]
    assert registry.module_ids == case["expected"]["events"]
