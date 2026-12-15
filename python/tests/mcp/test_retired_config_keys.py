"""MCP startup rejects every declared retired pipeline/middleware config key."""

from __future__ import annotations

from unittest.mock import patch

import pytest
from apcore.errors import InvalidInputError
from apcore.registry import Registry

from apcore_kit.config import Config
from apcore_kit.mcp import APCoreMCP

RETIRED_KEYS = ["mcp.pipeline", "mcp.middleware", "pipeline", "middleware"]


def _config_with(key: str, value: object) -> Config:
    cfg = Config()
    cfg.set(key, value)
    return cfg


@pytest.mark.parametrize("retired_key", RETIRED_KEYS)
@pytest.mark.parametrize("declared", [{"strategy": "standard"}, [{"type": "retry"}], [], None, "anything"])
def test_mcp_startup_rejects_declared_retired_keys(retired_key: str, declared: object) -> None:
    cfg = _config_with(retired_key, declared)
    with patch("apcore_kit.config.Config.load", return_value=cfg):
        with pytest.raises(InvalidInputError) as exc:
            APCoreMCP(Registry(), load_host_config=True)
    assert exc.value.code == "CONFIG_INVALID"
    assert retired_key in str(exc.value)


def test_mcp_startup_allows_undeclared_retired_keys() -> None:
    cfg = Config()
    with patch("apcore_kit.config.Config.load", return_value=cfg):
        mcp = APCoreMCP(Registry(), load_host_config=True)
    assert mcp.registry.list() == []


@pytest.mark.parametrize("retired_key", RETIRED_KEYS)
def test_load_config_bus_overrides_rejects_declared_null_and_empty(retired_key: str) -> None:
    from apcore_kit.mcp.apcore_mcp import _load_config_bus_overrides

    for value in (None, []):
        cfg = _config_with(retired_key, value)
        with patch("apcore_kit.config.Config.load", return_value=cfg):
            with pytest.raises(InvalidInputError) as exc:
                _load_config_bus_overrides(registry=Registry(), load_pipeline=True)
        assert exc.value.code == "CONFIG_INVALID"
        assert retired_key in str(exc.value)


@pytest.mark.parametrize("retired_key", RETIRED_KEYS)
def test_async_host_config_rejects_retired_keys(retired_key: str) -> None:
    from apcore_kit.mcp import async_serve

    with patch("apcore_kit.config.Config.load", return_value=_config_with(retired_key, None)):
        with pytest.raises(InvalidInputError) as error:
            async_serve(Registry(), load_host_config=True)
    assert error.value.code == "CONFIG_INVALID"
    assert retired_key in str(error.value)


def test_embedded_async_transport_does_not_read_host_config() -> None:
    from apcore_kit.mcp import async_serve

    with patch("apcore_kit.config.Config.load", side_effect=AssertionError("unexpected host config read")):
        async_serve(Registry())
