"""ExecutionRouter: route MCP tool calls -> apcore Executor pipeline."""

from __future__ import annotations

import inspect
import json
import logging
import threading
import uuid
from collections import OrderedDict
from collections.abc import Callable, Coroutine
from contextlib import aclosing
from copy import deepcopy
from typing import Any

from apcore import APCore, CancelToken, Context, Executor, Identity, ModuleError, StreamingModule
from apcore.errors import ApprovalPendingError
from apcore.registry.types import ModuleDescriptor
from apcore.registry.version import matches_version_hint
from apcore.trace_context import TraceContext, TraceParent
from mcp.server.session import ServerSession

from apcore_kit._internal.exact_numbers import require_exact_runtime
from apcore_kit.mcp.adapters.approval import _capture_pending_error
from apcore_kit.mcp.adapters.errors import ErrorMapper
from apcore_kit.mcp.helpers import MCP_ELICIT_KEY, MCP_PROGRESS_KEY, _bind_core_elicitation, _bind_core_progress
from apcore_kit.mcp.server._audit import project_audit_metadata, request_idempotency_key

logger = logging.getLogger(__name__)

_DEEP_MERGE_MAX_DEPTH = 32
# [B-002] Maximum number of cancel-token entries (active + tombstones)
# kept in the per-router map. When exceeded, oldest entries are evicted
# in FIFO order. Tombstones for unknown call_ids accumulate here, so
# without an eviction cap a long-running server would leak memory.
_CANCEL_TOKENS_MAX = 4096
_POLICY_SKIPS = {"not_configured", "no_match", "strategy_skipped"}


def _request_version_hint(extra: dict[str, Any] | None) -> str | None:
    if extra is None:
        return None
    if extra.get("version_hint") is not None:
        return extra["version_hint"]
    meta = extra.get("_meta")
    apcore_meta = meta.get("apcore") if isinstance(meta, dict) else None
    version = apcore_meta.get("version") if isinstance(apcore_meta, dict) else None
    return version if isinstance(version, str) else None


def _descriptor_version_hint(descriptor: Any) -> str | None:
    metadata = getattr(descriptor, "metadata", None)
    hint = metadata.get("version_hint") if isinstance(metadata, dict) else None
    return hint if isinstance(hint, str) else None


def _matches_registered_version(registry: Any, module_id: str, requested: str, reported: str) -> bool:
    # Older Core releases resolved the instance but could report another
    # registration's version and annotations in the descriptor.
    return matches_version_hint(reported, requested) and (
        registry.get(module_id, reported) is registry.get(module_id, requested)
    )


def _deep_merge(base: dict[str, Any], overlay: dict[str, Any], depth: int = 0) -> dict[str, Any]:
    """Recursively merge *overlay* into *base*, capped at ``_DEEP_MERGE_MAX_DEPTH``.

    When both sides have a dict for the same key the merge recurses.
    All other types are overwritten by *overlay*.
    """
    if depth >= _DEEP_MERGE_MAX_DEPTH:
        return {**base, **overlay}
    merged = dict(base)
    for key, value in overlay.items():
        if key in merged and isinstance(merged[key], dict) and isinstance(value, dict):
            merged[key] = _deep_merge(merged[key], value, depth + 1)
        else:
            merged[key] = value
    return merged


class ExecutionRouter:
    """Routes MCP tool calls through the apcore Executor pipeline.

    The router sits between the MCP server's call_tool handler and the
    apcore Executor.  It delegates to ``executor.call_async()`` and
    converts the result (or any exception) into a
    ``(content, is_error, trace_id)`` tuple that the MCP factory can
    pass directly to ``CallToolResult``.

    Completion-capable executors supply the canonical stream result for
    streaming modules even without a progress token. Progress callbacks
    receive redacted chunks. Older Core executors use one ordinary call.
    Custom duck-typed executors may still provide a legacy chunk stream.

    Args:
        executor: An apcore Executor instance (duck-typed -- must expose
            an async ``call_async(module_id, inputs)`` method and
            optionally an async ``stream(module_id, inputs)`` generator).
        validate_inputs: Validate tool inputs against schemas before execution.
        output_formatter: Optional callable ``(dict) -> str`` that formats
            execution results into text for LLM consumption.  When None,
            results are serialised with ``json.dumps(result, default=str)``.
        output_format: Optional built-in format name ("json", "csv", "jsonl").
            Takes precedence over output_formatter if both are set.
    """

    def __init__(
        self,
        executor: Any,
        *,
        validate_inputs: bool = False,
        output_formatter: Callable[[dict[str, Any]], str] | None = None,
        output_format: str | None = None,
        redact_output: bool = True,
        output_schema_map: dict[str, dict] | None = None,
        trace: bool = False,
        async_bridge: Any | None = None,
        descriptor_lookup: Callable[[str], Any] | None = None,
    ) -> None:
        from apcore_kit._internal.surface_executor import BoundEntryExecutor

        self._executor = executor
        self._core_backend = isinstance(executor, (Executor, APCore, BoundEntryExecutor))
        self._trace_executor = executor.executor if isinstance(executor, APCore) else executor
        self._error_mapper = ErrorMapper()
        self._validate_inputs = validate_inputs
        self._versioned_preflight = (
            self._core_backend
            and validate_inputs
            and "version_hint" in inspect.signature(executor.validate).parameters
        )
        self._output_formatter = output_formatter
        self._output_format = output_format
        self._redact_output = redact_output
        self._output_schema_map = output_schema_map or {}
        self._trace = trace

        # Resolve built-in formatter if output_format is specified
        if output_format and output_format != "json":
            self._output_formatter = self._resolve_builtin_formatter(output_format)

        # F-043 AsyncTaskBridge integration. The canonical production path
        # also dispatches at the factory's `register_handlers` callsite
        # (server/factory.py), but the router holds the bridge too as
        # defense-in-depth for direct callers. When both layers are wired,
        # the factory's dispatch fires first and the router never sees
        # async-hinted modules. [A-D-001]
        self._async_bridge = async_bridge
        self._descriptor_lookup = descriptor_lookup

        # [B-002] Per-server `call_id -> CancelToken` map. Populated on
        # tool-call entry by handle_call(); consulted by cancel(call_id).
        # MCP request cancellation also signals the token passed by the
        # server factory; direct router clients can use cancel(call_id).
        #
        # OrderedDict gives us FIFO-evicted bounded growth: when the map
        # exceeds _CANCEL_TOKENS_MAX entries (active + tombstones), the
        # oldest entries are popped. Active tokens (currently in
        # handle_call) are typically released within seconds, so eviction
        # in practice only impacts tombstones — which have no semantic
        # cost beyond the race-window protection.
        self._cancel_tokens: OrderedDict[str, CancelToken] = OrderedDict()
        self._cancel_lock = threading.Lock()

        # Cache whether executor methods accept a context parameter,
        # so we avoid a broad TypeError catch on every call.
        self._call_async_accepts_context = self._check_accepts_context(executor.call_async)
        self._stream_accepts_context = self._check_accepts_context(getattr(executor, "stream", None))
        self._open_completed_stream = (
            getattr(executor, "stream_with_completion", None)
            if inspect.getattr_static(executor, "stream_with_completion", None) is not None
            else None
        )

    def _resolve_builtin_formatter(self, format_name: str) -> Callable[[Any], str]:
        """Resolve a built-in formatter name to a callable.

        Supports "csv" and "jsonl" via apcore-toolkit.
        """

        def _builtin_formatter(result: Any) -> str:
            # Tabular formatters expect an iterable of mappings.
            # If result is a single dict, wrap it in a list.
            rows = result if isinstance(result, list) else [result]
            if not all(isinstance(r, dict) for r in rows):
                logger.warning(
                    "output_format=%s requested but result is not tabular; falling back to JSON", format_name
                )
                return json.dumps(result, default=str)

            try:
                from apcore_kit.toolkit import format_csv, format_jsonl

                if format_name == "csv":
                    return format_csv(rows)
                if format_name == "jsonl":
                    return format_jsonl(rows)
            except ImportError:
                logger.warning("apcore-toolkit not installed; cannot use output_format=%s", format_name)
                return json.dumps(result, default=str)
            except Exception:
                logger.warning("Built-in formatter %s failed", format_name, exc_info=True)
                return json.dumps(result, default=str)

            return json.dumps(result, default=str)

        return _builtin_formatter

    def _maybe_redact(self, tool_name: str, result: Any, output_schema: dict[str, Any] | None = None) -> Any:
        """Apply output redaction if enabled and an output_schema exists for the tool.

        Uses ``apcore.redact_sensitive()`` to strip sensitive fields.
        Explicit version projections propagate redaction errors as tool errors.
        """
        if not self._redact_output:
            return result
        selected_version = output_schema is not None
        if not selected_version:
            output_schema = self._output_schema_map.get(tool_name)
        if output_schema is None:
            return result
        try:
            from apcore import redact_sensitive

            return redact_sensitive(result, output_schema)
        except Exception:
            if selected_version:
                raise ModuleError("MODULE_EXECUTE_ERROR", "Output redaction failed") from None
            logger.warning("redact_sensitive failed for %s, returning unredacted output", tool_name, exc_info=True)
            return result

    @property
    def supports_capability_discovery(self) -> bool:
        return self._core_backend and callable(getattr(self._executor, "get_callable_descriptor", None))

    def callable_descriptor(
        self, module_id: str, identity: Identity | None, *, tool_default: bool = False, version_hint: str | None = None
    ) -> ModuleDescriptor | None:
        """Project from the same caller frame and Executor as tool invocation."""
        context = Context.create(identity=identity)
        if version_hint is not None:
            return self._executor.get_callable_descriptor(module_id, context, version_hint=version_hint)
        descriptor = self._executor.get_callable_descriptor(module_id, context)
        if descriptor is None or not tool_default:
            return descriptor
        version_hint = _descriptor_version_hint(descriptor)
        if version_hint is None:
            return descriptor
        return self._executor.get_callable_descriptor(module_id, context, version_hint=version_hint)

    def _select_wire_version(
        self, tool_name: str, extra: dict[str, Any]
    ) -> tuple[ModuleDescriptor, ModuleDescriptor | None, bool] | None:
        """Resolve a hinted Core registration before comparing it with the advertised tool."""
        if not self._core_backend:
            return None
        registry = self._executor.registry
        default = registry.get_definition(tool_name)
        version_hint = _request_version_hint(extra)
        if version_hint is None:
            version_hint = _descriptor_version_hint(default)
        if version_hint is None:
            return None
        selected = registry.get_definition(tool_name, version_hint)
        if selected is None:
            raise ModuleError("MODULE_NOT_FOUND", f"Module '{tool_name}' not found for the requested version")
        return selected, default, _matches_registered_version(registry, tool_name, version_hint, selected.version)

    def _output_projection(
        self, tool_name: str, version_hint: str | None
    ) -> tuple[str | None, dict[str, Any] | None, Callable[[], None] | None]:
        if not self._core_backend:
            return version_hint, None, None
        registry = self._executor.registry
        selected = registry._resolve_registration(tool_name, version_hint)
        if selected is None and version_hint is not None:
            raise ModuleError("MODULE_NOT_FOUND", f"Module '{tool_name}' not found")
        definition = registry._describe_registration(tool_name, selected, warn_deprecation=False) if selected else None
        if definition is not None and version_hint is not None and _matches_registered_version(
            registry, tool_name, version_hint, definition.version,
        ):
            version_hint = definition.version

        def check_registration() -> None:
            current = registry._resolve_registration(tool_name, version_hint)
            if (
                selected is None
                or current is None
                or current.module is not selected.module
                or current.metadata is not selected.metadata
            ):
                raise ModuleError("MODULE_EXECUTE_ERROR", "Tool registration changed during invocation")

        schema = deepcopy(definition.output_schema) if definition is not None else {}
        return version_hint, schema or {}, check_registration

    def _format_result(self, result: Any) -> str:
        """Format an execution result into text for LLM consumption.

        Uses the configured output_formatter if set, otherwise falls back
        to ``json.dumps(result, default=str)``.

        The formatter is applied to dict or list results when a formatter
        is configured.
        """
        if self._output_formatter is not None and isinstance(result, dict | list):
            try:
                return self._output_formatter(result)
            except Exception:
                logger.debug("output_formatter failed, falling back to json.dumps", exc_info=True)
        return json.dumps(result, default=str)

    @staticmethod
    def _check_accepts_context(method: Any) -> bool:
        """Return True if *method* accepts at least 3 positional parameters
        (excluding ``self``), i.e. (tool_name, arguments, context)."""
        if method is None:
            return False
        try:
            sig = inspect.signature(method)
            return len(sig.parameters) >= 3
        except (ValueError, TypeError):
            return True  # assume yes if we cannot inspect

    def validate_tool(self, tool_name: str, arguments: dict[str, Any]) -> dict[str, Any]:
        """Run preflight validation on a tool call without executing it.

        Calls ``executor.validate()`` and converts the ``PreflightResult``
        into a plain dict.

        Returns:
            A dict with ``valid``, ``checks``, and ``requires_approval`` keys.
        """
        # [A-D-ER-3] An executor without validate() has nothing to object to, so
        # the tool is reported callable — not invalid. Without this check the
        # AttributeError landed in the generic handler below and preflight
        # callers saw the same tool as un-callable on Python while TypeScript
        # (router.ts:783) and Rust (router.rs:833) reported it valid. handle_call
        # already treats the missing method as skip-and-continue (see the
        # `except AttributeError` in _dispatch), so this also settles an
        # inconsistency inside Python.
        try:
            lookup = getattr(getattr(self._executor, "registry", None), "get_definition", None)
            if callable(lookup):
                require_exact_runtime(lookup(tool_name), self._executor)
            validate = getattr(self._executor, "validate", None)
            if not callable(validate):
                return {"valid": True, "checks": [], "requires_approval": False}
            result = validate(tool_name, arguments)
            return {
                "valid": result.valid,
                "checks": [
                    {
                        "check": c.check,
                        "passed": c.passed,
                        "error": c.error,
                        "warnings": list(c.warnings),
                    }
                    for c in result.checks
                ],
                "requires_approval": result.requires_approval,
            }
        except Exception as e:
            error_info = self._error_mapper.to_mcp_error(e)
            return {
                "valid": False,
                "checks": [
                    {
                        "check": "unexpected",
                        "passed": False,
                        "error": {
                            "errorType": error_info.get("errorType", "UNEXPECTED_ERROR"),
                            "message": error_info["message"],
                        },
                        "warnings": [],
                    }
                ],
                "requires_approval": False,
            }

    async def handle_call(
        self,
        tool_name: str,
        arguments: dict[str, Any],
        extra: dict[str, Any] | None = None,
    ) -> tuple[list[dict[str, Any]], bool, str | None]:
        """Execute a tool call through the Executor pipeline.

        Args:
            tool_name: The MCP tool name (already denormalized to apcore
                module ID by the caller, or passed through as-is).
            arguments: The tool call arguments dict.
            extra: Optional dict with ``progress_token``,
                ``send_notification``, and ``session`` for streaming
                and elicitation support.

        Returns:
            A ``(content, is_error, trace_id)`` tuple where *content* is
            a list of ``TextContent``-compatible dicts, *is_error* signals
            whether the result represents an error, and *trace_id* is the
            execution trace ID (or None).
        """
        logger.debug("Executing tool call: %s", tool_name)

        # Register before dispatching so direct router and wire callers
        # both signal the execution token rather than the result transport.
        #
        # The call_id is sourced from `extras.call_id`,
        # `_meta.progressToken`, or generated. Removed in `finally`.
        call_id: str | None = None
        if extra is not None:
            raw_id = extra.get("call_id")
            if isinstance(raw_id, str | int):
                call_id = str(raw_id)
            else:
                meta = extra.get("_meta")
                if isinstance(meta, dict):
                    pt = meta.get("progressToken")
                    if isinstance(pt, str | int):
                        call_id = str(pt)
        if call_id is None:
            call_id = uuid.uuid4().hex
        transport_token = extra.get("_transport_cancel_token") if extra is not None else None
        cancel_token = transport_token if isinstance(transport_token, CancelToken) else CancelToken()
        with self._cancel_lock:
            # Tombstone case: cancel arrived before the token was
            # registered (race). When `_cancel_tokens[call_id]` is already
            # set with `is_cancelled=True`, propagate that state to the
            # new token so the dispatch sees an already-cancelled call.
            existing = self._cancel_tokens.get(call_id)
            if existing is not None and existing.is_cancelled:
                cancel_token.cancel()
            # OrderedDict semantics: re-insertion keeps original position;
            # explicit move_to_end ensures this entry is LRU-recent.
            self._cancel_tokens[call_id] = cancel_token
            self._cancel_tokens.move_to_end(call_id)
            self._evict_cancel_tokens_locked()

        try:
            return await self._dispatch(tool_name, arguments, extra, cancel_token)
        except Exception as error:
            # [A-D-ER-1] Contract: handle_call never raises — every exception
            # becomes an error tuple. _dispatch guards its individual awaits
            # (bridge.submit, executor.validate, ...) but not TraceContext.extract,
            # Context.create, or the async-bridge meta-tool call, so the outer net
            # is what makes the contract hold. TS wraps the whole
            # _handleCallInner body (router.ts:450/753); Rust returns a Result.
            logger.warning("handle_call failed for %s: %s", tool_name, error, exc_info=True)
            error_info = self._error_mapper.to_mcp_error(error)
            return ([{"type": "text", "text": error_info["message"]}], True, None)
        finally:
            # [B-002] Always release the call_id → CancelToken slot so the
            # map doesn't grow unboundedly and a later same-id call doesn't
            # see a stale token.
            with self._cancel_lock:
                self._cancel_tokens.pop(call_id, None)

    async def _dispatch(
        self,
        tool_name: str,
        arguments: dict[str, Any],
        extra: dict[str, Any] | None,
        cancel_token: CancelToken,
    ) -> tuple[list[dict[str, Any]], bool, str | None]:
        """Inner dispatch: async-bridge → streaming → call_async, with the
        already-registered ``cancel_token`` attached to every Context."""
        # ── F-043 AsyncTaskBridge dispatch (defense-in-depth) ────────────
        # The canonical production path dispatches at the factory's
        # register_handlers callsite, but if the router was constructed
        # directly (by tests or third-party callers) and given a bridge,
        # we honour the same dispatch contract here. [A-D-001]
        if self._async_bridge is not None:
            # Meta-tool path: __apcore_task_submit / _status / _cancel / _list
            if self._async_bridge.is_meta_tool(tool_name):
                return await self._async_bridge.handle_meta_tool(
                    tool_name,
                    arguments,
                    resolve_descriptor=self._descriptor_lookup,
                    router_extra=extra,
                )
            # Async-hinted module path: route via bridge.submit
            if self._descriptor_lookup is not None:
                try:
                    descriptor = self._descriptor_lookup(tool_name)
                except Exception:  # noqa: BLE001  # defensive lookup
                    descriptor = None
                require_exact_runtime(descriptor, self._executor)
                if descriptor is not None and self._async_bridge.is_async_module(descriptor):
                    # [D11-6] Mirror the factory-layer dispatch
                    # (factory.py:register_handlers) so direct-router consumers
                    # (test harnesses, third-party embedders) get the same W3C
                    # trace propagation and session mass-cancel indexing as the
                    # production transport path. Pre-fix this fallback dropped
                    # both, silently breaking trace continuity and per-session
                    # cancellation for these callers.
                    trace_parent: TraceParent | None = None
                    meta_in = None
                    if extra is not None:
                        meta_in = extra.get("_meta")
                        if isinstance(meta_in, dict):
                            raw_tp = meta_in.get("traceparent")
                            if isinstance(raw_tp, str):
                                trace_parent = TraceContext.extract({"traceparent": raw_tp})
                    # A background task outlives the MCP request. Carry its
                    # identity, trace context and idempotency key, but not the
                    # request's cancellation token, which would cancel the task
                    # when the submitting call ends or is cancelled. The task
                    # manager derives its own attempt token for cooperative
                    # manager.cancel().
                    submit_ctx = Context.create(
                        data={},
                        identity=self._resolve_identity(extra),
                        trace_parent=trace_parent,
                        cancel_token=None,
                        idempotency_key=request_idempotency_key(
                            meta_in if isinstance(meta_in, dict) else None
                        ),
                    )
                    # Forward the active transport session id so the bridge
                    # can record this task under that session for mass-cancel
                    # on disconnect. Lazy import to avoid a circular import on
                    # the server/transport boundary.
                    from apcore_kit.mcp.server.transport import transport_session_var

                    session_key = transport_session_var.get()
                    try:
                        envelope = await self._async_bridge.submit(
                            tool_name,
                            arguments,
                            submit_ctx,
                            progress_token=(extra or {}).get("progress_token"),
                            send_notification=(extra or {}).get("send_notification"),
                            session_key=session_key,
                        )
                        return ([{"type": "text", "text": json.dumps(envelope)}], False, None)
                    except Exception as exc:  # noqa: BLE001
                        info = self._error_mapper.to_mcp_error(exc)
                        return ([{"type": "text", "text": info["message"]}], True, None)

        # Extract streaming helpers from extra
        progress_token: str | int | None = None
        send_notification: Callable[[dict[str, Any]], Coroutine[Any, Any, None]] | None = None
        session: Any = None
        if extra is not None:
            progress_token = extra.get("progress_token")
            send_notification = extra.get("send_notification")
            session = extra.get("session")

        # ── Build context with MCP callbacks ─────────────────────────────
        context_data: dict[str, Any] = {}

        # Inject progress callback if progress_token + send_notification available
        if progress_token is not None and send_notification is not None:
            _pt = progress_token
            _sn = send_notification

            async def _progress_callback(
                progress: float,
                total: float | None = None,
                message: str | None = None,
            ) -> None:
                notification: dict[str, Any] = {
                    "method": "notifications/progress",
                    "params": {
                        "progressToken": _pt,
                        "progress": progress,
                        "total": total if total is not None else 0,
                    },
                }
                if message is not None:
                    notification["params"]["message"] = message
                await _sn(notification)

            context_data[MCP_PROGRESS_KEY] = _progress_callback

        # Inject elicitation callback if session available
        if session is not None:
            _session = session
            from apcore_kit.mcp.server._request_context import request_context

            request = request_context.get()
            related = {}
            if request is not None and request.session is session:
                related["related_request_id"] = request.request_id

            async def _elicit_callback(
                message: str,
                requested_schema: dict[str, Any] | None = None,
            ) -> dict[str, Any] | None:
                try:
                    result = await _session.elicit_form(
                        message=message,
                        requested_schema=requested_schema or {},
                        **related,
                    )
                    return {
                        "action": result.action,
                        "content": result.content,
                    }
                except Exception:
                    logger.warning("Elicitation request failed", exc_info=True)
                    return None

            context_data[MCP_ELICIT_KEY] = _elicit_callback

        # [A-D-211] Identity resolution: prefer extras.identity (set by the
        # factory after reading auth_identity_var), fall back to the auth
        # ContextVar so direct router callers (tests, third-party embedders)
        # still see the authenticated identity. Mirrors Rust's two-source
        # cascade (router.rs reads extras + auth_identity_var).
        identity = self._resolve_identity(extra)

        # Inbound W3C Trace Context: parse `_meta.traceparent` (per MCP _meta
        # passthrough) and seed the apcore Context so downstream modules
        # inherit the trace chain. Context.create() in apcore handles
        # strict validation (all-zero/all-f → regen with WARN), so we do not
        # duplicate validation here.
        trace_parent: TraceParent | None = None
        idempotency_key: str | None = None
        if extra is not None:
            meta = extra.get("_meta")
            if isinstance(meta, dict):
                raw_tp = meta.get("traceparent")
                if isinstance(raw_tp, str):
                    trace_parent = TraceContext.extract({"traceparent": raw_tp})
                idempotency_key = request_idempotency_key(meta)

        # Pass the cancel token as a first-class Context.create() parameter
        # (apcore 0.22.0 D-24) so the executor can check it — replaces the
        # former post-hoc ``context.cancel_token = cancel_token`` assignment.
        context = Context.create(
            data=context_data,
            identity=identity,
            trace_parent=trace_parent,
            cancel_token=cancel_token,
            idempotency_key=idempotency_key,
        )

        context = _bind_core_progress(context)
        supports_form = session is not None
        if isinstance(session, ServerSession):
            capabilities = session.client_capabilities
            elicitation = capabilities.elicitation if capabilities is not None else None
            supports_form = session.can_send_request and elicitation is not None and (
                elicitation.form is not None or elicitation.url is None
            )
        if supports_form:
            context = _bind_core_elicitation(context)

        # Explicit SDK hint, then MCP metadata, then descriptor default.
        version_hint = _request_version_hint(extra)
        descriptor = None
        if self._core_backend:
            registry = self._executor.registry
            try:
                descriptor = registry.get_definition(tool_name, version_hint)
            except Exception:  # noqa: BLE001  # let Core handle invalid version hints after auth
                descriptor = None
            if version_hint is None:
                version_hint = _descriptor_version_hint(descriptor)
                if version_hint is not None:
                    try:
                        descriptor = registry.get_definition(tool_name, version_hint)
                    except Exception:  # noqa: BLE001
                        descriptor = None
        else:
            registry = getattr(self._executor, "registry", None)
            get_def = self._descriptor_lookup or getattr(registry, "get_definition", None)
            if callable(get_def):
                try:
                    descriptor = get_def(tool_name)
                except Exception:  # noqa: BLE001  # optional third-party discovery
                    descriptor = None
                if version_hint is None:
                    version_hint = _descriptor_version_hint(descriptor)

        marked = require_exact_runtime(descriptor, self._executor)
        # Marked requests must reach Core authorization before business validation.
        if self._validate_inputs and not marked:
            try:
                preflight_options: dict[str, str | None] = {}
                if extra is not None and extra.get("_mcp_wire_version") is True:
                    if self._versioned_preflight:
                        preflight_options["version_hint"] = version_hint
                    else:
                        registry = self._executor.registry
                        if registry.get(tool_name, version_hint) is not registry.get(tool_name):
                            return (
                                [{
                                    "type": "text",
                                    "text": "This Core version cannot preflight a non-default module version",
                                }],
                                True,
                                None,
                            )
                validation = self._executor.validate(tool_name, arguments, context, **preflight_options)
                if not validation.valid:
                    parts: list[str] = []
                    for e in validation.errors:
                        if "errors" in e:
                            for sub in e["errors"]:
                                parts.append(f"{sub.get('field', '?')}: {sub.get('message', 'invalid')}")
                        elif "field" in e:
                            parts.append(f"{e['field']}: {e.get('message', 'invalid')}")
                        else:
                            parts.append(e.get("message", e.get("code", "invalid")))
                    detail = "; ".join(parts)
                    return (
                        [{"type": "text", "text": f"Validation failed: {detail}"}],
                        True,
                        None,
                    )
            except AttributeError:
                pass  # executor lacks validate() — skip
            except Exception as error:
                logger.warning("validate_inputs crashed for %s: %s", tool_name, error, exc_info=True)
                error_info = self._error_mapper.to_mcp_error(error)
                return ([{"type": "text", "text": error_info["message"]}], True, None)

        # The factory supplies this only after MCP input validation. Keep
        # preflight and routing on business arguments; Core separates the
        # credential at pipeline entry before governance or module execution.
        approval_token = extra.get("_mcp_approval_token") if extra is not None else None
        if approval_token is not None:
            arguments = {**arguments, "_approval_token": approval_token}

        if self._core_backend and extra is not None:
            capture_diagnostic = getattr(context, "with_audit_diagnostic_capture", None)
            if callable(capture_diagnostic):
                context = capture_diagnostic()

        has_progress = progress_token is not None and send_notification is not None
        if callable(self._open_completed_stream):
            if self._core_backend:
                # A progress token lets any module report progress. Only native
                # streams should use Core's pre-after completion snapshot.
                try:
                    use_stream = isinstance(self._executor.registry.get(tool_name, version_hint), StreamingModule)
                except ModuleError:
                    # Leave unknown or incompatible versions to the pipeline's normal error path.
                    use_stream = False
            else:
                declared_streaming = getattr(getattr(descriptor, "annotations", None), "streaming", False) is True
                use_stream = has_progress or declared_streaming

            if use_stream:
                return await self._handle_completed_stream(
                    tool_name, arguments, progress_token, send_notification, context, version_hint, wire_response=extra
                )

        # Raw chunk executors predate the completion API. Keep the public
        # embedding behavior for them, but don't merge an older Core's output
        # locally or retry an already-started call.
        if not self._core_backend and hasattr(self._executor, "stream") and has_progress:
            return await self._handle_stream(
                tool_name,
                arguments,
                progress_token,  # type: ignore[arg-type]
                send_notification,  # type: ignore[arg-type]
                context=context,
                version_hint=version_hint,
            )

        # Non-streaming path
        return await self._handle_call_async(
            tool_name, arguments, context=context, version_hint=version_hint, wire_response=extra,
        )

    def _resolve_identity(self, extra: dict[str, Any] | None) -> Any:
        """[A-D-211] Resolve identity with extras-then-ContextVar fallback.

        Mirrors Rust's two-source cascade in router.rs: prefer the
        identity passed via ``extra['identity']`` (set by the factory after
        reading ``auth_identity_var`` for the canonical production path),
        but fall back to the auth ContextVar so direct router callers
        (tests, third-party embedders) still see the authenticated identity
        from upstream ASGI middleware.
        """
        if extra is not None:
            ident = extra.get("identity")
            if ident is not None:
                return ident
        try:
            from apcore_kit.mcp.auth.middleware import auth_identity_var

            return auth_identity_var.get(None)
        except Exception:  # noqa: BLE001 — defensive: auth module always present in apcore-mcp
            return None

    def _evict_cancel_tokens_locked(self) -> None:
        """Evict oldest entries when the cancel-tokens map exceeds the cap.

        Caller must hold ``_cancel_lock``. Uses OrderedDict's FIFO
        ordering — entries are popped from the front (least-recently-
        inserted) until the size is back within bounds. [B-002]
        """
        while len(self._cancel_tokens) > _CANCEL_TOKENS_MAX:
            self._cancel_tokens.popitem(last=False)

    def cancel(self, call_id: str, reason: str | None = None) -> bool:
        """Cancel an in-flight tool call cooperatively. [B-002]

        Looks up the CancelToken registered for *call_id* in handle_call
        and calls ``token.cancel()``. Subsequent calls to
        ``token.check()`` (or ``ctx.cancel_token.check()`` from inside
        the executing module) will raise ``ExecutionCancelledError``,
        which the router's error mapper converts to MCP error code
        ``EXECUTION_CANCELLED``.

        When *call_id* is unknown (cancel arrived before submit, or
        after the call already completed), the router records a
        tombstone so a subsequent submit with the same id sees an
        already-cancelled token. After-complete cancels are a no-op.

        Returns True when a token was found and cancelled; False when
        the call_id was unknown (tombstone recorded).

        Wire requests use the MCP SDK's request-scoped cancellation.
        """
        with self._cancel_lock:
            existing = self._cancel_tokens.get(call_id)
            if existing is not None:
                existing.cancel()
                logger.debug(
                    "router.cancel: cancelled in-flight call_id=%s reason=%s",
                    call_id,
                    reason,
                )
                return True
            # Tombstone: store an already-cancelled token so a same-id
            # submit immediately sees cancellation. Bounded by
            # _CANCEL_TOKENS_MAX with FIFO eviction (oldest first) to
            # prevent leaks when callers spam unknown call_ids.
            tombstone = CancelToken()
            tombstone.cancel()
            self._cancel_tokens[call_id] = tombstone
            self._cancel_tokens.move_to_end(call_id)
            self._evict_cancel_tokens_locked()
            logger.debug(
                "router.cancel: tombstone for unknown call_id=%s reason=%s",
                call_id,
                reason,
            )
            return False

    @staticmethod
    def _attach_traceparent(content: list[dict[str, Any]], context: Any | None) -> None:
        """Attach `_meta.traceparent` to the first content item for W3C trace propagation.

        MCP clients can correlate traces across module boundaries. Failures
        (malformed context, empty trace_id) are swallowed so response
        delivery is never blocked by trace metadata.
        """
        if context is None or not content:
            return
        try:
            headers = TraceContext.inject(context)
        except Exception:
            return
        tp = headers.get("traceparent")
        if not tp:
            return
        meta = content[0].get("_meta")
        if not isinstance(meta, dict):
            meta = {}
        meta["traceparent"] = tp
        content[0]["_meta"] = meta

    @staticmethod
    def _build_error_text(error_info: dict[str, Any]) -> str:
        """Build error text content, appending AI guidance fields as structured JSON when present.

        Guidance keys use camelCase to match MCP convention and TypeScript output.
        """
        text = error_info["message"]
        guidance = {
            k: error_info[k] for k in ("retryable", "aiGuidance", "userFixable", "suggestion") if k in error_info
        }
        if guidance:
            text += "\n\n" + json.dumps(guidance)
        return text

    def _invocation_error_text(self, error: Exception, arguments: dict[str, Any]) -> str:
        if isinstance(error, ApprovalPendingError):
            _capture_pending_error(error)
            return "Approval pending for this tool."
        text = self._build_error_text(self._error_mapper.to_mcp_error(error))
        credential = arguments.get("_approval_token")
        if isinstance(credential, str) and credential:
            return text.replace(credential, "[redacted]")
        return text

    @staticmethod
    def _project_audit_diagnostic(
        context: Context | None, wire_response: dict[str, Any] | None, error: Exception | None = None
    ) -> None:
        error_code = error.code if isinstance(error, ModuleError) else None
        if error is not None and error_code is None:
            error_code = "MODULE_EXECUTE_ERROR"
        project_audit_metadata(wire_response, getattr(context, "audit_diagnostic", None), error_code)

    async def _handle_call_async(
        self,
        tool_name: str,
        arguments: dict[str, Any],
        context: Any | None = None,
        version_hint: str | None = None,
        *,
        wire_response: dict[str, Any] | None = None,
    ) -> tuple[list[dict[str, Any]], bool, str | None]:
        """Non-streaming execution via executor.call_async()."""
        try:
            version_hint, output_schema, check_registration = self._output_projection(tool_name, version_hint)
            call_kwargs = {"version_hint": version_hint} if version_hint is not None else {}
            call_args = (tool_name, arguments, context) if self._call_async_accepts_context else (tool_name, arguments)
            if self._trace and (version_hint is None or self._core_backend):
                result, pipeline_trace = await self._trace_executor.call_async_with_trace(*call_args, **call_kwargs)
                trace_dict = {
                    "strategy_name": pipeline_trace.strategy_name,
                    "total_duration_ms": pipeline_trace.total_duration_ms,
                    "steps": [
                        {
                            "name": s.name,
                            "duration_ms": s.duration_ms,
                            "skipped": s.skipped,
                            "skip_reason": getattr(s, "skip_reason", None),
                        }
                        for s in pipeline_trace.steps
                    ],
                }
            else:
                result = await self._executor.call_async(*call_args, **call_kwargs)
                trace_dict = None
            if check_registration is not None:
                check_registration()
                if wire_response is not None:
                    wire_response["_mcp_live_output_schema"] = output_schema
            result = self._maybe_redact(tool_name, result, output_schema)
            text_output = self._format_result(result)
            content: list[dict[str, Any]] = [{"type": "text", "text": text_output}]
            self._attach_traceparent(content, context)
            if trace_dict is not None:
                content.append({"type": "text", "text": json.dumps(trace_dict, default=str)})
            trace_id = context.trace_id if context is not None else None
            self._project_audit_diagnostic(context, wire_response)
            return (content, False, trace_id)
        except Exception as error:
            self._project_audit_diagnostic(context, wire_response, error)
            if not isinstance(error, ApprovalPendingError) and "_approval_token" not in arguments:
                logger.error("handle_call error for %s: %s", tool_name, error)
            error_content = [{"type": "text", "text": self._invocation_error_text(error, arguments)}]
            self._attach_traceparent(error_content, context)
            return (error_content, True, context.trace_id if context is not None else None)

    async def _handle_completed_stream(
        self,
        tool_name: str,
        arguments: dict[str, Any],
        progress_token: str | int | None,
        send_notification: Callable[[dict[str, Any]], Coroutine[Any, Any, None]] | None,
        context: Context,
        version_hint: str | None,
        *,
        wire_response: dict[str, Any] | None = None,
    ) -> tuple[list[dict[str, Any]], bool, str | None]:
        """Stream progress and take final output from the same execution."""
        try:
            version_hint, output_schema, check_registration = self._output_projection(tool_name, version_hint)
            kwargs = {"version_hint": version_hint} if version_hint is not None else {}
            async with aclosing(self._open_completed_stream(tool_name, arguments, context, **kwargs)) as execution:
                index = 0
                async for chunk in execution.chunks:
                    index += 1
                    if progress_token is not None and send_notification is not None:
                        if check_registration is not None:
                            check_registration()
                        await self._send_chunk(
                            tool_name, chunk, index, progress_token, send_notification, output_schema
                        )
                completion = await execution.completion()
            result = self._require_completed_output(completion)
            if check_registration is not None:
                check_registration()
                if wire_response is not None:
                    wire_response["_mcp_live_output_schema"] = output_schema
            formatted = self._format_result(self._maybe_redact(tool_name, result, output_schema))
            content: list[dict[str, Any]] = [{"type": "text", "text": formatted}]
            self._attach_traceparent(content, context)
            self._project_audit_diagnostic(context, wire_response)
            return content, False, context.trace_id
        except Exception as error:
            self._project_audit_diagnostic(context, wire_response, error)
            failure = [{"type": "text", "text": self._invocation_error_text(error, arguments)}]
            self._attach_traceparent(failure, context)
            return failure, True, context.trace_id

    @staticmethod
    def _require_completed_output(completion: Any) -> dict[str, Any]:
        output = completion.output
        if completion.reason != "completed" or not isinstance(output, dict):
            raise ModuleError(completion.error_code or "MODULE_EXECUTE_ERROR", "Stream did not complete")
        validation = completion.output_validation
        if validation.status != "passed" and not (
            validation.status == "skipped" and validation.reason in _POLICY_SKIPS
        ):
            raise ModuleError("SCHEMA_VALIDATION_ERROR", "Stream post-processing failed")
        after = completion.middleware_after
        if not (
            after.status == "passed"
            or (after.status == "skipped" and after.reason in _POLICY_SKIPS)
            or (after.status == "failed" and after.disposition == "ignored")
        ):
            raise ModuleError("MODULE_EXECUTE_ERROR", "Stream post-processing failed")
        return output

    async def _send_chunk(
        self,
        tool_name: str,
        chunk: dict[str, Any],
        index: int,
        progress_token: str | int,
        send_notification: Callable[[dict[str, Any]], Coroutine[Any, Any, None]],
        output_schema: dict[str, Any] | None = None,
    ) -> None:
        await send_notification(
            {
                "method": "notifications/progress",
                "params": {
                    "progressToken": progress_token,
                    "progress": index,
                    "total": None,
                    "message": json.dumps(self._maybe_redact(tool_name, chunk, output_schema), default=str),
                },
            }
        )

    async def _handle_stream(
        self,
        tool_name: str,
        arguments: dict[str, Any],
        progress_token: str | int,
        send_notification: Callable[[dict[str, Any]], Coroutine[Any, Any, None]],
        context: Any | None = None,
        version_hint: str | None = None,
    ) -> tuple[list[dict[str, Any]], bool, str | None]:
        """Streaming execution via executor.stream().

        Iterates the async generator, sends each chunk as a
        ``notifications/progress`` message, accumulates via recursive
        merge, and returns the final accumulated result.
        """
        # TODO(apcore>=0.19): streaming traces pending — Executor.stream()
        # currently yields dict chunks only; no stream_with_trace API exists,
        # so per-step pipeline traces cannot be attached to the stream result.
        accumulated: dict[str, Any] = {}
        chunk_index = 0

        try:
            stream_kwargs: dict[str, Any] = {}
            if version_hint is not None:
                stream_kwargs["version_hint"] = version_hint
            if self._stream_accepts_context:
                stream_iter = self._executor.stream(tool_name, arguments, context, **stream_kwargs)
            else:
                stream_iter = self._executor.stream(tool_name, arguments, **stream_kwargs)

            async for chunk in stream_iter:
                if not isinstance(chunk, dict):
                    raise TypeError(f"stream chunk must be dict, got {type(chunk).__name__}: {chunk!r}")
                await self._send_chunk(tool_name, chunk, chunk_index + 1, progress_token, send_notification)

                # Deep merge into accumulated result (depth-capped at 32)
                accumulated = _deep_merge(accumulated, chunk)
                chunk_index += 1

            accumulated = self._maybe_redact(tool_name, accumulated)
            text_output = self._format_result(accumulated)
            content: list[dict[str, Any]] = [{"type": "text", "text": text_output}]
            self._attach_traceparent(content, context)
            trace_id = context.trace_id if context is not None else None
            return (content, False, trace_id)
        except Exception as error:
            if not isinstance(error, ApprovalPendingError) and "_approval_token" not in arguments:
                logger.error("handle_call stream error for %s: %s", tool_name, error)
            stream_error_content = [{"type": "text", "text": self._invocation_error_text(error, arguments)}]
            self._attach_traceparent(stream_error_content, context)
            return (stream_error_content, True, context.trace_id if context is not None else None)
