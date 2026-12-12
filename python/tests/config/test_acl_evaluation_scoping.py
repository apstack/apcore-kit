"""Kit-home drivers for ``acl_evaluation.json``, ``acl_agent_scoping.json``,
and ``specificity.json``."""

from __future__ import annotations

from typing import Any

import pytest

from apcore.context import Context, Identity
from apcore.utils.pattern import calculate_specificity
from apcore_kit.config import ACL, ACLRule
from tests._kit_fixtures import load_fixture


def _build_context(case: dict[str, Any]) -> Context:
    identity_data = case.get("caller_identity")
    if identity_data:
        identity = Identity(
            id=case.get("caller_id") or "unknown",
            type=identity_data.get("type", "user"),
            roles=tuple(identity_data.get("roles", [])),
        )
        ctx = Context.create(identity=identity)
    else:
        ctx = Context.create()
    for depth in range(case.get("call_depth", 0)):
        ctx.call_chain.append(f"_depth_{depth}")
    return ctx


_ACL = load_fixture("acl_evaluation.json")


@pytest.mark.parametrize("case", _ACL["test_cases"], ids=[c["id"] for c in _ACL["test_cases"]])
def test_acl_evaluation(case: dict[str, Any]) -> None:
    rules = [
        ACLRule(
            callers=r["callers"],
            targets=r["targets"],
            effect=r["effect"],
            conditions=r.get("conditions"),
        )
        for r in case["rules"]
    ]
    acl = ACL(rules=rules, default_effect=case["default_effect"])
    needs_context = (
        case.get("caller_identity") is not None
        or case.get("call_depth", 0) > 0
        or any(r.get("conditions") for r in case["rules"])
    )
    ctx = _build_context(case) if needs_context else None
    assert acl.check(caller_id=case["caller_id"], target_id=case["target_id"], context=ctx) == case["expected"]


_AGENT = load_fixture("acl_agent_scoping.json")


@pytest.mark.parametrize(
    "case", _AGENT["test_cases"], ids=[c["id"] for c in _AGENT["test_cases"]]
)
def test_acl_agent_scoping(case: dict[str, Any]) -> None:
    rules = [
        ACLRule(
            callers=r["callers"],
            targets=r["targets"],
            effect=r["effect"],
            conditions=r.get("conditions"),
        )
        for r in _AGENT["rules"]
    ]
    acl = ACL(rules=rules, default_effect=_AGENT["default_effect"])
    ctx = _build_context(case)
    assert (
        acl.check(caller_id=case["caller_id"], target_id=case["target_id"], context=ctx)
        == case["expected"]
    )


_DELEGATION = load_fixture("identity_delegation_acl.json")


@pytest.mark.parametrize("case", _DELEGATION["test_cases"], ids=lambda case: case["id"])
def test_identity_delegation_acl(case: dict[str, Any]) -> None:
    inputs = case["input"]
    context = Context.deserialize({"identity": inputs["identity"]})
    rules = [ACLRule(**rule) for rule in inputs["rules"]]
    acl = ACL(rules=rules, default_effect=inputs.get("default_effect", "deny"))
    decision = acl.check("@external", "delegation.target", context)
    assert ("allow" if decision else "deny") == case["expected"]["effect"]


_SPECIFICITY = load_fixture("specificity.json")


@pytest.mark.parametrize(
    "case", _SPECIFICITY["test_cases"], ids=[c["id"] for c in _SPECIFICITY["test_cases"]]
)
def test_specificity(case: dict[str, Any]) -> None:
    assert calculate_specificity(case["pattern"]) == case["expected_score"]
