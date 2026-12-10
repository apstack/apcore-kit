"""Fixture driver for ``packs/fixtures/canonical_json.json``."""

from __future__ import annotations

from typing import Any

import pytest

from apcore_kit.packs import PackError, canonicalize_json
from tests._kit_fixtures import load_fixture

_CASES = load_fixture("canonical_json.json")["cases"]


@pytest.mark.parametrize("case", _CASES, ids=[c["id"] for c in _CASES])
def test_canonical_json(case: dict[str, Any]) -> None:
    if "expected_error" in case:
        with pytest.raises(PackError) as raised:
            canonicalize_json(case["raw_json"])
        assert raised.value.code == case["expected_error"]
        return
    assert canonicalize_json(case["raw_json"]) == case["expected_canonical"]
