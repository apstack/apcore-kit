"""Carry the MCP v2 handler context through adapter-owned calls."""

from contextvars import ContextVar

from mcp.server.context import CallNext, HandlerResult, ServerRequestContext

request_context: ContextVar[ServerRequestContext | None] = ContextVar("apcore_mcp_request_context", default=None)


async def bind_request_context(ctx: ServerRequestContext, call_next: CallNext) -> HandlerResult:
    token = request_context.set(ctx)
    try:
        return await call_next(ctx)
    finally:
        request_context.reset(token)
