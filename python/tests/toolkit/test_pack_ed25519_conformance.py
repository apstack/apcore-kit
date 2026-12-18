"""Fixture driver for ``packs/fixtures/ed25519_verify.json``."""

from __future__ import annotations

from typing import Any

import pytest

from apcore_kit.packs import PackError, verify_envelope
from tests._kit_fixtures import load_fixture

_FIXTURE = load_fixture("ed25519_verify.json")
_SOURCE = _FIXTURE["source_config"]


@pytest.mark.parametrize("case", _FIXTURE["cases"], ids=[c["id"] for c in _FIXTURE["cases"]])
def test_ed25519_verify(case: dict[str, Any]) -> None:
    source = dict(case.get("source_config", _SOURCE))
    source.update(case.get("source_overrides", {}))
    if "expected_signing_input_base64" in case:
        actual = verify_envelope(
            case["envelope"], source, case["role"], case.get("source_overrides", {})
        )
        assert actual == case["expected_signing_input_base64"]
    else:
        with pytest.raises(PackError) as raised:
            verify_envelope(
                case["envelope"], source, case["role"], case.get("source_overrides", {})
            )
        assert raised.value.code == case["expected_error"]
