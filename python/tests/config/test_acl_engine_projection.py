"""Kit ACL accepts an explicit invocation projection without mutating Context."""

class TestACLProjection:
    def test_check_access_takes_an_explicit_projection(self):
        from apcore_kit.config import ACL, ACLRule, GovernanceProjection
        from apcore.context import Context

        acl = ACL(
            rules=[
                ACLRule(
                    callers=["*"],
                    targets=["billing.*"],
                    effect="allow",
                    conditions={"arguments": {"has_key": ["amount"]}},
                )
            ],
            default_effect="deny",
        )
        ctx = Context.create()

        granted = acl.check_access("api.x", "billing.charge", ctx, projection=GovernanceProjection.of({"amount": 1}))
        assert granted.access == "allow"

        # A different call, same Context: the previous projection must not decide it.
        denied = acl.check_access("api.x", "billing.charge", ctx, projection=GovernanceProjection.of({"note": "x"}))
        assert denied.access == "deny"

    def test_the_caller_context_is_not_mutated_by_check_access(self):
        from apcore_kit.config import ACL, GovernanceProjection
        from apcore.context import Context

        acl = ACL(rules=[], default_effect="deny")
        ctx = Context.create()
        acl.check_access("api.x", "billing.charge", ctx, projection=GovernanceProjection.of({"amount": 1}))

        assert ctx.governance_projection is None

    def test_without_a_projection_an_arguments_condition_stays_unevaluable(self):
        from apcore_kit.config import ACL, ACLRule
        from apcore.context import Context

        acl = ACL(
            rules=[
                ACLRule(
                    callers=["*"],
                    targets=["billing.*"],
                    effect="allow",
                    conditions={"arguments": {"has_none_of": ["amount"]}},
                )
            ],
            default_effect="deny",
        )
        # No projection: `has_none_of` MUST NOT be vacuously satisfied (§6.1.8).
        assert acl.check_access("api.x", "billing.charge", Context.create()).access == "deny"
