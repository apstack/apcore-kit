"""Python package manifest invariants (KIT-PKG-02)."""

from __future__ import annotations

import tomllib
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]


def test_base_dependencies_are_only_apcore() -> None:
    project = tomllib.loads((REPO_ROOT / "python/pyproject.toml").read_text(encoding="utf-8"))["project"]
    assert project["dependencies"] == ["apcore>=0.35.0,<0.36"]
    assert not any("pyyaml" in dep.lower() for dep in project["dependencies"])


def test_retired_core_passthrough_extras_are_removed() -> None:
    project = tomllib.loads((REPO_ROOT / "python/pyproject.toml").read_text(encoding="utf-8"))["project"]
    extras = project["optional-dependencies"]
    for retired in ("core-config", "core-discovery", "core-events", "core-observability", "core-full"):
        assert retired not in extras
