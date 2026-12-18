"""Fixture driver for ``packs/fixtures/archive_safety.json``."""

from __future__ import annotations

import base64
import sys
from typing import Any

import pytest

from apcore_kit.packs import PackError, extract_artifact
from tests._kit_fixtures import load_fixture

_FIXTURE = load_fixture("archive_safety.json")
_SOURCE = _FIXTURE["source_config"]


@pytest.mark.parametrize("case", _FIXTURE["cases"], ids=[c["id"] for c in _FIXTURE["cases"]])
def test_archive_safety(case: dict[str, Any]) -> None:
    platforms = case.get("platforms")
    platform = "win32" if sys.platform == "win32" else "darwin" if sys.platform == "darwin" else "linux"
    if platforms and platform not in platforms:
        pytest.skip(f"case runs on {platforms}")
    calls: dict[str, int] = {}
    limits = {
        **(case.get("limits") or {}),
        **({"allowed_extensions": case["allowed_extensions"]} if "allowed_extensions" in case else {}),
    }
    if "windows_package_file_path_units" in case:
        units = case["windows_package_file_path_units"]
        relative = next(iter(case.get("expected_files_utf8") or {"readme.txt": ""})).replace("/", "\\")
        root_len = units - 1 - len(relative.encode("utf-16-le")) // 2
        limits["package_root"] = "C:\\" + "a" * max(0, root_len - 3)
    try:
        files = extract_artifact(
            case["catalog_json"],
            base64.b64decode(case["wire_base64"]),
            case.get("source_config", _SOURCE),
            limits=limits,
            decryptor=(case.get("decryptor") or {}).get("kind"),
            validator=case.get("validator"),
            hook_calls=calls,
        )
    except PackError as error:
        assert error.code == case["expected_error"], case["id"]
        return
    assert files == case["expected_files_utf8"], case["id"]
    for hook, count in case.get("expected_hook_calls", {}).items():
        assert calls.get(hook) == count
