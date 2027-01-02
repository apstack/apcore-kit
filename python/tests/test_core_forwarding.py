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
    """Modules the slim Kit `core` mirror actually forwards.

    The 0.35 slim Core tree keeps only the in-memory microkernel modules; host
    subsystems migrated to `apcore-kit` layers have no forwarding stub.
    """
    root = Path(core.__file__).parent
    names: list[str] = []
    for path in root.rglob("*.py"):
        parts = path.relative_to(root).with_suffix("").parts
        if parts[-1] == "__init__":
            parts = parts[:-1]
        if not parts or any(part.startswith("_") for part in parts):
            continue
        candidate = ".".join(parts)
        if candidate == "__init__":
            continue
        names.append(candidate)
    return sorted(names)


def test_package_ships_a_pep_561_marker() -> None:
    """Without the marker, type checkers discard Core's types behind the re-export."""
    assert files("apcore_kit").joinpath("py.typed").is_file()


def test_root_reraises_core_version() -> None:
    assert core.__version__ == apcore.__version__


@pytest.mark.parametrize("name", ["ACL", "ACLRule", "Config", "discover", "enable", "register_sys_modules"])
def test_root_does_not_expose_outgoing_core_apis(name: str) -> None:
    assert name not in core.__all__
    assert name not in dir(core)
    assert not hasattr(core, name)


def test_root_shares_class_and_function_identity() -> None:
    assert core.APCore is apcore.APCore
    assert core.Executor is apcore.Executor
    assert core.ExecutorSettings is apcore.ExecutorSettings
    assert core.Authorizer is apcore.Authorizer
    assert core.capability is apcore.capability
    assert core.InMemoryApprovalHandler is apcore.InMemoryApprovalHandler


@pytest.mark.parametrize("name", _upstream_modules())
def test_submodule_reexports_share_identity(name: str) -> None:
    if name == "schema.exact_numbers" and not hasattr(apcore, "has_capability"):
        with pytest.raises(ModuleNotFoundError) as exc:
            importlib.import_module(f"apcore_kit.core.{name}")
        assert exc.value.name == "apcore.schema.exact_numbers"
        return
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
    """In 0.35 §3.2 the top-level @apcore.module decorator is retired; apcore.module is purely the submodule."""
    script = """
import sys

if sys.argv[1] == 'True':
    from apcore_kit.core.module import Module

from apcore_kit.core.module import Module as KitModule
from apcore.module import Module as UpstreamModule
import apcore
import apcore_kit.core

assert not callable(getattr(apcore, "module", None))
assert not callable(getattr(apcore_kit.core, "module", None))
assert KitModule is UpstreamModule
"""
    subprocess.run([sys.executable, "-c", script, str(child_first)], check=True)


def test_optional_core_extras_stay_lazy() -> None:
    """Importing ``apcore_kit.core`` must not pull in Kit host layers or retired Core subsystems."""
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
    disallowed_prefixes = (
        "apcore_kit.config",
        "apcore_kit.runtime",
        "apcore_kit.ops",
        "apcore_kit.toolkit",
        "apcore_kit.app",
        "apcore_kit.mcp",
        "apcore_kit.a2a",
        "apcore_kit.cli",
        "apcore.acl",
        "apcore.config",
        "apcore.events",
        "apcore.observability",
    )
    bad = [name for name in added if name.startswith(disallowed_prefixes)]
    assert bad == [], bad
