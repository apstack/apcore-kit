"""Fixture driver for ``remote_routing.json``."""

from __future__ import annotations

from typing import Any

import pytest

from apcore_kit.toolkit import RemoteCallError, RemoteRouteError, route_remote
from tests._kit_fixtures import load_fixture

_CASES = {case["id"]: case for case in load_fixture("remote_routing.json")["cases"]}


@pytest.mark.parametrize("case_id", list(_CASES))
def test_remote_routing(case_id: str) -> None:
    case = _CASES[case_id]
    spec = case["input"]
    expected = case["expected"]
    calls = {"remote": 0, "local": 0, "fallback": 0}

    remote_error = spec.get("remote_error")

    def local() -> str:
        calls["local"] += 1
        return "local-output"

    def remote() -> str:
        calls["remote"] += 1
        if remote_error is not None:
            raise RemoteCallError(
                remote_error["kind"],
                dispatch_state=remote_error.get("dispatch_state", "unknown"),
                status=remote_error.get("status"),
                code=remote_error.get("code"),
            )
        return "remote-output"

    def fallback() -> str:
        calls["fallback"] += 1
        return "fallback-output"

    kwargs: dict[str, Any] = {
        "execution_target": spec["execution_target"],
        "local": local,
        "remote": remote,
        "fallback": fallback,
        "endpoint_configured": spec.get("endpoint_configured", True),
        "offline": spec.get("offline", False),
        "repeatability": spec.get("repeatability", "unknown"),
        "fallback_on_status_codes": tuple(spec.get("fallback_on_status_codes", ())),
    }

    if expected.get("propagate_remote_error"):
        with pytest.raises(RemoteRouteError) as raised:
            route_remote(**kwargs)
        assert raised.value.cause.kind == remote_error["kind"]
        assert raised.value.provenance.to_dict() == expected["provenance"]
    else:
        result = route_remote(**kwargs)
        assert result.output == expected["output"]
        assert result.provenance.to_dict() == expected["provenance"]

    assert calls == expected["calls"]
