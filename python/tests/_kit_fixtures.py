"""Locate and load conformance fixtures from this repository.

Migrated Kit fixtures live under ``conformance/<layer>/`` rather than a single
flat ``conformance/fixtures`` directory. Drivers name a file and this helper
finds it by basename, so a fixture keeps one canonical location per layer.
"""

from __future__ import annotations

import json
from functools import lru_cache
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parents[2]
CONFORMANCE_ROOT = REPO_ROOT / "conformance"
SCHEMAS_ROOT = REPO_ROOT / "schemas"


@lru_cache(maxsize=1)
def _fixture_index() -> dict[str, Path]:
    index: dict[str, Path] = {}
    for path in CONFORMANCE_ROOT.rglob("*"):
        if path.is_file() and path.suffix in {".json", ".yaml", ".yml"}:
            index.setdefault(path.name, path)
    return index


def fixture_path(name: str) -> Path:
    path = _fixture_index().get(name)
    if path is None:
        raise FileNotFoundError(f"conformance fixture {name!r} not found under {CONFORMANCE_ROOT}")
    return path


def load_fixture(name: str) -> dict[str, Any]:
    return json.loads(fixture_path(name).read_text(encoding="utf-8"))


def case_ids(name: str) -> list[str]:
    fixture = load_fixture(name)
    cases = fixture.get("test_cases") or fixture.get("cases") or []
    return [case["id"] for case in cases]


def has_fixture(name: str) -> bool:
    return name in _fixture_index()


def expectation_keys(case: dict[str, Any]) -> list[str]:
    return sorted(k for k in case if k == "expected" or k.startswith("expected_"))


def reject_unknown_expectations(fixture: str, case: dict[str, Any], known: set[str]) -> None:
    unknown = sorted(set(expectation_keys(case)) - known)
    if unknown:
        raise AssertionError(
            f"[{fixture} :: {case.get('id')!r}] states expectation key(s) {unknown} "
            f"that this driver does not read. Known keys: {sorted(known)}"
        )


def dispatch_or_fail(fixture: str, case_id: str, declared: Any, mapping: dict[Any, Any], what: str) -> Any:
    if declared not in mapping:
        raise AssertionError(
            f"[{fixture} :: {case_id}] fixture declares {what} {declared!r}, which this "
            f"driver does not know how to check. Known values: {sorted(mapping, key=repr)}"
        )
    return mapping[declared]


def schemas_dir() -> Path:
    return SCHEMAS_ROOT
