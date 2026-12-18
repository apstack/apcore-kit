"""Tests for async_serve() — non-blocking ASGI app builder."""

from __future__ import annotations

from unittest.mock import MagicMock

import pytest
from starlette.applications import Starlette

from apcore_kit.mcp import async_serve
from tests.mcp.conftest import ModuleAnnotations, ModuleDescriptor

# ---------------------------------------------------------------------------
# Stub Registry / Executor (same as test_serve_params.py)
# ---------------------------------------------------------------------------


class StubRegistry:
    def __init__(self, descriptors: list[ModuleDescriptor] | None = None):
        self._descriptors = {d.module_id: d for d in (descriptors or [])}

    def list(self, tags=None, prefix=None):
        ids = list(self._descriptors.keys())
        if prefix is not None:
            ids = [mid for mid in ids if mid.startswith(prefix)]
        if tags is not None:
            tag_set = set(tags)
            ids = [mid for mid in ids if tag_set.issubset(set(self._descriptors[mid].tags))]
        return sorted(ids)

    def get_definition(self, module_id):
        return self._descriptors.get(module_id)


class StubExecutor:
    def __init__(self, registry: StubRegistry):
        self.registry = registry

    async def call_async(self, _module_id: str, _inputs: dict | None = None) -> dict:
        return {"ok": True}


def _make_registry() -> StubRegistry:
    return StubRegistry(
        [
            ModuleDescriptor(
                module_id="test.hello",
                description="Say hello",
                input_schema={"type": "object", "properties": {"name": {"type": "string"}}},
                output_schema={"type": "object"},
                tags=["demo"],
                annotations=ModuleAnnotations(),
            ),
        ]
    )


# ---------------------------------------------------------------------------
# Validation tests (same rules as serve())
# ---------------------------------------------------------------------------


class TestAsyncServeValidation:
    async def test_empty_name_raises(self) -> None:
        with pytest.raises(ValueError, match="name must not be empty"):
            async with async_serve(_make_registry(), name="") as _app:
                pass  # pragma: no cover

    async def test_long_name_raises(self) -> None:
        with pytest.raises(ValueError, match="exceeds maximum length"):
            async with async_serve(_make_registry(), name="x" * 256) as _app:
                pass  # pragma: no cover

    async def test_empty_tag_raises(self) -> None:
        with pytest.raises(ValueError, match="Tag values must not be empty"):
            async with async_serve(_make_registry(), tags=[""]) as _app:
                pass  # pragma: no cover

    async def test_empty_prefix_raises(self) -> None:
        with pytest.raises(ValueError, match="prefix must not be empty"):
            async with async_serve(_make_registry(), prefix="") as _app:
                pass  # pragma: no cover

    async def test_invalid_log_level_raises(self) -> None:
        with pytest.raises(ValueError, match="Unknown log level"):
            async with async_serve(_make_registry(), log_level="TRACE") as _app:
                pass  # pragma: no cover

    async def test_bad_explorer_prefix_raises(self) -> None:
        with pytest.raises(ValueError, match="explorer_prefix must start with"):
            async with async_serve(_make_registry(), explorer=True, explorer_prefix="no-slash") as _app:
                pass  # pragma: no cover


# ---------------------------------------------------------------------------
# Integration: yields a Starlette app
# ---------------------------------------------------------------------------


class TestAsyncServeApp:
    async def test_yields_authenticated_asgi_app(self, network_mcp_options) -> None:
        """Start the authenticated application with its SDK session manager."""
        from apcore import Registry
        from apcore_kit.mcp.auth.middleware import AuthMiddleware
        from httpx import ASGITransport, AsyncClient

        async with async_serve(Registry(), name="test-mcp", **network_mcp_options) as app:
            assert isinstance(app, AuthMiddleware)
            async with AsyncClient(transport=ASGITransport(app=app), base_url="http://localhost") as client:
                assert (await client.get("/mcp/")).status_code == 401

    async def test_is_async_context_manager(self) -> None:
        """async_serve is an async context manager."""

        registry = _make_registry()
        result = async_serve(registry)
        assert hasattr(result, "__aenter__")
        assert hasattr(result, "__aexit__")


# ---------------------------------------------------------------------------
# TransportManager.build_streamable_http_app tests
# ---------------------------------------------------------------------------


class TestBuildStreamableHttpApp:
    async def test_yields_starlette_app(self) -> None:
        """Start the application with its SDK session manager."""
        from mcp.server.lowlevel import Server

        from apcore_kit.mcp.server.transport import TransportManager

        server = Server("test")
        init_options = server.create_initialization_options()

        tm = TransportManager()

        async with tm.build_streamable_http_app(server, init_options) as app:
            assert isinstance(app, Starlette)

    def test_build_streamable_http_app_is_async(self) -> None:
        """build_streamable_http_app returns an async context manager."""
        from apcore_kit.mcp.server.transport import TransportManager

        tm = TransportManager()
        server = MagicMock(spec=["run"])
        init_options = MagicMock()

        result = tm.build_streamable_http_app(server, init_options)
        assert hasattr(result, "__aenter__")
        assert hasattr(result, "__aexit__")
