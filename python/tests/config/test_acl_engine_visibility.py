"""Kit ACL visibility must preserve the runtime handler contract."""

from typing import Any

import pytest

from apcore import Context, Executor, Identity, ModuleAnnotations, Registry
from apcore.audit import InMemoryAuditSink
from apcore.errors import ACLDeniedError
from apcore_kit.config import ACL, ACLAuthorizer, ACLRule
from apcore.audit import NoopAuditSink


class Module:
    input_schema = {"type": "object", "properties": {"key": {"type": "string"}}}
    output_schema = {"type": "object"}
    description = "Test module"

    def __init__(self, *, discoverable: bool = True, version: str = "1.0.0") -> None:
        self.version = version
        self.annotations = ModuleAnnotations(discoverable=discoverable)

    async def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
        pytest.fail("Discovery must not enter a module")


def test_effective_custom_condition_is_never_called_and_faults_stay_silent(monkeypatch: pytest.MonkeyPatch) -> None:
    class Replacement:
        async def evaluate(self, value: Any, context: Context) -> bool:
            pytest.fail("Discovery must not invoke a registered replacement")

    monkeypatch.setitem(ACL._async_condition_handlers, "roles", Replacement())
    audits = []
    acl = ACL(
        [
            ACLRule(["@external"], ["demo.*"], "deny", conditions={"roles": ["reader"]}),
            ACLRule(["@external"], ["demo.*"], "allow"),
        ],
        audit_logger=audits.append,
    )
    context = Context.create(identity=Identity("actor", roles=("operator",)))
    assert not acl.evaluate_visibility(None, "demo.allowed", context.child("demo.allowed")).visible
    assert not audits


@pytest.mark.asyncio
@pytest.mark.parametrize("conditions", [{"$or": [{}]}, {"$not": {"roles": ["unknown"]}}])
async def test_discovery_uses_registered_compound_condition_identity(
    monkeypatch: pytest.MonkeyPatch, conditions: dict[str, Any]
) -> None:
    calls: list[str] = []

    class Replacement:
        async def evaluate(self, value: Any, context: Context) -> bool:
            calls.append("evaluated")
            return False

    key = next(iter(conditions))
    monkeypatch.setattr(ACL, "_async_condition_handlers", ACL._async_condition_handlers.copy())
    ACL.register_async_condition(key, Replacement())
    registry = Registry()
    registry.register("demo.visible", Module())
    acl = ACL([ACLRule(["@external"], ["demo.visible"], "allow", conditions=conditions)])
    context = Context.create(identity=Identity("reader", roles=("staff",)))
    with Executor(registry, authorizer=ACLAuthorizer(acl), audit_sink=NoopAuditSink()) as executor:
        with pytest.raises(ACLDeniedError):
            await executor.call_async("demo.visible", {}, context)
        assert calls == ["evaluated"]
        assert executor.get_callable_descriptor("demo.visible", context) is None
        assert not executor.list_callable(context).items
        assert calls == ["evaluated"]


def test_governed_discovery_resolves_system_caller_for_argument_scoped_rule() -> None:
    registry = Registry()
    registry.register("demo.visible", Module())
    audits = []
    acl = ACL(
        [
            ACLRule(["@system"], ["demo.visible"], "allow", conditions={"arguments": {"has_key": ["key"]}}),
            ACLRule(["*"], ["demo.visible"], "deny"),
        ],
        audit_logger=audits.append,
    )
    with Executor(registry, governed=True, authorizer=ACLAuthorizer(acl), audit_sink=InMemoryAuditSink()) as executor:
        system = Context.create(identity=Identity("scheduler", type="system"))
        (item,) = executor.list_callable(system).items
        assert item.module_id == "demo.visible"
        assert item.access_hint == "conditional"
        assert not executor.list_callable(Context.create(identity=Identity("ordinary"))).items
        assert not audits


def test_governed_discovery_never_executes_custom_argument_rule_conditions(monkeypatch: pytest.MonkeyPatch) -> None:
    evaluated: list[str] = []

    class Custom:
        def evaluate(self, value: Any, context: Context) -> bool:
            evaluated.append("custom")
            return True

    monkeypatch.setitem(ACL._condition_handlers, "custom", Custom())
    registry = Registry()
    registry.register("demo.visible", Module())
    acl = ACL(
        [
            ACLRule(
                ["@external"],
                ["demo.visible"],
                "allow",
                conditions={"arguments": {"has_key": ["key"]}, "custom": True},
            ),
        ]
    )
    with Executor(registry, governed=True, authorizer=ACLAuthorizer(acl), audit_sink=InMemoryAuditSink()) as executor:
        assert not executor.list_callable(Context.create()).items
        assert not evaluated
