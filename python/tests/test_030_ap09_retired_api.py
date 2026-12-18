"""AP-09 & §3.2 retirement verification for APCore Kit 0.3 Python."""

from __future__ import annotations

import pytest

import apcore
import apcore_kit.app as kit_app
import apcore_kit.config as kit_config
import apcore_kit.core as kit_core
import apcore_kit.ops as kit_ops
import apcore_kit.runtime as kit_runtime
from apcore.errors import InvalidInputError
from apcore_kit.app import create_app
from apcore_kit.config import Config
from apcore_kit.ops import LoggingObserver, MetricsCollector, MetricsObserver, UsageCollector, UsageObserver


def test_kit_retired_middleware_and_factory_exports_are_absent() -> None:
    for name in ("CircuitBreakerMiddleware", "RetryMiddleware", "LoggingMiddleware", "builtin_middleware_factories"):
        assert not hasattr(kit_runtime, name), f"Retired apcore_kit.runtime.{name} must not exist"
    for name in ("MetricsMiddleware", "ObsLoggingMiddleware", "UsageMiddleware"):
        assert not hasattr(kit_ops, name), f"Retired apcore_kit.ops.{name} must not exist"
    for name in ("MiddlewareFactoryRegistry", "compile_pipeline_config", "build_strategy_from_config"):
        assert not hasattr(kit_config, name), f"Retired apcore_kit.config.{name} must not exist"
    assert not hasattr(kit_app, "register_builtin_middleware_factories")


def test_kit_core_reexports_share_exact_identity_with_core() -> None:
    assert kit_core.Registry is apcore.Registry
    assert kit_core.Executor is apcore.Executor
    assert kit_core.APCore is apcore.APCore
    assert kit_core.ApprovalHandler is apcore.ApprovalHandler
    assert kit_core.capability is apcore.capability


@pytest.mark.parametrize("retired_key", ["mcp.pipeline", "mcp.middleware", "pipeline", "middleware"])
def test_create_app_rejects_retired_config_keys_with_config_invalid(retired_key: str) -> None:
    cfg = Config()
    cfg.set(retired_key, {"strategy": "custom"} if "pipeline" in retired_key else [{"type": "retry"}])
    with pytest.raises(InvalidInputError) as exc_info:
        create_app(config=cfg, local_zero_config=True, audit_disabled=True)
    assert exc_info.value.code == "CONFIG_INVALID"
    assert retired_key in str(exc_info.value)


@pytest.mark.parametrize("retired_key", ["mcp.pipeline", "mcp.middleware", "pipeline", "middleware"])
@pytest.mark.parametrize("declared", [[], None])
def test_create_app_rejects_an_explicit_empty_or_null_retired_key(retired_key: str, declared: object) -> None:
    # A caller who wrote the key at all is using the retired surface. The
    # namespace default must not trigger this (see the test below), but an
    # explicit empty array or null is still a declaration.
    cfg = Config()
    cfg.set(retired_key, declared)
    with pytest.raises(InvalidInputError) as exc_info:
        create_app(config=cfg, local_zero_config=True, audit_disabled=True)
    assert exc_info.value.code == "CONFIG_INVALID"


def test_create_app_start_succeeds_with_undeclared_retired_keys() -> None:
    # The SDK's own namespace defaults still populate ``mcp.middleware`` for
    # lookup purposes; only a declared key is retired.
    app = create_app(local_zero_config=True, audit_disabled=True)
    assert app is not None


def test_kit_observers_wire_end_to_end_via_create_app() -> None:
    logs: list[dict] = []

    class _CaptureLogger:
        def _emit(self, level, message, fields, context, redaction=None):
            logs.append({"level": level, "message": message, "fields": fields})

    metrics = MetricsCollector()
    usage = UsageCollector()
    app = create_app(
        enable_config=False,
        enable_ops=False,
        enable_runtime=False,
        enable_toolkit=False,
        local_zero_config=True,
        audit_disabled=True,
        outcome_observers=[
            MetricsObserver(metrics),
            UsageObserver(usage),
            LoggingObserver(context_logger=_CaptureLogger()),  # type: ignore[arg-type]
        ],
    )

    class _Echo:
        input_schema = {"type": "object"}
        output_schema = {"type": "object"}
        description = "echo"

        def execute(self, inputs, context):
            return {"ok": True}

    app.registry.register("demo.echo", _Echo())
    assert app.call("demo.echo", {}) == {"ok": True}
    assert metrics.get_call_counts("demo.echo") == (1, 0)
    stats = usage.get_module_stats()
    assert any(s.module_id == "demo.echo" and s.success_count == 1 for s in stats)
    assert len(logs) == 1
    assert logs[0]["fields"]["module_id"] == "demo.echo"
