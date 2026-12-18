"""Tests for the residual runtime middleware vocabulary (CircuitBreakerState)."""

from __future__ import annotations

import pytest

import apcore_kit.runtime as kit_runtime
import apcore_kit.runtime.middleware as cb_module


def test_circuit_breaker_state_is_not_exported_from_core_root() -> None:
    import apcore

    assert not hasattr(apcore, "CircuitBreakerState")


def test_circuit_breaker_state_has_expected_members() -> None:
    from apcore_kit.runtime.middleware import CircuitBreakerState

    assert {m.name for m in CircuitBreakerState} == {"CLOSED", "OPEN", "HALF_OPEN"}


def test_old_middleware_circuit_state_name_is_gone() -> None:
    import apcore

    assert "CircuitState" not in apcore.__all__
    assert not hasattr(cb_module, "CircuitState")


@pytest.mark.parametrize(
    "name",
    [
        "CircuitBreakerMiddleware",
        "RetryMiddleware",
        "LoggingMiddleware",
        "builtin_middleware_factories",
        "Middleware",
        "RetrySignal",
    ],
)
def test_retired_middleware_surface_is_removed_from_module(name: str) -> None:
    assert not hasattr(cb_module, name)
    assert not hasattr(kit_runtime, name)
    assert name not in cb_module.__all__
