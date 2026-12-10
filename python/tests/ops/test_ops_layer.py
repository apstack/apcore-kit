"""Conformance & unit tests for `apcore_kit.ops`."""

from __future__ import annotations

import asyncio
import json
from pathlib import Path
from typing import Any

import pytest

from apcore.authorizer import DenyAllAuthorizer
from apcore.context import Context, Identity
from apcore.errors import (
    ModuleTimeoutError,
    ConfigKeyRestrictedError,
    ErrorCodeRegistry,
    ModuleNotFoundError,
    ModuleReloadConflictError,
    ReloadFailedError,
    SchemaValidationError,
)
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
    is_module_disabled,
    register_ops_error_codes,
    register_sys_modules,
    render_prometheus_metrics,
)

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
    fixture = json.loads((CONFORMANCE_CONFIG / "official_layer_error_codes.json").read_text())
    case = next(c for c in fixture["cases"] if c["layer_id"] == "ops")

    registry, authority = ErrorCodeRegistry.with_authority()
    token = authority.issue("ops")
    register_ops_error_codes(registry, token)

    registered_codes = registry.all_codes
    for code in case["expected_codes"]:
        assert code in OPS_ERROR_CODES
        assert code in registered_codes


def test_in_memory_update_config_fixture(tmp_path: Path) -> None:
    fixture = json.loads((CONFORMANCE_OPS / "in_memory_update_config.json").read_text())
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


def test_toggle_state_isolation_fixture() -> None:
    fixture = json.loads((CONFORMANCE_OPS / "toggle_state_isolation.json").read_text())

    for case in fixture["test_cases"]:
        registries = {name: Registry() for name in case["instances"]}
        states = {name: ToggleState() for name in case["instances"]}
        modules = {name: ToggleFeatureModule(registries[name], states[name]) for name in case["instances"]}

        for reg in registries.values():
            reg.register("executor.math.add", _NoopModule())
            reg.register("executor.math.sub", _NoopModule())

        for op in case["operations"]:
            inst = op["instance"]
            action = op["action"]
            if action == "disable":
                modules[inst].execute({"module_id": op["module_id"], "enabled": False, "reason": "test"})
            elif action == "enable":
                modules[inst].execute({"module_id": op["module_id"], "enabled": True, "reason": "test"})
            elif action == "reload":
                registries[inst].unregister("executor.math.add")
                registries[inst].register("executor.math.add", _NoopModule())

        for inst, expected_list in case["expected_disabled"].items():
            for mid in ("executor.math.add", "executor.math.sub"):
                assert is_module_disabled(mid, states[inst]) == (mid in expected_list)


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
async def test_reload_path_filter_fixture() -> None:
    fixture = json.loads((CONFORMANCE_OPS / "reload_path_filter.json").read_text())

    for case in fixture["test_cases"]:
        reg = Registry()
        for mid in case["registered_modules"]:
            reg.register(mid, _NoopModule())
        audit_store = InMemoryAuditStore()
        mod = ReloadModule(reg, reloader=_OkReloader(), audit_store=audit_store)
        expected = case["expected"]

        if "error_code" in expected:
            err_cls = (
                ModuleReloadConflictError
                if expected["error_code"] == "MODULE_RELOAD_CONFLICT"
                else SchemaValidationError
            )
            with pytest.raises(err_cls) as exc_info:
                await mod.execute(case["input"])
            assert exc_info.value.code == expected["error_code"]
        else:
            res = await mod.execute(case["input"])
            assert res["success"] is expected["success"]
            assert "error" not in res
            if "module_id" in case["input"]:
                assert res["module_id"] == case["input"]["module_id"]
                assert "reloaded_modules" not in res
                assert {res["module_id"]} == set(expected["reloaded_modules_set"])
            else:
                assert res["module_id"] is None
                assert set(res["reloaded_modules"]) == set(expected["reloaded_modules_set"])
            if "audit_target_module_ids_set" in expected:
                entries = audit_store.query()
                assert {e.target_module_id for e in entries} == set(expected["audit_target_module_ids_set"])
                cids = {e.correlation_id for e in entries}
                assert len(cids) == 1 and next(iter(cids)) != ""


@pytest.mark.asyncio
async def test_contextual_audit_fixture() -> None:
    fixture = json.loads((CONFORMANCE_OPS / "contextual_audit.json").read_text())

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
    fixture = json.loads((CONFORMANCE_OPS / "prometheus_metrics.json").read_text())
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
    for required_metric in case["expected"]["output_contains"]:
        assert required_metric in rendered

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
    await asyncio.sleep(0.085)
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

    from apcore.approval import AutoApproveHandler
    from apcore.context import Context
    from apcore.module import ModuleAnnotations
    from apcore_kit.app import create_app
    from apcore_kit.config import Config

    class SlowModule:
        description = "Sleep past the configured timeout"
        input_schema: dict[str, Any] = {"type": "object", "properties": {}}
        output_schema: dict[str, Any] = {"type": "object"}
        annotations = ModuleAnnotations()

        async def execute(self, inputs: dict[str, Any], context: Any = None) -> dict[str, Any]:
            await _asyncio.sleep(0.2)
            return {"ok": True}

    config = Config()
    config.set("executor.default_timeout", 30_000)
    app = create_app(
        config=config,
        approval_handler=AutoApproveHandler(),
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

    with pytest.raises(ModuleTimeoutError):
        await app.executor.call_async("demo.slow", {}, Context.create())


@pytest.mark.asyncio
async def test_app_update_config_does_not_change_an_in_flight_call() -> None:
    import asyncio as _asyncio

    from apcore.approval import AutoApproveHandler
    from apcore.context import Context
    from apcore.module import ModuleAnnotations
    from apcore_kit.app import create_app
    from apcore_kit.config import Config

    class SlowModule:
        description = "Sleep past the original timeout"
        input_schema: dict[str, Any] = {"type": "object", "properties": {}}
        output_schema: dict[str, Any] = {"type": "object"}
        annotations = ModuleAnnotations()

        async def execute(self, inputs: dict[str, Any], context: Any = None) -> dict[str, Any]:
            await _asyncio.sleep(0.15)
            return {"ok": True}

    config = Config()
    config.set("executor.default_timeout", 30_000)
    app = create_app(
        config=config,
        approval_handler=AutoApproveHandler(),
        enable_runtime=False,
        enable_toolkit=False,
        enable_metrics=False,
        enable_task_manager=False,
        enable_context_logger=False,
    )
    app.registry.register("demo.slow", SlowModule())
    context = Context.create()

    in_flight = _asyncio.create_task(app.executor.call_async("demo.slow", {}, Context.create()))
    await _asyncio.sleep(0.02)
    await app.executor.call_async(
        "system.control.update_config",
        {"key": "executor.default_timeout", "value": 20, "reason": "test"},
        context,
    )
    # The started call captured the original timeout.
    assert (await in_flight) == {"ok": True}
    with pytest.raises(ModuleTimeoutError):
        await app.executor.call_async("demo.slow", {}, Context.create())
