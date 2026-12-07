"""``apcore_kit.core`` must re-export Core, never fork it.

A duplicated Core module would create two copies of the process-wide registry
and two distinct exception classes, so these tests compare object identity
rather than names.
"""

from __future__ import annotations

import importlib
import pkgutil
import types

import apcore
import pytest
from importlib.resources import files

from apcore_kit import core


def _public_names(module: types.ModuleType) -> list[str]:
    names = getattr(module, "__all__", None) or [n for n in dir(module) if not n.startswith("_")]
    return [n for n in names if not isinstance(getattr(module, n, None), types.ModuleType)]


def _forwarded_modules() -> list[str]:
    return sorted(
        module.name
        for module in pkgutil.iter_modules(core.__path__)
        if not module.name.startswith("_")
    )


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


@pytest.mark.parametrize("name", _forwarded_modules())
def test_submodule_reexports_share_identity(name: str) -> None:
    upstream = pytest.importorskip(f"apcore.{name}")
    forwarded = importlib.import_module(f"apcore_kit.core.{name}")
    for attribute in _public_names(upstream):
        assert getattr(forwarded, attribute) is getattr(upstream, attribute), attribute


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
    import json
    import subprocess
    import sys

    result = subprocess.run(
        [sys.executable, "-c", script], capture_output=True, text=True, check=True
    )
    added = json.loads(result.stdout)
    assert [name for name in added if name.startswith("apcore.")] == [], added
