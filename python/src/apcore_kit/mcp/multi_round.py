"""Opt-in input collection before a single governed APCore operation."""

from __future__ import annotations

import json
import math
import secrets
import threading
import time
from collections.abc import Awaitable, Callable, Mapping
from copy import deepcopy
from dataclasses import dataclass, field
from hashlib import sha256
from types import MappingProxyType
from typing import Any

from apcore import Identity
from mcp import types
from mcp.server.context import ServerRequestContext
from mcp.server.validation import validate_sampling_tools, validate_tool_use_result_messages, wants_sampling_tools
from mcp.shared.exceptions import MCPError
from mcp.shared.message import ServerMessageMetadata

from apcore_kit.mcp._schema_validators import validator_for


@dataclass(frozen=True)
class MultiRoundRequest:
    method: str
    name: str
    arguments: dict[str, Any] | None
    identity: Identity | None
    round: int
    state: Any
    input_responses: types.InputResponses


@dataclass(frozen=True)
class MultiRoundInput:
    input_requests: types.InputRequests = field(default_factory=dict)
    state: Any = None


@dataclass(frozen=True)
class MultiRoundComplete:
    """Allow ordinary execution, optionally replacing tool arguments."""

    arguments: dict[str, Any] | None = None


MultiRoundHandler = Callable[[MultiRoundRequest], Awaitable[MultiRoundInput | MultiRoundComplete]]


@dataclass(frozen=True)
class _Pending:
    binding: bytes
    server: object
    expires_at: float
    round: int
    state: Any
    response_types: dict[str, tuple[type, ...]]
    input_requests: types.InputRequests


def _invalid() -> MCPError:
    return MCPError(code=types.INVALID_PARAMS, message="Invalid or unavailable input continuation")


def _response_types(request: types.InputRequest, ctx: ServerRequestContext) -> tuple[type, ...]:
    capabilities = ctx.session.client_capabilities
    if capabilities is not None:
        if isinstance(request, types.ElicitRequest) and capabilities.elicitation is not None:
            elicitation = capabilities.elicitation
            if isinstance(request.params, types.ElicitRequestURLParams):
                if elicitation.url is not None:
                    return (types.ElicitResult,)
            elif elicitation.form is not None or elicitation.url is None:
                return (types.ElicitResult,)
        if isinstance(request, types.CreateMessageRequest) and capabilities.sampling is not None:
            validate_sampling_tools(capabilities, request.params.tools, request.params.tool_choice)
            validate_tool_use_result_messages(request.params.messages)
            return (types.CreateMessageResult, types.CreateMessageResultWithTools)
        if isinstance(request, types.ListRootsRequest) and capabilities.roots is not None:
            return (types.ListRootsResult,)
    raise MCPError(code=types.INVALID_PARAMS, message="Client does not support a required input request")


def _valid_answer(request: types.InputRequest, response: types.InputResponse) -> bool:
    if isinstance(request, types.ElicitRequest) and isinstance(request.params, types.ElicitRequestFormParams):
        if isinstance(response, types.ElicitResult) and response.action == "accept":
            return bool(validator_for(request.params.requested_schema, "form").is_valid(response.content or {}))
    return True


async def _legacy_responses(
    ctx: ServerRequestContext, requests: types.InputRequests, expected: dict[str, tuple[type, ...]], deadline: float,
) -> types.InputResponses:
    responses: types.InputResponses = {}
    for key, request in requests.items():
        if not ctx.session.can_send_request:
            raise MCPError(code=types.INVALID_PARAMS, message="This connection cannot collect multi-round input")
        response_type = expected[key][0]
        if isinstance(request, types.CreateMessageRequest):
            if wants_sampling_tools(request.params.tools, request.params.tool_choice):
                response_type = types.CreateMessageResultWithTools
        timeout = deadline - time.monotonic()
        if timeout <= 0:
            raise _invalid()
        answer = await ctx.session.send_request(
            request, response_type, request_read_timeout_seconds=timeout,
            metadata=ServerMessageMetadata(related_request_id=ctx.request_id),
        )
        if not _valid_answer(request, answer):
            raise _invalid()
        responses[key] = answer
    return responses


class MultiRound:
    """Bounded in-process store and input handlers for published tools and resources.

    A handler is a preflight step. Only ``MultiRoundComplete`` proceeds through
    normal dispatch, including Core validation, ACL, and approval. Reuse the
    same instance for all requests handled by an application.
    """

    def __init__(
        self,
        *,
        tools: Mapping[str, MultiRoundHandler] | None = None,
        resources: Mapping[str, MultiRoundHandler] | None = None,
        ttl_seconds: float = 300,
        max_rounds: int = 10,
        max_pending: int = 1024,
    ) -> None:
        if not math.isfinite(ttl_seconds) or ttl_seconds <= 0 or max_rounds < 1 or max_pending < 1:
            raise ValueError("Multi-round limits must be positive and finite")
        self.tools = MappingProxyType(dict(tools or {}))
        self.resources = MappingProxyType(dict(resources or {}))
        self._ttl = ttl_seconds
        self._max_rounds = max_rounds
        self._max_pending = max_pending
        self._pending: dict[str, _Pending] = {}
        self._lock = threading.Lock()

    async def _step(
        self,
        ctx: ServerRequestContext,
        params: types.InputResponseRequestParams,
        *,
        name: str,
        server: object,
        arguments: dict[str, Any] | None,
        identity: Identity | None,
        visible: bool,
        target: tuple[str, str | None] | None = None,
    ) -> types.InputRequiredResult | MultiRoundComplete | None:
        continuation = params.request_state is not None or params.input_responses is not None
        modern = ctx.protocol_version >= "2026-07-28"
        handlers = self.tools if ctx.method == "tools/call" else self.resources
        handler = handlers.get(name) if visible else None
        if handler is None:
            if modern and continuation:
                raise _invalid()
            return None

        # Ignore transport/progress metadata. Bind the application metadata
        # that selects an APCore version or supplies an approval credential.
        meta = ctx.meta or {}
        principal = None if identity is None else (
            identity.issuer, identity.type, identity.id, sorted(set(identity.roles)),
            identity.authority_key(), identity.attrs,
        )
        try:
            encoded = json.dumps(
                [ctx.method, name, target, arguments, principal, meta.get("apcore"), meta.get("approvalId")],
                sort_keys=True, separators=(",", ":"), allow_nan=False,
            ).encode()
        except (TypeError, ValueError):
            raise _invalid() from None
        binding = sha256(encoded).digest()
        responses = params.input_responses or {}
        now = time.monotonic()
        step, state, expires_at = 0, None, now + self._ttl
        if continuation:
            token = params.request_state
            if not modern or token is None or len(token) != 43:
                raise _invalid()
            with self._lock:
                pending = self._pending.get(token)
                if pending is None or pending.expires_at <= now or pending.binding != binding or pending.server is not server:
                    raise _invalid()
                responses = {key: value for key, value in responses.items() if key in pending.response_types}
                if any(
                    not isinstance(response, pending.response_types[key])
                    or not _valid_answer(pending.input_requests[key], response)
                    for key, response in responses.items()
                ):
                    raise _invalid()
                del self._pending[token]
            step, state, expires_at = pending.round, pending.state, pending.expires_at

        while True:
            result = await handler(MultiRoundRequest(ctx.method, name, deepcopy(arguments), identity, step, state, responses))
            if isinstance(result, MultiRoundComplete):
                if result.arguments is not None and (arguments is None or not isinstance(result.arguments, dict)):
                    raise MCPError(code=types.INTERNAL_ERROR, message="Invalid continuation completion")
                return result
            if not isinstance(result, MultiRoundInput):
                raise MCPError(code=types.INTERNAL_ERROR, message="Invalid continuation result")
            now = time.monotonic()
            if step >= self._max_rounds or expires_at <= now:
                raise _invalid()
            expected = {key: _response_types(request, ctx) for key, request in result.input_requests.items()}
            step += 1
            state = result.state
            if not modern:
                responses = await _legacy_responses(ctx, result.input_requests, expected, expires_at)
                continue

            token = secrets.token_urlsafe(32)
            with self._lock:
                expired = [key for key, pending in self._pending.items() if pending.expires_at <= now]
                for key in expired:
                    del self._pending[key]
                if len(self._pending) >= self._max_pending:
                    raise MCPError(code=types.INTERNAL_ERROR, message="Input continuation capacity is exhausted")
                self._pending[token] = _Pending(binding, server, expires_at, step, state, expected, deepcopy(result.input_requests))
            return types.InputRequiredResult(input_requests=result.input_requests or None, request_state=token)
