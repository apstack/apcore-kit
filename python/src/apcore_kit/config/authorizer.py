"""Official ACL Authorizer adapter implementing Core 0.35 unified two-phase Authorizer."""

from __future__ import annotations

from dataclasses import dataclass
from typing import Any

from apcore.authorizer import (
    AccessDecision as CoreAccessDecision,
    AuthorizationRequest,
    Authorizer,
    VisibilityDecision as CoreVisibilityDecision,
)
from apcore.context import Context
from apcore.registry.types import ModuleDescriptor
from apcore.utils.pattern import match_pattern
from apcore_kit.config.acl import ACL

__all__ = ["ACLAuthorizer"]


@dataclass(frozen=True)
class _ArgumentsProjection:
    """Minimal call-scoped projection exposing `.keys` for `_ArgumentsHandler`."""

    keys: frozenset[str]


def _has_argument_conditions(conditions: Any) -> bool:
    if not isinstance(conditions, dict):
        return False
    if "arguments" in conditions:
        return True
    for key in ("$or", "$and"):
        sub = conditions.get(key)
        if isinstance(sub, list) and any(_has_argument_conditions(item) for item in sub):
            return True
    if "$not" in conditions and _has_argument_conditions(conditions["$not"]):
        return True
    return False


def _match_pattern_list(patterns: Any, value: str) -> bool:
    if not patterns:
        return False
    if patterns[0] == "$not":
        return not any(match_pattern(p, value) for p in patterns[1:])
    positive_matched = False
    for p in patterns:
        if isinstance(p, str) and p.startswith("!"):
            if match_pattern(p[1:], value):
                return False
        elif isinstance(p, str) and match_pattern(p, value):
            positive_matched = True
    return positive_matched


def _strip_argument_conditions(conditions: Any) -> dict[str, Any] | None:
    """Recursively strip `arguments` predicates for Phase 1 pre-admission screening.

    For `$or`: if ANY branch depends solely on `arguments` (strips to `None`), that
    branch could succeed in Phase 2, so the whole `$or` is deferred (stripped) rather
    than forcing non-argument siblings to pass in Phase 1.
    """
    if not isinstance(conditions, dict):
        return None
    remaining: dict[str, Any] = {}
    for k, v in conditions.items():
        if k == "arguments":
            continue
        if k == "$and" and isinstance(v, list):
            cleaned = [c for item in v if (c := _strip_argument_conditions(item)) is not None]
            if cleaned:
                remaining[k] = cleaned
        elif k == "$or" and isinstance(v, list):
            cleaned_branches: list[dict[str, Any]] = []
            any_arg_only = False
            for item in v:
                stripped_item = _strip_argument_conditions(item)
                if stripped_item is None:
                    any_arg_only = True
                    break
                cleaned_branches.append(stripped_item)
            if not any_arg_only and cleaned_branches:
                remaining[k] = cleaned_branches
        elif k == "$not" and isinstance(v, dict):
            if _has_argument_conditions(v):
                continue
            remaining[k] = v
        else:
            remaining[k] = v
    return remaining or None


def _identity_has_scopes(context: Context[Any] | None) -> bool:
    identity = getattr(context, "identity", None) if context is not None else None
    return identity is not None and getattr(identity, "scopes", None) is not None


def _rule_has_nonempty_top_level_scopes(conditions: Any) -> bool:
    if not isinstance(conditions, dict):
        return False
    scopes = conditions.get("scopes")
    return isinstance(scopes, (list, tuple)) and len(scopes) > 0 and all(isinstance(s, str) and s for s in scopes)


def _descriptor_requires_approval(descriptor: Any) -> bool:
    ann = getattr(descriptor, "annotations", None)
    return bool(getattr(ann, "requires_approval", False)) if ann is not None else False


class ACLAuthorizer(Authorizer):
    """Bridges Kit's declarative ``ACL`` rule engine to Core's two-phase ``Authorizer`` contract.

    - Phase 1 (``pre_execute``): Evaluates caller/target/identity/scope rules BEFORE argument
      validation. When a matching ``allow`` rule depends on ``arguments`` conditions not yet
      validated, returns ``allow_conditional`` (never prematurely denying under default-deny)
      so Step 4-5 validation can run before Phase 2 evaluation.
    - Phase 2 (``post_validation``): Evaluates the full rule set including ``arguments``
      conditions against a fresh per-invocation projection built strictly from ``request.inputs``
      and surfaces rule-driven ``approval_required`` / ``require_approval`` verdicts.
    - ``check_visibility``: Synchronously evaluates capability visibility, preserving
      ``conditional`` and ``requires_approval`` hints and failing closed on evaluation errors.
    """

    def __init__(self, acl: ACL) -> None:
        self._acl = acl

    @property
    def acl(self) -> ACL:
        return self._acl

    def _has_matching_argument_scoped_allow(
        self,
        caller_id: str | None,
        module_id: str,
        context: Context[Any] | None,
    ) -> bool:
        """Return True if an argument-scoped allow rule matches caller/target before any matching deny."""
        effective_caller = caller_id if caller_id else "@external"
        rules = getattr(self._acl, "rules", None) or getattr(self._acl, "_rules", ())
        for rule in rules:
            if not _match_pattern_list(rule.callers, effective_caller):
                continue
            if not _match_pattern_list(rule.targets, module_id):
                continue
            has_args = _has_argument_conditions(rule.conditions)
            if rule.effect == "deny" and not has_args:
                if rule.conditions is None:
                    return False
                sub_acl = ACL(rules=[rule], default_effect="allow")
                if sub_acl.check_access(caller_id, module_id, context=context).access == "deny":
                    return False
            if rule.effect == "allow" and has_args:
                # Scope-enabled identities require a non-empty top-level `scopes` grant on allow rules.
                if _identity_has_scopes(context) and not _rule_has_nonempty_top_level_scopes(rule.conditions):
                    continue
                stripped = _strip_argument_conditions(rule.conditions)
                if stripped is None:
                    return True
                # Verify non-argument preconditions (e.g. roles/scopes/identity_types) pass.
                from apcore_kit.config.acl import ACLRule

                probe = ACLRule(
                    callers=list(rule.callers),
                    targets=list(rule.targets),
                    effect="allow",
                    conditions=stripped,
                )
                sub_acl = ACL(rules=[probe], default_effect="deny")
                if sub_acl.check_access(caller_id, module_id, context=context).access == "allow":
                    return True
        return False

    async def authorize(self, request: AuthorizationRequest) -> CoreAccessDecision:
        caller_id = request.caller_id if request.caller_id is not None else request.context.caller_id
        ann_requires_approval = bool(getattr(request.annotations, "requires_approval", False))
        try:
            if request.phase == "pre_execute":
                vis = self._acl.evaluate_visibility(caller_id, request.module_id, context=request.context)
                if not vis.visible:
                    if self._has_matching_argument_scoped_allow(caller_id, request.module_id, request.context):
                        return CoreAccessDecision(
                            verdict="allow_conditional",
                            reason="Deferred to post_validation for argument-scoped ACL evaluation",
                            approval_required=False,
                        )
                    return CoreAccessDecision(
                        verdict="deny",
                        reason=f"Access denied for '{request.module_id}'",
                    )
                if vis.approval_conditional or self._has_matching_argument_scoped_allow(
                    caller_id, request.module_id, request.context
                ):
                    return CoreAccessDecision(
                        verdict="allow_conditional",
                        reason="Deferred to post_validation for conditional/argument policy evaluation",
                        approval_required=False,
                    )
                if vis.approval_required or ann_requires_approval:
                    return CoreAccessDecision(
                        verdict="require_approval",
                        reason=f"Approval required for '{request.module_id}'",
                        approval_required=True,
                    )
                return CoreAccessDecision(verdict="allow", reason="rule_match")

            # Phase 2: post_validation — ALWAYS bind projection to THIS invocation's inputs.
            if request.inputs is not None:
                projection: Any = _ArgumentsProjection(keys=frozenset(request.inputs.keys()))
            else:
                projection = None
            decision = await self._acl.async_check_access(
                caller_id,
                request.module_id,
                context=request.context,
                projection=projection,
            )
            rule_id = str(decision.matched_rule_index) if decision.matched_rule_index is not None else None
            if decision.access != "allow":
                return CoreAccessDecision(
                    verdict="deny",
                    reason=decision.reason or f"Access denied for '{request.module_id}'",
                    rule_id=rule_id,
                )
            if decision.approval_required or ann_requires_approval:
                return CoreAccessDecision(
                    verdict="require_approval",
                    reason=decision.reason,
                    rule_id=rule_id,
                    approval_required=True,
                )
            return CoreAccessDecision(
                verdict="allow",
                reason=decision.reason,
                rule_id=rule_id,
            )
        except Exception as exc:  # Fail closed on any PDP evaluation error.
            return CoreAccessDecision(
                verdict="deny",
                reason=f"ACL evaluation error: {exc}",
            )

    def check_visibility(
        self,
        module_id: str,
        descriptor: ModuleDescriptor,
        context: Context[Any],
    ) -> CoreVisibilityDecision:
        ann_requires_approval = _descriptor_requires_approval(descriptor)
        try:
            vis = self._acl.evaluate_visibility(context.caller_id, module_id, context=context)
            if not vis.visible:
                if self._has_matching_argument_scoped_allow(context.caller_id, module_id, context):
                    return CoreVisibilityDecision(visible=True, access_hint="conditional")
                return CoreVisibilityDecision(visible=False, access_hint="denied")
            if vis.approval_conditional or self._has_matching_argument_scoped_allow(
                context.caller_id, module_id, context
            ):
                return CoreVisibilityDecision(visible=True, access_hint="conditional")
            if vis.approval_required or ann_requires_approval:
                return CoreVisibilityDecision(visible=True, access_hint="requires_approval")
            return CoreVisibilityDecision(visible=True, access_hint="allowed")
        except Exception as exc:  # Fail closed on visibility error.
            return CoreVisibilityDecision(
                visible=False,
                access_hint="denied",
                reason=f"ACL visibility evaluation error: {exc}",
            )
