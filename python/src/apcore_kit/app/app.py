"""Top-level host composition layer (`apcore_kit.app`).

Composes Core (`apcore`) with optional Kit host layers (`config`, `runtime`,
`ops`, `toolkit`) without introducing any `config <-> runtime` or
`ops <-> toolkit` dependency edge or importing any caller surface
(`mcp`, `a2a`, `cli`, `packs`).
"""

from __future__ import annotations

import logging
from collections.abc import Callable, Sequence
from dataclasses import dataclass, field
from http.server import ThreadingHTTPServer
from pathlib import Path
from typing import Any

from apcore.context import Context
from apcore.errors import ErrorCodeRegistry, OfficialLayerAuthority
from apcore.executor import Executor
from apcore.perception import UsageCollector, UsageMiddleware
from apcore.registry import Registry

__all__ = [
    "APCoreApp",
    "create_app",
    "register_builtin_middleware_factories",
]

logger = logging.getLogger(__name__)


def register_builtin_middleware_factories(registry: Any) -> Any:
    """Register `runtime` dependency-free middleware factory callbacks into `config.MiddlewareFactoryRegistry`."""
    from apcore_kit.runtime import builtin_middleware_factories

    for name, factory in builtin_middleware_factories().items():
        registry.register(name, factory, overwrite=True)
    return registry


@dataclass
class APCoreApp:
    """Composed host application container returned by :func:`create_app`."""

    registry: Registry
    executor: Executor
    error_code_registry: ErrorCodeRegistry
    config: Any | None = None
    acl: Any | None = None
    authorizer: Any | None = None
    middleware_factory_registry: Any | None = None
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

    def render_prometheus_metrics(self) -> str:
        """Render Prometheus text exposition from ``metrics_collector``, or empty string if disabled."""
        if self.metrics_collector is None:
            return ""
        from apcore_kit.ops import render_prometheus_metrics as _render

        return _render(self.metrics_collector)

    def close(self) -> None:
        """Release attached observers, stop background exporters, and close any bound HTTP listener."""
        if self._closed:
            return
        self._closed = True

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


def create_app(
    *,
    registry: Registry | None = None,
    config: Any | None = None,
    config_path: str | Path | None = None,
    acl: Any | None = None,
    authorizer: Any | None = None,
    approval_handler: Any | None = None,
    audit_sink: Any | None = None,
    audit_failure_policy: str = "fail_closed",
    governed: bool = False,
    enable_config: bool = True,
    enable_runtime: bool = True,
    enable_ops: bool = True,
    enable_toolkit: bool = True,
    enable_sys_modules: bool = True,
    enable_metrics: bool = True,
    enable_events: bool = True,
    enable_task_manager: bool = True,
    enable_context_logger: bool = True,
    enable_usage: bool = False,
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
    middlewares: Sequence[Any] | None = None,
    pipeline_config: dict[str, Any] | None = None,
) -> APCoreApp:
    """Assemble a full-stack host application from Core + enabled Kit layers.

    - Mints ``OfficialLayerToken`` capabilities from ``ErrorCodeRegistry.with_authority()``
      and registers error codes for every enabled official layer.
    - Registers ``runtime``'s dependency-free middleware factory callbacks into
      ``config.MiddlewareFactoryRegistry`` without coupling ``config`` and ``runtime``.
    - Composes ``ops.render_prometheus_metrics`` into ``toolkit.create_prometheus_server``
      when ``prometheus_port`` is provided, without coupling ``ops`` and ``toolkit``.
    """
    # 1. Core Registry & Trusted ErrorCodeRegistry authority
    reg = registry if registry is not None else Registry()
    if error_code_registry is not None and error_code_authority is not None:
        err_reg = error_code_registry
        authority = error_code_authority
    else:
        err_reg, authority = ErrorCodeRegistry.with_authority()

    # 2. Config layer
    cfg = config
    acl_obj = acl
    effective_authorizer = authorizer
    mw_factory_registry: Any | None = None
    compiled_strategy: Any | None = None

    if enable_config:
        from apcore_kit.config import (
            ACLAuthorizer,
            Config,
            MiddlewareFactoryRegistry,
            PipelineCompileOptions,
            compile_pipeline_config,
            register_config_error_codes,
        )

        register_config_error_codes(err_reg, authority.issue("config"))

        if cfg is None:
            if config_path is not None:
                cfg = Config.load(config_path=str(config_path))
            else:
                cfg = Config()

        mw_factory_registry = MiddlewareFactoryRegistry()

        if effective_authorizer is None and acl_obj is not None:
            effective_authorizer = ACLAuthorizer(acl_obj)

        raw_pipeline = pipeline_config
        if raw_pipeline is None and cfg is not None:
            cfg_pipeline = cfg.get("mcp.pipeline")
            if not isinstance(cfg_pipeline, dict):
                # PROTOCOL_SPEC §5.16 requirements 6-7: the loaded top-level
                # `pipeline:` section must reach the strategy the executor
                # runs, not only the `mcp.pipeline` alias.
                cfg_pipeline = cfg.get("pipeline")
            if isinstance(cfg_pipeline, dict):
                raw_pipeline = cfg_pipeline
        if raw_pipeline is not None:
            compile_res = compile_pipeline_config(
                raw_pipeline,
                options=PipelineCompileOptions(
                    governed=governed,
                    strategy_kwargs={"registry": reg, "config": cfg},
                ),
            )
            compiled_strategy = compile_res.strategy

    # 3. Runtime layer
    event_emitter: Any | None = None
    reloader: Any | None = None
    if enable_runtime:
        from apcore_kit.runtime import (
            EventEmitter,
            ManagedReloader,
            register_runtime_error_codes,
        )

        register_runtime_error_codes(err_reg, authority.issue("runtime"))

        if mw_factory_registry is not None:
            register_builtin_middleware_factories(mw_factory_registry)

        if enable_events:
            event_emitter = EventEmitter()

        if candidate_loader is not None:
            reloader = ManagedReloader(
                reg,
                candidate_loader=candidate_loader,
                drain_timeout_ms=reloader_timeout_ms,
                timeout_policy=reloader_timeout_policy,
            )

    # 4. Ops layer (metrics, logger, usage, sys_modules)
    metrics_collector: Any | None = None
    context_logger: Any | None = None
    usage_collector: UsageCollector | None = None
    active_usage_exporter: Any | None = usage_exporter
    all_middlewares: list[Any] = list(middlewares or ())
    toggle_state: Any | None = None

    if enable_ops:
        from apcore_kit.ops import (
            ContextLogger,
            MetricsCollector,
            MetricsMiddleware,
            NoopUsageExporter,
            ToggleState,
            register_ops_error_codes,
        )

        register_ops_error_codes(err_reg, authority.issue("ops"))
        toggle_state = ToggleState()

        if enable_metrics:
            metrics_collector = MetricsCollector()
            all_middlewares.append(MetricsMiddleware(metrics_collector))

        if enable_context_logger:
            context_logger = ContextLogger()

        if enable_usage or active_usage_exporter is not None:
            usage_collector = UsageCollector()
            all_middlewares.append(UsageMiddleware(usage_collector))
            if active_usage_exporter is None:
                active_usage_exporter = NoopUsageExporter()

    # 5. Toolkit layer (error codes + optional bindings)
    if enable_toolkit:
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

    # 6. Core Executor
    executor = Executor(
        reg,
        strategy=compiled_strategy,
        middlewares=all_middlewares or None,
        acl=acl_obj if effective_authorizer is None else None,
        authorizer=effective_authorizer,
        config=cfg,
        approval_handler=approval_handler,
        audit_sink=audit_sink,
        audit_failure_policy=audit_failure_policy,
        governed=governed,
        toggle_state=toggle_state,
    )

    # 7. Attach runtime EventEmitter & AsyncTaskManager
    detach_callbacks: list[Callable[[], None]] = []
    task_manager: Any | None = None
    if enable_runtime:
        from apcore_kit.runtime import AsyncTaskManager, attach_event_emitter

        if event_emitter is not None:
            detach_callbacks.append(attach_event_emitter(event_emitter, registry=reg, executor=executor))
        if enable_task_manager:
            task_manager = AsyncTaskManager(executor=executor)

    # 8. Register ops sys_modules (after reloader & event_emitter exist)
    sys_module_ids: list[str] = []
    if enable_ops and enable_sys_modules:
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

    # 9. Compose ops Prometheus renderer callback into toolkit callback-based HTTP server
    prometheus_server: ThreadingHTTPServer | None = None
    if prometheus_port is not None:
        if not enable_ops or not enable_toolkit:
            raise ValueError("prometheus_port requires both enable_ops=True and enable_toolkit=True")
        from apcore_kit.ops import render_prometheus_metrics
        from apcore_kit.toolkit import create_prometheus_server

        def _render_cb() -> str:
            return render_prometheus_metrics(metrics_collector) if metrics_collector is not None else ""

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
        middleware_factory_registry=mw_factory_registry,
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
    )
