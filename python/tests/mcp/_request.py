"""Invoke a registered MCP v2 handler without starting a transport."""

from dataclasses import replace
from types import SimpleNamespace

from mcp.server.context import ServerRequestContext

from apcore_kit.mcp.server._request_context import request_context


def request_handler(server, request_type):
    method = request_type.model_fields["method"].default
    entry = server.get_request_handler(method)
    assert entry is not None, method

    async def handle(request=None):
        existing = request_context.get()
        ctx = replace(existing, method=method) if existing is not None else ServerRequestContext(
            session=None, lifespan_context={}, protocol_version="2025-03-26", method=method,
        )
        params = request.params if request and request.params is not None else entry.params_type()
        token = request_context.set(ctx)
        try:
            return SimpleNamespace(root=await entry.handler(ctx, params))
        finally:
            request_context.reset(token)

    return handle
