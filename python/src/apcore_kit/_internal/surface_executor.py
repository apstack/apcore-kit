"""Shared governance-posture resolution and BoundEntry liveness for surfaces."""

from __future__ import annotations

from typing import Any

_MAX_UNWRAP_DEPTH = 16


def resolve_core_executor(executor: Any) -> Any | None:
    """Return the underlying Core ``Executor`` for a surface backend, or ``None``.

    Recognises a Core Executor, a ``BoundEntry`` (through its ``executor``),
    an ``APCore`` client facade, a :class:`BoundEntryExecutor`, and delegating
    host wrappers that expose the wrapped executor through ``.executor`` or
    ``._executor``. A duck-typed object whose governance posture cannot be
    traced to a Core Executor returns ``None``.
    """
    from apcore.client import APCore
    from apcore.entry import BoundEntry
    from apcore.executor import Executor

    current = executor
    seen: set[int] = set()
    for _ in range(_MAX_UNWRAP_DEPTH):
        if current is None or id(current) in seen:
            return None
        seen.add(id(current))
        if isinstance(current, Executor):
            return current
        if isinstance(current, BoundEntryExecutor):
            current = current.bound_entry.executor
            continue
        if isinstance(current, BoundEntry):
            current = current.executor
            continue
        if isinstance(current, APCore):
            current = current.executor
            continue
        following = None
        for attr in ("executor", "_executor"):
            candidate = getattr(current, attr, None)
            if candidate is None or candidate is current:
                continue
            if isinstance(candidate, (Executor, BoundEntry, BoundEntryExecutor, APCore)) or callable(
                getattr(candidate, "call_async", None)
            ):
                following = candidate
                break
        if following is None:
            return None
        current = following
    return None


class BoundEntryExecutor:
    """Adapter over a ``BoundEntry`` that stops new work once the entry closes.

    Transports hold a Core ``Executor`` reference after resolving a
    ``BoundEntry``. Delegating through this adapter keeps the entry's liveness
    (and scope) enforced on every subsequent dispatch without breaking the
    executor surface transports expect.
    """

    def __init__(self, entry: Any) -> None:
        self._bound_entry = entry
        self._core_executor = entry.executor

    @property
    def bound_entry(self) -> Any:
        return self._bound_entry

    @property
    def registry(self) -> Any:
        return self._bound_entry.registry

    @property
    def remote_governance_ready(self) -> bool:
        return getattr(self._core_executor, "remote_governance_ready", False) is True

    @property
    def is_governed(self) -> bool:
        return getattr(self._core_executor, "is_governed", False) is True

    def _ensure_open(self) -> None:
        if self._bound_entry.is_closed:
            from apcore.errors import ModuleError

            raise ModuleError(
                code="EXECUTION_CANCELLED",
                message=f"BoundEntry '{self._bound_entry.scope.entry_id}' is closed",
                retryable=False,
            )

    def __getattr__(self, name: str) -> Any:
        return getattr(self._core_executor, name)

    async def call_async(
        self,
        module_id: str,
        inputs: dict[str, Any] | None = None,
        context: Any | None = None,
        version_hint: str | None = None,
    ) -> dict[str, Any]:
        self._ensure_open()
        return await self._core_executor.call_async(module_id, inputs, context, version_hint)

    async def invoke(
        self,
        module_id: str,
        inputs: dict[str, Any] | None = None,
        context: Any | None = None,
        version_hint: str | None = None,
        *,
        invocation_id: str | None = None,
    ) -> Any:
        self._ensure_open()
        return await self._core_executor.invoke(
            module_id, inputs, context, version_hint, invocation_id=invocation_id
        )

    def call(
        self,
        module_id: str,
        inputs: dict[str, Any] | None = None,
        context: Any | None = None,
        version_hint: str | None = None,
        *,
        timeout_ms: int | None = None,
    ) -> dict[str, Any]:
        self._ensure_open()
        return self._core_executor.call(
            module_id, inputs, context, version_hint, timeout_ms=timeout_ms
        )

    def call_with_trace(
        self,
        module_id: str,
        inputs: dict[str, Any] | None = None,
        context: Any | None = None,
        *,
        version_hint: str | None = None,
        timeout_ms: int | None = None,
    ) -> Any:
        self._ensure_open()
        return self._core_executor.call_with_trace(
            module_id, inputs, context, version_hint=version_hint, timeout_ms=timeout_ms
        )

    async def call_async_with_trace(
        self,
        module_id: str,
        inputs: dict[str, Any] | None = None,
        context: Any | None = None,
        *,
        version_hint: str | None = None,
    ) -> Any:
        self._ensure_open()
        return await self._core_executor.call_async_with_trace(
            module_id, inputs, context, version_hint=version_hint
        )

    async def stream(
        self,
        module_id: str,
        inputs: dict[str, Any] | None = None,
        context: Any | None = None,
        version_hint: str | None = None,
    ) -> Any:
        self._ensure_open()
        async for chunk in self._core_executor.stream(module_id, inputs, context, version_hint):
            yield chunk

    def stream_with_completion(
        self,
        module_id: str,
        inputs: dict[str, Any] | None = None,
        context: Any | None = None,
        version_hint: str | None = None,
    ) -> Any:
        self._ensure_open()
        return self._core_executor.stream_with_completion(module_id, inputs, context, version_hint)

    def validate(
        self,
        module_id: str,
        inputs: dict[str, Any] | None = None,
        context: Any | None = None,
        *,
        timeout_ms: int | None = None,
        version_hint: str | None = None,
    ) -> Any:
        self._ensure_open()
        return self._core_executor.validate(
            module_id, inputs, context, timeout_ms=timeout_ms, version_hint=version_hint
        )

    async def validate_async(
        self,
        module_id: str,
        inputs: dict[str, Any] | None = None,
        context: Any | None = None,
        *,
        version_hint: str | None = None,
    ) -> Any:
        self._ensure_open()
        return await self._core_executor.validate_async(
            module_id, inputs, context, version_hint=version_hint
        )

    def list_callable(
        self,
        context: Any | None = None,
        *,
        query: str | None = None,
        prefix: str | None = None,
        tags: Any | None = None,
        readonly: bool | None = None,
        limit: int = 20,
        cursor: str | None = None,
        include_approval_required: bool = True,
    ) -> Any:
        self._ensure_open()
        return self._core_executor.list_callable(
            context,
            query=query,
            prefix=prefix,
            tags=tags,
            readonly=readonly,
            limit=limit,
            cursor=cursor,
            include_approval_required=include_approval_required,
        )

    def get_callable_descriptor(
        self, module_id: str, context: Any | None = None, *, version_hint: str | None = None
    ) -> Any:
        self._ensure_open()
        return self._core_executor.get_callable_descriptor(
            module_id, context, version_hint=version_hint
        )

    def get_callable_definition(
        self, module_id: str, context: Any | None = None, *, version_hint: str | None = None
    ) -> Any:
        self._ensure_open()
        return self._core_executor.get_callable_definition(
            module_id, context, version_hint=version_hint
        )

    def get_callable_definitions(self, module_ids: Any, context: Any | None = None) -> Any:
        self._ensure_open()
        return self._core_executor.get_callable_definitions(module_ids, context)

    def add_outcome_observer(self, observer: Any) -> Any:
        self._ensure_open()
        return self._core_executor.add_outcome_observer(observer)

    def add_observer(self, observer: Any) -> None:
        self._ensure_open()
        return self._core_executor.add_observer(observer)

    def remove_observer(self, observer: Any) -> bool:
        return self._core_executor.remove_observer(observer)
