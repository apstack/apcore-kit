"""Batch A compatibility + exact-numbers/v1 Kit surface tests (Python)."""

from __future__ import annotations

import json
from typing import Any

import click
import pytest

import apcore
import apcore_kit.core as kit_core
from apcore_kit.cli.ref_resolver import resolve_refs
from apcore_kit.cli.schema_parser import reconvert_enum_values, schema_to_click_options
from apcore_kit.mcp._schema_validators import has_exact_assertions, validate_input


def test_ref_resolver_nested_and_escaped_pointers() -> None:
    # V090: nested $defs under properties/value/$defs/item
    nested_schema = {
        "type": "object",
        "properties": {
            "value": {
                "type": "object",
                "$defs": {
                    "item": {
                        "type": ["null", "string"],
                        "format": "decimal",
                        "x-apcore-exact": {"version": 1, "precision": 5, "scale": 2, "scaleMode": "fixed"},
                    }
                },
                "properties": {
                    "prices": {
                        "type": "array",
                        "items": {"$ref": "#/properties/value/$defs/item"},
                    }
                },
            }
        },
    }
    resolved = resolve_refs(nested_schema, module_id="v090")
    item = resolved["properties"]["value"]["properties"]["prices"]["items"]
    assert item["type"] == ["null", "string"]
    assert item["x-apcore-exact"]["scale"] == 2

    # B05: RFC 6901 escaped pointer (~1 -> /, ~0 -> ~)
    escaped_schema = {
        "type": "object",
        "$defs": {
            "a/b~c": {
                "type": "string",
                "format": "decimal",
                "x-apcore-exact": {"version": 1, "precision": 5, "scale": 2, "scaleMode": "fixed"},
            }
        },
        "properties": {
            "value": {"$ref": "#/$defs/a~1b~0c"},
        },
    }
    resolved_esc = resolve_refs(escaped_schema, module_id="b05")
    assert resolved_esc["properties"]["value"]["format"] == "decimal"


def test_source_aware_enum_reconversion_batch_a() -> None:
    # Integer enum [1]: already-typed values or non-strings must not be coerced
    schema = {
        "type": "object",
        "properties": {
            "code": {"type": "integer", "enum": [1, 2]},
            "mixed": {"enum": [1, "1"]},
            "big": {"enum": [1, 1e21]},
        },
    }
    options = schema_to_click_options(schema)
    # Explicit CLI string "1" for [1, 2] -> int 1
    out = reconvert_enum_values({"code": "1"}, options)
    assert out["code"] == 1 and type(out["code"]) is int

    # Already-typed list [1] must NOT be coerced to int 1
    out_list = reconvert_enum_values({"code": [1]}, options)
    assert out_list["code"] == [1]

    # Ambiguous enum [1, "1"] on CLI string "1" must raise BadParameter
    with pytest.raises(click.BadParameter, match="Ambiguous enum value"):
        reconvert_enum_values({"mixed": "1"}, options)

    # 1e21 must stay 1e21, never become 1
    out_big = reconvert_enum_values({"big": str(1e21)}, options)
    assert out_big["big"] == 1e21


def test_mcp_preflight_exact_numbers_c2() -> None:
    # Requires candidate Core on PYTHONPATH
    if not getattr(apcore, "has_capability", lambda _: False)("exact-numbers/v1"):
        pytest.skip("Requires candidate apcore with exact-numbers/v1")

    assert kit_core.has_capability is apcore.has_capability
    assert kit_core.has_capability("exact-numbers/v1") is True

    # E010: oneOf=[fixed 2dp money, const "unknown"] must accept "unknown"
    e010_schema = {
        "type": "object",
        "properties": {
            "value": {
                "oneOf": [
                    {
                        "type": "string",
                        "format": "decimal",
                        "x-apcore-exact": {"version": 1, "precision": 5, "scale": 2, "scaleMode": "fixed"},
                    },
                    {"const": "unknown"},
                ]
            }
        },
        "required": ["value"],
    }
    assert has_exact_assertions(e010_schema) is True
    validate_input(e010_schema, {"value": "unknown"})
    validate_input(e010_schema, {"value": "1.00"})
    with pytest.raises(Exception):
        validate_input(e010_schema, {"value": "1.0"})

    # E015: shadow pattern + x-apcore-exact maximum "9.99" must reject "10.00"
    e015_schema = {
        "type": "object",
        "properties": {
            "value": {
                "type": "string",
                "format": "decimal",
                "pattern": r"^\d+\.\d{2}$",
                "x-apcore-exact": {
                    "version": 1,
                    "precision": 5,
                    "scale": 2,
                    "scaleMode": "fixed",
                    "maximum": "9.99",
                },
            }
        },
        "required": ["value"],
    }
    validate_input(e015_schema, {"value": "1.00"})
    with pytest.raises(Exception):
        validate_input(e015_schema, {"value": "10.00"})


def test_c1_startup_probe_passes_candidate_core() -> None:
    if not getattr(apcore, "has_capability", lambda _: False)("exact-numbers/v1"):
        pytest.skip("Requires candidate apcore with exact-numbers/v1")
    from apcore_kit.toolkit.exact_probe import verify_exact_numbers_runtime

    verify_exact_numbers_runtime()


def test_python_cli_end_to_end_exact_and_batch_a() -> None:
    if not getattr(apcore, "has_capability", lambda _: False)("exact-numbers/v1"):
        pytest.skip("Requires candidate apcore with exact-numbers/v1")

    from click.testing import CliRunner
    from apcore import AllowAllAuthorizer, Context, Executor, InMemoryAuditSink, Registry
    from apcore_kit.cli.cli import build_module_command

    money_schema = {
        "type": "object",
        "properties": {
            "value": {
                "type": "string",
                "format": "decimal",
                "x-apcore-exact": {"version": 1, "precision": 5, "scale": 2, "scaleMode": "fixed"},
            }
        },
        "required": ["value"],
        "additionalProperties": False,
    }
    enum_schema = {
        "type": "object",
        "properties": {"code": {"type": "integer", "enum": [1, 2]}},
        "required": ["code"],
        "additionalProperties": False,
    }

    class _Echo:
        def __init__(self, schema: dict[str, Any]) -> None:
            self.input_schema = schema
            self.output_schema = schema
            self.description = "Echo"
            self.calls = 0

        def execute(self, inputs: dict[str, Any], ctx: Context) -> dict[str, Any]:
            self.calls += 1
            return inputs

    reg = Registry()
    money_mod = _Echo(money_schema)
    enum_mod = _Echo(enum_schema)
    reg.register("ledger.money", money_mod)
    reg.register("ledger.enum", enum_mod)
    executor = Executor(reg, authorizer=AllowAllAuthorizer(), audit_sink=InMemoryAuditSink())

    runner = CliRunner()
    money_cmd = build_module_command(reg.get_definition("ledger.money"), executor)

    # F01: --value=-0.01 and --value -0.01
    for argv in (["--value=-0.01", "--format", "json"], ["--value", "-0.01", "--format", "json"]):
        res = runner.invoke(money_cmd, argv)
        assert res.exit_code == 0, res.output
        assert json.loads(res.output) == {"value": "-0.01"}

    # Invalid scale "1.0" must fail with exit 45 and 0 dispatches
    before = money_mod.calls
    res_bad = runner.invoke(money_cmd, ["--value", "1.0", "--format", "json"])
    assert res_bad.exit_code != 0
    assert money_mod.calls == before

    # Batch A: JSON string "1" for integer enum [1, 2] MUST NOT be coerced to int 1
    enum_cmd = build_module_command(reg.get_definition("ledger.enum"), executor)
    res_str_json = runner.invoke(enum_cmd, ["--input", "-", "--format", "json"], input='{"code": "1"}')
    assert res_str_json.exit_code != 0
    assert enum_mod.calls == 0

    res_int_json = runner.invoke(enum_cmd, ["--input", "-", "--format", "json"], input='{"code": 1}')
    assert res_int_json.exit_code == 0, res_int_json.output
    assert json.loads(res_int_json.output) == {"code": 1}
    assert enum_mod.calls == 1


@pytest.mark.asyncio
async def test_python_mcp_and_a2a_end_to_end_exact_numbers() -> None:
    if not getattr(apcore, "has_capability", lambda _: False)("exact-numbers/v1"):
        pytest.skip("Requires candidate apcore with exact-numbers/v1")

    from apcore import AllowAllAuthorizer, Context, Executor, Identity, InMemoryAuditSink, Registry
    from apcore_kit.mcp.server.router import ExecutionRouter
    from apcore_kit.a2a.adapters.parts import PartConverter

    ledger_schema = {
        "type": "object",
        "additionalProperties": False,
        "required": ["asset", "units", "price"],
        "properties": {
            "asset": {"type": "string", "const": "ASSET-A"},
            "units": {
                "type": "string",
                "format": "bigint",
                "x-apcore-exact": {
                    "version": 1,
                    "precision": 78,
                    "minimum": "0",
                    "maximum": "115792089237316195423570985008687907853269984665640564039457584007913129639935",
                },
            },
            "price": {
                "type": "string",
                "format": "decimal",
                "x-apcore-exact": {
                    "version": 1,
                    "precision": 38,
                    "scale": 18,
                    "scaleMode": "fixed",
                    "minimum": "0.000000000000000000",
                },
            },
        },
    }

    class _LedgerEcho:
        input_schema = ledger_schema
        output_schema = ledger_schema
        description = "Ledger echo"

        def __init__(self) -> None:
            self.calls = 0

        def execute(self, inputs: dict[str, Any], ctx: Context) -> dict[str, Any]:
            self.calls += 1
            return inputs

    reg = Registry()
    mod = _LedgerEcho()
    reg.register("ledger.inspect", mod)
    executor = Executor(reg, authorizer=AllowAllAuthorizer(), audit_sink=InMemoryAuditSink())

    valid_payload = {
        "asset": "ASSET-A",
        "units": "9007199254740993",
        "price": "0.000000000000000001",
    }

    # MCP ExecutionRouter (validate_inputs True and False)
    for validate_flag in (True, False):
        router = ExecutionRouter(executor, validate_inputs=validate_flag)
        content, is_error, _trace = await router.handle_call("ledger.inspect", valid_payload)
        assert is_error is False
        assert json.loads(content[0]["text"]) == valid_payload

        bad_payload = {**valid_payload, "units": 9007199254740993}
        calls_before = mod.calls
        _, is_error_bad, _ = await router.handle_call("ledger.inspect", bad_payload)
        assert is_error_bad is True
        assert mod.calls == calls_before

    # A2A PartConverter (TextPart & DataPart) -> Executor
    from a2a.types import Part

    converter = PartConverter()
    desc = reg.get_definition("ledger.inspect")
    text_part = Part(text=json.dumps(valid_payload))
    decoded_text = converter.parts_to_input([text_part], desc)
    assert decoded_text == valid_payload
    ctx = Context.create(identity=Identity(id="agent", type="agent", roles=("admin",)))
    assert executor.call("ledger.inspect", decoded_text, ctx) == valid_payload

    from google.protobuf.json_format import ParseDict
    from google.protobuf.struct_pb2 import Value as ProtoValue

    data_part = Part(data=ParseDict(valid_payload, ProtoValue()))
    decoded_data = converter.parts_to_input([data_part], desc)
    assert decoded_data == valid_payload
    assert executor.call("ledger.inspect", decoded_data, ctx) == valid_payload


def test_review_fixes_e016_and_strict_ref_pointer() -> None:
    from apcore_kit.cli.ref_resolver import UnresolvableRefError

    # E016: property literally named "x-apcore-exact" must NOT be flagged as exact assertion
    e016 = {
        "type": "object",
        "properties": {"x-apcore-exact": {"type": "string"}},
    }
    assert has_exact_assertions(e016) is False

    # Broken #/ pointer must NOT silently fall back to unrelated root $defs entry
    broken_ref = {
        "type": "object",
        "$defs": {"item": {"type": "string"}},
        "properties": {"value": {"$ref": "#/properties/nonexistent/$defs/item"}},
    }
    with pytest.raises(UnresolvableRefError):
        resolve_refs(broken_ref, module_id="broken")


@pytest.mark.parametrize("reverse", [False, True])
def test_ref_targets_are_resolved_from_original_document(reverse: bool) -> None:
    money = {
        "type": "string",
        "format": "decimal",
        "x-apcore-exact": {"version": 1, "precision": 5, "scale": 2, "scaleMode": "fixed"},
    }
    props = {"source": {"anyOf": [money, {"type": "null"}]}, "value": {"$ref": "#/properties/source/anyOf/0"}}
    schema = {"type": "object", "properties": dict(reversed(list(props.items()))) if reverse else props}
    assert resolve_refs(schema)["properties"]["value"] == money
    assert props["source"]["anyOf"][0] == money


@pytest.mark.parametrize(("members", "flag"), [([None, "1.00"], "None"), ([1, "1"], "1")])
def test_cli_rejects_lossy_enum_overrides(members: list[Any], flag: str) -> None:
    from click.testing import CliRunner
    from apcore_kit.cli.cli import build_module_command

    class Echo:
        input_schema = {"type": "object", "properties": {"value": {"enum": members}}}
        output_schema = {"type": "object"}
        description = "Echo"
        calls = 0

        def execute(self, inputs: dict[str, Any], ctx: Any) -> dict[str, Any]:
            self.calls += 1
            return inputs

    registry = apcore.Registry()
    echo = Echo()
    registry.register("ledger.enum", echo)
    executor = apcore.Executor(registry, authorizer=apcore.AllowAllAuthorizer(), audit_sink=apcore.InMemoryAuditSink())
    cmd = build_module_command(registry.get_definition("ledger.enum"), executor)
    result = CliRunner().invoke(cmd, ["--input", "-", "--value", flag], input='{"value":"1.00"}')
    assert result.exit_code == 2, result.output
    assert echo.calls == 0


def test_structured_output_keeps_exact_branches() -> None:
    from apcore_kit.mcp._schema_validators import validator_for

    money = {
        "type": "string",
        "format": "decimal",
        "x-apcore-exact": {"version": 1, "precision": 5, "scale": 2, "scaleMode": "fixed", "maximum": "9.99"},
    }
    schema = {"type": "object", "properties": {"value": {"oneOf": [money, {"const": "unknown"}]}}}
    if not getattr(apcore, "has_capability", lambda _: False)("exact-numbers/v1"):
        with pytest.raises(RuntimeError, match="exact-numbers/v1"):
            validator_for(schema, "output")
        return
    validator = validator_for(schema, "output")
    assert validator.is_valid({"value": "unknown"})
    assert validator.is_valid({"value": "9.99"})
    assert not validator.is_valid({"value": "10.00"})

    from types import SimpleNamespace

    from apcore_kit.mcp.server import factory

    token = factory.request_context.set(SimpleNamespace(protocol_version="2025-06-18"))
    try:
        text = json.dumps({"value": "unknown"})
        item = factory.mcp_types.TextContent(type="text", text=text)
        result = factory._build_call_result([item], False, schema)
        assert not result.is_error
        assert result.content[0].text == text
        assert result.structured_content == {"value": "unknown"}
    finally:
        factory.request_context.reset(token)


@pytest.mark.asyncio
@pytest.mark.parametrize("side", ["input_schema", "output_schema"])
async def test_runtime_capability_before_exposure_dispatch_and_reload(side: str) -> None:
    from a2a.types import AgentCapabilities
    from apcore_kit.a2a.adapters.agent_card import AgentCardBuilder
    from apcore_kit.a2a.adapters.skill_mapper import SkillMapper
    from apcore_kit.cli.cli import build_module_command
    from apcore_kit.mcp.server.async_task_bridge import AsyncTaskBridge
    from apcore_kit.mcp.server.factory import MCPServerFactory
    from apcore_kit.mcp.server.router import ExecutionRouter
    from apcore_kit.runtime.async_task import AsyncTaskManager
    from apcore_kit.runtime.reloader import ManagedReloader

    supported = getattr(apcore, "has_capability", lambda _: False)("exact-numbers/v1")
    money = {
        "type": "string",
        "format": "decimal",
        "x-apcore-exact": {"version": 1, "precision": 5, "scale": 2, "scaleMode": "fixed", "maximum": "9.99"},
    }

    class Echo:
        input_schema: dict[str, Any] = {"type": "object"}
        output_schema: dict[str, Any] = {"type": "object"}
        description = "Echo"
        calls = 0

        def execute(self, inputs: dict[str, Any], ctx: Any) -> dict[str, Any]:
            self.calls += 1
            return inputs

    registry = apcore.Registry()
    original, marked = Echo(), Echo()
    setattr(marked, side, {"type": "object", "properties": {"value": money}})
    registry.register("ledger.echo", marked)
    registry.register("ledger.plain", original)
    executor = apcore.Executor(registry, authorizer=apcore.AllowAllAuthorizer(), audit_sink=apcore.InMemoryAuditSink())
    descriptor = registry.get_definition("ledger.echo")
    if supported:
        build_module_command(descriptor, executor)
    else:
        with pytest.raises(RuntimeError, match="exact-numbers/v1"):
            build_module_command(descriptor, executor)
    tools = MCPServerFactory().build_tools(registry)
    assert len(tools) == (2 if supported else 1)
    card = AgentCardBuilder(SkillMapper()).build(
        registry,
        name="Ledger",
        description="Echo",
        version="1.0.0",
        url="https://example.test",
        capabilities=AgentCapabilities(),
    )
    assert len(card.skills) == (2 if supported else 1)
    for validate in (False, True):
        router = ExecutionRouter(executor, validate_inputs=validate)
        _, failed, _ = await router.handle_call("ledger.echo", {"value": "1.00"})
        assert failed is not supported
    bridge = AsyncTaskBridge(AsyncTaskManager(executor), executor=executor)
    _, failed, _ = await bridge.handle_meta_tool(
        "__apcore_module_preview", {"module_id": "ledger.echo", "arguments": {"value": "1.00"}}
    )
    assert failed is not supported
    preflight = ExecutionRouter(executor).validate_tool("ledger.echo", {"value": "1.00"})
    assert preflight["valid"] is supported
    assert marked.calls == (2 if supported else 0)
    replacement = Echo()
    setattr(replacement, side, getattr(marked, side))
    result = await ManagedReloader(registry, lambda *_: replacement).reload("ledger.plain")
    assert result.outcome == ("reloaded" if supported else "aborted")
    assert registry.get("ledger.plain") is (replacement if supported else original)
    assert not (await ExecutionRouter(executor).handle_call("ledger.plain", {"value": "1.00"}))[1]


@pytest.mark.asyncio
async def test_cli_discovery_exec_validate_and_async_discoverer_gate_exact_runtime(tmp_path: Any) -> None:
    from click.testing import CliRunner

    from apcore_kit.cli.cli import build_module_command
    from apcore_kit.cli.discovery import (
        register_describe_command,
        register_exec_command,
        register_list_command,
        register_validate_command,
    )
    from apcore_kit.toolkit import DefaultDiscoverer, verify_exact_numbers_runtime

    assert callable(verify_exact_numbers_runtime)
    supported = getattr(apcore, "has_capability", lambda _: False)("exact-numbers/v1")
    money_schema = {
        "type": "object",
        "properties": {
            "value": {
                "type": "string",
                "format": "decimal",
                "x-apcore-exact": {"version": 1, "precision": 5, "scale": 2, "scaleMode": "fixed", "maximum": "9.99"},
            }
        },
        "required": ["value"],
    }

    class Echo:
        input_schema = money_schema
        output_schema = {"type": "object"}
        description = "Exact echo"

        def __init__(self) -> None:
            self.calls = 0

        def execute(self, inputs: dict[str, Any], ctx: Any) -> dict[str, Any]:
            self.calls += 1
            return inputs

    reg = apcore.Registry()
    mod = Echo()
    reg.register("ledger.gated", mod)
    executor = apcore.Executor(reg, authorizer=apcore.AllowAllAuthorizer(), audit_sink=apcore.InMemoryAuditSink())

    group = click.Group("apcli")
    register_list_command(group, reg)
    register_describe_command(group, reg)
    register_exec_command(group, reg, executor, host_config=False)
    register_validate_command(group, reg, executor, host_config=False)
    runner = CliRunner()

    list_res = runner.invoke(group, ["list", "--format", "json"])
    assert list_res.exit_code == 0
    assert ("ledger.gated" in list_res.output) is supported

    desc_res = runner.invoke(group, ["describe", "ledger.gated", "--format", "json"])
    assert (desc_res.exit_code == 0) is supported

    exec_bad = runner.invoke(group, ["exec", "ledger.gated", "--input", '{"value": "10.00"}', "--format", "json"])
    assert exec_bad.exit_code != 0
    assert mod.calls == 0

    exec_ok = runner.invoke(group, ["exec", "ledger.gated", "--input", '{"value": "1.00"}', "--format", "json"])
    assert (exec_ok.exit_code == 0) is supported
    assert mod.calls == (1 if supported else 0)

    val_bad = runner.invoke(
        group, ["validate", "ledger.gated", "--input", "-", "--format", "json"], input='{"value": "10.00"}'
    )
    assert val_bad.exit_code != 0

    # DefaultDiscoverer.register_into_async must match register_into exact gating.
    mod_file = tmp_path / "exact_mod.py"
    mod_file.write_text("# placeholder\n", encoding="utf-8")
    discoverer = DefaultDiscoverer([tmp_path], module_loader=lambda _p, _m: Echo())
    sync_reg = apcore.Registry()
    async_reg = apcore.Registry()
    assert discoverer.register_into(sync_reg) == (1 if supported else 0)
    assert await discoverer.register_into_async(async_reg) == (1 if supported else 0)

    # Ungoverned CLI pre-execute check must enforce x-apcore-exact before execute.
    if supported:
        ungov_mod = Echo()
        ungov_reg = apcore.Registry()
        ungov_reg.register("ledger.ungov", ungov_mod)
        ungov_exec = apcore.Executor(
            ungov_reg, authorizer=apcore.AllowAllAuthorizer(), audit_sink=apcore.InMemoryAuditSink()
        )

        class _UngovProxy:
            is_governed = False
            registry = ungov_reg

            def __init__(self, inner: Any) -> None:
                self._executor = inner

            def call(self, mid: str, inputs: dict[str, Any], *args: Any, **kwargs: Any) -> Any:
                return self._executor.call(mid, inputs, *args, **kwargs)

        cmd = build_module_command(ungov_reg.get_definition("ledger.ungov"), _UngovProxy(ungov_exec))
        res_bad = runner.invoke(cmd, ["--value", "10.00", "--format", "json"])
        assert res_bad.exit_code != 0
        assert ungov_mod.calls == 0


@pytest.mark.asyncio
async def test_mcp_visible_tool_dynamic_exact_version_and_invalid_version_hint() -> None:
    from mcp.server.lowlevel import Server
    from mcp import types as mcp_types

    from apcore_kit.mcp.server.factory import MCPServerFactory
    from apcore_kit.mcp.server.router import ExecutionRouter

    supported = getattr(apcore, "has_capability", lambda _: False)("exact-numbers/v1")

    class PlainMod:
        input_schema = {"type": "object", "properties": {"value": {"type": "string"}}}
        output_schema = {"type": "object"}
        description = "Plain"

        def execute(self, inputs: dict[str, Any], ctx: Any) -> dict[str, Any]:
            return inputs

    class ExactMod:
        input_schema = {
            "type": "object",
            "properties": {
                "value": {
                    "type": "string",
                    "format": "decimal",
                    "x-apcore-exact": {
                        "version": 1,
                        "precision": 5,
                        "scale": 2,
                        "scaleMode": "fixed",
                        "maximum": "9.99",
                    },
                }
            },
        }
        output_schema = {"type": "object"}
        description = "Exact"

        def execute(self, inputs: dict[str, Any], ctx: Any) -> dict[str, Any]:
            return inputs

    reg = apcore.Registry()
    reg.register("ledger.dyn", PlainMod(), version="1.0.0")
    executor = apcore.Executor(reg, authorizer=apcore.AllowAllAuthorizer(), audit_sink=apcore.InMemoryAuditSink())
    factory = MCPServerFactory()
    sources: dict[int, str] = {}
    tools = factory.build_tools(reg, discovery_sources=sources)
    assert len(tools) == 1
    router = ExecutionRouter(executor)
    server = Server("test-dyn")
    factory.register_handlers(server, tools, router, discovery_sources=sources)

    # Dynamically publish an exact 2.0.0 version; tools/list must never raise RuntimeError.
    from tests.mcp._request import request_handler

    reg.register("ledger.dyn", ExactMod(), version="2.0.0")
    handler = request_handler(server, mcp_types.ListToolsRequest)
    result = await handler(None)
    listed = result.root.tools
    assert len(listed) == (1 if supported else 0)

    # Invalid version_hint must return a clean MCP error instead of raising out of handle_call.
    _, is_err, _ = await router.handle_call("ledger.dyn", {"value": "1.00"}, {"version_hint": "???"})
    assert is_err is True


def test_cli_generic_exec_and_validate_check_executor_registry(monkeypatch: pytest.MonkeyPatch) -> None:
    from click.testing import CliRunner

    from apcore_kit._internal import exact_numbers
    from apcore_kit.cli.discovery import register_exec_command, register_validate_command

    supported = getattr(apcore, "has_capability", lambda _: False)("exact-numbers/v1")

    class PlainMod:
        input_schema = {"type": "object", "properties": {"value": {"type": "string"}}, "required": ["value"]}
        output_schema = {"type": "object"}
        description = "Plain"

        def execute(self, inputs: dict[str, Any], ctx: Any) -> dict[str, Any]:
            return inputs

    class ExactMod:
        input_schema = {
            "type": "object",
            "properties": {
                "value": {
                    "type": "string",
                    "format": "decimal",
                    "x-apcore-exact": {
                        "version": 1,
                        "precision": 5,
                        "scale": 2,
                        "scaleMode": "fixed",
                        "maximum": "9.99",
                    },
                }
            },
            "required": ["value"],
        }
        output_schema = {"type": "object"}
        description = "Exact"

        def __init__(self) -> None:
            self.calls = 0

        def execute(self, inputs: dict[str, Any], ctx: Any) -> dict[str, Any]:
            self.calls += 1
            return inputs

    cli_reg = apcore.Registry()
    cli_reg.register("ledger.split", PlainMod())
    exec_reg = apcore.Registry()
    exact_mod = ExactMod()
    exec_reg.register("ledger.split", exact_mod)
    executor = apcore.Executor(exec_reg, authorizer=apcore.AllowAllAuthorizer(), audit_sink=apcore.InMemoryAuditSink())

    group = click.Group("apcli")
    register_exec_command(group, cli_reg, executor, host_config=False)
    register_validate_command(group, cli_reg, executor, host_config=False)
    runner = CliRunner()

    exec_bad = runner.invoke(group, ["exec", "ledger.split", "--input", '{"value": "10.00"}', "--format", "json"])
    assert exec_bad.exit_code != 0
    assert exact_mod.calls == 0

    exec_ok = runner.invoke(group, ["exec", "ledger.split", "--input", '{"value": "1.00"}', "--format", "json"])
    assert (exec_ok.exit_code == 0) is supported
    assert exact_mod.calls == (1 if supported else 0)

    dry_bad = runner.invoke(
        group, ["exec", "ledger.split", "--dry-run", "--input", '{"value": "10.00"}', "--format", "json"]
    )
    assert dry_bad.exit_code != 0

    val_bad = runner.invoke(
        group, ["validate", "ledger.split", "--input", "-", "--format", "json"], input='{"value": "10.00"}'
    )
    assert val_bad.exit_code != 0

    val_ok = runner.invoke(
        group, ["validate", "ledger.split", "--input", "-", "--format", "json"], input='{"value": "1.00"}'
    )
    assert (val_ok.exit_code == 0) is supported

    # Simulate an older Core lacking exact-numbers/v1: split-registry exec & validate must reject before dispatch.
    exact_numbers.ensure_exact_support.cache_clear()
    try:
        monkeypatch.setattr(
            exact_numbers,
            "verify_exact_numbers_runtime",
            lambda: (_ for _ in ()).throw(
                RuntimeError("Core runtime does not advertise capability 'exact-numbers/v1'")
            ),
        )
        calls_before = exact_mod.calls
        old_exec = runner.invoke(group, ["exec", "ledger.split", "--input", '{"value": "10.00"}', "--format", "json"])
        assert old_exec.exit_code != 0
        assert exact_mod.calls == calls_before

        old_val = runner.invoke(
            group, ["validate", "ledger.split", "--input", "-", "--format", "json"], input='{"value": "10.00"}'
        )
        assert old_val.exit_code != 0
    finally:
        exact_numbers.ensure_exact_support.cache_clear()


def test_pointer_indices() -> None:
    from pathlib import Path

    from apcore_kit.cli.ref_resolver import UnresolvableRefError

    path = Path(__file__).resolve().parents[2] / "conformance/cli/fixtures/pointer_indices.json"
    for case in json.loads(path.read_text(encoding="utf-8")):
        schema = {
            "prefixItems": [{"type": "string"}, {"type": "integer"}],
            "properties": {"value": {"$ref": "#/prefixItems/" + case["segment"]}},
        }
        if case["expected"] is None:
            with pytest.raises(UnresolvableRefError):
                resolve_refs(schema)
        else:
            assert resolve_refs(schema)["properties"]["value"]["type"] == case["expected"]


@pytest.mark.parametrize("side", ["input_schema", "output_schema"])
def test_incomplete_schema_fails_closed(side: str) -> None:
    from pydantic import BaseModel

    from apcore_kit._internal.exact_numbers import require_exact_runtime

    class Incomplete(BaseModel):
        value: UnresolvedAmount  # type: ignore[name-defined]  # noqa: F821

    with pytest.raises(RuntimeError, match=f"incomplete {side}$"):
        require_exact_runtime({side: Incomplete})
