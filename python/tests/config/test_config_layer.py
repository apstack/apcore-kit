"""Conformance & unit tests for `apcore_kit.config`."""

from __future__ import annotations

import json
from pathlib import Path

import pytest

from apcore.authorizer import AuthorizationRequest, Authorizer
from apcore.context import Context, Identity
from apcore.errors import ErrorCodeCollisionError, ErrorCodeRegistry, InvalidInputError
from apcore.module import ModuleAnnotations
from apcore.registry.types import ModuleDescriptor
import apcore_kit.config as kit_config
from apcore_kit.app import create_app
from apcore_kit.config import (
    ACL,
    ACLAuthorizer,
    ACLRule,
    CONFIG_ERROR_CODES,
    Config,
    register_config_error_codes,
)

REPO_ROOT = Path(__file__).resolve().parents[3]
CONFORMANCE_CONFIG = REPO_ROOT / "conformance" / "config"


def test_official_layer_error_codes_config() -> None:
    fixture = json.loads((CONFORMANCE_CONFIG / "official_layer_error_codes.json").read_text(encoding="utf-8"))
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
    """AP-09 §3.2: legacy pipeline compilation APIs are retired; mcp.pipeline fails with CONFIG_INVALID."""
    for name in ("compile_pipeline_config", "build_strategy_from_config", "PipelineCompileOptions"):
        assert not hasattr(kit_config, name)

    fixture = json.loads((CONFORMANCE_CONFIG / "mcp_pipeline_convergence.json").read_text(encoding="utf-8"))
    assert fixture["cases"]
    for case in fixture["cases"]:
        pipeline_cfg = case["input"]["pipeline_config"]
        if pipeline_cfg is None:
            continue
        cfg = Config()
        cfg.set("mcp.pipeline", pipeline_cfg)
        with pytest.raises(InvalidInputError) as exc_info:
            create_app(config=cfg, local_zero_config=True, audit_disabled=True)
        assert exc_info.value.code == "CONFIG_INVALID"
        assert "mcp.pipeline" in str(exc_info.value)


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


def test_middleware_factory_registry_retired() -> None:
    assert not hasattr(kit_config, "MiddlewareFactoryRegistry")
    cfg = Config()
    cfg.set("middleware", [{"type": "dummy", "tag": "alpha"}])
    with pytest.raises(InvalidInputError) as exc_info:
        create_app(config=cfg, local_zero_config=True, audit_disabled=True)
    assert exc_info.value.code == "CONFIG_INVALID"
    assert "middleware" in str(exc_info.value)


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


def test_pipeline_section_fails_closed_with_config_invalid() -> None:
    cfg = Config()
    cfg.set("pipeline", {"strategy": "standard", "remove": ["middleware_after"]})
    with pytest.raises(InvalidInputError) as exc_info:
        create_app(config=cfg, local_zero_config=True, audit_disabled=True)
    assert exc_info.value.code == "CONFIG_INVALID"
    assert "pipeline" in str(exc_info.value)
