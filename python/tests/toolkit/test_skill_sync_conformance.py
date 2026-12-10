"""Fixture driver for ``cli/fixtures/skill_sync.json``."""

from __future__ import annotations

import sys
from typing import Any

import pytest

from apcore_kit.toolkit import SkillSync, SkillSyncError
from tests._kit_fixtures import load_fixture

_FIXTURE = load_fixture("skill_sync.json")
_DEFAULTS = _FIXTURE["defaults"]
_PLATFORM = {"darwin": "darwin", "linux": "linux", "win32": "win32"}.get(sys.platform, sys.platform)


@pytest.mark.parametrize("case", _FIXTURE["cases"], ids=[c["id"] for c in _FIXTURE["cases"]])
def test_skill_sync(case: dict[str, Any]) -> None:
    platforms = case.get("platforms")
    if platforms and _PLATFORM not in platforms:
        pytest.skip(f"case runs on {platforms}")

    sync = SkillSync(
        skill_name=_DEFAULTS["skill_name"],
        content_utf8=_DEFAULTS["content_utf8"],
        files_utf8=dict(case.get("initial", {}).get("files_utf8", {})),
        links={link["path"] for link in case.get("initial", {}).get("links", [])},
    )

    for step in case["steps"]:
        op = step["op"]
        expect = step["expect"]
        try:
            if op == "sync":
                out = sync.sync(
                    agent_ids=step.get("agent_ids", _DEFAULTS["agent_ids"]),
                    force=step.get("force", _DEFAULTS["force"]),
                    dry_run=step.get("dry_run", False),
                    scope=step.get("scope", _DEFAULTS["scope"]),
                    extra_targets=step.get("extra_targets", ()),
                    platform=_PLATFORM,
                    fail_before_replace=step.get("fail_before_replace"),
                )
            elif op == "remove":
                out = sync.remove(
                    agent_ids=step.get("agent_ids", _DEFAULTS["agent_ids"]),
                    scope=step.get("scope", _DEFAULTS["scope"]),
                    extra_targets=step.get("extra_targets", ()),
                    platform=_PLATFORM,
                )
            elif op == "list":
                out = {"installed_paths": sync.list_installed(), "writes": 0}
            else:
                pytest.fail(f"unhandled op {op!r}")
        except SkillSyncError as error:
            assert expect.get("error") == error.code
            assert sync.files_utf8 == expect.get("files_utf8", sync.files_utf8)
            continue

        if "files_utf8" in expect:
            assert sync.files_utf8 == expect["files_utf8"]
        if "writes" in expect:
            assert out["writes"] == expect["writes"]
        if "plan" in expect:
            assert out["plan"] == expect["plan"]
        if "installed_paths" in expect:
            assert out["installed_paths"] == expect["installed_paths"]
        if "completed_paths" in expect:
            assert out["completed_paths"] == expect["completed_paths"]
        if "failed_path" in expect:
            assert out["failed_path"] == expect["failed_path"]
        if "unattempted_paths" in expect:
            assert out["unattempted_paths"] == expect["unattempted_paths"]
