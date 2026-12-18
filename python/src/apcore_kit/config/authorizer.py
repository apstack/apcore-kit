"""Official ACL Authorizer adapter implementing Core 0.35 unified two-phase Authorizer."""

from __future__ import annotations

from typing import Any

from apcore.authorizer import (
    AccessDecision as CoreAccessDecision,
    AuthorizationRequest,
    Authorizer,
    VisibilityDecision as CoreVisibilityDecision,
)
from apcore.context import Context
from apcore.registry.types import ModuleDescriptor
from apcore_kit.config.acl import ACL
from apcore_kit.config.governance_projection import GovernanceProjection

__all__ = ["ACLAuthorizer"]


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

    async def authorize(self, request: AuthorizationRequest) -> CoreAccessDecision:
        caller_id = request.caller_id if request.caller_id is not None else request.context.caller_id
        ann_requires_approval = bool(getattr(request.annotations, "requires_approval", False))
        try:
            if request.phase == "pre_execute":
                vis = self._acl.evaluate_visibility(
                    caller_id,
                    request.module_id,
                    context=request.context,
                    defer_dynamic_conditions=True,
                )
                if not vis.visible:
                    return CoreAccessDecision(
                        verdict="deny",
                        reason=f"Access denied for '{request.module_id}'",
                    )
                if vis.approval_conditional:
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
            projection = GovernanceProjection.of(request.inputs)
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
            vis = self._acl.evaluate_visibility(context.caller_id, module_id, context=context, allow_conditional=True)
            if not vis.visible:
                return CoreVisibilityDecision(visible=False, access_hint="denied")
            if vis.approval_conditional:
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
