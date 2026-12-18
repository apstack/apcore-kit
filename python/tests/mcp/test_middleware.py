"""Tests for MCP observer wiring & retirement of legacy `mcp.middleware` / `mcp.pipeline` config (§3.2)."""

from __future__ import annotations

from typing import Any
from unittest.mock import MagicMock, patch

import pytest

from apcore.errors import InvalidInputError
from apcore.resources import Observer
from apcore_kit.mcp._utils import resolve_executor
from apcore_kit.mcp.middleware_builder import build_middleware_from_config


class _DummyObserver(Observer):
    def observe(self, redacted_outcome: dict[str, Any]) -> None:
        return None


# ---------------------------------------------------------------------------
# build_middleware_from_config — retirement guard
# ---------------------------------------------------------------------------


def test_build_empty_returns_empty_list():
    assert build_middleware_from_config([]) == []


@pytest.mark.parametrize(
    "entries",
    [
        [{"type": "retry"}],
        [{"type": "logging"}],
        [{"type": "error_history", "max_entries_per_module": 25}],
        [{"type": "bogus"}],
        [{"max_retries": 3}],
    ],
)
def test_build_non_empty_rejects_retired_mcp_middleware_with_config_invalid(entries):
    with pytest.raises(InvalidInputError) as exc_info:
        build_middleware_from_config(entries)
    assert exc_info.value.code == "CONFIG_INVALID"
    assert "mcp.middleware" in str(exc_info.value)


# ---------------------------------------------------------------------------
# resolve_executor — Step 11 OutcomeObserver wiring
# ---------------------------------------------------------------------------


class _Exec:
    """Pre-existing Executor stub supporting add_outcome_observer()."""

    def __init__(self):
        self.observers: list[object] = []

    async def call_async(self, *_args, **_kwargs):
        return {}

    def add_outcome_observer(self, obs):
        self.observers.append(obs)
        return self


def test_observers_applied_to_existing_executor():
    exc = _Exec()
    obs1, obs2 = _DummyObserver(), _DummyObserver()

    result = resolve_executor(exc, middleware=[obs1, obs2])

    assert result is exc
    assert exc.observers == [obs1, obs2]


def test_middleware_none_means_no_observer_calls():
    exc = _Exec()
    result = resolve_executor(exc)
    assert result is exc
    assert exc.observers == []


def test_observers_applied_to_new_executor():
    from apcore import Registry
    from apcore_kit.ops import LoggingObserver

    registry = Registry()
    obs = LoggingObserver()
    executor = resolve_executor(registry, middleware=[obs])

    assert obs in executor._governed_config.outcome_observers


def test_middleware_empty_list_is_noop():
    exc = _Exec()
    resolve_executor(exc, middleware=[])
    assert exc.observers == []


def test_legacy_middleware_without_observe_is_rejected():
    exc = _Exec()
    with pytest.raises(RuntimeError, match="OutcomeObserver"):
        resolve_executor(exc, middleware=[object()])


def test_observer_on_executor_without_add_outcome_observer_raises():
    class _ExecNoObserver:
        async def call_async(self, *_args, **_kwargs):
            return {}

    exc = _ExecNoObserver()
    with pytest.raises(RuntimeError, match="OutcomeObserver"):
        resolve_executor(exc, middleware=[_DummyObserver()])


# ---------------------------------------------------------------------------
# APCoreMCP — Config Bus retirement + observer constructor integration
# ---------------------------------------------------------------------------


def test_apcore_mcp_rejects_retired_mcp_pipeline_with_config_invalid(monkeypatch, tmp_path):
    from apcore import Executor, Registry
    from apcore_kit.config import Config
    from apcore_kit.mcp.apcore_mcp import APCoreMCP

    config_path = tmp_path / "apcore.yaml"
    config_path.write_text(
        'version: "1.0"\nproject: {name: pipeline}\n'
        'mcp: {pipeline: {configure: {output_validation: {timeout_ms: 21}}}}\n',
        encoding="utf-8",
    )
    config = Config.load(str(config_path))
    monkeypatch.setattr(Config, "load", lambda: config)

    with pytest.raises(InvalidInputError) as exc_info:
        APCoreMCP(Executor(Registry()), load_host_config=True)
    assert exc_info.value.code == "CONFIG_INVALID"
    assert "mcp.pipeline" in str(exc_info.value)


def test_apcore_mcp_rejects_retired_config_bus_middleware():
    from apcore import Registry
    from apcore_kit.mcp.apcore_mcp import APCoreMCP

    registry = Registry()
    config_data = {"mcp.middleware": [{"type": "retry", "max_retries": 2}]}
    fake_config = MagicMock()
    fake_config.get.side_effect = lambda key, *a, **kw: config_data.get(key)

    with patch("apcore_kit.config.Config.load", return_value=fake_config):
        with pytest.raises(InvalidInputError) as exc_info:
            APCoreMCP(registry, load_host_config=True)
    assert exc_info.value.code == "CONFIG_INVALID"
    assert "mcp.middleware" in str(exc_info.value)


def test_apcore_mcp_no_config_bus_accepts_outcome_observers():
    from apcore import Registry
    from apcore_kit.mcp.apcore_mcp import APCoreMCP
    from apcore_kit.ops import LoggingObserver

    registry = Registry()
    obs = LoggingObserver()

    with patch("apcore_kit.config.Config.load", return_value=None):
        mcp = APCoreMCP(registry, middleware=[obs])

    assert obs in mcp._executor._governed_config.outcome_observers
