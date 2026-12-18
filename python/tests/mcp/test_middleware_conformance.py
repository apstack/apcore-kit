"""Cross-language conformance: retired `mcp.middleware` Config Bus guard (§3.2).

Drives ``build_middleware_from_config`` against ``middleware_config.json`` to
verify that every non-empty declarative ``mcp.middleware`` entry fails closed
with ``CONFIG_INVALID`` in APCore Kit 0.3.
"""

from __future__ import annotations

import pytest

from apcore.errors import InvalidInputError
from apcore_kit.mcp.middleware_builder import build_middleware_from_config
from tests.mcp.conformance_fixtures import load_fixture

_FIXTURE = load_fixture("middleware_config.json")


@pytest.mark.parametrize(
    "case",
    _FIXTURE["test_cases"],
    ids=lambda c: c["id"],
)
def test_conformance_retired_entries_fail_closed(case: dict):
    entries = case["input_entries"]
    if not entries:
        assert build_middleware_from_config(entries) == []
        return
    with pytest.raises(InvalidInputError) as exc_info:
        build_middleware_from_config(entries)
    assert exc_info.value.code == "CONFIG_INVALID"
    assert "mcp.middleware" in str(exc_info.value)


@pytest.mark.parametrize(
    "case",
    _FIXTURE["error_cases"],
    ids=lambda c: c["id"],
)
def test_conformance_error_entries_fail_closed(case: dict):
    with pytest.raises(InvalidInputError) as exc_info:
        build_middleware_from_config(case["input_entries"])
    assert exc_info.value.code == "CONFIG_INVALID"
    assert "mcp.middleware" in str(exc_info.value)
