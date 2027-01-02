"""Async Task Bridge: route async-hinted module calls to apcore's AsyncTaskManager.

Implements F-043 (``docs/features/async-task-bridge.md``): detects async-hinted
modules at dispatch, routes them through :class:`apcore_kit.runtime.async_task.AsyncTaskManager`,
and registers four reserved meta-tools (``__apcore_task_*``) that MCP clients use
to submit, poll, cancel, and list background tasks.

Progress notifications fan out when the caller supplies ``_meta.progressToken``;
the bridge binds ``task_id -> progressToken`` and attaches a progress callback to
the execution context for the duration of the task.
"""

from __future__ import annotations

import json
import logging
from collections.abc import Awaitable, Callable
from dataclasses import dataclass
from typing import Any, Literal
from weakref import WeakKeyDictionary

from apcore import Context, Identity, REDACTED_VALUE, redact_sensitive
from apcore.errors import ACLDeniedError
from apcore_kit._internal.exact_numbers import require_exact_runtime
from apcore_kit.runtime.errors import TaskLimitExceededError
from apcore.trace_context import TraceContext, TraceParent
from mcp import types as mcp_types

from apcore_kit.runtime import AsyncTaskManager, InMemoryTaskStore, TaskInfo, TaskStatus

from apcore_kit.mcp.adapters.errors import ErrorMapper
from apcore_kit.mcp.helpers import MCP_PROGRESS_KEY, _bind_core_progress
from apcore_kit.mcp.server._audit import project_audit_metadata, request_idempotency_key

logger = logging.getLogger(__name__)

__all__ = ["AsyncTaskBridge", "RESERVED_PREFIX", "META_TOOL_NAMES"]

RESERVED_PREFIX = "__apcore_"

META_TOOL_NAMES = (
    "__apcore_task_submit",
    "__apcore_task_status",
    "__apcore_task_cancel",
    "__apcore_task_list",
    "__apcore_module_preview",
)


def _is_async_hint_truthy(value: Any) -> bool:
    """Async hint follows spec: metadata.async=True OR extra.mcp_async='true'."""
    if isinstance(value, bool):
        return value
    if isinstance(value, str):
        return value.strip().lower() == "true"
    return False


def _task_info_to_dict(info: TaskInfo) -> dict[str, Any]:
    """Project a :class:`TaskInfo` to a JSON-safe dict (spec §Outputs)."""
    return {
        "task_id": info.task_id,
        "module_id": info.module_id,
        "status": info.status.value,
        "submitted_at": info.submitted_at,
        "started_at": info.started_at,
        "completed_at": info.completed_at,
    }


def _preflight_to_dict(result: Any) -> dict[str, Any]:
    """Project a :class:`PreflightResult` to a JSON-safe dict for MCP transport.

    Mirrors the cross-SDK preview envelope: ``valid``, ``requires_approval``,
    ``predicted_changes`` (list of ``Change`` records), and ``checks``.
    """
    checks: list[dict[str, Any]] = []
    for c in getattr(result, "checks", None) or []:
        entry: dict[str, Any] = {"check": c.check, "passed": c.passed}
        if getattr(c, "error", None):
            entry["error"] = c.error
        if getattr(c, "warnings", None):
            entry["warnings"] = list(c.warnings)
        checks.append(entry)
    predicted: list[dict[str, Any]] = []
    for change in getattr(result, "predicted_changes", None) or []:
        if hasattr(change, "model_dump"):
            predicted.append(change.model_dump(exclude_none=True))
        elif hasattr(change, "dict"):
            predicted.append(change.dict(exclude_none=True))
        else:
            predicted.append(dict(change))
    return {
        "valid": bool(getattr(result, "valid", False)),
        "requires_approval": bool(getattr(result, "requires_approval", False)),
        "predicted_changes": predicted,
        "checks": checks,
    }


@dataclass
class _ScopedTaskBinding:
    owner: str
    state: Literal["pending", "published", "failed"] = "pending"


_SCOPED_TASK_OWNERS: WeakKeyDictionary[InMemoryTaskStore, dict[str, _ScopedTaskBinding]] = WeakKeyDictionary()


class AsyncTaskBridge:
    """Thin routing layer in front of :class:`AsyncTaskManager`.

    Owns:
    - async-hint detection on ``ModuleDescriptor``.
    - submission path returning ``{"task_id", "status": "pending"}``.
    - meta-tool registration and handler dispatch.
    - progress fan-out via ``task_id -> progressToken`` mapping.
    """

    DEFAULT_MAX_CONCURRENT = 10
    DEFAULT_MAX_TASKS = 1000

    @property
    def supports_preview(self) -> bool:
        """Whether the module preview can run the Core validation preflight."""
        return callable(getattr(self._executor, "validate", None))

    def __init__(
        self,
        manager: AsyncTaskManager,
        *,
        redactor: Callable[[str, Any], Any] | None = None,
        executor: Any | None = None,
        redact_output: bool = True,
    ) -> None:
        self._manager = manager
        self._redactor = redactor
        self._redact_output = redact_output
        task_executor = getattr(manager, "_executor", None)
        # Executor reference used by ``__apcore_module_preview`` to drive
        # ``executor.validate()``. Falls back to the manager's bound
        # executor when not supplied (the common path — bridge is intimate
        # with its manager and the manager always has one).
        self._executor = executor if executor is not None else task_executor
        self._error_mapper = ErrorMapper()
        # Maps task_id -> (progress_token, send_notification) for fan-out.
        self._progress_bindings: dict[str, tuple[Any, Callable[[dict[str, Any]], Awaitable[None]]]] = {}
        # [A-D-019] Maps session/connection key -> list of task ids
        # launched from that session. Used by cancel_session_tasks() to
        # mass-cancel tasks bound to a transport on disconnect.
        # Mirrors Rust's `session_tasks` map.
        self._session_tasks: dict[str, list[str]] = {}
        # Ownership and task records must share the lifetime of the local store.
        # This also covers a host explicitly reusing the same store in another manager.
        store = getattr(manager, "_store", None)
        self._scoped_task_owners = _SCOPED_TASK_OWNERS.setdefault(store, {}) if type(store) is InMemoryTaskStore else {}

    @classmethod
    def with_limits(
        cls,
        executor: Any,
        *,
        max_concurrent: int = DEFAULT_MAX_CONCURRENT,
        max_tasks: int = DEFAULT_MAX_TASKS,
        redactor: Callable[[str, Any], Any] | None = None,
        redact_output: bool = True,
    ) -> AsyncTaskBridge:
        """Construct a bridge with explicit AsyncTaskManager limits.

        Provides parity with Rust's ``AsyncTaskBridge::with_limits`` and
        TypeScript's ``createAsyncTaskBridge({maxConcurrent, maxTasks})``.
        Pre-fix Python relied on the caller to construct an
        :class:`AsyncTaskManager` with the desired limits before passing
        it in — the spec's capacity-exceeded contract therefore depended
        on caller correctness. [A-D-028]
        """
        manager = AsyncTaskManager(executor, max_concurrent, max_tasks)
        return cls(manager, redactor=redactor, executor=executor, redact_output=redact_output)

    @property
    def manager(self) -> AsyncTaskManager:
        return self._manager

    @property
    def _task_registry(self) -> Any:
        return getattr(getattr(self._manager, "_executor", None), "registry", None)

    @staticmethod
    def is_async_module(descriptor: Any) -> bool:
        """Return True if the module descriptor carries an async hint.

        Hints per spec ``async.hint_keys``:
        - ``metadata.async == True``
        - ``annotations.extra["mcp_async"] == "true"``
        """
        if descriptor is None:
            return False
        metadata = getattr(descriptor, "metadata", None) or {}
        if isinstance(metadata, dict) and _is_async_hint_truthy(metadata.get("async")):
            return True
        annotations = getattr(descriptor, "annotations", None)
        if annotations is not None:
            extra = getattr(annotations, "extra", None) or {}
            if isinstance(extra, dict) and _is_async_hint_truthy(extra.get("mcp_async")):
                return True
        return False

    async def submit(
        self,
        module_id: str,
        arguments: dict[str, Any],
        context: Context | None,
        *,
        progress_token: Any | None = None,
        send_notification: Callable[[dict[str, Any]], Awaitable[None]] | None = None,
        session_key: str | None = None,
    ) -> dict[str, Any]:
        """Submit *module_id* to the task manager; returns ``{task_id, status}`` envelope.

        When *session_key* is provided, the resulting task_id is recorded
        in :attr:`_session_tasks` so :meth:`cancel_session_tasks` can
        mass-cancel tasks bound to that session on transport disconnect.
        [A-D-019]
        """
        identity = context.identity if context is not None else None
        owner = self._scoped_owner(identity)
        if owner is not None and (
            not self._can_disclose(module_id, identity)
            or getattr(self._manager, "supports_task_allocation_callback", False) is not True
            or getattr(self._manager, "owns_private_task_store", False) is not True
        ):
            raise ACLDeniedError(None, module_id)
        lookup = getattr(getattr(self._executor, "registry", None), "get_definition", None)
        if callable(lookup):
            require_exact_runtime(lookup(module_id), self._executor)
        tracked_owners = [
            task_id for task_id, binding in self._scoped_task_owners.items() if binding.state != "pending"
        ]
        if tracked_owners:
            live = {info.task_id for info in await self._manager.list_tasks_async()}
            for task_id in tracked_owners:
                if task_id not in live:
                    self._scoped_task_owners.pop(task_id, None)
        task_id = await self._submit_with_progress(
            module_id,
            arguments,
            context,
            owner=owner,
            progress_token=progress_token,
            send_notification=send_notification,
        )
        if session_key is not None:
            self._session_tasks.setdefault(session_key, []).append(task_id)
        return {"task_id": task_id, "status": TaskStatus.PENDING.value}

    async def cancel_session_tasks(self, session_key: str) -> int:
        """Cancel every async task currently tracked under *session_key*.

        Used by the transport layer on client disconnect to ensure
        long-running tasks bound to that session don't keep running after
        the client has gone. Returns the number of tasks actually
        cancelled. Mirrors Rust's
        :meth:`AsyncTaskBridge.cancel_session_tasks` and TypeScript's
        :meth:`AsyncTaskBridge.cancelSessionTasks`. [A-D-019]
        """
        task_ids = self._session_tasks.pop(session_key, None)
        if not task_ids:
            return 0
        cancelled = 0
        for task_id in task_ids:
            try:
                ok = await self._manager.cancel(task_id)
                if ok:
                    cancelled += 1
            except Exception:  # noqa: BLE001  # cancel may fail if task already done
                pass
            self._progress_bindings.pop(task_id, None)
        return cancelled

    async def _submit_with_progress(
        self,
        module_id: str,
        arguments: dict[str, Any],
        context: Context | None,
        *,
        owner: str | None = None,
        progress_token: Any | None = None,
        send_notification: Callable[[dict[str, Any]], Awaitable[None]] | None = None,
    ) -> str:
        """Submit to AsyncTaskManager; attach progress sink before submit."""
        # Bind progress callback onto context so module-emitted events
        # route through MCP notifications/progress.
        if context is not None and progress_token is not None and send_notification is not None:
            self._install_progress_sink(context, progress_token, send_notification)
            context = _bind_core_progress(context)
        options: dict[str, Any] = {}
        if (
            self._redact_output
            and getattr(self._manager, "supports_result_projection", False) is True
        ):
            options["project_result"] = lambda: self._capture_result_projection(module_id)
        if owner is None:
            task_id = await self._manager.submit(module_id, arguments, context, **options)
        else:
            binding = _ScopedTaskBinding(owner)

            def reserve(task_id: str) -> None:
                self._scoped_task_owners[task_id] = binding

            try:
                task_id = await self._manager.submit(
                    module_id, arguments, context, on_task_allocated=reserve, **options
                )
                binding.state = "published"
            finally:
                # A store may have persisted the record before reporting a failure.
                if binding.state == "pending":
                    binding.state = "failed"
        if progress_token is not None and send_notification is not None:
            self._progress_bindings[task_id] = (progress_token, send_notification)
        return task_id

    def _install_progress_sink(
        self,
        context: Context,
        progress_token: Any,
        send_notification: Callable[[dict[str, Any]], Awaitable[None]],
    ) -> None:
        """Inject a progress callback onto the context for fan-out."""
        _pt = progress_token
        _sn = send_notification

        async def _progress_callback(
            progress: float,
            total: float | None = None,
            message: str | None = None,
        ) -> None:
            try:
                params: dict[str, Any] = {
                    "progressToken": _pt,
                    "progress": progress,
                    "total": total if total is not None else 0,
                }
                if message is not None:
                    params["message"] = message
                await _sn({"method": "notifications/progress", "params": params})
            except Exception:
                # Spec: progress sink failures are logged and swallowed.
                logger.warning("progress fan-out failed", exc_info=True)

        context.data[MCP_PROGRESS_KEY] = _progress_callback

    # ── Meta-tool surface ───────────────────────────────────────────────

    def build_meta_tools(self) -> list[mcp_types.Tool]:
        """Return the four reserved ``__apcore_task_*`` MCP Tool objects."""
        return [
            mcp_types.Tool(
                name="__apcore_task_submit",
                description="Submit a module for background execution. Returns {task_id, status:'pending'}.",
                inputSchema={
                    "type": "object",
                    "properties": {
                        "module_id": {"type": "string"},
                        "arguments": {"type": "object"},
                        "version_hint": {"type": "string"},
                    },
                    # `arguments` is optional — callers may submit a module
                    # with no inputs. Aligned with TS+Rust schemas. [A-D-022]
                    "required": ["module_id"],
                    "additionalProperties": False,
                },
            ),
            mcp_types.Tool(
                name="__apcore_task_status",
                description="Fetch TaskInfo for a task_id. Includes result when completed, error when failed.",
                inputSchema={
                    "type": "object",
                    "properties": {"task_id": {"type": "string"}},
                    "required": ["task_id"],
                    "additionalProperties": False,
                },
            ),
            mcp_types.Tool(
                name="__apcore_task_cancel",
                description="Cancel a pending or running task.",
                inputSchema={
                    "type": "object",
                    "properties": {"task_id": {"type": "string"}},
                    "required": ["task_id"],
                    "additionalProperties": False,
                },
            ),
            mcp_types.Tool(
                name="__apcore_task_list",
                description="List tracked tasks, optionally filtered by status.",
                inputSchema={
                    "type": "object",
                    "properties": {
                        "status": {
                            "type": "string",
                            "enum": ["pending", "running", "completed", "failed", "cancelled"],
                        }
                    },
                    "additionalProperties": False,
                },
            ),
            mcp_types.Tool(
                name="__apcore_module_preview",
                description=(
                    "Preview a module call: predict state changes, validate inputs, "
                    "and check approval requirements WITHOUT executing the module. "
                    "Returns {valid, requires_approval, predicted_changes, checks}. "
                    "Use this before invoking destructive or stateful modules to let "
                    "the AI orchestrator answer 'what would change in the world if I "
                    "called this?' (apcore PROTOCOL_SPEC §5.6)."
                ),
                inputSchema={
                    "type": "object",
                    "properties": {
                        "module_id": {"type": "string"},
                        "arguments": {"type": "object"},
                    },
                    "required": ["module_id"],
                    "additionalProperties": False,
                },
            ),
        ]

    @staticmethod
    def is_meta_tool(name: str) -> bool:
        return name in META_TOOL_NAMES

    async def handle_meta_tool(
        self,
        name: str,
        arguments: dict[str, Any],
        *,
        resolve_descriptor: Callable[[str], Any] | None = None,
        router_extra: dict[str, Any] | None = None,
    ) -> tuple[list[dict[str, Any]], bool, str | None]:
        """Dispatch a meta-tool call. Returns ``(content, is_error, trace_id)``."""
        args = arguments or {}
        identity = (router_extra or {}).get("identity")
        try:
            if name == "__apcore_task_submit":
                return await self._handle_submit_tool(args, resolve_descriptor, router_extra or {})
            if name == "__apcore_task_status":
                return await self._handle_status_tool(args, identity, router_extra)
            if name == "__apcore_task_cancel":
                return await self._handle_cancel_tool(args, identity)
            if name == "__apcore_task_list":
                return await self._handle_list_tool(args, identity)
            if name == "__apcore_module_preview":
                return await self._handle_preview_tool(args, router_extra or {})
        except TaskLimitExceededError as exc:
            return self._error_response(exc)
        except Exception as exc:
            logger.exception("meta-tool %s failed", name)
            return self._error_response(exc)
        return self._error_response(ValueError(f"Unknown meta-tool: {name}"))

    async def _handle_submit_tool(
        self,
        args: dict[str, Any],
        resolve_descriptor: Callable[[str], Any] | None,
        extra: dict[str, Any],
    ) -> tuple[list[dict[str, Any]], bool, str | None]:
        module_id = args.get("module_id")
        if not isinstance(module_id, str) or not module_id:
            return self._error_response(ValueError("module_id is required"))
        # Reject reserved __apcore_ prefix in submitted module_ids — the
        # async-task meta-tool namespace is owned by this bridge and must
        # not be wrapped as a user-submitted async task. TS and Rust both
        # enforce this guard. [A-D-015]
        if module_id.startswith(RESERVED_PREFIX):
            return self._error_response(
                ValueError(
                    f"Reserved module id: {module_id!r}; the {RESERVED_PREFIX!r} "
                    "prefix is owned by the apcore-mcp async task bridge."
                )
            )
        # Guard: reject wrapping non-async modules in async submission.
        if resolve_descriptor is not None:
            descriptor = resolve_descriptor(module_id)
            require_exact_runtime(descriptor, self._executor)
            if descriptor is None or not self.is_async_module(descriptor):
                return self._text_response(
                    {
                        "error": "ASYNC_MODULE_NOT_ASYNC",
                        "message": f"Module {module_id!r} is not async-hinted",
                    },
                    is_error=True,
                )
        # [A-D-AT-4] Read first, type-check second. `or {}` short-circuits on
        # falsiness, so `arguments: []`, "", 0 and false were silently replaced
        # with {} and submitted a task with empty inputs — only truthy non-dicts
        # ever reached the error path. TypeScript (async-task-bridge.ts:500) and
        # Rust (async_task_bridge.rs:607) reject every non-object, non-null
        # value, as does the preview handler below.
        raw_args = args.get("arguments")
        if raw_args is not None and not isinstance(raw_args, dict):
            return self._error_response(ValueError("arguments must be an object"))
        raw_args = raw_args or {}
        context = self._build_context(extra)
        envelope = await self.submit(
            module_id,
            raw_args,
            context,
            progress_token=extra.get("progress_token"),
            send_notification=extra.get("send_notification"),
        )
        return self._text_response(envelope)

    async def _handle_status_tool(
        self, args: dict[str, Any], identity: Identity | None, response: dict[str, Any] | None = None
    ) -> tuple[list[dict[str, Any]], bool, str | None]:
        task_id = args.get("task_id")
        if not isinstance(task_id, str) or not task_id:
            return self._error_response(ValueError("task_id is required"))
        info = await self._manager.get_status_async(task_id)
        if info is None or not self._can_access_task(info, identity):
            return self._text_response(
                {"error": "ASYNC_TASK_NOT_FOUND", "task_id": task_id},
                is_error=True,
            )
        payload = _task_info_to_dict(info)
        if info.status == TaskStatus.COMPLETED:
            result = info.result
            if self._redact_output and not getattr(info, "result_projected", False):
                if self._redactor is not None:
                    result = self._apply_redactor(info.module_id, result)
                elif self._task_registry is not None:
                    # Reapply the registered schema when a store did not carry
                    # the projection marker. Unknown registrations fail closed.
                    result = self._capture_result_projection(info.module_id)(result)
            payload["result"] = result
        elif info.status == TaskStatus.FAILED:
            payload["error"] = info.error
        project_audit_metadata(response, info.audit_diagnostic, info.audit_error_code)
        return self._text_response(payload)

    def _apply_redactor(self, module_id: str, result: Any) -> Any:
        try:
            if self._redactor is not None:
                return self._redactor(module_id, result)
        except Exception:
            logger.debug("task-result redactor raised", exc_info=True)
        return REDACTED_VALUE

    def _capture_result_projection(self, module_id: str) -> Callable[[Any], Any]:
        if self._redactor is not None:
            return lambda result: self._apply_redactor(module_id, result)

        registry = self._task_registry
        if registry is None:
            return lambda result: result

        try:
            module, descriptor, handle = registry.resolve_slot_snapshot(module_id)
            schema = descriptor.output_schema
        except Exception:
            return lambda _result: REDACTED_VALUE

        def project(result: Any) -> Any:
            try:
                if self._task_registry is registry:
                    current_module, _, current_handle = registry.resolve_slot_snapshot(module_id)
                    if current_module is module and current_handle == handle:
                        return redact_sensitive(result, schema)
            except Exception:
                logger.debug("task-result projection failed", exc_info=True)
            return REDACTED_VALUE

        return project

    async def _handle_cancel_tool(
        self, args: dict[str, Any], identity: Identity | None
    ) -> tuple[list[dict[str, Any]], bool, str | None]:
        task_id = args.get("task_id")
        if not isinstance(task_id, str) or not task_id:
            return self._error_response(ValueError("task_id is required"))
        info = await self._manager.get_status_async(task_id)
        if info is None or not self._can_access_task(info, identity):
            return self._text_response(
                {"error": "ASYNC_TASK_NOT_FOUND", "task_id": task_id},
                is_error=True,
            )
        cancelled = await self._manager.cancel(task_id)
        # Drop any progress binding so leftover callbacks cannot fire.
        self._progress_bindings.pop(task_id, None)
        return self._text_response({"task_id": task_id, "cancelled": cancelled})

    async def _handle_list_tool(
        self, args: dict[str, Any], identity: Identity | None
    ) -> tuple[list[dict[str, Any]], bool, str | None]:
        status_filter: TaskStatus | None = None
        raw_status = args.get("status")
        if isinstance(raw_status, str):
            try:
                status_filter = TaskStatus(raw_status)
            except ValueError:
                return self._error_response(ValueError(f"Invalid status filter: {raw_status!r}"))
        tasks = await self._manager.list_tasks_async(status_filter)
        visible = [_task_info_to_dict(task) for task in tasks if self._can_access_task(task, identity)]
        return self._text_response({"tasks": visible})

    @staticmethod
    def _scoped_owner(identity: Identity | None) -> str | None:
        return getattr(identity, "owner_key", lambda: None)()

    def _can_disclose(self, module_id: str, identity: Identity | None) -> bool:
        get_descriptor = getattr(self._executor, "get_callable_descriptor", None)
        if not callable(get_descriptor):
            return False
        try:
            return get_descriptor(module_id, Context.create(identity=identity)) is not None
        except Exception:
            logger.debug("Scoped task access could not be verified", exc_info=True)
            return False

    def _can_access_task(self, task: TaskInfo, identity: Identity | None) -> bool:
        binding = self._scoped_task_owners.get(task.task_id)
        owner = self._scoped_owner(identity)
        if binding is None:
            return owner is None
        return binding.state == "published" and binding.owner == owner and self._can_disclose(task.module_id, identity)

    async def _handle_preview_tool(
        self,
        args: dict[str, Any],
        extra: dict[str, Any],
    ) -> tuple[list[dict[str, Any]], bool, str | None]:
        """Run executor.validate() and return predicted_changes envelope.

        apcore PROTOCOL_SPEC §5.6 / §12.8 — surfaces ``Module.preview()`` and
        the rest of the dry-run preflight checks (input validation, ACL,
        approval requirement) to MCP clients without side effects.

        ``arguments: null`` is preserved verbatim (passed as ``None`` to
        ``executor.validate``) — the calling business decides whether
        null is a valid input. We reject only structurally-wrong
        types (array, scalar) that can never represent a JSON object.
        """
        module_id = args.get("module_id")
        if not isinstance(module_id, str) or not module_id:
            return self._error_response(ValueError("module_id is required"))
        # Reject reserved-prefix module ids the same way `_handle_submit_tool`
        # does — the preview meta-tool must not be used to introspect the
        # bridge's own meta-tools (apcore PROTOCOL_SPEC §5.6 / docs/features
        # /async-task-bridge.md contract). Cross-SDK parity: TypeScript and
        # Rust apply the same guard.
        if module_id.startswith(RESERVED_PREFIX):
            return self._error_response(
                ValueError(
                    f"Reserved module id: {module_id!r}; the {RESERVED_PREFIX!r} "
                    "namespace is reserved for apcore-mcp meta-tools and cannot "
                    "be previewed via this handler."
                )
            )
        # Preserve null/missing as None — let the module's preflight
        # rules decide whether absent inputs are acceptable. Reject only
        # structurally-impossible shapes (lists, scalars, etc.).
        raw_args = args.get("arguments")
        if raw_args is not None and not isinstance(raw_args, dict):
            return self._error_response(ValueError("arguments must be an object or null"))
        executor = self._executor
        if executor is None:
            return self._text_response(
                {
                    "error": "PREVIEW_UNAVAILABLE",
                    "message": (
                        "Module preview requires an Executor reference; bridge was "
                        "built without one (apcore-mcp internal)."
                    ),
                },
                is_error=True,
            )
        context = self._build_context(extra)
        # apcore.Executor.validate is synchronous and never raises on
        # input-shape errors — it returns a structured PreflightResult with
        # `valid=false` instead. Run in a worker thread because validate()
        # internally drives an event loop via _run_async_in_sync.
        import asyncio as _asyncio

        options = {"version_hint": extra["version_hint"]} if extra.get("_mcp_wire_version") is True else {}
        lookup = getattr(getattr(executor, "registry", None), "get_definition", None)
        if callable(lookup):
            require_exact_runtime(lookup(module_id, **options), executor)
        result = await _asyncio.to_thread(executor.validate, module_id, raw_args, context, **options)
        return self._text_response(_preflight_to_dict(result))

    # ── Helpers ─────────────────────────────────────────────────────────

    def _build_context(self, extra: dict[str, Any]) -> Context:
        """Build a Context from the factory-provided extra dict (identity + traceparent)."""
        identity = extra.get("identity")
        trace_parent: TraceParent | None = None
        meta = extra.get("_meta")
        if isinstance(meta, dict):
            raw_tp = meta.get("traceparent")
            if isinstance(raw_tp, str):
                trace_parent = TraceContext.extract({"traceparent": raw_tp})
        return Context.create(
            data={}, identity=identity, trace_parent=trace_parent,
            idempotency_key=request_idempotency_key(meta if isinstance(meta, dict) else None),
        )

    def _text_response(
        self,
        payload: Any,
        *,
        is_error: bool = False,
    ) -> tuple[list[dict[str, Any]], bool, str | None]:
        text = json.dumps(payload, default=str)
        return ([{"type": "text", "text": text}], is_error, None)

    def _error_response(self, error: Exception) -> tuple[list[dict[str, Any]], bool, str | None]:
        info = self._error_mapper.to_mcp_error(error)
        return ([{"type": "text", "text": info["message"]}], True, None)

    async def shutdown(self) -> None:
        """Cancel tracked tasks. Delegates to :meth:`AsyncTaskManager.shutdown`."""
        await self._manager.shutdown()
