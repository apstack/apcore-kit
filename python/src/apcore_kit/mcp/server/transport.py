"""TransportManager: stdio / Streamable HTTP / SSE transport lifecycle."""

from __future__ import annotations

import contextlib
import logging
import time as _time
import uuid
from collections.abc import AsyncIterator
from contextvars import ContextVar
from dataclasses import dataclass
from functools import partial
from typing import Any, Protocol, runtime_checkable

import anyio
import uvicorn
from mcp.server.context import CallNext, HandlerResult, ServerRequestContext
from mcp.server.lowlevel import Server
from mcp.server.models import InitializationOptions
from mcp.server.sse import SseServerTransport
from mcp.server.stdio import stdio_server
from mcp.server.streamable_http_manager import StreamableHTTPSessionManager
from mcp.types import Implementation
from starlette.applications import Starlette
from starlette.datastructures import Headers
from starlette.responses import JSONResponse, Response
from starlette.routing import Mount, Route
from starlette.types import Message, Receive, Scope, Send

from apcore_kit.mcp._stdio import stdio_output
from apcore_kit.mcp.auth.middleware import _REQUEST_IDENTITY_KEY, auth_identity_var

logger = logging.getLogger(__name__)


# Protocol selection belongs to the active transport, never client metadata.
_protocol_source_var: ContextVar[str | None] = ContextVar("apcore_mcp_protocol_source", default=None)
_scoped_sse_request: ContextVar[bool] = ContextVar("apcore_mcp_scoped_sse_request", default=False)
_HTTP_TRANSPORT_KEY = "apcore.mcp.http_transport"
_HTTP_OPENING_KEY = "apcore.mcp.http_opening"

# [TM-4] Module-level ContextVar carrying the active transport session id.
# The transport sets it inside :meth:`TransportManager._scoped_session` so
# that downstream call sites (notably ``factory.handle_call_tool``) can
# tag async-task submissions with ``session_key=transport_session_var.get()``.
# When the transport closes, the bridge's ``cancel_session_tasks`` is
# invoked with that same id to mass-cancel session-bound tasks.
# Mirrors TS ``transportSessionStorage`` (AsyncLocalStorage) and Rust's
# ``TransportManager::set_cancel_handler`` keying scheme.
transport_session_var: ContextVar[str | None] = ContextVar("apcore_mcp_transport_session", default=None)


class _AsyncTaskBridgeProtocol(Protocol):
    """Minimal duck-typed protocol for the bridge object accepted by
    :meth:`TransportManager.set_async_task_bridge` — kept narrow to avoid
    importing :class:`AsyncTaskBridge` (which would create a circular
    dependency between transport and async_task_bridge)."""

    async def cancel_session_tasks(self, session_key: str) -> int: ...


@runtime_checkable
class MetricsExporter(Protocol):
    """Protocol for metrics collectors that can export Prometheus text format."""

    def export_prometheus(self) -> str: ...


@dataclass
class _HTTPSessionOpening:
    principal: str | tuple[str, str] | None
    authority: str | None
    session_id: str | None = None
    closed: bool = False


@dataclass
class _SSEOwnerSessions:
    transport: SseServerTransport
    connections: int = 0


def _current_authority() -> str | None:
    return getattr(auth_identity_var.get(), "authority_key", lambda: None)()


class _ScopedHTTPServer:
    """Check authority binding before routing to an SDK-managed HTTP session."""

    def __init__(self, manager: TransportManager, init_options: InitializationOptions) -> None:
        self._manager = manager
        self._init_options = init_options
        self._owners: dict[str, _HTTPSessionOpening] = {}

    async def handle_request(
        self, sessions: StreamableHTTPSessionManager, scope: Scope, receive: Receive, send: Send
    ) -> None:
        identity = auth_identity_var.get()
        scope = {**scope, _HTTP_TRANSPORT_KEY: self}
        scope.setdefault(_REQUEST_IDENTITY_KEY, identity)
        owner = getattr(identity, "owner_key", lambda: None)()
        authority = _current_authority()
        principal = owner if owner is not None else (identity.type, identity.id) if identity is not None else None
        session_id = Headers(scope=scope).get("mcp-session-id")
        if session_id is not None:
            opening = self._owners.get(session_id)
            if opening is None or opening.principal != principal or opening.authority != authority:
                response = JSONResponse(
                    {"jsonrpc": "2.0", "id": "server-error", "error": {"code": -32600, "message": "Session not found"}},
                    status_code=404,
                )
                await response(scope, receive, send)
                return
            await sessions.handle_request(scope, receive, send)
            return

        if scope.get("method") != "POST":
            await sessions.handle_request(scope, receive, send)
            return

        opening = _HTTPSessionOpening(principal, authority)
        scope[_HTTP_OPENING_KEY] = opening

        async def bind_session(message: Message) -> None:
            if message["type"] == "http.response.start" and message["status"] == 200 and not opening.closed:
                issued = Headers(raw=message.get("headers", [])).get("mcp-session-id")
                if issued is not None:
                    opening.session_id = issued
                    self._owners[issued] = opening
            await send(message)

        await sessions.handle_request(scope, receive, bind_session)

    async def scope_session(self, ctx: ServerRequestContext, call_next: CallNext) -> HandlerResult:
        scope = getattr(ctx.request, "scope", {})
        if scope.get(_HTTP_TRANSPORT_KEY) is not self:
            return await call_next(ctx)
        # Low-level v2 handlers obtain the underlying connection through their
        # session proxy. Register cleanup once, even if the client reinitializes.
        connection = ctx.session._connection
        session_id = connection.session_id
        if session_id is not None and self not in connection.state:
            connection.state[self] = True
            connection.exit_stack.push_async_callback(self._close_session, session_id, scope.get(_HTTP_OPENING_KEY))
        transport_state = transport_session_var.set(session_id)
        protocol_state = _protocol_source_var.set("http")
        try:
            result = await call_next(ctx)
            if ctx.method == "initialize" and isinstance(result, dict):
                # The v2 HTTP manager builds its own default options. Keep the
                # caller's advertised legacy configuration and SDK negotiation.
                options = self._init_options
                result["serverInfo"] = Implementation(
                    name=options.server_name,
                    version=options.server_version,
                    title=options.title,
                    description=options.description,
                    website_url=options.website_url,
                    icons=options.icons,
                ).model_dump(by_alias=True, exclude_none=True)
                result["capabilities"] = options.capabilities.model_dump(by_alias=True, exclude_none=True)
                if options.instructions is not None:
                    result["instructions"] = options.instructions
                else:
                    result.pop("instructions", None)
            return result
        finally:
            _protocol_source_var.reset(protocol_state)
            transport_session_var.reset(transport_state)

    async def _close_session(self, session_id: str, pending: _HTTPSessionOpening | None) -> None:
        opening = self._owners.pop(session_id, pending)
        if opening is not None:
            opening.closed = True
        await self._manager._cancel_session_tasks(session_id)


class TransportManager:
    """Manages MCP server transport lifecycle."""

    def __init__(self, metrics_collector: MetricsExporter | None = None) -> None:
        self._start_time = _time.monotonic()
        self._metrics_collector: MetricsExporter | None = metrics_collector
        self._module_count: int = 0
        # [TM-4] Optional AsyncTaskBridge — wired in by the server bootstrap
        # so that transport-close events can mass-cancel session-bound tasks.
        self._async_task_bridge: _AsyncTaskBridgeProtocol | None = None

    def set_module_count(self, count: int) -> None:
        """Set the number of registered modules for health reporting."""
        self._module_count = count

    def set_async_task_bridge(self, bridge: _AsyncTaskBridgeProtocol) -> None:
        """Wire an AsyncTaskBridge in for session-bound cancellation.

        [TM-4] Once set, every transport ``_scoped_session`` block invokes
        ``bridge.cancel_session_tasks(session_id)`` on exit so any async
        tasks submitted under that session are cooperatively cancelled
        when the client disconnects. Mirrors TypeScript's
        ``setAsyncTaskBridge`` and Rust's ``set_cancel_handler``.

        Per the feature-spec ``Contract`` block, ``None`` is rejected with
        ``TypeError`` to fail loudly at wire-up rather than silently
        dropping disconnect cancellation.
        """
        if bridge is None:  # type: ignore[unreachable]
            raise TypeError("set_async_task_bridge() requires a non-None bridge")
        self._async_task_bridge = bridge

    @contextlib.asynccontextmanager
    async def _scoped_session(self, session_id: str) -> AsyncIterator[None]:
        """Context manager bracketing a transport session.

        [TM-4] On enter: publishes ``session_id`` via
        :data:`transport_session_var` so nested call sites (factory's
        ``handle_call_tool``) can tag async-task submissions with the
        owning session.

        On exit: resets the contextvar and, when an
        :class:`AsyncTaskBridge` has been configured via
        :meth:`set_async_task_bridge`, calls
        ``bridge.cancel_session_tasks(session_id)`` to mass-cancel any
        session-bound tasks. Errors raised by the bridge are logged and
        swallowed — disconnect cleanup must never bubble out and crash
        the transport. Mirrors TS+Rust behaviour.
        """
        token = transport_session_var.set(session_id)
        try:
            yield
        finally:
            transport_session_var.reset(token)
            await self._cancel_session_tasks(session_id)

    async def _cancel_session_tasks(self, session_id: str) -> None:
        bridge = self._async_task_bridge
        if bridge is not None:
            try:
                with anyio.CancelScope(shield=True):
                    await bridge.cancel_session_tasks(session_id)
            except Exception:  # noqa: BLE001 — disconnect must not propagate
                logger.warning(
                    "cancel_session_tasks(%s) failed during transport teardown",
                    session_id,
                    exc_info=True,
                )

    async def _run_scoped(
        self,
        server: Server,
        read_stream: Any,
        write_stream: Any,
        init_options: InitializationOptions,
        session_id: str,
        streamable_http: bool = False,
    ) -> None:
        """Run ``server.run`` bracketed by :meth:`_scoped_session`.

        [TM-4] Single choke point so every transport gets identical
        session-scoping behaviour: the session id is published via
        ``transport_session_var`` for the protocol session's lifetime, and
        ``AsyncTaskBridge.cancel_session_tasks`` fires on teardown.
        """
        async with self._scoped_session(session_id):
            token = _protocol_source_var.set("http" if streamable_http else "session")
            try:
                await server.run(read_stream, write_stream, init_options)
            finally:
                _protocol_source_var.reset(token)

    def _build_health_response(self) -> dict[str, object]:
        """Build health check response."""
        return {
            "status": "ok",
            "uptime_seconds": round(_time.monotonic() - self._start_time, 1),
            "module_count": self._module_count,
        }

    def _build_metrics_response(self) -> Response:
        """Build Prometheus metrics response.

        Returns 200 with Prometheus text if a metrics collector is configured,
        or 404 if no collector is available.
        """
        if self._metrics_collector is None:
            return Response(status_code=404)
        body = self._metrics_collector.export_prometheus()
        return Response(
            content=body,
            media_type="text/plain; version=0.0.4; charset=utf-8",
        )

    @contextlib.asynccontextmanager
    async def build_streamable_http_app(
        self,
        server: Server,
        init_options: InitializationOptions,
        *,
        extra_routes: list[Route | Mount] | None = None,
        middleware: list[tuple[type, dict[str, Any]]] | None = None,
    ) -> AsyncIterator[Starlette]:
        """Build a Starlette ASGI app for Streamable HTTP transport.

        Returns a Starlette app that can be mounted into a larger application.
        Must be used as an async context manager — the MCP protocol session
        runs as a background task for the lifetime of the context.

        Example::

            async with transport_manager.build_streamable_http_app(
                server, init_options
            ) as mcp_app:
                # Mount mcp_app into a parent Starlette app, then run uvicorn.
                combined = Starlette(routes=[
                    Mount("/mcp", app=mcp_app),
                    Mount("/a2a", app=a2a_app),
                ])
                await uvicorn.Server(
                    uvicorn.Config(combined, host="0.0.0.0", port=8000)
                ).serve()
        """
        scoped_server = _ScopedHTTPServer(self, init_options)
        sessions = StreamableHTTPSessionManager(server)

        async def _health(request: Any) -> JSONResponse:
            return JSONResponse(self._build_health_response())

        async def _metrics(request: Any) -> Response:
            return self._build_metrics_response()

        routes: list[Route | Mount] = [
            Route("/health", endpoint=_health, methods=["GET"]),
            Route("/metrics", endpoint=_metrics, methods=["GET"]),
        ]
        if extra_routes:
            routes.extend(extra_routes)
        routes.append(Mount("/mcp", app=partial(scoped_server.handle_request, sessions)))

        app: Any = Starlette(routes=routes)
        if middleware:
            for mw_cls, mw_kwargs in middleware:
                app = mw_cls(app, **mw_kwargs)

        scope_session = scoped_server.scope_session
        server.middleware.append(scope_session)
        try:
            async with sessions.run():
                yield app
        finally:
            server.middleware.remove(scope_session)

    async def run_stdio(
        self,
        server: Server,
        init_options: InitializationOptions,
    ) -> None:
        """Start MCP server with stdio transport. Blocks until connection closes."""
        with stdio_output(transport=True) as protocol_stdout:
            logger.info("Starting stdio transport")
            # [TM-4] stdio has no wire-level session id; synthesize one so async
            # tasks submitted over this connection are still tracked and cancelled
            # when the stdio stream closes.
            session_id = uuid.uuid4().hex
            async with stdio_server(stdout=anyio.wrap_file(protocol_stdout)) as (read_stream, write_stream):
                await self._run_scoped(server, read_stream, write_stream, init_options, session_id)

    async def run_streamable_http(
        self,
        server: Server,
        init_options: InitializationOptions,
        host: str = "127.0.0.1",
        port: int = 8000,
        extra_routes: list[Route | Mount] | None = None,
        middleware: list[tuple[type, dict[str, Any]]] | None = None,
    ) -> None:
        """Start MCP server with Streamable HTTP transport."""
        self._validate_host_port(host, port)
        logger.info("Starting streamable-http transport on %s:%d", host, port)

        async with self.build_streamable_http_app(
            server, init_options, extra_routes=extra_routes, middleware=middleware
        ) as app:
            config = uvicorn.Config(app, host=host, port=port, log_level="info")
            await uvicorn.Server(config).serve()

    async def run_sse(
        self,
        server: Server,
        init_options: InitializationOptions,
        host: str = "127.0.0.1",
        port: int = 8000,
        extra_routes: list[Route | Mount] | None = None,
        middleware: list[tuple[type, dict[str, Any]]] | None = None,
    ) -> None:
        """Start MCP server with SSE transport (deprecated)."""
        self._validate_host_port(host, port)
        logger.info("Starting sse transport on %s:%d", host, port)
        logger.warning("SSE transport is deprecated. Use Streamable HTTP instead.")

        sse_transport = SseServerTransport("/messages/")
        scoped_sessions: dict[str, _SSEOwnerSessions] = {}

        async def handle_sse(request: Any) -> Response:
            owner = _current_authority()
            transport = sse_transport
            bucket = None
            if owner is not None:
                bucket = scoped_sessions.get(owner)
                if bucket is None:
                    bucket = _SSEOwnerSessions(SseServerTransport("/messages/"))
                    scoped_sessions[owner] = bucket
                transport = bucket.transport
                bucket.connections += 1

            scoped_request = _scoped_sse_request.set(bucket is not None)
            try:
                session_id = uuid.uuid4().hex
                async with transport.connect_sse(request.scope, request.receive, request._send) as (
                    read_stream,
                    write_stream,
                ):
                    await self._run_scoped(server, read_stream, write_stream, init_options, session_id)
            finally:
                _scoped_sse_request.reset(scoped_request)
                if bucket is not None and owner is not None:
                    bucket.connections -= 1
                    if bucket.connections == 0:
                        scoped_sessions.pop(owner, None)
            return Response()

        async def handle_messages(scope: Scope, receive: Receive, send: Send) -> None:
            owner = _current_authority()
            if owner is None:
                await sse_transport.handle_post_message(scope, receive, send)
                return
            bucket = scoped_sessions.get(owner)
            if bucket is None:
                await Response("Could not find session", status_code=404)(scope, receive, send)
                return
            await bucket.transport.handle_post_message(scope, receive, send)

        async def _health(request: Any) -> JSONResponse:
            return JSONResponse(self._build_health_response())

        async def _metrics(request: Any) -> Response:
            return self._build_metrics_response()

        routes: list[Route | Mount] = [
            Route("/health", endpoint=_health, methods=["GET"]),
            Route("/metrics", endpoint=_metrics, methods=["GET"]),
        ]
        if extra_routes:
            routes.extend(extra_routes)
        routes.extend(
            [
                Route("/sse", endpoint=handle_sse, methods=["GET"]),
                Mount("/messages/", app=handle_messages),
            ]
        )

        app: Any = Starlette(routes=routes)
        if middleware:
            for mw_cls, mw_kwargs in middleware:
                app = mw_cls(app, **mw_kwargs)

        config = uvicorn.Config(app, host=host, port=port, log_level="info")
        uv_server = uvicorn.Server(config)
        await uv_server.serve()

    def _validate_host_port(self, host: str, port: int) -> None:
        """Validate host and port parameters."""
        if not host:
            raise ValueError("Host must not be empty")
        if not isinstance(port, int) or port < 1 or port > 65535:
            raise ValueError(f"Port must be between 1 and 65535, got {port}")
