"""Drive the retained system module hardening fixtures against Kit's modules."""

from __future__ import annotations

import asyncio
import json
from typing import Any

import pytest
from jsonschema import Draft202012Validator
from referencing import Registry as SchemaRegistry
from referencing import Resource

from apcore.approval import InMemoryApprovalHandler
from apcore.audit import InMemoryAuditSink
from apcore.authorizer import AllowAllAuthorizer
from apcore.context import Context, Identity
from apcore.errors import ModuleError
from apcore.module import ModuleAnnotations
from apcore.registry import Registry
from apcore_kit.app import create_app
from apcore_kit.config import Config
from apcore_kit.ops import (
    HealthModule,
    HealthSummaryModule,
    ToggleState,
    InMemoryAuditStore,
    MetricsCollector,
    SysModuleRegistrationError,
    UsageCollector,
    register_sys_modules,
    render_prometheus_metrics,
)
from tests._kit_fixtures import load_fixture, schemas_dir


CASES = {case["id"]: case for case in load_fixture("system_modules_hardening.json")["test_cases"]}


class _Module:
    description = "A sample host module"
    input_schema = {"type": "object"}
    output_schema = {"type": "object"}

    def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
        return {}


class _CaptureEmitter:
    def __init__(self) -> None:
        self.events: list[Any] = []

    def emit(self, event: Any) -> None:
        self.events.append(event)


class _Reloader:
    def __init__(self) -> None:
        self.reloaded: list[str] = []

    async def reload(self, module_id: str, *, timeout_ms: int | None = None) -> Any:
        self.reloaded.append(module_id)
        return type("Reloaded", (), {"outcome": "reloaded"})()


def _schema(name: str) -> dict[str, Any]:
    return json.loads((schemas_dir() / f"{name}.schema.json").read_text(encoding="utf-8"))


def test_manifest_responses_follow_canonical_schema() -> None:
    case = CASES["manifest_responses_follow_canonical_schema"]
    setup, expected = case["setup"], case["expected"]
    module_id = setup["module_id"]
    registry = Registry()
    registry.register(module_id, _Module(), metadata={"dependencies": [setup["dependency"]]})
    register_sys_modules(registry)

    entry_schema = _schema("sys-manifest-module")
    single = json.loads(json.dumps(registry.get("system.manifest.module").execute({"module_id": module_id})))
    Draft202012Validator(entry_schema).validate(single)
    assert {key: single[key] for key in expected["entry"]} == expected["entry"]

    options = {"prefix": module_id, "include_schemas": False, "include_source_paths": False}
    full = registry.get("system.manifest.full").execute(options)
    resources = SchemaRegistry().with_resource(entry_schema["$id"], Resource.from_contents(entry_schema))
    Draft202012Validator(_schema("sys-manifest-full"), registry=resources).validate(full)
    want = {**expected["entry"], **expected["suppressed_fields"]}
    assert full["module_count"] == 1
    assert {key: full["modules"][0][key] for key in want} == want


@pytest.mark.parametrize("declared", [False, True])
def test_the_manifest_advertises_what_the_gate_enforces(declared: bool) -> None:
    class _GovernedModule(_Module):
        annotations = ModuleAnnotations(requires_approval=not declared, destructive=not declared)

    module_id = "executor.probe.governance"
    registry = Registry()
    registry.register(
        module_id,
        _GovernedModule(),
        metadata={
            "annotations": {
                "requires_approval": declared,
                "destructive": declared,
            }
        },
    )
    assert registry.get_definition(module_id).annotations.requires_approval is declared
    register_sys_modules(registry)

    single = registry.get("system.manifest.module").execute({"module_id": module_id})
    full = registry.get("system.manifest.full").execute({"prefix": module_id})
    for entry in (single, full["modules"][0]):
        assert entry["annotations"]["requires_approval"] is True
        assert entry["annotations"]["destructive"] is True


@pytest.mark.parametrize(
    "case_id",
    [
        "first_config_update_has_null_old_value",
        "config_update_rejects_empty_path",
        "config_update_rejects_persisted_toggle_keys",
        "config_update_redacts_configured_keys",
    ],
)
def test_update_config(case_id: str) -> None:
    case = CASES[case_id]
    setup, inputs, expected = case.get("setup", {}), case["action"]["input"], case["expected"]
    config = Config()
    if "initial_root" in setup:
        config.set(inputs["key"], setup["initial_root"])
    if "initial_value" in setup:
        config.set(inputs["key"], setup["initial_value"])
    audit_store = InMemoryAuditStore()
    emitter = _CaptureEmitter()
    registry = Registry()
    register_sys_modules(
        registry,
        config=config,
        sensitive_keys=setup.get("sensitive_keys", ()),
        audit_store=audit_store,
        emitter=emitter,
    )
    module = registry.get("system.control.update_config")

    if "error_code" in expected:
        with pytest.raises(ModuleError) as error:
            module.execute(inputs)
        assert error.value.code == expected["error_code"]
        assert module.get_value(inputs["key"]) == expected.get("effective_value")
        assert len(emitter.events) == expected.get("update_events", 0)
        assert audit_store.query() == []
        return

    result = module.execute(inputs)
    Draft202012Validator(_schema("sys-control-update-config")).validate(result)
    assert {key: result[key] for key in expected} == expected
    (entry,) = audit_store.query()
    assert entry.change["old_value"] == result["old_value"]
    assert entry.change["new_value"] == result["new_value"]
    assert config.get(inputs["key"]) == inputs["value"]


@pytest.mark.asyncio
async def test_update_config_changes_default_execution_timeout() -> None:
    case = CASES["config_update_changes_default_execution_timeout"]
    setup, expected = case["setup"], case["expected"]

    from apcore.clock import FakeClock

    clock = FakeClock()
    started = asyncio.Event()
    release = asyncio.Event()

    class _Delayed(_Module):
        async def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
            started.set()
            await release.wait()
            return {}

    config = Config()
    config.set("executor.default_timeout", setup["initial_default_timeout_ms"])
    app = create_app(
        config=config,
        authorizer=AllowAllAuthorizer(),
        audit_sink=InMemoryAuditSink(),
        approval_handler=InMemoryApprovalHandler(default_decision="approved"),
        enable_sys_modules=True,
        enable_runtime=False,
        enable_toolkit=False,
        enable_metrics=False,
        enable_context_logger=False,
    )
    try:
        app.registry.register("fixture.timeout", _Delayed())
        result = await app.call_async("system.control.update_config", case["action"]["input"])
        assert result["success"] is expected["call_success"]
        pending = asyncio.create_task(
            app.call_async("fixture.timeout", context=Context.create(clock=clock))
        )
        await asyncio.wait_for(started.wait(), timeout=2)
        clock.advance(10)
        with pytest.raises(ModuleError) as error:
            await pending
        assert error.value.code == expected["probe_error_code"]
        release.set()
    finally:
        app.close()


@pytest.mark.parametrize("case_id", ["audit_entry_records_actor", "audit_entry_records_change"])
def test_audit_entry(case_id: str) -> None:
    case = CASES[case_id]
    action, expected = case["action"], case["expected"]
    registry = Registry()
    initial_state = case["setup"].get("initial_module_state")
    if initial_state is not None:
        registry.register(initial_state["module_id"], _Module())
        assert registry.is_enabled(initial_state["module_id"]) is initial_state["enabled"]
    audit_store = InMemoryAuditStore()
    register_sys_modules(registry, audit_store=audit_store)
    context = Context.create(identity=Identity(**action["context_identity"]))
    registry.get(action["module_id"]).execute(action["input"], context)

    entries = audit_store.query()
    assert len(entries) == expected["audit_entries_count"]
    entry = entries[0]
    for key, value in expected["audit_entry"].items():
        actual = getattr(entry, key)
        if key == "change":
            actual = {field: actual[field] for field in value}
        assert actual == value
    if expected.get("timestamp_present"):
        assert entry.timestamp
    if expected.get("trace_id_present"):
        assert entry.trace_id == context.trace_id


def test_prometheus_usage_exports_calls_total() -> None:
    case = CASES["prometheus_usage_exports_calls_total"]
    usage = UsageCollector(max_records_per_bucket=10_000)
    for data in case["setup"]["usage_collector_data"]:
        for status, count in data["status_breakdown"].items():
            for _ in range(count):
                usage.record(data["module_id"], "host", 1.0, status == "success")
    output = render_prometheus_metrics(MetricsCollector(), usage)
    assert all(fragment in output for fragment in case["expected"]["metrics_endpoint_contains"])


@pytest.mark.asyncio
@pytest.mark.parametrize("case_id", ["reload_with_path_filter", "reload_module_id_and_filter_conflict"])
async def test_reload(case_id: str) -> None:
    case = CASES[case_id]
    action, expected = case["action"], case["expected"]
    registry = Registry()
    reloader = _Reloader()
    for module_id in case.get("setup", {}).get("registered_modules", ()):
        registry.register(module_id, _Module())
    register_sys_modules(registry, reloader=reloader)
    module = registry.get(action["module_id"])
    if not expected["call_success"]:
        with pytest.raises(ModuleError) as error:
            await module.execute(action["input"])
        assert error.value.code == expected["error_code"]
        assert expected["error_message_contains"] in str(error.value)
        assert reloader.reloaded == []
        return
    result = await module.execute(action["input"])
    assert result["success"] is expected["call_success"]
    assert sorted(result["reloaded_modules"]) == sorted(expected["reloaded_modules"])
    assert sorted(reloader.reloaded) == sorted(expected["reloaded_modules"])
    assert not set(expected["not_reloaded"]) & set(reloader.reloaded)


@pytest.mark.parametrize("case_id", ["startup_fail_on_error_true_raises", "startup_fail_on_error_false_continues"])
def test_startup_registration_failure(case_id: str, caplog: pytest.LogCaptureFixture) -> None:
    case = CASES[case_id]
    failure = case["setup"]["simulated_failure"]
    expected = case["expected"]

    class _FailingRegistry(Registry):
        def register_internal(self, module_id: str, module: Any, **kwargs: Any) -> None:
            if module_id == failure["module_id"]:
                raise ValueError(failure["error"])
            super().register_internal(module_id, module, **kwargs)

    registry = _FailingRegistry()
    if expected["raises"]:
        with pytest.raises(SysModuleRegistrationError) as error:
            register_sys_modules(registry, **case["action"]["params"])
        assert error.value.code == expected["error_code"]
        assert expected["error_includes_module_id"] in str(error.value)
        return
    registered = register_sys_modules(registry, **case["action"]["params"])
    assert ("system.manifest.full" in registered) is expected["remaining_modules_registered"]
    assert failure["module_id"] not in registered
    assert any(
        record.levelname == expected["log_level_on_failure"] and failure["module_id"] in record.message
        for record in caplog.records
    )


def test_project_name_and_open_world_declarations() -> None:
    registry = Registry()
    module_ids = register_sys_modules(registry)
    for case_id in (
        "manifest_full_project_name_defaults_to_apcore",
        "health_summary_project_name_agrees_with_manifest_full",
    ):
        case = CASES[case_id]
        module = registry.get(case["action"]["module"])
        output = module.execute(case["action"]["input"])
        name = output["project"]["name"] if case_id.startswith("health") else output["project_name"]
        assert name == case["expected"]["project_name"]

    expected = CASES["system_modules_declare_open_world_false"]["expected"]
    assert len(module_ids) >= expected["at_least"]
    for module_id in module_ids:
        assert registry.get_definition(module_id).annotations.open_world is expected["every_value"]


@pytest.mark.parametrize(
    "case_id", ["error_rate_threshold_moves_only_the_healthy_boundary", "the_error_boundary_stays_at_the_table_value"]
)
def test_health_error_rate_threshold(case_id: str) -> None:
    case = CASES[case_id]
    action = case["action"]
    observed = action["observed"]
    module_id = observed["module_id"]
    registry = Registry()
    registry.register(module_id, _Module())
    metrics = MetricsCollector()
    for index in range(observed["total_calls"]):
        failed = index < observed["error_calls"]
        metrics.record_call(module_id, status="error" if failed else "success", error_code="PROBE" if failed else None)
    register_sys_modules(registry, metrics_collector=metrics)
    report = registry.get(action["module"]).execute(action["input"])
    (entry,) = (entry for entry in report["modules"] if entry["module_id"] == module_id)
    assert entry["status"] == case["expected"]["module_status"]


def test_health_contract() -> None:
    fixture = load_fixture("health_contract.json")
    registry, metrics, state = Registry(), MetricsCollector(), ToggleState()
    for row in fixture["observations"]:
        mid = row["module_id"]
        registry.register(mid, _Module())
        if row.get("disabled"):
            state.disable(mid)
        for i in range(row["calls"]):
            failed = i < row["errors"]
            code = "PROBE" if failed and not row.get("omit_error_code") else None
            metrics.record_call(mid, status="error" if failed else "success", error_code=code)
        for event in row.get("error_events", []):
            metrics.record_error(mid, event)
    detail = HealthModule(registry, metrics_collector=metrics, toggle_state=state)
    project = fixture["project"]
    summary = HealthSummaryModule(detail, registry, project["name"], project_version=project["version"])
    for name, module in [("module", detail), ("summary", summary)]:
        schema = json.loads((schemas_dir() / f"sys-health-{name}.schema.json").read_text(encoding="utf-8"))
        assert module.output_schema == schema
    for expected in fixture["details"]:
        actual = detail.execute({"module_id": expected["module_id"]})
        Draft202012Validator(detail.output_schema).validate(actual)
        assert actual == expected
    for case in fixture["test_cases"]:
        actual = summary.execute(case["input"])
        Draft202012Validator(summary.output_schema).validate(actual)
        assert actual == case["expected"]
