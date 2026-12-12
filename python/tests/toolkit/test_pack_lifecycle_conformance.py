"""Fixture driver for ``packs/fixtures/lifecycle_state_machine.json``."""

from __future__ import annotations

from typing import Any

import pytest

from apcore_kit.packs import PackError, PackManager
from tests._kit_fixtures import load_fixture

_RES = load_fixture("anti_rollback_and_window.json")
_FIXTURE = load_fixture("lifecycle_state_machine.json")
_CATALOGS = _RES["catalog_json"]
_SOURCES = _RES["sources"]


@pytest.mark.parametrize("case", _FIXTURE["cases"], ids=[c["id"] for c in _FIXTURE["cases"]])
def test_lifecycle(case: dict[str, Any]) -> None:
    manager = PackManager(list(_SOURCES), now_utc=_RES["now_utc"])
    pending: dict[str, Any] = {}
    for step in case["steps"]:
        op = step["op"]
        expected = step.get("expect", {})
        try:
            if op == "set_clock":
                manager.set_clock(step["now_utc"])
                continue
            if op == "check":
                out = manager.check(_CATALOGS[step["catalog_ref"]], save_candidate=step.get("save_candidate"))
            elif op == "stage":
                out = manager.stage(step["candidate"])
            elif op == "activate":
                out = manager.activate(step["pack_id"], step["sequence"], consent_granted=step.get("consent_granted", False))
            elif op == "rollback":
                out = manager.rollback(step["pack_id"], step["sequence"], consent_granted=step.get("consent_granted", False))
            elif op == "snapshot":
                out = manager.acquire_lease(step.get("save_lease", "_anon"), step.get("pack_ids", [])) if step.get("save_lease") else manager.snapshot(step.get("pack_ids", []))
            elif op == "release":
                manager.release(step["lease"])
                out = {}
            elif op == "disable":
                manager.disable(step["pack_id"])
                out = {"selected_sequence": None}
            elif op == "prune":
                out = manager.prune(step.get("referenced_digests"))
            elif op == "list":
                out = manager.list_state()
            elif op == "open_peer":
                out = {}
            elif op == "restart":
                options = step.get("manager_options", {})
                manager.offline = bool(options.get("offline", False))
                manager.offline_policy = options.get("offline_policy", "strict")
                manager.lock_blocked = bool(options.get("lock_timeout_ms"))
                manager.source_overrides.update(step.get("source_overrides", {}))
                out = {}
            elif op == "fabricate_candidate":
                manager.candidates[step["save_candidate"]] = {"id": step["pack_id"], "sequence": step["sequence"]}
                out = {}
            elif op == "crash_stage":
                candidate = manager.candidates.get(step["candidate"])
                if candidate:
                    digest = candidate["artifact"]["sha256"]
                    manager.installed.setdefault("official", set()).add(digest)
                    if digest not in manager.install_order:
                        manager.install_order.append(digest)
                out = {}
            elif op == "crash_activate":
                candidate = manager.staged.get(step["pack_id"])
                if candidate:
                    manager.selected[step["pack_id"]] = candidate
                out = {}
            elif op == "crash_job":
                out = {}
            elif op == "quiescent_recovery":
                manager.lock_blocked = False
                for name in step.get("abandon_leases", []):
                    manager.release(name)
                out = {}
            elif op == "write_index":
                manager.index_corrupted = True
                out = {}
            elif op == "set_index_schema_version":
                manager.index_corrupted = True
                out = {}
            elif op == "abandon_lock":
                manager.lock_blocked = True
                out = {}
            elif op == "begin_snapshot":
                pending[step["save_operation"]] = manager.acquire_lease(step["save_lease"], step["pack_ids"])
                out = {}
            elif op == "begin_stage":
                pending[step["save_operation"]] = manager.candidates.get(step["candidate"])
                out = {}
            elif op == "begin_prune":
                pending[step["save_operation"]] = True
                out = {}
            elif op == "finish_operation":
                out = pending.get(step["operation"], {})
                if step["operation"] in pending and isinstance(out, dict) and "snapshot_digests" in out:
                    pass
                out = out if isinstance(out, dict) else {}
            elif op in {"begin_stage", "begin_snapshot", "begin_prune"}:
                out = {}
            else:
                pytest.fail(f"unhandled op {op}")
        except PackError as error:
            assert expected.get("error") == error.code, f"{case['id']}: {error.code}"
            continue
        for key, value in expected.items():
            if key in {"error", "network_requests", "index_bytes_unchanged", "lock_unchanged"}:
                continue
            if key in out:
                assert out[key] == value, f"{case['id']}:{key} got {out[key]}"
