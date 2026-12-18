"""Toolkit official-layer error-code registration through Core's trusted registry."""

from __future__ import annotations

import pytest
from apcore.errors import ErrorCodeRegistry

from apcore_kit.toolkit import TOOLKIT_ERROR_CODES, register_toolkit_error_codes


def test_official_layer_error_codes_toolkit() -> None:
    registry, authority = ErrorCodeRegistry.with_authority()
    register_toolkit_error_codes(registry, authority.issue("toolkit"))
    registered = registry.all_codes
    assert TOOLKIT_ERROR_CODES
    for code in TOOLKIT_ERROR_CODES:
        assert code in registered
        assert code.startswith("BINDING_")


def test_toolkit_error_codes_cannot_be_claimed_by_another_layer() -> None:
    registry, authority = ErrorCodeRegistry.with_authority()
    register_toolkit_error_codes(registry, authority.issue("toolkit"))
    with pytest.raises(Exception):
        registry.register_official_layer(authority.issue("ops"), "ops", ("BINDING_FILE_INVALID",))
