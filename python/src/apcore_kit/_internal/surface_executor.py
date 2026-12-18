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



def require_remote_entry(
    executor: Any, authenticator: Any, *, surface: str, require_auth: bool = True
) -> BoundEntryExecutor:
    """Validate the actual dispatch entry before mounting a remote transport."""
    from apcore.entry import BoundEntry

    if isinstance(executor, BoundEntry):
        executor = BoundEntryExecutor(executor)
    if type(executor) is not BoundEntryExecutor or not executor.remote_governance_ready:
        raise ValueError(f"{surface} requires a remote-governance-ready Core BoundEntry")
    if executor.bound_entry.scope.mode == "public":
        raise ValueError(f"{surface} does not support Public entries without transport request and rate limits")
    if not require_auth or not callable(getattr(authenticator, "authenticate", None)):
        raise ValueError(f"{surface} requires an authenticator and mandatory authentication")
    return executor


def has_trusted_partition(identity: Any) -> bool:
    """Check the partition supplied by the transport's verified identity."""
    attrs = getattr(identity, "attrs", None) or {}
    partition = attrs.get("partition_id")
    if partition is None:
        partition = attrs.get("tenant_id")
    return isinstance(partition, str) and bool(partition.strip())


def compile_authenticated_entry(
    registry: Any, *, authorizer: Any, audit_sink: Any, authenticator: Any, **options: Any
) -> Any:
    """Compile an Authorized entry owned by a transport with a trusted identity source."""
    from apcore.entry import EntrySpec, compile_bound_entry

    return compile_bound_entry(
        registry,
        EntrySpec(
            mode="authorized",
            remote=True,
            audit="required",
            provider_default_allow=getattr(getattr(authorizer, "acl", None), "default_effect", None) == "allow",
        ),
        authorizer=authorizer,
        audit_sink=audit_sink,
        identity_source=authenticator,
        **options,
    )


class BoundEntryExecutor:
    """Adapter over a ``BoundEntry`` that stops new work once the entry closes.

    Transports hold a Core ``Executor`` reference after resolving a
    ``BoundEntry``. Delegating through this adapter keeps the entry's liveness
    (and scope) enforced on every subsequent dispatch without breaking the
    executor surface transports expect.
    """

    def __init__(self, entry: Any) -> None:
        from apcore.entry import BoundEntry

        if not isinstance(entry, BoundEntry):
            raise TypeError("Expected a Core BoundEntry")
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
        return self._bound_entry.remote_governance_ready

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

    def _require_target(self, module_id: str, context: Any, version_hint: str | None) -> None:
        if not self._bound_entry.allows_target(module_id, version_hint=version_hint):
            from apcore.errors import ACLDeniedError

            raise ACLDeniedError(caller_id=getattr(context, "caller_id", None), target_id=module_id)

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
        return await self._bound_entry.call(module_id, inputs, context, version_hint=version_hint)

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
        return await self._bound_entry.invoke(
            module_id, inputs, context, version_hint=version_hint, invocation_id=invocation_id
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
        self._require_target(module_id, context, version_hint)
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
        self._require_target(module_id, context, version_hint)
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
        self._require_target(module_id, context, version_hint)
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
        async for chunk in self._bound_entry.stream(module_id, inputs, context, version_hint=version_hint):
            yield chunk

    def stream_with_completion(
        self,
        module_id: str,
        inputs: dict[str, Any] | None = None,
        context: Any | None = None,
        version_hint: str | None = None,
    ) -> Any:
        self._ensure_open()
        return self._bound_entry.stream_with_completion(module_id, inputs, context, version_hint=version_hint)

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
        if not self._bound_entry.allows_target(module_id, version_hint=version_hint):
            from apcore.errors import ACLDeniedError
            from apcore.module import PreflightCheckResult, PreflightResult

            denial = ACLDeniedError(caller_id=getattr(context, "caller_id", None), target_id=module_id)
            return PreflightResult(
                valid=False,
                checks=[PreflightCheckResult(
                    check="entry_scope", passed=False, error={"code": denial.code, "message": str(denial)}
                )],
            )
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
        return await self._bound_entry.preflight(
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
        return self._bound_entry.discover(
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
        if not self._bound_entry.allows_target(module_id, version_hint=version_hint):
            return None
        return self._core_executor.get_callable_descriptor(
            module_id, context, version_hint=version_hint
        )

    def get_callable_definition(
        self, module_id: str, context: Any | None = None, *, version_hint: str | None = None
    ) -> Any:
        self._ensure_open()
        if not self._bound_entry.allows_target(module_id, version_hint=version_hint):
            return None
        return self._core_executor.get_callable_definition(
            module_id, context, version_hint=version_hint
        )

    def get_callable_definitions(self, module_ids: Any, context: Any | None = None) -> Any:
        self._ensure_open()
        if isinstance(module_ids, (str, bytes)):
            from apcore.errors import InvalidInputError

            raise InvalidInputError("Discovery module IDs must be a collection of strings")
        scoped = [module_id for module_id in module_ids if self._bound_entry.allows_target(module_id)]
        return self._core_executor.get_callable_definitions(scoped, context)

    def add_outcome_observer(self, observer: Any) -> Any:
        self._ensure_open()
        return self._core_executor.add_outcome_observer(observer)

    def add_observer(self, observer: Any) -> None:
        self._ensure_open()
        return self._core_executor.add_observer(observer)

    def remove_observer(self, observer: Any) -> bool:
        return self._core_executor.remove_observer(observer)
