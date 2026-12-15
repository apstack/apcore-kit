"""Public API: serve() and async_serve() implementations."""

from __future__ import annotations

import asyncio
import logging
from collections.abc import Sequence
from pathlib import Path
from typing import Any

from a2a.server.tasks.inmemory_task_store import InMemoryTaskStore
from a2a.types import AgentExtension
from apcore.approval import ApprovalHandler
from apcore.audit import AuditFailurePolicy, AuditSink
from apcore.authorizer import Authorizer
from starlette.applications import Starlette

from apcore_kit._internal.surface_executor import (
    BoundEntryExecutor,
    compile_authenticated_entry,
    require_remote_entry,
)
from apcore_kit.a2a._config import resolve_execution_timeout
from apcore_kit.a2a.artifacts import ArtifactLinkPolicy
from apcore_kit.a2a.server.factory import A2AServerFactory

logger = logging.getLogger(__name__)

# Required methods for protocol validation
_AUTH_REQUIRED = ("authenticate", "security_schemes")
# a2a-sdk TaskStore interface: save, get, delete (no list method)
_TASK_STORE_REQUIRED = ("save", "get", "delete")


def _resolve_registry_and_executor(
    registry_or_executor: Any,
    *,
    authorizer: Authorizer | None = None,
    audit_sink: AuditSink | None = None,
    audit_failure_policy: AuditFailurePolicy = "fail_closed",
    approval_handler: ApprovalHandler | None = None,
    local: bool = False,
    authenticator: Any = None,
) -> tuple[Any, Any]:
    """Duck-type resolve a registry and executor from the given object.

    Accepted inputs:
    - A ``str`` or ``pathlib.Path`` pointing to an extensions directory.
      A Registry will be created, modules discovered, and an Executor built
      automatically.
    - An apcore Registry (has ``list`` and ``get_definition`` methods).
    - An apcore Executor (has ``call_async`` method; registry obtained from
      ``obj.registry``).

    Returns:
        (registry, executor) tuple. A bare Registry uses governed execution.
        An attached ``registry.executor`` is
        preserved when it provides a callable ``call_async`` method.

    Raises:
        TypeError: if the object matches neither shape.
    """
    def create_executor(registry: Any) -> Any:
        from apcore.executor import Executor

        if audit_failure_policy not in ("fail_closed", "fail_open"):
            raise ValueError("audit_failure_policy must be fail_closed or fail_open")
        if approval_handler is not None and not isinstance(approval_handler, ApprovalHandler):
            raise TypeError("approval_handler must implement ApprovalHandler")
        if authenticator is not None and audit_failure_policy == "fail_closed":
            return BoundEntryExecutor(compile_authenticated_entry(
                registry,
                authorizer=authorizer,
                audit_sink=audit_sink,
                authenticator=authenticator,
                approval_handler=approval_handler,
            ))
        return Executor(
            registry,
            authorizer=authorizer,
            audit_sink=audit_sink,
            audit_failure_policy=audit_failure_policy,
            approval_handler=approval_handler,
            local_zero_config=local and authorizer is None,
            audit_disabled=local and audit_sink is None,
        )

    def validate_owned_governance() -> None:
        if (
            authorizer is not None
            or audit_sink is not None
            or audit_failure_policy != "fail_closed"
            or approval_handler is not None
        ):
            raise TypeError("Configure governance on the supplied Executor")

    from apcore.entry import BoundEntry

    if isinstance(registry_or_executor, BoundEntry):
        if registry_or_executor.is_closed:
            raise ValueError(f"BoundEntry '{registry_or_executor.scope.entry_id}' is closed")
        validate_owned_governance()
        return registry_or_executor.registry, BoundEntryExecutor(registry_or_executor)

    if isinstance(registry_or_executor, str | Path):
        from apcore_kit.toolkit import create_discovery_registry

        registry = create_discovery_registry([registry_or_executor])
        return registry, create_executor(registry)

    has_list = hasattr(registry_or_executor, "list")
    has_get_def = hasattr(registry_or_executor, "get_definition")
    has_call_async = hasattr(registry_or_executor, "call_async")

    # Check executor first — it's more specific (call_async is distinctive).
    # A real Executor will have call_async; a real Registry typically will not.
    # This ordering prevents a MagicMock executor (which has all attrs) from
    # being mis-classified as a Registry.
    if has_call_async:
        # It looks like an Executor
        executor = registry_or_executor
        registry = getattr(executor, "registry", None)
        if registry is None:
            raise TypeError("Expected apcore Registry or Executor: executor has no .registry attribute")
        validate_owned_governance()
        return registry, executor

    if has_list and has_get_def:
        # It looks like a Registry (and does not have call_async)
        registry = registry_or_executor
        executor = getattr(registry, "executor", None)
        if executor is None:
            executor = create_executor(registry)
        elif not callable(getattr(executor, "call_async", None)):
            raise TypeError("Expected apcore Executor: registry.executor must provide callable call_async")
        else:
            validate_owned_governance()
        return registry, executor

    raise TypeError("Expected apcore Registry, Executor, or path string")


async def async_serve(
    registry_or_executor: Any,
    *,
    name: str | None = None,
    description: str | None = None,
    version: str | None = None,
    url: str = "http://localhost:8000",
    auth: Any | None = None,
    authorizer: Authorizer | None = None,
    audit_sink: AuditSink | None = None,
    audit_failure_policy: AuditFailurePolicy = "fail_closed",
    approval_handler: ApprovalHandler | None = None,
    task_store: Any | None = None,
    cors_origins: list[str] | None = None,
    push_notifications: bool = False,
    explorer: bool = False,
    explorer_prefix: str = "/explorer",
    cancel_on_disconnect: bool = True,
    execution_timeout: int | None = None,
    metrics: bool = False,
    sys_modules: bool = False,
    disclose_refusal_reason: bool = False,
    artifact_links: ArtifactLinkPolicy | None = None,
    extensions: Sequence[AgentExtension] = (),
    validate_required_extensions: bool = False,
) -> Starlette:
    """Build an authenticated remote A2A app from a verified Core entry."""
    return await _build_asgi_app(
        registry_or_executor,
        name=name,
        description=description,
        version=version,
        url=url,
        auth=auth,
        authorizer=authorizer,
        audit_sink=audit_sink,
        audit_failure_policy=audit_failure_policy,
        approval_handler=approval_handler,
        task_store=task_store,
        cors_origins=cors_origins,
        push_notifications=push_notifications,
        explorer=explorer,
        explorer_prefix=explorer_prefix,
        cancel_on_disconnect=cancel_on_disconnect,
        execution_timeout=execution_timeout,
        metrics=metrics,
        sys_modules=sys_modules,
        disclose_refusal_reason=disclose_refusal_reason,
        artifact_links=artifact_links,
        extensions=extensions,
        validate_required_extensions=validate_required_extensions,
    )


async def _build_asgi_app(
    registry_or_executor: Any,
    *,
    name: str | None = None,
    description: str | None = None,
    version: str | None = None,
    url: str = "http://localhost:8000",
    auth: Any | None = None,
    authorizer: Authorizer | None = None,
    audit_sink: AuditSink | None = None,
    audit_failure_policy: AuditFailurePolicy = "fail_closed",
    approval_handler: ApprovalHandler | None = None,
    task_store: Any | None = None,
    cors_origins: list[str] | None = None,
    push_notifications: bool = False,
    explorer: bool = False,
    explorer_prefix: str = "/explorer",
    cancel_on_disconnect: bool = True,
    execution_timeout: int | None = None,
    metrics: bool = False,
    sys_modules: bool = False,
    disclose_refusal_reason: bool = False,
    artifact_links: ArtifactLinkPolicy | None = None,
    extensions: Sequence[AgentExtension] = (),
    validate_required_extensions: bool = False,
    allow_loopback_local: bool = False,
) -> Starlette:
    """Build and return a Starlette ASGI app for an A2A agent.

    Args:
        registry_or_executor: An extensions directory path (str/Path), apcore
            Registry, or Executor instance.  A path triggers automatic module
            discovery.
        name: Agent name; falls back to registry config then "Apcore Agent".
        description: Agent description; falls back to registry config then
            auto-generated from module count.
        version: Agent version; falls back to registry config then "0.0.0".
        url: Public URL of the agent (default "http://localhost:8000").
        auth: Optional Authenticator implementing authenticate() and
            security_schemes().
        authorizer: Core Authorizer for a Registry or path backend. Without
            one, governed execution denies admission.
        audit_sink: Core AuditSink for a Registry or path backend.
        audit_failure_policy: Defaults to requiring acknowledged audit before dispatch.
        approval_handler: Optional governed approval handler for a Registry or path backend.
        task_store: Optional TaskStore; defaults to InMemoryTaskStore().
        cors_origins: Optional list of allowed CORS origins.
        push_notifications: Enable push notification capability.
        explorer: Enable the A2A explorer UI.
        explorer_prefix: URL prefix for the explorer (default "/explorer").
        cancel_on_disconnect: Deprecated. Has no effect; DefaultRequestHandler
            does not support disabling cancel-on-disconnect.
        execution_timeout: Task execution timeout in seconds. When omitted,
            resolved from APCORE_A2A_EXECUTION_TIMEOUT or the default.
            Directory-backed hosts can also set apcore-a2a.execution_timeout.
        allow_loopback_local: Internal loopback compatibility switch used by
            :func:`serve` when it intentionally assembled local single-principal
            policy for a loopback host with no authentication. Direct callers
            must leave this False; the executor (including any wrapper around
            it) must then resolve to a remote-governance-ready Core Executor.

    Returns:
        A configured Starlette ASGI application.

    Raises:
        TypeError: If registry_or_executor is not a Registry or Executor,
            if auth is missing required protocol methods, or if task_store is
            missing required protocol methods.
        ValueError: If the registry contains zero modules.
    """
    execution_timeout = resolve_execution_timeout(
        execution_timeout, config_backed=isinstance(registry_or_executor, str | Path)
    )

    # Step 1: Resolve registry and executor
    from apcore.entry import BoundEntry

    if isinstance(registry_or_executor, BoundEntry) and not registry_or_executor.scope.remote:
        raise ValueError("A2A serving does not permit a local BoundEntry")

    if auth is not None:
        missing_auth = [method for method in _AUTH_REQUIRED if not callable(getattr(auth, method, None))]
        if missing_auth:
            raise TypeError(f"auth missing required methods: {missing_auth}")

    registry, executor = _resolve_registry_and_executor(
        registry_or_executor,
        authorizer=authorizer,
        audit_sink=audit_sink,
        audit_failure_policy=audit_failure_policy,
        approval_handler=approval_handler,
        authenticator=auth,
    )

    # Step 2: Validate registry has at least one module
    modules = registry.list()
    if len(modules) == 0:
        raise ValueError("Registry contains zero modules; at least one module is required to serve an A2A agent")

    # Step 3: Resolve metadata with fallbacks
    project_config: dict[str, Any] = (getattr(registry, "config", {}) or {}).get("project", {}) or {}

    resolved_name = name or project_config.get("name") or "Apcore Agent"
    resolved_version = version or project_config.get("version") or "0.0.0"
    resolved_description = (
        description or project_config.get("description") or f"apcore agent with {len(modules)} skills"
    )

    # Step 4: Default task_store to InMemoryTaskStore if not provided
    if task_store is None:
        task_store = InMemoryTaskStore()

    missing_store = [m for m in _TASK_STORE_REQUIRED if not hasattr(task_store, m)]
    if missing_store:
        raise TypeError(f"task_store missing required methods: {missing_store}")

    # Only the blocking loopback listener can select the local app builder.
    factory = A2AServerFactory()
    build = factory._create if allow_loopback_local else factory.create
    app, _agent_card = build(
        registry,
        executor,
        name=resolved_name,
        description=resolved_description,
        version=resolved_version,
        url=url,
        task_store=task_store,
        auth=auth,
        push_notifications=push_notifications,
        cancel_on_disconnect=cancel_on_disconnect,
        execution_timeout=execution_timeout,
        cors_origins=cors_origins,
        explorer=explorer,
        explorer_prefix=explorer_prefix,
        metrics=metrics,
        sys_modules=sys_modules,
        disclose_refusal_reason=disclose_refusal_reason,
        artifact_links=artifact_links,
        extensions=extensions,
        validate_required_extensions=validate_required_extensions,
    )

    # Step 7: Return the Starlette app
    return app


def serve(
    registry_or_executor: Any,
    *,
    host: str = "127.0.0.1",
    port: int = 8000,
    name: str | None = None,
    description: str | None = None,
    version: str | None = None,
    url: str | None = None,
    auth: Any | None = None,
    authorizer: Authorizer | None = None,
    audit_sink: AuditSink | None = None,
    audit_failure_policy: AuditFailurePolicy = "fail_closed",
    approval_handler: ApprovalHandler | None = None,
    task_store: Any | None = None,
    cors_origins: list[str] | None = None,
    push_notifications: bool = False,
    explorer: bool = False,
    explorer_prefix: str = "/explorer",
    cancel_on_disconnect: bool = True,
    shutdown_timeout: int = 30,
    execution_timeout: int | None = None,
    log_level: str | None = None,
    metrics: bool = False,
    sys_modules: bool = False,
    disclose_refusal_reason: bool = False,
    artifact_links: ArtifactLinkPolicy | None = None,
    extensions: Sequence[AgentExtension] = (),
    validate_required_extensions: bool = False,
) -> None:
    """Launch an A2A agent server (blocking).

    Builds the ASGI app via async_serve() and serves it with uvicorn.

    Args:
        registry_or_executor: An extensions directory path (str/Path), apcore
            Registry, or Executor instance.  A path triggers automatic module
            discovery.
        host: Bind host (default "127.0.0.1"). Remote listeners require
            authentication and a non-permissive Core Authorizer.
        port: Bind port (default 8000).
        name: Agent name.
        description: Agent description.
        version: Agent version.
        url: Public URL; defaults to f"http://{host}:{port}".
        auth: Optional Authenticator.
        authorizer: Core Authorizer for a Registry or path backend.
        audit_sink: Core AuditSink for a Registry or path backend.
        audit_failure_policy: Defaults to requiring acknowledged audit before dispatch.
        approval_handler: Optional governed approval handler for a Registry or path backend.
        task_store: Optional TaskStore; defaults to InMemoryTaskStore().
        cors_origins: Allowed CORS origins.
        push_notifications: Enable push notifications.
        explorer: Enable explorer UI.
        explorer_prefix: URL prefix for explorer.
        cancel_on_disconnect: Deprecated. Has no effect.
        shutdown_timeout: Graceful shutdown timeout in seconds.
        execution_timeout: Task execution timeout in seconds. When omitted,
            resolved from APCORE_A2A_EXECUTION_TIMEOUT or the default.
            Directory-backed hosts can also set apcore-a2a.execution_timeout.
        disclose_refusal_reason: Forward apcore's own reason for a governance
            refusal (ACL denial, approval denial, approval timeout) instead of
            the fixed per-class string. Off by default. The *class* of refusal
            is conveyed either way — each has its own JSON-RPC code and a
            ``rejected`` task state; this decides only whether the *detail*
            travels with it. A server whose callers are its own agents wants it
            on: that is what the apcore MCP binding reports today. A server
            facing untrusted callers keeps the default.
        log_level: Optional log level string (e.g. "info", "debug").

    Raises:
        TypeError: Protocol violations in auth or task_store.
        ValueError: Zero modules in registry.
    """
    # Step 1: Configure logging
    if log_level is not None:
        logging.basicConfig(level=getattr(logging, log_level.upper(), logging.INFO))

    # Step 2: Resolve url default
    resolved_url = url or f"http://{host}:{port}"
    local = host in {"127.0.0.1", "::1", "localhost"}
    _, executor = _resolve_registry_and_executor(
        registry_or_executor,
        authorizer=authorizer,
        audit_sink=audit_sink,
        audit_failure_policy=audit_failure_policy,
        approval_handler=approval_handler,
        local=local and auth is None,
        authenticator=auth,
    )
    allow_loopback_local = local and auth is None and (
        not isinstance(executor, BoundEntryExecutor) or not executor.bound_entry.scope.remote
    )
    if not allow_loopback_local:
        executor = require_remote_entry(executor, auth, surface="A2A network serving")

    # Step 3: Run async_serve + uvicorn inside an event loop
    async def _main() -> None:
        import uvicorn

        app = await _build_asgi_app(
            executor,
            name=name,
            description=description,
            version=version,
            url=resolved_url,
            auth=auth,
            task_store=task_store,
            cors_origins=cors_origins,
            push_notifications=push_notifications,
            explorer=explorer,
            explorer_prefix=explorer_prefix,
            cancel_on_disconnect=cancel_on_disconnect,
            execution_timeout=execution_timeout,
            metrics=metrics,
            sys_modules=sys_modules,
            disclose_refusal_reason=disclose_refusal_reason,
            artifact_links=artifact_links,
            extensions=extensions,
            validate_required_extensions=validate_required_extensions,
            allow_loopback_local=allow_loopback_local,
        )
        config = uvicorn.Config(
            app,
            host=host,
            port=port,
            log_level=log_level or "info",
        )
        server = uvicorn.Server(config)
        await server.serve()

    asyncio.run(_main())
