"""Public App assembly contracts."""

import asyncio
import threading
from contextlib import ExitStack
from textwrap import dedent

import pytest

from apcore.approval import ApprovalRequest, ApprovalResult, InMemoryApprovalHandler
from apcore.audit import InMemoryAuditSink
from apcore.authorizer import AllowAllAuthorizer
from apcore.decorator import module
from apcore.errors import InvalidInputError, ModuleTimeoutError
from apcore_kit.config.errors import ConfigError
from apcore.lifecycle import ShutdownOptions
from apcore.registry import Registry
from apcore.utils.redaction import REDACTED_VALUE

from apcore_kit.app import create_app
from apcore_kit.config import ACL, Config
from apcore_kit.runtime import ApCoreEvent
from apcore_kit.toolkit import create_discovery_registry
from apcore_kit.toolkit.errors import BindingInvalidTargetError
from tests._kit_fixtures import load_fixture


def test_app_calls_a_module_from_configured_discovery(tmp_path) -> None:
    extensions = tmp_path / "extensions"
    extensions.mkdir()
    (extensions / "hello.py").write_text(dedent('''
        class Hello:
            description = "Discovered module"
            input_schema = {"type": "object"}
            output_schema = {"type": "object"}

            def execute(self, inputs, context):
                return {"message": "hello"}

        module = Hello()
        '''), encoding="utf-8")
    config_path = tmp_path / "apcore.yaml"
    config_path.write_text(
        'version: "1.0"\nproject: {name: configured-discovery}\nextensions: {root: ./extensions}\n', encoding="utf-8",
    )
    config = Config.load(str(config_path))
    registry = create_discovery_registry(config=config)
    app = create_app(registry=registry, config=config, authorizer=AllowAllAuthorizer(), audit_sink=InMemoryAuditSink())
    try:
        assert app.registry is registry
        assert app.config is config
        assert app.executor.governance_state().governed_assembly
        assert app.call("hello", {}) == {"message": "hello"}
    finally:
        app.close()


def test_app_registers_bindings_with_the_configured_package_allowlist(tmp_path, monkeypatch) -> None:
    (tmp_path / "app_binding_probe.py").write_text(
        'def greet() -> dict:\n    return {"message": "hello"}\n',
        encoding="utf-8",
    )
    monkeypatch.syspath_prepend(str(tmp_path))
    path = tmp_path / "greet.binding.yaml"
    path.write_text(
        "spec_version: '1.0'\nbindings:\n  - module_id: greet\n    target: app_binding_probe:greet\n",
        encoding="utf-8",
    )
    registry = Registry()
    options = {
        "registry": registry,
        "binding_paths": [path],
        "authorizer": AllowAllAuthorizer(),
        "audit_sink": InMemoryAuditSink(),
        "enable_config": False,
        "enable_runtime": False,
        "enable_ops": False,
    }
    with pytest.raises(BindingInvalidTargetError):
        create_app(trusted_package_prefixes={"other_package"}, **options)
    assert "greet" not in registry.list()

    prefixes = {"app_binding_probe"}
    app = create_app(trusted_package_prefixes=prefixes, **options)
    try:
        assert app.call("greet", {}) == {"message": "hello"}
    finally:
        app.close()


def test_apps_isolate_their_filtered_event_subscribers() -> None:
    received: list[list[str]] = [[], []]

    class Sink:
        subscriber_id = "test-sink"
        event_pattern = "test.*"

        def __init__(self, destination: list[str]) -> None:
            self.destination = destination

        async def on_event(self, event: ApCoreEvent) -> None:
            self.destination.append(event.event_type)

    with ExitStack() as stack:
        for index, destination in enumerate(received):
            app = create_app(enable_events=True, enable_ops=False, enable_toolkit=False)
            stack.callback(app.close)
            assert app.event_emitter is not None
            app.event_emitter.subscribe(Sink(destination))
            for event_type in ("other.event", f"test.event_{index}"):
                app.event_emitter.emit(ApCoreEvent(event_type, None, "2026-01-01T00:00:00Z", "info", {}))
            app.event_emitter.flush(timeout=5)

    assert received == [["test.event_0"], ["test.event_1"]]


def test_configured_acl_selects_governed_assembly() -> None:
    app = create_app(
        acl=ACL(rules=[], default_effect="deny"),
        approval_handler=InMemoryApprovalHandler(),
        audit_sink=InMemoryAuditSink(),
        enable_runtime=False,
        enable_ops=False,
        enable_toolkit=False,
    )
    try:
        state = app.executor.governance_state()
        assert state.governed_assembly
        assert state.acl_configured
        assert state.approval_handler_configured
        assert app.config is not None
    finally:
        app.close()


def test_app_rejects_retired_pipeline_section_from_host_config() -> None:
    config = Config({"pipeline": "invalid"})
    with pytest.raises(InvalidInputError, match="pipeline") as exc_info:
        create_app(config=config, enable_runtime=False, enable_ops=False, enable_toolkit=False)
    assert exc_info.value.code == "CONFIG_INVALID"


def test_app_rejects_an_invalid_execution_timeout_during_assembly() -> None:
    config = Config({"executor": {"default_timeout": -1}})
    with pytest.raises(InvalidInputError, match="default_timeout_ms"):
        create_app(config=config, enable_runtime=False, enable_ops=False, enable_toolkit=False)


def test_app_requires_a_two_phase_approval_handler() -> None:
    class _LegacyTwoMethodHandler:
        async def request_approval(self, request: ApprovalRequest) -> ApprovalResult:
            return ApprovalResult(status="approved")

        async def check_approval(self, approval_id: str) -> ApprovalResult:
            return ApprovalResult(status="approved")

    with pytest.raises(TypeError, match="ApprovalHandler"):
        create_app(approval_handler=_LegacyTwoMethodHandler())  # type: ignore[arg-type]


def test_app_loads_a_configured_acl_root(tmp_path) -> None:
    policy = tmp_path / "acl" / "global_acl.yaml"
    policy.parent.mkdir()
    policy.write_text("default_effect: deny\nrules: []\n", encoding="utf-8")
    config = tmp_path / "apcore.yaml"
    config.write_text('version: "1.0"\nproject: {name: acl-test}\nacl: {root: ./acl}\n', encoding="utf-8")
    app = create_app(config_path=config, enable_ops=False)
    try:
        assert isinstance(app.acl, ACL)
        assert app.executor.governance_state().acl_configured
    finally:
        app.close()


@pytest.mark.parametrize("version", [None, "2.3.4"])
def test_app_reports_configured_project_metadata_in_health_summary(version) -> None:
    project = {"name": "fixture", "version": version}
    app = create_app(
        config=Config({"project": project}),
        authorizer=AllowAllAuthorizer(),
        audit_sink=InMemoryAuditSink(),
        enable_sys_modules=True,
    )
    try:
        health = app.call("system.health.summary", {})
        assert health["project"] == project
        assert set(health) == {"project", "summary", "modules"}
        assert health["project"]["name"] == app.call("system.manifest.full", {})["project_name"]
    finally:
        app.close()


def test_app_validates_the_usage_bucketing_strategy_on_startup() -> None:
    config = Config.from_defaults()
    config.set("sys_modules.usage.bucketing_strategy", "hourly")
    app = create_app(
        config=config,
        authorizer=AllowAllAuthorizer(),
        audit_sink=InMemoryAuditSink(),
        enable_sys_modules=True,
    )
    try:
        assert "system.usage.summary" in app.sys_module_ids
        assert app.call("system.usage.summary", {})["total_calls"] == 0
    finally:
        app.close()

    config.set("sys_modules.usage.bucketing_strategy", "invalid")
    registry = Registry()
    with pytest.raises(ConfigError, match=r"sys_modules\.usage\.bucketing_strategy must be 'hourly'"):
        create_app(config=config, registry=registry, enable_sys_modules=True)
    assert registry.list() == []


def test_app_distinguishes_a_config_default_from_an_explicit_ops_disable(monkeypatch) -> None:
    default_config = Config.from_defaults()
    monkeypatch.setenv("APCORE_SYS__MODULES_ENABLED", "false")
    environment_config = Config.from_defaults()
    authored_config = Config({"sys_modules": {"enabled": False}})
    programmatic_config = Config()
    programmatic_config.set("sys_modules.enabled", False)

    with ExitStack() as stack:
        for config, enabled in (
            (default_config, True), (environment_config, False),
            (authored_config, False), (programmatic_config, False),
        ):
            app = create_app(config=config, enable_sys_modules=True, enable_toolkit=False)
            stack.callback(app.close)
            assert ("system.health.summary" in app.sys_module_ids) is enabled


def test_app_applies_host_redaction_to_audit_and_context_logging(caplog) -> None:
    from apcore_kit.ops import LoggingObserver

    audit = InMemoryAuditSink()
    app = create_app(
        config=Config({"obs": {"redaction": {"regex_patterns": ["^never$"], "max_regex_scan_length": 2}}}),
        authorizer=AllowAllAuthorizer(),
        audit_sink=audit,
        enable_sys_modules=False,
        enable_context_logger=True,
        enable_toolkit=False,
    )
    app.executor.add_outcome_observer(LoggingObserver(app.context_logger))

    @module(id="test.echo", registry=app.registry)
    def echo(value: str) -> str:
        return value

    try:
        with caplog.at_level("INFO", logger="apcore_kit.ops"):
            assert app.call("test.echo", {"value": "éé"}) == {"result": "éé"}
        outcome = audit.records[-1]
        assert outcome.redacted_inputs == {"value": REDACTED_VALUE}
        assert outcome.redacted_output == {"result": REDACTED_VALUE}
        assert app.context_logger.info("capture", payload="éé") == {"payload": REDACTED_VALUE}
        logged = next(record for record in caplog.records if record.getMessage() == "Module call completed")
        assert logged.inputs == {"value": REDACTED_VALUE}
        assert logged.output == {"result": REDACTED_VALUE}

        app.config.set("obs.redaction.max_regex_scan_length", 4)
        assert app.call("test.echo", {"value": "éé"}) == {"result": "éé"}
        assert audit.records[-1].redacted_inputs == {"value": "éé"}
        assert audit.records[-1].redacted_output == {"result": "éé"}
    finally:
        app.close()


@pytest.mark.asyncio
@pytest.mark.parametrize("source", ["yaml", "environment", "mapping"])
async def test_app_compiles_sync_bridge_wait_from_host_config(source, tmp_path, monkeypatch) -> None:
    if source == "mapping":
        config = Config({"apcore-python": {"executor": {"sync_bridge_timeout": 5}}})
    else:
        timeout = 1000 if source == "environment" else 5
        path = tmp_path / "apcore.yaml"
        path.write_text(
            f"apcore: {{}}\n_config: {{strict: true}}\napcore-python:\n  executor: {{sync_bridge_timeout: {timeout}}}\n",
            encoding="utf-8",
        )
        if source == "environment":
            monkeypatch.setenv("APCORE_PYTHON_EXECUTOR_SYNC__BRIDGE__TIMEOUT", "5")
        config = Config.load(str(path))

    app = create_app(
        config=config,
        authorizer=AllowAllAuthorizer(),
        audit_sink=InMemoryAuditSink(),
        enable_runtime=False,
        enable_ops=False,
        enable_toolkit=False,
    )

    @module(id="test.wait", registry=app.registry)
    async def wait() -> str:
        await asyncio.sleep(0.05)
        return "complete"

    try:
        with pytest.raises(ModuleTimeoutError) as caught:
            app.call("test.wait", {})
        assert caught.value.details["timeout_ms"] == 5
        assert app.executor.call("test.wait", {}, timeout_ms=0) == {"result": "complete"}
    finally:
        app.close()


@pytest.mark.asyncio
async def test_app_shutdown_shares_operation_and_finishes_event_delivery() -> None:
    case = load_fixture("managed_shutdown.json")["test_cases"][0]
    app = create_app(enable_events=True, enable_ops=False, enable_toolkit=False)
    delivered: list[str] = []
    lifecycle: list[str] = []
    delivery_started = threading.Event()
    release_delivery = threading.Event()

    class Module:
        description = "Registered until managed shutdown"
        input_schema = {"type": "object"}
        output_schema = {"type": "object"}

        def execute(self, inputs, context):
            return {}

        def on_unload(self) -> None:
            lifecycle.append("unload")

    class Subscriber:
        async def on_event(self, event) -> None:
            if event.event_type == "apcore.client.shutdown_resources_completed":
                assert lifecycle == case["expected"]["events"]
                delivery_started.set()
                await asyncio.to_thread(release_delivery.wait, 2)
                delivered.append(event.data["operation_id"])

    app.event_emitter.subscribe(Subscriber())
    app.registry.register(case["module_id"], Module())
    operation = app.start_shutdown(options=ShutdownOptions(event_flush_timeout_ms=2000))
    try:
        assert await asyncio.to_thread(delivery_started.wait, 2)
        assert app.start_shutdown() is operation
        assert operation.snapshot().event_flush == "pending"
        with pytest.raises(InvalidInputError, match="event_flush_timeout_ms"):
            app.start_shutdown(options=ShutdownOptions(event_flush_timeout_ms=0))

        waiter = asyncio.create_task(operation.wait())
        await asyncio.sleep(0)
        waiter.cancel()
        with pytest.raises(asyncio.CancelledError):
            await waiter

        release_delivery.set()
        report = await app.shutdown()
        assert {
            "final_status": report.status,
            "event_flush": report.event_flush,
            "event_count": len(delivered),
            "event_matches_operation": delivered == [report.operation_id],
            "events": lifecycle,
        } == case["expected"]
        assert not app.registry.has(case["module_id"])
    finally:
        release_delivery.set()
        app.close()


@pytest.mark.asyncio
async def test_app_shutdown_without_events_reports_not_applicable() -> None:
    app = create_app(enable_runtime=False, enable_ops=False, enable_toolkit=False)
    report = await app.shutdown()
    assert report.status == "completed"
    assert report.event_flush == "not_applicable"


@pytest.mark.asyncio
async def test_apps_sharing_a_registry_emit_their_own_terminal_shutdown_event() -> None:
    from apcore.errors import InvalidInputError

    first = create_app(enable_events=True, enable_sys_modules=False)
    second = create_app(registry=first.registry, enable_events=True, enable_sys_modules=False)
    emitted: list[list[str]] = [[], []]

    def subscribe(app, received):
        class Subscriber:
            event_pattern = "apcore.client.shutdown_resources_completed"

            async def on_event(self, event):
                with pytest.raises(InvalidInputError, match="cannot wait for its own operation"):
                    await app.shutdown()
                received.append(event.data["operation_id"])

        app.event_emitter.subscribe(Subscriber())

    for app, received in zip((first, second), emitted, strict=True):
        subscribe(app, received)
    first_report, second_report = await asyncio.gather(first.shutdown(), second.shutdown())
    assert first_report == second_report
    assert first_report.event_flush == "completed"
    assert emitted == [[first_report.operation_id], [first_report.operation_id]]


@pytest.mark.asyncio
async def test_app_shutdown_reports_bounded_event_flush() -> None:
    app = create_app(enable_events=True, enable_ops=False, enable_toolkit=False)
    release_delivery = threading.Event()

    class SlowSubscriber:
        async def on_event(self, event) -> None:
            await asyncio.to_thread(release_delivery.wait, 2)

    app.event_emitter.subscribe(SlowSubscriber())
    try:
        report = await app.shutdown(options=ShutdownOptions(event_flush_timeout_ms=10))
        assert report.status == "completed"
        assert report.event_flush == "timeout"
    finally:
        release_delivery.set()
