"""Drive `multi_root_discovery.json` — §9.1.1 `extensions.roots` (#118 D-70).

Every case discovers from a real tree with a real ``apcore.yaml``. Calling
``scan_multi_root`` directly would prove the scanner works, which was never the
question in any SDK: this one never read the key, and apcore-rust read the paths
and dropped the namespaces.

The two roots derive the SAME unprefixed ID on purpose. Without the prefix they
collide, so the namespace is observable rather than cosmetic.
"""

from __future__ import annotations

import asyncio
import logging
import os
import tempfile
import warnings
from pathlib import Path
from typing import Any

import pytest
import yaml

from apcore import Registry
from apcore_kit.config import Config
from apcore_kit.toolkit import DefaultDiscoverer, create_discovery_registry

from tests._kit_fixtures import case_ids, load_fixture

FIXTURE = load_fixture("multi_root_discovery.json")
CASES: dict[str, dict[str, Any]] = {tc["id"]: tc for tc in FIXTURE["test_cases"]}

_MODULE = """from pydantic import BaseModel


class In(BaseModel):
    pass


class Out(BaseModel):
    ok: bool


class Mod:
    input_schema = In
    output_schema = Out
    description = "Discoverable probe module."

    def execute(self, inputs, context):
        return {"ok": True}
"""


def _tree(extensions: dict[str, Any]) -> Path:
    root = Path(tempfile.mkdtemp())
    for name in ("alpha", "beta"):
        leaf = root / name / "executor" / "svc"
        leaf.mkdir(parents=True)
        (leaf / "mod.py").write_text(_MODULE, encoding="utf-8")
    (root / "apcore.yaml").write_text(
        yaml.safe_dump({"version": "1.0", "project": {"name": "multi-root-probe"}, "extensions": extensions}),
        encoding="utf-8",
    )
    return root


@pytest.mark.parametrize("case_id", list(CASES))
def test_multi_root_discovery(case_id: str) -> None:
    case = CASES[case_id]
    root = _tree(dict(case["input"]["extensions"]))
    expected = case["expected"]

    cwd = os.getcwd()
    os.chdir(root)
    previous = logging.getLogger().manager.disable
    logging.disable(logging.CRITICAL)
    try:
        with warnings.catch_warnings():
            warnings.simplefilter("ignore", DeprecationWarning)
            config = Config.load(str(root / "apcore.yaml"))
        if expected.get("raises"):
            with pytest.raises(Exception) as excinfo:  # noqa: PT011 — the class is not the contract
                create_discovery_registry(config=config)
            assert expected["error_message_contains"] in str(excinfo.value)
            return
        registry = create_discovery_registry(config=config)
        assert sorted(registry.module_ids) == expected["module_ids"]
    finally:
        logging.disable(previous)
        os.chdir(cwd)


def test_every_fixture_case_is_driven() -> None:
    assert set(case_ids("multi_root_discovery.json")) == set(CASES)


def test_create_registry_respects_the_discovery_path_filter(tmp_path: Path) -> None:
    for name in ("selected", "skipped"):
        (tmp_path / f"{name}.py").write_text(_MODULE, encoding="utf-8")

    registry = create_discovery_registry([tmp_path], path_filter="selected.py")

    assert registry.list() == ["selected"]


def test_register_into_preserves_companion_metadata_and_independent_candidates(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    for name in ("valid", "broken"):
        (tmp_path / f"{name}.py").write_text(_MODULE, encoding="utf-8")
    (tmp_path / "valid_meta.yaml").write_text(
        'version: "2.1.0"\ndescription: Host description\nannotations:\n  requires_approval: true\n',
        encoding="utf-8",
    )
    (tmp_path / "broken_meta.yaml").write_text("[invalid", encoding="utf-8")

    registry = Registry()
    monkeypatch.setattr(registry, "discover", pytest.fail, raising=False)
    monkeypatch.setattr(registry, "set_discoverer", pytest.fail, raising=False)
    assert DefaultDiscoverer([tmp_path]).register_into(registry) == 1
    assert registry.list() == ["valid"]
    definition = registry.get_definition("valid")
    assert definition is not None
    assert definition.version == "2.1.0"
    assert definition.description == "Host description"
    assert definition.annotations.requires_approval is True


@pytest.mark.asyncio
async def test_async_discovery_runs_load_hook_on_the_callers_loop(tmp_path: Path) -> None:
    (tmp_path / "async_probe.py").write_text(
        "import asyncio\n" + _MODULE + "\n    async def on_load(self):\n        self.loop = asyncio.get_running_loop()\n",
        encoding="utf-8",
    )
    registry = Registry()
    assert await DefaultDiscoverer([tmp_path]).register_into_async(registry) == 1
    assert registry.get("async_probe").loop is asyncio.get_running_loop()
