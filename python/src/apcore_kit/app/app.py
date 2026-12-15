"""Top-level host composition layer (`apcore_kit.app`).

Composes Core (`apcore`) with optional Kit host layers (`config`, `runtime`,
`ops`, `toolkit`) without introducing any `config <-> runtime` or
`ops <-> toolkit` dependency edge or importing any caller surface
(`mcp`, `a2a`, `cli`, `packs`).
"""

from __future__ import annotations

import logging
import threading
from collections.abc import Callable, Sequence
from dataclasses import dataclass, field
from datetime import datetime, timezone
from functools import partial
from http.server import ThreadingHTTPServer
from pathlib import Path
from typing import Any

from apcore.approval import ApprovalHandler
from apcore.audit import is_discarding_audit_sink
from apcore.client import APCore
from apcore.context import Context
from apcore.entry import (
    AssemblyConfigError,
    AuditDeclaration,
    BoundEntry,
    EntrySpec,
    compile_bound_entry,
)
from apcore.errors import ErrorCodeRegistry, InvalidInputError, ModuleError, OfficialLayerAuthority
from apcore.executor import Executor
from apcore.lifecycle import LifecycleOperation, LifecycleReport, ShutdownOptions
from apcore.outcome import InvocationOutcome
from apcore_kit.ops import UsageCollector, UsageObserver
from apcore.registry import Registry

from apcore_kit._internal.retired_config import reject_retired_config_keys

__all__ = [
    "APCoreApp",
    "create_app",
]

logger = logging.getLogger(__name__)


def _inject_key_name(key: Any) -> str:
    return key.name if hasattr(key, "name") else str(key)


def _order_extension_graph(
    resource_factories: Sequence[Any],
    unit_of_work_factory: Any | None,
    *,
    require_dependencies: bool,
) -> tuple[tuple[Any, ...], Any | None]:
    """Validate and topologically order ResourceFactories and a UnitOfWorkFactory."""
    factories = list(resource_factories)
    seen: dict[str, Any] = {}
    deps_map: dict[str, list[str]] = {}
    for fac in factories:
        kname = _inject_key_name(fac.inject_key)
        if kname in seen:
            raise ModuleError(
                code="CONFIG_INVALID",
                message=f"Duplicate InjectKey {kname!r} registered in app.use()",
                retryable=False,
            )
        seen[kname] = fac
        deps_map[kname] = [_inject_key_name(d) for d in getattr(fac, "depends_on", ())]
    if unit_of_work_factory is not None:
        uname = _inject_key_name(unit_of_work_factory.inject_key)
        if uname in seen:
            raise ModuleError(
                code="CONFIG_INVALID",
                message=f"Duplicate InjectKey {uname!r} for UnitOfWorkFactory in app.use()",
                retryable=False,
            )
        uow_deps = [_inject_key_name(d) for d in getattr(unit_of_work_factory, "depends_on", ())]
        for dep in uow_deps:
            if dep == uname:
                raise ModuleError(
                    code="CONFIG_INVALID",
                    message=f"Cyclic dependency on InjectKey {dep!r} for UnitOfWorkFactory",
                    retryable=False,
                )
            if require_dependencies and dep not in seen:
                raise ModuleError(
                    code="CONFIG_INVALID",
                    message=f"Missing UnitOfWorkFactory dependency {dep!r}",
                    retryable=False,
                )
    # Detect cycles in ResourceFactory depends_on (DFS)
    visiting: set[str] = set()
    visited: set[str] = set()
    ordered: list[Any] = []

    def dfs(name: str) -> None:
        if name in visiting:
            raise ModuleError(
                code="CONFIG_INVALID",
                message=f"Cyclic ResourceFactory dependency detected involving {name!r}",
                retryable=False,
            )
        if name in visited or name not in seen:
            return
        visiting.add(name)
        for dep in deps_map.get(name, ()):
            if require_dependencies and dep not in seen:
                raise ModuleError(
                    code="CONFIG_INVALID",
                    message=f"Missing ResourceFactory dependency {dep!r}",
                    retryable=False,
                )
            if dep in seen:
                dfs(dep)
        visiting.remove(name)
        visited.add(name)
        ordered.append(seen[name])

    for name in list(seen.keys()):
        dfs(name)
    return tuple(ordered), unit_of_work_factory


def _merge_unique(registered: Sequence[Any], explicit: Sequence[Any] | None) -> list[Any]:
    merged: list[Any] = []
    for item in (*(registered or ()), *(explicit or ())):
        if not any(item is existing for existing in merged):
            merged.append(item)
    return merged


@dataclass
class APCoreApp:
    """Composed host application container returned by :func:`create_app`."""

    registry: Registry
    executor: Executor
    error_code_registry: ErrorCodeRegistry
    config: Any | None = None
    acl: Any | None = None
    authorizer: Any | None = None
    task_manager: Any | None = None
    reloader: Any | None = None
    event_emitter: Any | None = None
    metrics_collector: Any | None = None
    context_logger: Any | None = None
    usage_collector: UsageCollector | None = None
    usage_exporter: Any | None = None
    prometheus_server: ThreadingHTTPServer | None = None
    sys_module_ids: list[str] = field(default_factory=list)
    _detach_observers: list[Callable[[], None]] = field(default_factory=list, repr=False)
    _closed: bool = field(default=False, repr=False)
    _shutdown_lock: Any = field(default_factory=threading.Lock, init=False, repr=False)
    _shutdown_operation: LifecycleOperation | None = field(default=None, init=False, repr=False)
    _event_flush_timeout_ms: int = field(default=5000, init=False, repr=False)
    _extension_lock: Any = field(default_factory=threading.Lock, init=False, repr=False)
    _core_client: APCore = field(init=False, repr=False)
    _admission_guards: tuple[Any, ...] = field(default=(), repr=False)
    _resource_factories: tuple[Any, ...] = field(default=(), repr=False)
    _unit_of_work_factory: Any = field(default=None, repr=False)
    _outcome_observers: tuple[Any, ...] = field(default=(), repr=False)
    _normalizers: tuple[Any, ...] = field(default=(), repr=False)

    def __post_init__(self) -> None:
        self._core_client = APCore(registry=self.registry, executor=self.executor)

    def use(self, extension: Any) -> APCoreApp:
        """Register a typed extension before the first execution or binding."""
        if any(callable(getattr(extension, name, None)) for name in ("before_call", "after_call", "on_error")):
            raise ModuleError(
                code="CONFIG_INVALID",
                message="Legacy Middleware is retired in 0.3; use typed execution extensions with app.use()",
                retryable=False,
            )
        with self._extension_lock:
            normalizers = self._normalizers
            guards = self._admission_guards
            factories = self._resource_factories
            uow = self._unit_of_work_factory
            observers = self._outcome_observers
            if hasattr(extension, "inject_key") and callable(getattr(extension, "begin", None)):
                if uow is not None:
                    raise ModuleError(
                        code="CONFIG_INVALID",
                        message="Duplicate UnitOfWorkFactory registered via app.use(); at most one committer is allowed",
                        retryable=False,
                    )
                uow = extension
            elif hasattr(extension, "inject_key") and callable(getattr(extension, "open", None)):
                factories = (*factories, extension)
            elif callable(getattr(extension, "acquire", None)):
                guards = (*guards, extension)
            elif callable(getattr(extension, "observe", None)):
                observers = (*observers, extension)
            elif callable(normalize := getattr(extension, "normalize", None)):
                normalizers = (*normalizers, normalize)
            elif callable(extension):
                normalizers = (*normalizers, extension)
            else:
                raise ModuleError(
                    code="CONFIG_INVALID",
                    message=f"Unsupported extension type {type(extension).__name__!r} for app.use()",
                    retryable=False,
                )

            factories, uow = _order_extension_graph(factories, uow, require_dependencies=False)
            self.executor.configure_execution_extensions(
                normalizers=normalizers,
                admission_guards=guards,
                resource_factories=factories,
                unit_of_work_factory=uow,
                outcome_observers=observers,
            )
            self._normalizers = normalizers
            self._admission_guards = guards
            self._resource_factories = factories
            self._unit_of_work_factory = uow
            self._outcome_observers = observers
        return self

    def call(
        self,
        module_id: str,
        inputs: dict[str, Any] | None = None,
        context: Context | None = None,
    ) -> Any:
        """Synchronously invoke *module_id* through the composed Core ``Executor``."""
        return self.executor.call(module_id, inputs or {}, context=context)

    async def call_async(
        self,
        module_id: str,
        inputs: dict[str, Any] | None = None,
        context: Context | None = None,
    ) -> Any:
        """Asynchronously invoke *module_id* through the composed Core ``Executor``."""
        return await self.executor.call_async(module_id, inputs or {}, context=context)

    async def invoke(
        self,
        module_id: str,
        inputs: dict[str, Any] | None = None,
        context: Context | None = None,
        version_hint: str | None = None,
        *,
        invocation_id: str | None = None,
    ) -> InvocationOutcome[Any]:
        """Structured 0.35 invocation returning a five-dimension InvocationOutcome."""
        return await self._core_client.invoke(
            module_id,
            inputs or {},
            context=context,
            version_hint=version_hint,
            invocation_id=invocation_id,
        )

    def bind(
        self,
        entry_spec: EntrySpec,
        *,
        audit_sink: Any | None = None,
        authorizer: Any | None = None,
        host_verifier: Any | None = None,
        identity_source: Any | None = None,
        approval_handler: ApprovalHandler | None = None,
        approval_audit_coordinator: Any | None = None,
        admission_guards: Sequence[Any] | None = None,
        resource_factories: Sequence[Any] | None = None,
        unit_of_work_factory: Any | None = None,
        outcome_observers: Sequence[Any] | None = None,
        clock: Any | None = None,
    ) -> BoundEntry:
        """Compile an explicit per-entry Core BoundEntry validating real runtime components.

        Extensions registered on the app (via ``create_app(..., resource_factories=...)``
        or ``app.use(...)``) are inherited; explicit arguments in this call are
        merged after them (deduplicated by identity) and the UnitOfWorkFactory
        argument overrides the app-level one when supplied.
        """
        with self._extension_lock:
            self.executor.seal_execution_extensions()
        effective_auth = (
            authorizer
            if authorizer is not None
            else (None if entry_spec.mode == "public" else self.authorizer)
        )
        merged_guards = _merge_unique(self._admission_guards, admission_guards)
        merged_factories = _merge_unique(self._resource_factories, resource_factories)
        merged_uow = unit_of_work_factory if unit_of_work_factory is not None else self._unit_of_work_factory
        merged_observers = _merge_unique(self._outcome_observers, outcome_observers)
        ordered_factories, merged_uow = _order_extension_graph(
            merged_factories, merged_uow, require_dependencies=True
        )
        bound = compile_bound_entry(
            self.registry,
            entry_spec,
            audit_sink=audit_sink,
            authorizer=effective_auth,
            host_verifier=host_verifier,
            identity_source=identity_source,
            approval_handler=approval_handler,
            approval_audit_coordinator=approval_audit_coordinator,
            admission_guards=merged_guards or None,
            resource_factories=list(ordered_factories) or None,
            unit_of_work_factory=merged_uow,
            outcome_observers=merged_observers or None,
            clock=clock,
        )
        if self._normalizers:
            # compile_bound_entry has no normalizer slot; copy the app-level
            # normalizers onto the bound executor, mirroring the TS SDK.
            bound.executor._governed_config.normalizers = tuple(self._normalizers)
        return bound

    @classmethod
    def local(
        cls,
        *,
        registry: Registry | None = None,
        admission_guards: Sequence[Any] | None = None,
        resource_factories: Sequence[Any] | None = None,
        unit_of_work_factory: Any | None = None,
        outcome_observers: Sequence[Any] | None = None,
        clock: Any | None = None,
    ) -> APCoreApp:
        """Create a zero-config local application (PG-01): zero ACL/config/audit I/O, no auto sys_modules."""
        return create_app(
            registry=registry,
            admission_guards=admission_guards,
            resource_factories=resource_factories,
            unit_of_work_factory=unit_of_work_factory,
            outcome_observers=outcome_observers,
            clock=clock,
        )

    def render_prometheus_metrics(self) -> str:
        """Render Prometheus text exposition from ``metrics_collector``, or empty string if disabled."""
        if self.metrics_collector is None:
            return ""
        from apcore_kit.ops import render_prometheus_metrics as _render

        return _render(self.metrics_collector, self.usage_collector)

    def close(self) -> None:
        """Release local host resources. Use shutdown to drain the Registry and background tasks.

        Stops the composed ``AsyncTaskManager`` reaper synchronously, but does
        not drain in-flight background tasks; call :meth:`shutdown` to cancel
        and await them.
        """
        with self._shutdown_lock:
            if self._shutdown_operation is not None or self._closed:
                return
            self._closed = True
        try:
            if self.event_emitter is not None:
                self.event_emitter.close()
        finally:
            self._release_resources()

    def start_shutdown(self, *, options: ShutdownOptions | None = None) -> LifecycleOperation:
        """Start or join Registry shutdown and its host event flush."""
        if options is not None and not isinstance(options, ShutdownOptions):
            raise InvalidInputError("Expected ShutdownOptions")
        options = options if options is not None else ShutdownOptions()
        timeout = options.event_flush_timeout_ms
        if timeout is not None and (type(timeout) is not int or not 0 <= timeout <= 2_147_483_647):
            raise InvalidInputError(message="event_flush_timeout_ms must be an integer between 0 and 2147483647")
        with self._shutdown_lock:
            existing = self._shutdown_operation
            if existing is not None and timeout is not None and timeout != self._event_flush_timeout_ms:
                raise InvalidInputError("Conflicting shutdown event_flush_timeout_ms")
            if self.task_manager is not None:
                request_shutdown = getattr(self.task_manager, "request_shutdown_sync", None)
                if callable(request_shutdown):
                    request_shutdown()
            source = self._core_client.start_shutdown(options=options)
            if existing is not None:
                return existing
            if timeout is not None:
                self._event_flush_timeout_ms = timeout
            emitter = None if self._closed else self.event_emitter
            operation = LifecycleOperation.compose(
                source,
                finalize=lambda report: self._finalize_shutdown(report, emitter),
                event_flush="pending" if emitter is not None else "not_applicable",
                registry=self.registry,
                is_delivery_thread=emitter._is_delivery_thread if emitter is not None else None,
            )
            self._shutdown_operation = operation
            return operation

    async def shutdown(self, *, options: ShutdownOptions | None = None) -> LifecycleReport:
        """Drain modules, cancel/await background tasks, and release host resources."""
        operation = self.start_shutdown(options=options)
        report = await operation.wait()
        await self._shutdown_task_manager()
        return report

    async def _shutdown_task_manager(self) -> None:
        manager = self.task_manager
        if manager is None:
            return
        shutdown = getattr(manager, "shutdown", None)
        if not callable(shutdown):
            return
        try:
            await shutdown()
        except Exception:
            logger.warning("AsyncTaskManager shutdown failed during APCoreApp.shutdown()", exc_info=True)

    def _finalize_shutdown(self, report: LifecycleReport, emitter: Any) -> Any:
        event_flush = "not_applicable"
        try:
            if emitter is not None:
                from apcore_kit.runtime import ApCoreEvent

                emitter.emit(ApCoreEvent(
                    event_type="apcore.client.shutdown_resources_completed",
                    module_id="system",
                    timestamp=datetime.now(timezone.utc).isoformat(),
                    severity="info" if report.status == "completed" else "error",
                    data={
                        "operation_id": report.operation_id,
                        "registry_outcome": report.status,
                        "forced_count": sum(row.outcome == "forced_removed" for row in report.modules),
                        "failure_count": sum(row.outcome == "failed" for row in report.modules),
                    },
                ))
                event_flush = "completed" if emitter._shutdown_lifecycle(self._event_flush_timeout_ms) else "timeout"
        finally:
            with self._shutdown_lock:
                already_closed = self._closed
                self._closed = True
            if not already_closed:
                self._release_resources()
        return event_flush

    def _release_resources(self) -> None:
        for detach in self._detach_observers:
            try:
                detach()
            except Exception:
                logger.debug("Observer detach callback raised during APCoreApp.close()", exc_info=True)
        self._detach_observers.clear()

        if self.usage_exporter is not None:
            stop_fn = getattr(self.usage_exporter, "stop", None)
            if callable(stop_fn):
                try:
                    stop_fn()
                except Exception:
                    logger.debug("usage_exporter.stop() raised during APCoreApp.close()", exc_info=True)

        if self.prometheus_server is not None:
            try:
                self.prometheus_server.server_close()
            except Exception:
                logger.debug("prometheus_server.server_close() raised during APCoreApp.close()", exc_info=True)

        if self.task_manager is not None:
            stop_now = getattr(self.task_manager, "stop_reaper_sync", None)
            if callable(stop_now):
                try:
                    stop_now()
                except Exception:
                    logger.debug("task_manager.stop_reaper_sync() raised during APCoreApp.close()", exc_info=True)

        self.executor.close()


def create_app(
    *,
    registry: Registry | None = None,
    config: Any | None = None,
    config_path: str | Path | None = None,
    acl: Any | None = None,
    discover_acl: bool = False,
    authorizer: Any | None = None,
    approval_handler: ApprovalHandler | None = None,
    audit: AuditDeclaration | None = None,
    audit_sink: Any | None = None,
    audit_failure_policy: str | None = None,
    enable_config: bool | None = None,
    enable_runtime: bool | None = None,
    enable_ops: bool | None = None,
    enable_toolkit: bool | None = None,
    enable_sys_modules: bool | None = None,
    enable_metrics: bool = False,
    enable_events: bool = False,
    enable_task_manager: bool = False,
    enable_context_logger: bool = False,
    enable_usage: bool | None = None,
    usage_exporter: Any | None = None,
    candidate_loader: Callable[[str, str | None], Any] | None = None,
    reloader_timeout_ms: int = 5_000,
    reloader_timeout_policy: str = "abort",
    binding_paths: Sequence[str | Path] | None = None,
    trusted_package_prefixes: set[str] | frozenset[str] | None = None,
    prometheus_host: str = "127.0.0.1",
    prometheus_port: int | None = None,
    prometheus_path: str = "/metrics",
    error_code_registry: ErrorCodeRegistry | None = None,
    error_code_authority: OfficialLayerAuthority | None = None,
    admission_guards: Sequence[Any] | None = None,
    resource_factories: Sequence[Any] | None = None,
    unit_of_work_factory: Any | None = None,
    outcome_observers: Sequence[Any] | None = None,
    approval_audit_coordinator: Any | None = None,
    clock: Any | None = None,
    local_zero_config: bool | None = None,
    audit_disabled: bool | None = None,
) -> APCoreApp:
    """Assemble a host application from Core + explicitly requested Kit layers.

    Zero-argument ``create_app()`` is equivalent to ``APCoreApp.local()`` (PG-01):
    zero ACL probing, zero config file I/O, zero automatic system modules,
    ``audit_status='disabled'``, and direct execution of registered capabilities.
    Additional governance and Kit layers are enabled only through explicit arguments.
    """
    if approval_handler is not None and not isinstance(approval_handler, ApprovalHandler):
        raise TypeError("App approval_handler must implement ApprovalHandler (request_approval, verify_approval, consume_approval)")

    # Honor explicit sys_modules / usage declarations in a supplied Config while
    # keeping zero-arg create_app() completely free of system modules (PG-01).
    _declared_sys = (
        bool(config._get_configured("sys_modules.enabled", False))
        if config is not None and callable(getattr(config, "_get_configured", None))
        else False
    )
    _declared_usage = (
        bool(config._get_configured("sys_modules.usage.enabled", False))
        if config is not None and callable(getattr(config, "_get_configured", None))
        else False
    )
    effective_sys_modules = enable_sys_modules if enable_sys_modules is not None else _declared_sys
    effective_usage = enable_usage if enable_usage is not None else _declared_usage

    # Resolve layer activation from explicit flags and supplied layer inputs
    use_config = (
        enable_config
        if enable_config is not None
        else (config is not None or config_path is not None or acl is not None or discover_acl)
    )
    use_runtime = (
        enable_runtime
        if enable_runtime is not None
        else (enable_events or enable_task_manager or candidate_loader is not None)
    )
    use_ops = (
        enable_ops
        if enable_ops is not None
        else (
            effective_sys_modules
            or enable_metrics
            or effective_usage
            or enable_context_logger
            or usage_exporter is not None
            or prometheus_port is not None
        )
    )
    use_toolkit = (
        enable_toolkit
        if enable_toolkit is not None
        else (bool(binding_paths) or prometheus_port is not None)
    )

    # 1. Core Registry & Trusted ErrorCodeRegistry authority
    reg = registry if registry is not None else Registry()
    if error_code_registry is not None and error_code_authority is not None:
        err_reg = error_code_registry
        authority = error_code_authority
    else:
        err_reg, authority = ErrorCodeRegistry.with_authority()

    # 2. Audit truth table (PG-05)
    if is_discarding_audit_sink(audit_sink):
        raise AssemblyConfigError(
            "Discarding audit sinks (including NoopAuditSink) are not valid audit sinks",
            field_name="audit_sink",
        )
    effective_audit_decl: AuditDeclaration
    if audit is not None:
        if audit_disabled is True and audit != "disabled":
            raise AssemblyConfigError("Conflicting audit and audit_disabled arguments", field_name="audit")
        if audit_disabled is False and audit == "disabled":
            raise AssemblyConfigError("Conflicting audit='disabled' and audit_disabled=False", field_name="audit")
        effective_audit_decl = audit
    elif audit_disabled is True:
        effective_audit_decl = "disabled"
    elif audit_disabled is False:
        effective_audit_decl = "best_effort" if audit_failure_policy == "fail_open" else "required"
    else:
        effective_audit_decl = "omitted"

    sink_present = audit_sink is not None
    if effective_audit_decl == "omitted":
        effective_audit_disabled = not sink_present
        effective_audit_policy = audit_failure_policy or "fail_closed"
    elif effective_audit_decl == "disabled":
        if sink_present:
            raise AssemblyConfigError(
                "audit='disabled' conflicts with an explicitly configured audit_sink",
                field_name="audit",
            )
        effective_audit_disabled = True
        effective_audit_policy = audit_failure_policy or "fail_closed"
    elif effective_audit_decl == "required":
        if not sink_present:
            raise AssemblyConfigError(
                "audit='required' requires a real (non-discarding) audit_sink",
                field_name="audit_sink",
            )
        effective_audit_disabled = False
        # Required audit is never downgraded to fail_open: a sink that refuses
        # confirmation must block dispatch before the business side effect.
        effective_audit_policy = "fail_closed"
    elif effective_audit_decl == "best_effort":
        if not sink_present:
            raise AssemblyConfigError(
                "audit='best_effort' requires a real (non-discarding) audit_sink",
                field_name="audit_sink",
            )
        effective_audit_disabled = False
        effective_audit_policy = "fail_open"
    else:
        raise AssemblyConfigError(f"Unknown audit declaration: {effective_audit_decl!r}", field_name="audit")

    # 3. Config & ACL source resolution (PG-04 & AP-02 fail-closed)
    cfg = config
    acl_obj = acl
    effective_authorizer = authorizer
    explicit_acl_root: str | None = None

    if use_config:
        from apcore_kit.config import (
            ACL,
            Config,
            register_config_error_codes,
        )

        register_config_error_codes(err_reg, authority.issue("config"))

        if cfg is None:
            if config_path is not None:
                cfg = Config.load(str(config_path))
            else:
                cfg = Config()

        # 0.35 / 0.3 §3.2: Retired runtime pipeline/middleware config keys MUST fail closed with CONFIG_INVALID.
        # Only a key the host actually declared is retired; the SDK's own
        # namespace defaults must never trigger the check.
        if cfg is not None:
            reject_retired_config_keys(cfg)
            configured_root = (
                cfg._get_configured("acl.root", None)
                if callable(getattr(cfg, "_get_configured", None))
                else None
            )
            if isinstance(configured_root, str) and configured_root.strip():
                explicit_acl_root = configured_root

    # PG-04: Detect conflicting authorization sources (provider, acl, explicit acl.root, discover_acl)
    declared_auth_sources: list[str] = []
    if effective_authorizer is not None:
        declared_auth_sources.append("provider")
    if acl_obj is not None:
        declared_auth_sources.append("acl")
    if explicit_acl_root is not None:
        declared_auth_sources.append("root")
    if discover_acl:
        declared_auth_sources.append("discovery")

    if len(declared_auth_sources) > 1:
        raise AssemblyConfigError(
            f"Conflicting authorization sources: {', '.join(declared_auth_sources)}",
            field_name="authorizer",
        )

    if explicit_acl_root is not None:
        from apcore_kit.config import ACL

        discovered = ACL.discover(cfg)
        if discovered is None:
            raise AssemblyConfigError(
                f"Configured acl.root '{explicit_acl_root}' does not contain a valid ACL policy file",
                field_name="acl.root",
            )
        acl_obj = discovered
    elif discover_acl:
        from apcore_kit.config import ACL, Config

        disc_cfg = cfg if cfg is not None else Config()
        discovered = ACL.discover(disc_cfg)
        if discovered is None:
            raise AssemblyConfigError(
                "Explicit ACL discovery enabled (discover_acl=True) but no valid ACL policy found",
                field_name="discover_acl",
            )
        acl_obj = discovered

    if effective_authorizer is None and acl_obj is not None:
        from apcore_kit.config import ACLAuthorizer

        effective_authorizer = ACLAuthorizer(acl_obj)

    effective_local_zero_config = (
        local_zero_config
        if local_zero_config is not None
        else (effective_authorizer is None)
    )

    settings_provider = None
    startup_redaction = None
    if cfg is not None:
        from apcore_kit.config.executor_settings import compile_executor_settings

        settings_provider = partial(compile_executor_settings, cfg)
        startup_redaction = settings_provider().audit_redaction

    # 4. Runtime layer
    event_emitter: Any | None = None
    reloader: Any | None = None
    if use_runtime:
        from apcore_kit.runtime import (
            EventEmitter,
            ManagedReloader,
            register_runtime_error_codes,
        )

        register_runtime_error_codes(err_reg, authority.issue("runtime"))

        configured_events = (
            cfg._get_configured("sys_modules.events.enabled", True)
            if callable(getattr(cfg, "_get_configured", None)) else True
        )
        if enable_events and configured_events:
            event_emitter = EventEmitter()

        if candidate_loader is not None:
            reloader = ManagedReloader(
                reg,
                candidate_loader=candidate_loader,
                drain_timeout_ms=reloader_timeout_ms,
                timeout_policy=reloader_timeout_policy,
            )

    # 5. Ops layer (metrics, logger, usage, sys_modules)
    metrics_collector: Any | None = None
    context_logger: Any | None = None
    usage_collector: UsageCollector | None = None
    active_usage_exporter: Any | None = usage_exporter
    all_observers: list[Any] = list(outcome_observers or ())
    toggle_state: Any | None = None

    if use_ops:
        from apcore_kit.ops import (
            ContextLogger,
            MetricsCollector,
            MetricsObserver,
            NoopUsageExporter,
            ToggleState,
            register_ops_error_codes,
        )

        register_ops_error_codes(err_reg, authority.issue("ops"))
        toggle_state = ToggleState()

        if enable_metrics:
            metrics_collector = MetricsCollector()
            all_observers.append(MetricsObserver(metrics_collector))

        if enable_context_logger:
            from apcore_kit.ops import RedactionConfig

            context_logger = ContextLogger(
                redaction=RedactionConfig(
                    sensitive_keys=startup_redaction.sensitive_keys,
                    regex_patterns=startup_redaction.compiled_regex_patterns,
                    replacement=startup_redaction.replacement,
                    max_regex_scan_length=startup_redaction.max_regex_scan_length,
                ) if startup_redaction is not None else None
            )

        if effective_usage or active_usage_exporter is not None:
            from apcore_kit.ops.sys_modules import _usage_retention_hours

            usage_collector = UsageCollector(retention_hours=_usage_retention_hours(cfg))
            all_observers.append(UsageObserver(usage_collector))
            if active_usage_exporter is None:
                active_usage_exporter = NoopUsageExporter()

    # 6. Toolkit layer (error codes + optional bindings)
    if use_toolkit:
        from apcore_kit.toolkit import BindingLoader, register_toolkit_error_codes

        register_toolkit_error_codes(err_reg, authority.issue("toolkit"))

        if binding_paths:
            loader = BindingLoader(trusted_package_prefixes=trusted_package_prefixes)
            for bp in binding_paths:
                p = Path(bp)
                if p.is_dir():
                    loader.load_binding_dir(p, reg, config=cfg)
                else:
                    loader.load_and_register(p, reg, config=cfg)

    # 7. Core Executor — validate/topologically order constructor-supplied extensions
    ordered_factories, validated_uow = _order_extension_graph(
        tuple(resource_factories or ()),
        unit_of_work_factory,
        require_dependencies=True,
    )
    registered_guards = tuple(admission_guards or ())
    registered_observers = tuple(all_observers)
    executor = Executor(
        reg,
        authorizer=effective_authorizer,
        settings_provider=settings_provider,
        sync_bridge_timeout_ms=cfg.get("apcore-python.executor.sync_bridge_timeout") if cfg is not None else None,
        approval_handler=approval_handler,
        audit_sink=audit_sink,
        audit_failure_policy=effective_audit_policy,
        clock=clock,
        local_zero_config=effective_local_zero_config,
        audit_disabled=effective_audit_disabled,
        admission_guards=list(registered_guards) or None,
        resource_factories=list(ordered_factories) or None,
        unit_of_work_factory=validated_uow,
        outcome_observers=list(registered_observers) or None,
        approval_audit_coordinator=approval_audit_coordinator,
    )

    # 8. Attach runtime EventEmitter & AsyncTaskManager
    detach_callbacks: list[Callable[[], None]] = []
    if metrics_collector is not None:
        detach_callbacks.append(metrics_collector.attach_registry(reg))
    task_manager: Any | None = None
    if use_runtime:
        from apcore_kit.runtime import AsyncTaskManager, attach_event_emitter

        if event_emitter is not None:
            detach_callbacks.append(attach_event_emitter(event_emitter, registry=reg, executor=executor))
        if enable_task_manager:
            task_manager = AsyncTaskManager(executor=executor)

    # 9. Register ops sys_modules (after reloader & event_emitter exist)
    sys_module_ids: list[str] = []
    if use_ops and effective_sys_modules:
        from apcore_kit.ops import register_sys_modules

        sys_module_ids = register_sys_modules(
            reg,
            config=cfg,
            toggle_state=toggle_state,
            metrics_collector=metrics_collector,
            usage_collector=usage_collector,
            reloader=reloader,
            authorizer=effective_authorizer,
            emitter=event_emitter,
        )

    # 10. Compose ops Prometheus renderer callback into toolkit callback-based HTTP server
    prometheus_server: ThreadingHTTPServer | None = None
    if prometheus_port is not None:
        if not use_ops or not use_toolkit:
            raise ValueError("prometheus_port requires both enable_ops=True and enable_toolkit=True")
        from apcore_kit.ops import render_prometheus_metrics
        from apcore_kit.toolkit import create_prometheus_server

        def _render_cb() -> str:
            return render_prometheus_metrics(metrics_collector, usage_collector) if metrics_collector is not None else ""

        prometheus_server = create_prometheus_server(
            _render_cb,
            host=prometheus_host,
            port=prometheus_port,
            metrics_path=prometheus_path,
            is_ready=lambda: True,
        )

    return APCoreApp(
        registry=reg,
        executor=executor,
        error_code_registry=err_reg,
        config=cfg,
        acl=acl_obj,
        authorizer=effective_authorizer,
        task_manager=task_manager,
        reloader=reloader,
        event_emitter=event_emitter,
        metrics_collector=metrics_collector,
        context_logger=context_logger,
        usage_collector=usage_collector,
        usage_exporter=active_usage_exporter,
        prometheus_server=prometheus_server,
        sys_module_ids=sys_module_ids,
        _detach_observers=detach_callbacks,
        _admission_guards=registered_guards,
        _resource_factories=ordered_factories,
        _unit_of_work_factory=validated_uow,
        _outcome_observers=registered_observers,
    )
