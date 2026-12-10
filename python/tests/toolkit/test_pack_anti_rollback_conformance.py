"""Fixture driver for ``packs/fixtures/anti_rollback_and_window.json``."""

from __future__ import annotations

from typing import Any

import pytest

from apcore_kit.packs import PackError, PackManager
from tests._kit_fixtures import load_fixture

_FIXTURE = load_fixture("anti_rollback_and_window.json")
_CATALOGS = _FIXTURE["catalog_json"]
_SOURCES = _FIXTURE["sources"]


@pytest.mark.parametrize("case", _FIXTURE["cases"], ids=[c["id"] for c in _FIXTURE["cases"]])
def test_anti_rollback(case: dict[str, Any]) -> None:
    manager = PackManager(
        _SOURCES,
        host_api_version=case.get("manager_options", {}).get("host_api_version", _FIXTURE["host_api_version"]),
        now_utc=case.get("now_utc", _FIXTURE["now_utc"]),
        source_overrides=case.get("source_overrides", {}),
        allowed_namespaces=case.get("source_overrides", {}).get("allowed_namespaces"),
    )
    saved: dict[str, Any] = {}
    for step in case["steps"]:
        op = step["op"]
        expected = step.get("expect", {})
        try:
            if op == "set_clock":
                manager.set_clock(step["now_utc"])
                continue
            if op == "check":
                out = manager.check(
                    _CATALOGS[step["catalog_ref"]],
                    source_id=step.get("source_id", "official"),
                    save_candidate=step.get("save_candidate"),
                )
            elif op == "stage":
                out = manager.stage(step["candidate"])
            elif op == "activate":
                out = manager.activate(
                    step["pack_id"], step["sequence"], consent_granted=step.get("consent_granted", False)
                )
            elif op == "rollback":
                out = manager.rollback(
                    step["pack_id"], step["sequence"], consent_granted=step.get("consent_granted", False)
                )
            elif op == "disable":
                manager.disable(step["pack_id"])
                out = {}
            elif op == "prune":
                out = manager.prune()
            else:
                pytest.fail(f"unhandled op {op}")
        except PackError as error:
            assert expected.get("error") == error.code, f"{case['id']}: {error.code}"
            continue
        for key, value in expected.items():
            if key in {"error", "index_unchanged", "watermarks_unchanged"}:
                continue
            if key in out:
                assert out[key] == value, f"{case['id']}:{key}"
