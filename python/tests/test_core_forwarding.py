"""``apcore_kit.core`` must re-export Core, never fork it.

A duplicated Core module would create two copies of the process-wide registry
and two distinct exception classes, so these tests compare object identity
rather than names.
"""

from __future__ import annotations

import importlib
import json
import subprocess
import sys
import types
from importlib.resources import files
from pathlib import Path

import apcore
import pytest

from apcore_kit import core


def _public_names(module: types.ModuleType) -> list[str]:
    names = getattr(module, "__all__", None) or [n for n in dir(module) if not n.startswith("_")]
    return [n for n in names if not isinstance(getattr(module, n, None), types.ModuleType)]


def _upstream_modules() -> list[str]:
    root = Path(apcore.__file__).parent
    names = []
    for path in root.rglob("*.py"):
        parts = path.relative_to(root).with_suffix("").parts
        if parts[-1] == "__init__":
            parts = parts[:-1]
        if parts and not any(part.startswith("_") for part in parts):
            names.append(".".join(parts))
    return sorted(names)


def test_package_ships_a_pep_561_marker() -> None:
    """Without the marker, type checkers discard Core's types behind the re-export."""
    assert files("apcore_kit").joinpath("py.typed").is_file()


def test_root_reraises_core_version() -> None:
    assert core.__version__ == apcore.__version__


def test_root_exports_every_core_all_entry() -> None:
    assert set(apcore.__all__) <= set(core.__all__)


def test_root_shares_class_and_function_identity() -> None:
    assert core.APCore is apcore.APCore
    assert core.Executor is apcore.Executor
    assert core.discover is apcore.discover
    assert core.register is apcore.register


@pytest.mark.parametrize("name", _upstream_modules())
def test_submodule_reexports_share_identity(name: str) -> None:
    upstream = importlib.import_module(f"apcore.{name}")
    forwarded = importlib.import_module(f"apcore_kit.core.{name}")
    assert forwarded.__file__ != upstream.__file__, "Core source was loaded under the Kit namespace"
    for attribute in _public_names(upstream):
        assert getattr(forwarded, attribute) is getattr(upstream, attribute), attribute


def test_private_submodules_are_not_loaded_through_kit() -> None:
    from apcore_kit.core import registry

    upstream = files("apcore.registry")
    assert all(Path(path) != upstream for path in registry.__path__)
    with pytest.raises(ModuleNotFoundError):
        importlib.import_module("apcore_kit.core._sync_bridge")


@pytest.mark.parametrize("child_first", [False, True])
def test_colliding_submodule_imports_preserve_functions(child_first: bool) -> None:
    script = """
import sys

if sys.argv[1] == 'True':
    from apcore_kit.core.module import Module
    from apcore_kit.core.registry.multi_class import multi_class

from apcore_kit.core import module as kit_module
from apcore_kit.core.registry import multi_class as kit_multi_class
from apcore import module as upstream_module
from apcore.registry import multi_class as upstream_multi_class

from apcore_kit.core.module import Module
from apcore_kit.core.registry.multi_class import multi_class
from apcore_kit.core import module as after_module
from apcore_kit.core.registry import multi_class as after_multi_class
from apcore.module import Module as UpstreamModule

assert callable(kit_module) and kit_module is upstream_module is after_module
assert callable(kit_multi_class) and kit_multi_class is upstream_multi_class is after_multi_class is multi_class
assert Module is UpstreamModule
"""
    subprocess.run([sys.executable, "-c", script, str(child_first)], check=True)


def test_optional_core_extras_stay_lazy() -> None:
    """Importing the Core entry point must not add work beyond ``import apcore``."""
    script = """
import json
import sys
import apcore
baseline = sorted(sys.modules)
import apcore_kit.core
print(json.dumps(sorted(set(sys.modules) - set(baseline))))
"""
    result = subprocess.run(
        [sys.executable, "-c", script], capture_output=True, text=True, check=True
    )
    added = json.loads(result.stdout)
    assert [name for name in added if name.startswith("apcore.")] == [], added
