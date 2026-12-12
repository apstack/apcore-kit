"""Conformance & unit tests for `apcore_kit.config`."""

from __future__ import annotations

import json
from pathlib import Path

import pytest

from apcore.authorizer import AuthorizationRequest, Authorizer
from apcore.context import Context, Identity
from apcore.errors import ErrorCodeCollisionError, ErrorCodeRegistry
from apcore_kit.config.errors import ConfigError
from apcore.middleware.base import Middleware
from apcore.module import ModuleAnnotations
from apcore.registry.types import ModuleDescriptor
from apcore_kit.config import (
    ACL,
    ACLAuthorizer,
    ACLRule,
    CONFIG_ERROR_CODES,
    Config,
    MiddlewareFactoryRegistry,
    PipelineCompileOptions,
    PipelineConfigurationError,
    StrategyNotFoundError,
    build_strategy_from_config,
    compile_pipeline_config,
    register_config_error_codes,
)

REPO_ROOT = Path(__file__).resolve().parents[3]
CONFORMANCE_CONFIG = REPO_ROOT / "conformance" / "config"


def test_official_layer_error_codes_config() -> None:
    fixture = json.loads((CONFORMANCE_CONFIG / "official_layer_error_codes.json").read_text())
    case = next(c for c in fixture["cases"] if c["layer_id"] == "config")

    registry, authority = ErrorCodeRegistry.with_authority()
    token = authority.issue("config")
    register_config_error_codes(registry, token)

    registered_codes = registry.all_codes
    for code in case["expected_codes"]:
        assert code in CONFIG_ERROR_CODES
        assert code in registered_codes

    # Untrusted caller still cannot claim reserved prefixes
    with pytest.raises((ValueError, ErrorCodeCollisionError)):
        registry.register("mod.rogue", {"CONFIG_CUSTOM_ROGUE"})


def test_mcp_pipeline_convergence_fixture() -> None:
    fixture = json.loads((CONFORMANCE_CONFIG / "mcp_pipeline_convergence.json").read_text())
    for case in fixture["cases"]:
        inp = case["input"]
        opts = PipelineCompileOptions(
            governed=inp["governed"],
            prebuilt_executor_present=inp["prebuilt_executor_present"],
        )
        expected = case["expected"]

        if not expected["ok"]:
            expected_exc = (
                StrategyNotFoundError
                if expected["error_code"] == "STRATEGY_NOT_FOUND"
                else PipelineConfigurationError
            )
            with pytest.raises(expected_exc) as exc_info:
                compile_pipeline_config(inp["pipeline_config"], options=opts)
            assert exc_info.value.code == expected["error_code"]
        else:
            res = compile_pipeline_config(inp["pipeline_config"], options=opts)
            assert res.strategy is not None
            if "warnings_count" in expected:
                assert len(res.warnings) == expected["warnings_count"]
            if "prebuilt_precedence" in expected:
                assert res.prebuilt_precedence is expected["prebuilt_precedence"]
            if "strategy_name" in expected:
                assert res.strategy.name == expected["strategy_name"]

    # Convenience helper works for valid config
    strategy = build_strategy_from_config({"strategy": "standard"}, governed=True)
    assert strategy.name == "standard"


@pytest.mark.asyncio
async def test_acl_authorizer_two_phase_and_visibility() -> None:
    acl = ACL(
        rules=[
            ACLRule(
                callers=["role:analyst"],
                targets=["math.*"],
                effect="allow",
                conditions={"roles": ["analyst"]},
            ),
            ACLRule(
                callers=["role:admin"],
                targets=["admin.*"],
                effect="allow",
            ),
        ],
        default_effect="deny",
    )
    authorizer = ACLAuthorizer(acl)
    assert isinstance(authorizer, Authorizer)

    analyst_ctx = Context.create(
        identity=Identity(id="alice", type="user", roles=("analyst",)),
    )
    analyst_ctx.caller_id = "role:analyst"
    guest_ctx = Context.create(
        identity=Identity(id="bob", type="user", roles=("guest",)),
    )
    guest_ctx.caller_id = "role:guest"
    math_desc = ModuleDescriptor(
        module_id="math.add",
        name="math.add",
        description="Add",
        documentation=None,
        input_schema={"type": "object"},
        output_schema={"type": "object"},
    )
    admin_desc = ModuleDescriptor(
        module_id="admin.purge",
        name="admin.purge",
        description="Purge",
        documentation=None,
        input_schema={"type": "object"},
        output_schema={"type": "object"},
    )

    # Phase 1: authorized analyst
    pre = await authorizer.authorize(
        AuthorizationRequest(
            caller_id=analyst_ctx.caller_id,
            module_id="math.add",
            module_version="1.0.0",
            annotations=ModuleAnnotations(),
            context=analyst_ctx,
            phase="pre_execute",
        )
    )
    assert pre.verdict in ("allow", "allow_conditional")

    # Phase 2: post_validation
    post_ok = await authorizer.authorize(
        AuthorizationRequest(
            caller_id=analyst_ctx.caller_id,
            module_id="math.add",
            module_version="1.0.0",
            annotations=ModuleAnnotations(),
            context=analyst_ctx,
            phase="post_validation",
            inputs={"x": 5},
        )
    )
    assert post_ok.verdict == "allow"

    # Unmatched principal denied fail-closed
    denied = await authorizer.authorize(
        AuthorizationRequest(
            caller_id=guest_ctx.caller_id,
            module_id="admin.purge",
            module_version="1.0.0",
            annotations=ModuleAnnotations(),
            context=guest_ctx,
            phase="pre_execute",
        )
    )
    assert denied.verdict == "deny"

    # Visibility checks match ACL
    assert authorizer.check_visibility("math.add", math_desc, analyst_ctx).visible is True
    assert authorizer.check_visibility("admin.purge", admin_desc, guest_ctx).visible is False


def test_middleware_factory_registry_decoupled() -> None:
    class _DummyMiddleware(Middleware):
        def __init__(self, tag: str) -> None:
            super().__init__(priority=50)
            self.tag = tag

    reg = MiddlewareFactoryRegistry()
    reg.register("dummy", lambda cfg: _DummyMiddleware(str(cfg.get("tag", "default"))))
    assert reg.list_types() == ("dummy",)

    built = reg.build_chain([{"type": "dummy", "tag": "alpha"}])
    assert len(built) == 1
    assert isinstance(built[0], _DummyMiddleware)
    assert built[0].tag == "alpha"

    with pytest.raises(ConfigError):
        reg.build({"type": "unknown_type"})


def test_config_bus_in_memory_defaults() -> None:
    cfg = Config(data={"version": "2.1.0", "project": {"name": "demo"}})
    assert cfg.get("project.name") == "demo"
    assert cfg.get("executor.default_timeout", 30000) == 30000


@pytest.mark.asyncio
async def test_acl_argument_scoped_approval_and_phase2_fresh_inputs() -> None:
    acl = ACL(
        rules=[
            ACLRule(
                callers=["role:ops"],
                targets=["db.query"],
                effect="allow",
                conditions={"arguments": {"has_key": ["query"], "has_none_of": ["drop_table"]}},
                approval="required",
            ),
            ACLRule(
                callers=["role:ops"],
                targets=["db.export"],
                effect="allow",
                conditions={"arguments": {"has_all_keys": ["format", "table"]}},
            ),
        ],
        default_effect="deny",
    )
    authorizer = ACLAuthorizer(acl)

    ctx = Context.create(identity=Identity(id="op1", type="user", roles=("ops",)))
    ctx.caller_id = "role:ops"
    desc = ModuleDescriptor(
        module_id="db.query",
        name="db.query",
        description="Query",
        documentation=None,
        input_schema={"type": "object"},
        output_schema={"type": "object"},
    )

    # Phase 1: argument-scoped allow rule under default-deny MUST return allow_conditional
    pre = await authorizer.authorize(
        AuthorizationRequest(
            caller_id="role:ops",
            module_id="db.query",
            module_version="1.0.0",
            annotations=ModuleAnnotations(),
            context=ctx,
            phase="pre_execute",
        )
    )
    assert pre.verdict == "allow_conditional"
    vis = authorizer.check_visibility("db.query", desc, ctx)
    assert vis.visible is True
    assert vis.access_hint == "conditional"

    # Phase 2: fresh invocation inputs are evaluated (ignoring any stale context data)
    post_ok = await authorizer.authorize(
        AuthorizationRequest(
            caller_id="role:ops",
            module_id="db.query",
            module_version="1.0.0",
            annotations=ModuleAnnotations(),
            context=ctx,
            phase="post_validation",
            inputs={"query": "SELECT 1"},
        )
    )
    assert post_ok.verdict == "require_approval"
    assert post_ok.approval_required is True

    post_deny = await authorizer.authorize(
        AuthorizationRequest(
            caller_id="role:ops",
            module_id="db.query",
            module_version="1.0.0",
            annotations=ModuleAnnotations(),
            context=ctx,
            phase="post_validation",
            inputs={"query": "SELECT 1", "drop_table": True},
        )
    )
    assert post_deny.verdict == "deny"

    # has_all_keys check
    export_ok = await authorizer.authorize(
        AuthorizationRequest(
            caller_id="role:ops",
            module_id="db.export",
            module_version="1.0.0",
            annotations=ModuleAnnotations(),
            context=ctx,
            phase="post_validation",
            inputs={"format": "csv", "table": "orders"},
        )
    )
    assert export_ok.verdict == "allow"

    export_missing = await authorizer.authorize(
        AuthorizationRequest(
            caller_id="role:ops",
            module_id="db.export",
            module_version="1.0.0",
            annotations=ModuleAnnotations(),
            context=ctx,
            phase="post_validation",
            inputs={"format": "csv"},
        )
    )
    assert export_missing.verdict == "deny"


@pytest.mark.asyncio
async def test_acl_authorizer_excludes_resume_credential_from_argument_conditions() -> None:
    acl = ACL(
        rules=[
            ACLRule(
                callers=["@external"],
                targets=["db.export"],
                effect="allow",
                conditions={"arguments": {"has_key": ["_approval_token"]}},
            )
        ],
        default_effect="deny",
    )
    authorizer = ACLAuthorizer(acl)
    context = Context.create()
    decision = await authorizer.authorize(
        AuthorizationRequest(
            caller_id=None,
            module_id="db.export",
            module_version="1.0.0",
            annotations=ModuleAnnotations(),
            context=context,
            phase="post_validation",
            inputs={"_approval_token": "test-credential"},
        )
    )
    assert decision.verdict == "deny"


def test_pipeline_configure_failfast_and_inplace_remove() -> None:
    # Valid non-PEP remove must return a non-None ExecutionStrategy
    res = compile_pipeline_config(
        {"strategy": "standard", "remove": ["middleware_after"]},
        options=PipelineCompileOptions(governed=True),
    )
    assert res.strategy is not None
    assert "middleware_after" not in [s.name for s in res.strategy.steps]

    # Unknown step in configure raises PIPELINE_CONFIGURATION_ERROR
    with pytest.raises(PipelineConfigurationError, match="nonexistent_step"):
        compile_pipeline_config({"strategy": "standard", "configure": {"nonexistent_step": {"timeout_ms": 500}}})

    # Rewriting requires/provides raises naming BOTH offending keys
    with pytest.raises(PipelineConfigurationError) as exc_info:
        compile_pipeline_config(
            {
                "strategy": "standard",
                "configure": {"input_validation": {"requires": ["context"], "provides": ["validated_inputs"]}},
            }
        )
    assert "requires" in str(exc_info.value) and "provides" in str(exc_info.value)
