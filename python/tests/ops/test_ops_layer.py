"""Conformance & unit tests for `apcore_kit.ops`."""

from __future__ import annotations

import asyncio
import json
from pathlib import Path
from typing import Any

import pytest
from jsonschema import Draft202012Validator

from apcore.authorizer import DenyAllAuthorizer
from apcore.context import Context, Identity
from apcore.errors import ModuleTimeoutError, ErrorCodeRegistry, ModuleNotFoundError, ModuleReloadConflictError, ReloadFailedError, SchemaValidationError
from apcore_kit.config.errors import ConfigKeyRestrictedError
from apcore.perception import UsageCollector
from apcore.registry.registry import Registry
from apcore_kit.ops import (
    ContextLogger,
    InMemoryAuditStore,
    ManifestFullModule,
    ManifestModule,
    ManifestSearchModule,
    MetricsCollector,
    NoopUsageExporter,
    OPS_ERROR_CODES,
    PeriodicUsageExporter,
    RedactionConfig,
    ReloadModule,
    ToggleFeatureModule,
    ToggleState,
    UpdateConfigModule,
    register_ops_error_codes,
    register_sys_modules,
    render_prometheus_metrics,
)
from tests._kit_fixtures import load_fixture, schemas_dir

REPO_ROOT = Path(__file__).resolve().parents[3]
CONFORMANCE_OPS = REPO_ROOT / "conformance" / "ops"
CONFORMANCE_CONFIG = REPO_ROOT / "conformance" / "config"


class _NoopModule:
    description = "Noop module"
    input_schema: dict[str, Any] = {"type": "object", "properties": {}}
    output_schema: dict[str, Any] = {"type": "object", "properties": {}}

    def execute(self, inputs: dict[str, Any], context: Any = None) -> dict[str, Any]:
        return {}


class _CaptureEmitter:
    def __init__(self) -> None:
        self.events: list[Any] = []

    def emit(self, event: Any) -> None:
        self.events.append(event)


def test_official_layer_error_codes_ops() -> None:
    fixture = json.loads((CONFORMANCE_CONFIG / "official_layer_error_codes.json").read_text(encoding="utf-8"))
    case = next(c for c in fixture["cases"] if c["layer_id"] == "ops")

    registry, authority = ErrorCodeRegistry.with_authority()
    token = authority.issue("ops")
    register_ops_error_codes(registry, token)

    registered_codes = registry.all_codes
    for code in case["expected_codes"]:
        assert code in OPS_ERROR_CODES
        assert code in registered_codes


def test_in_memory_update_config_fixture(tmp_path: Path) -> None:
    fixture = json.loads((CONFORMANCE_OPS / "in_memory_update_config.json").read_text(encoding="utf-8"))
    backing: dict[str, Any] = {"executor": {"default_timeout": 30000}}
    mod = UpdateConfigModule(backing)
    before_files = list(tmp_path.iterdir())

    for case in fixture["cases"]:
        expected = case["expected"]
        if "error_code" in expected:
            with pytest.raises(ConfigKeyRestrictedError) as exc_info:
                mod.execute(case["input"])
            assert exc_info.value.code == expected["error_code"]
        else:
            res = mod.execute(case["input"])
            assert res["success"] is expected["success"]
            assert res["new_value"] == expected["new_value"]
            if "key" in expected:
                assert res["key"] == expected["key"]

    assert list(tmp_path.iterdir()) == before_files


@pytest.mark.parametrize("case", load_fixture("toggle_state_isolation.json")["test_cases"], ids=lambda case: case["id"])
def test_toggle_state_isolation_fixture(case: dict[str, Any]) -> None:
    registries = {name: Registry() for name in case["instances"]}
    states = {name: ToggleState() for name in case["instances"]}
    modules = {name: ToggleFeatureModule(registries[name], states[name]) for name in case["instances"]}
    module_ids = ("executor.math.add", "executor.math.sub")
    for registry in registries.values():
        for module_id in module_ids:
            registry.register(module_id, _NoopModule())

    for operation in case["operations"]:
        instance = operation["instance"]
        action = operation["action"]
        if action == "reload":
            registries[instance].replace("executor.math.add", _NoopModule())
        else:
            assert action in ("enable", "disable")
            modules[instance].execute(
                {"module_id": operation["module_id"], "enabled": action == "enable", "reason": "test"}
            )

    for instance, expected in case["expected_disabled"].items():
        assert states[instance].disabled_modules() == set(expected)
        for module_id in module_ids:
            assert registries[instance].is_enabled(module_id) == (module_id not in expected)


class _OkReloader:
    def __init__(self) -> None:
        self.reloaded: list[str] = []

    async def reload(self, module_id: str, *, timeout_ms: int | None = None) -> Any:
        self.reloaded.append(module_id)

        class _Res:
            outcome = "reloaded"
            reason = None

        return _Res()


@pytest.mark.asyncio
@pytest.mark.parametrize(
    "case",
    [
        case for case in load_fixture("reload_path_filter.json")["test_cases"]
        if not case["id"].startswith("module_lifecycle.control.cannot_reload_self_")
    ],
    ids=lambda case: case["id"],
)
async def test_reload_path_filter_fixture(case: dict[str, Any]) -> None:
    registry = Registry()
    for module_id in case["registered_modules"]:
        registry.register(module_id, _NoopModule())
    audit_store = InMemoryAuditStore()
    reloader = _OkReloader()
    module = ReloadModule(registry, reloader=reloader, audit_store=audit_store)
    expected = case["expected"]

    if "error_code" in expected:
        error_types = {
            "MODULE_RELOAD_CONFLICT": ModuleReloadConflictError,
            "SCHEMA_VALIDATION_ERROR": SchemaValidationError,
        }
        with pytest.raises(error_types[expected["error_code"]]) as error:
            await module.execute(case["input"])
        assert error.value.code == expected["error_code"]
        assert reloader.reloaded == []
        assert audit_store.query() == []
        return

    result = await module.execute(case["input"])
    schema = json.loads((schemas_dir() / "sys-control-reload-module.schema.json").read_text(encoding="utf-8"))
    Draft202012Validator(schema).validate(result)
    targets = expected["reloaded_modules_set"]
    assert result["success"] is expected["success"]
    assert result.get("error") == expected.get("error")
    assert sorted(reloader.reloaded) == sorted(targets)
    assert result["module_id"] == case["input"].get("module_id")
    assert sorted(result.get("reloaded_modules", [result["module_id"]])) == sorted(targets)
    assert set(registry.list()) == set(case["registered_modules"])
    if "audit_target_module_ids_set" in expected:
        entries = audit_store.query()
        assert sorted(entry.target_module_id for entry in entries) == sorted(expected["audit_target_module_ids_set"])
        for module_id in expected["audit_target_module_ids_set"]:
            assert [entry.target_module_id for entry in audit_store.query(module_id=module_id)] == [module_id]
        if expected.get("audit_correlation_ids_are_equal_and_non_empty"):
            correlation_ids = {entry.correlation_id for entry in entries}
            assert len(correlation_ids) == 1 and all(correlation_ids)
            await module.execute(case["input"])
            groups = [
                {entry.correlation_id for entry in audit_store.query(module_id=module_id)}
                for module_id in expected["audit_target_module_ids_set"]
            ]
            assert len(groups[0]) == 2 and all(groups[0])
            assert all(group == groups[0] for group in groups)
            target = expected["audit_target_module_ids_set"][0]
            await module.execute({"module_id": target})
            assert {entry.correlation_id for entry in audit_store.query(module_id=target)} == groups[0] | {""}


@pytest.mark.asyncio
async def test_contextual_audit_fixture() -> None:
    fixture = json.loads((CONFORMANCE_OPS / "contextual_audit.json").read_text(encoding="utf-8"))

    for case in fixture["test_cases"]:
        reg = Registry()
        reg.register("risky.module", _NoopModule())
        reg.register("executor.email.send", _NoopModule())
        emitter = _CaptureEmitter()
        audit_store = None if case.get("audit_store") is None else InMemoryAuditStore()

        ctx_spec = case["context"]
        ident_spec = ctx_spec.get("identity")
        identity = None
        if ident_spec is not None:
            attrs = {k: v for k, v in ident_spec.items() if k not in ("id", "type", "roles")}
            identity = Identity(
                id=ident_spec["id"],
                type=ident_spec["type"],
                roles=tuple(ident_spec.get("roles", ())),
                attrs=attrs,
            )
        ctx = Context.create(identity=identity)
        ctx.caller_id = ctx_spec.get("caller_id")

        mod_id = case["module_id"]
        if mod_id == "system.control.update_config":
            mod: Any = UpdateConfigModule({"executor": {"default_timeout": 30000}}, audit_store=audit_store, emitter=emitter)
            mod.execute(case["input"], ctx)
        elif mod_id == "system.control.toggle_feature":
            mod = ToggleFeatureModule(reg, ToggleState(), audit_store=audit_store, emitter=emitter)
            toggle_res = mod.execute(case["input"], ctx)
            assert set(toggle_res.keys()) == {"success", "module_id", "enabled"}
        elif mod_id == "system.control.reload_module":
            mod = ReloadModule(reg, reloader=_OkReloader(), audit_store=audit_store, emitter=emitter)
            reload_res = await mod.execute(case["input"], ctx)
            assert reload_res["success"] is True
            assert reload_res["module_id"] == case["input"]["module_id"]
            assert "reloaded_modules" not in reload_res
            assert "error" not in reload_res

        assert len(emitter.events) == 1
        evt = emitter.events[0]
        expected = case["expected"]
        assert evt.event_type == expected["event_type"]
        for k, v in expected.get("data_contains", {}).items():
            assert evt.data[k] == v, f"Case {case['id']} key {k}: {evt.data[k]} != {v}"
        for forbidden in expected.get("data_must_not_contain_keys", ()):
            assert forbidden not in evt.data
        for forbidden_ident in expected.get("identity_must_not_contain_keys", ()):
            assert forbidden_ident not in evt.data.get("identity", {})


def test_prometheus_metrics_and_context_logger_redaction() -> None:
    fixture = json.loads((CONFORMANCE_OPS / "prometheus_metrics.json").read_text(encoding="utf-8"))
    case = fixture["test_cases"][0]
    state = case["input"]["collector_state"]

    collector = MetricsCollector()
    for _ in range(state["apcore_module_calls_total"]):
        collector.record_call("demo.op", status="success")
    for _ in range(state["apcore_module_errors_total"]):
        collector.record_error("demo.op", "MODULE_EXECUTE_ERROR")
    for obs in state["apcore_module_duration_seconds_observations"]:
        collector.observe_duration("demo.op", obs)

    rendered = render_prometheus_metrics(collector)
    expected = case["expected"]
    assert expected["format"] == "prometheus_text"
    for required_metric in expected["output_contains"]:
        assert f"# TYPE {required_metric} " in rendered
    assert rendered.endswith("\n")

    # ContextLogger protects trace_id while redacting secrets
    redaction = RedactionConfig.from_raw(regex_patterns=[r"sk-[a-z0-9]+"])
    clog = ContextLogger(redaction=redaction)
    ctx = Context.create()
    ctx.caller_id = "ops-user"
    logged = clog.info("test", context=ctx, api_secret="s3cr3t", note="sk-live1234", safe="ok")
    assert logged["trace_id"] == ctx.trace_id
    assert logged["caller_id"] == "ops-user"
    assert logged["api_secret"] == "***REDACTED***"
    assert logged["note"] == "***REDACTED***"
    assert logged["safe"] == "ok"


@pytest.mark.asyncio
async def test_usage_exporter_fixture() -> None:
    noop = NoopUsageExporter()
    noop.export({"modules": [{"module_id": "executor.math.add", "calls": 5}]})
    noop.shutdown()

    collector = UsageCollector()
    collector.record_call("executor.math.add", is_error=False, duration_ms=12.0)
    collector.record_call("executor.math.add", is_error=False, duration_ms=8.0)

    exported: list[dict[str, Any]] = []
    shutdown_count = [0]

    class _MemExporter:
        def export(self, summary: dict[str, Any]) -> None:
            exported.append(summary)

        def shutdown(self) -> None:
            shutdown_count[0] += 1

    periodic = PeriodicUsageExporter(collector, _MemExporter(), interval_seconds=0.02, period="1h")
    await periodic.start()
    deadline = asyncio.get_running_loop().time() + 2
    while len(exported) < 2 and asyncio.get_running_loop().time() < deadline:
        await asyncio.sleep(0.01)
    await periodic.stop()
    await periodic.stop()  # idempotent

    assert len(exported) >= 2
    assert shutdown_count[0] == 1


def test_register_sys_modules_registers_all_ten_modules() -> None:
    reg = Registry()
    registered = register_sys_modules(reg)
    assert len(registered) == 10
    assert "system.control.update_config" in registered
    assert "system.control.toggle_feature" in registered
    assert "system.control.reload_module" in registered
    assert "system.health.module" in registered
    assert "system.manifest.module" in registered
    assert "system.manifest.full" in registered
    assert "system.usage.module" in registered


@pytest.mark.asyncio
async def test_ops_hardening_nested_redaction_visibility_and_reloader_truthiness() -> None:
    # 1. Nested sensitive redaction (system_modules_hardening.json) + apcore.* restricted prefix
    audit = InMemoryAuditStore()
    emitter = _CaptureEmitter()
    backing = {
        "example": {
            "profile": {
                "name": "North",
                "members": [{"member_code": "sample-a", "api_token": "tok-old"}],
            }
        }
    }
    uc = UpdateConfigModule(
        backing,
        audit_store=audit,
        emitter=emitter,
        sensitive_keys=("example.profile.members.member_code",),
    )
    with pytest.raises(ConfigKeyRestrictedError):
        uc.execute({"key": "apcore.acl.default_effect", "value": "allow"})

    res = uc.execute(
        {
            "key": "example.profile",
            "value": {
                "name": "South",
                "members": [{"member_code": "sample-b", "api_token": "tok-new"}],
            },
        }
    )
    assert res["old_value"] == {
        "name": "North",
        "members": [{"member_code": "***REDACTED***", "api_token": "***REDACTED***"}],
    }
    assert res["new_value"] == {
        "name": "South",
        "members": [{"member_code": "***REDACTED***", "api_token": "***REDACTED***"}],
    }
    assert audit.query()[0].change["new_value"] == res["new_value"]
    assert emitter.events[0].data["new_value"] == res["new_value"]

    # 2. Manifest visibility filtering & canonical wire shapes
    reg = Registry()
    reg.register("secret.mod", _NoopModule())
    deny = DenyAllAuthorizer()
    search_denied = ManifestSearchModule(reg, authorizer=deny).execute({})
    assert search_denied == {"items": [], "next_cursor": None}
    full_denied = ManifestFullModule(reg, authorizer=deny).execute({})
    assert full_denied == {"project_name": "apcore", "module_count": 0, "modules": []}
    with pytest.raises(ModuleNotFoundError):
        ManifestModule(reg, authorizer=deny).execute({"module_id": "secret.mod"})

    # 3. ReloadModule without a reloader MUST fail with RELOAD_FAILED and emit zero events
    reload_emitter = _CaptureEmitter()
    reload_mod = ReloadModule(reg, reloader=None, emitter=reload_emitter)
    with pytest.raises(ReloadFailedError):
        await reload_mod.execute({"module_id": "secret.mod"})
    assert reload_emitter.events == []

    # 4. ReloadModule refuses to self-reload system.* modules
    from apcore.errors import InvalidInputError

    ok_rel = _OkReloader()
    reload_ok = ReloadModule(reg, reloader=ok_rel)
    with pytest.raises(InvalidInputError):
        await reload_ok.execute({"module_id": "system.control.reload_module"})


@pytest.mark.asyncio
async def test_app_update_config_changes_the_next_call_timeout() -> None:
    import asyncio as _asyncio

    from apcore.approval import InMemoryApprovalHandler
    from apcore.audit import InMemoryAuditSink
    from apcore.authorizer import AllowAllAuthorizer
    from apcore.context import Context
    from apcore.module import ModuleAnnotations
    from apcore_kit.app import create_app
    from apcore_kit.config import Config

    from apcore.clock import FakeClock

    clock = FakeClock()
    started = _asyncio.Event()
    release = _asyncio.Event()

    class SlowModule:
        description = "Sleep past the configured timeout"
        input_schema: dict[str, Any] = {"type": "object", "properties": {}}
        output_schema: dict[str, Any] = {"type": "object"}
        annotations = ModuleAnnotations()

        async def execute(self, inputs: dict[str, Any], context: Any = None) -> dict[str, Any]:
            started.set()
            await release.wait()
            return {"ok": True}

    config = Config()
    config.set("executor.default_timeout", 30_000)
    audit_sink = InMemoryAuditSink()
    app = create_app(
        config=config,
        authorizer=AllowAllAuthorizer(),
        audit_sink=audit_sink,
        approval_handler=InMemoryApprovalHandler(default_decision="approved"),
        enable_sys_modules=True,
        enable_runtime=False,
        enable_toolkit=False,
        enable_metrics=False,
        enable_task_manager=False,
        enable_context_logger=False,
    )
    app.registry.register("demo.slow", SlowModule())
    context = Context.create()

    updated = await app.executor.call_async(
        "system.control.update_config",
        {"key": "executor.default_timeout", "value": 50, "reason": "test"},
        context,
    )
    assert updated["success"] is True
    assert config.get("executor.default_timeout") == 50
    assert len(audit_sink.records) == 2
    assert all(record.redacted_inputs["value"] == "***REDACTED***" for record in audit_sink.records)

    started.clear()
    pending = _asyncio.create_task(app.executor.call_async("demo.slow", {}, Context.create(clock=clock)))
    await _asyncio.wait_for(started.wait(), timeout=2)
    clock.advance(50)
    with pytest.raises(ModuleTimeoutError):
        await pending
    release.set()


@pytest.mark.asyncio
async def test_app_update_config_does_not_change_an_in_flight_call() -> None:
    import asyncio as _asyncio

    from apcore.approval import InMemoryApprovalHandler
    from apcore.audit import InMemoryAuditSink
    from apcore.authorizer import AllowAllAuthorizer
    from apcore.context import Context
    from apcore.module import ModuleAnnotations
    from apcore_kit.app import create_app
    from apcore_kit.config import Config

    from apcore.clock import FakeClock

    clock = FakeClock()
    started = _asyncio.Event()
    release = _asyncio.Event()

    class SlowModule:
        description = "Sleep past the original timeout"
        input_schema: dict[str, Any] = {"type": "object", "properties": {}}
        output_schema: dict[str, Any] = {"type": "object"}
        annotations = ModuleAnnotations()

        async def execute(self, inputs: dict[str, Any], context: Any = None) -> dict[str, Any]:
            started.set()
            await release.wait()
            return {"ok": True}

    config = Config()
    config.set("executor.default_timeout", 30_000)
    app = create_app(
        config=config,
        authorizer=AllowAllAuthorizer(),
        audit_sink=InMemoryAuditSink(),
        approval_handler=InMemoryApprovalHandler(default_decision="approved"),
        enable_sys_modules=True,
        enable_runtime=False,
        enable_toolkit=False,
        enable_metrics=False,
        enable_task_manager=False,
        enable_context_logger=False,
    )
    app.registry.register("demo.slow", SlowModule())
    context = Context.create()

    in_flight = _asyncio.create_task(app.executor.call_async("demo.slow", {}, Context.create(clock=clock)))
    await _asyncio.wait_for(started.wait(), timeout=2)
    await app.executor.call_async(
        "system.control.update_config",
        {"key": "executor.default_timeout", "value": 20, "reason": "test"},
        context,
    )
    # The started call captured the original timeout.
    release.set()
    assert (await in_flight) == {"ok": True}
    started.clear()
    release.clear()
    pending = _asyncio.create_task(app.executor.call_async("demo.slow", {}, Context.create(clock=clock)))
    await _asyncio.wait_for(started.wait(), timeout=2)
    clock.advance(20)
    with pytest.raises(ModuleTimeoutError):
        await pending
    release.set()


@pytest.mark.asyncio
async def test_app_usage_and_metrics_record_governed_execution_duration() -> None:
    from apcore import AllowAllAuthorizer, Context, FakeClock, InMemoryAuditSink
    from apcore_kit.app import create_app

    clock = FakeClock()

    class TimedModule:
        description = "Advance the injected clock during dispatch"
        input_schema = output_schema = {"type": "object"}

        async def execute(self, inputs, context):
            clock.advance(12)
            return {"ok": True}

    app = create_app(
        authorizer=AllowAllAuthorizer(),
        audit_sink=InMemoryAuditSink(),
        enable_toolkit=False,
        enable_metrics=True,
        enable_usage=True,
    )
    try:
        app.registry.register("demo.timed", TimedModule())
        assert await app.call_async("demo.timed", {}, Context.create(clock=clock)) == {"ok": True}
        assert app.metrics_collector.get_avg_latency_ms("demo.timed") == pytest.approx(12)
        assert app.usage_collector.get_module("demo.timed").avg_latency_ms == pytest.approx(12)
    finally:
        await app.shutdown()
