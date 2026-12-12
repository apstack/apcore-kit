"""Kit ACL rule data model."""

from apcore_kit.config import ACLRule


class TestACLRuleCreation:
    def test_creation_with_all_fields(self) -> None:
        """ACLRule creation with all fields stores them correctly."""
        rule = ACLRule(
            callers=["mod.a"],
            targets=["mod.b"],
            effect="allow",
            description="test rule",
            conditions={"roles": ["admin"]},
        )
        assert rule.callers == ["mod.a"]
        assert rule.targets == ["mod.b"]
        assert rule.effect == "allow"
        assert rule.description == "test rule"
        assert rule.conditions == {"roles": ["admin"]}

    def test_default_values(self) -> None:
        """ACLRule with only required fields has correct defaults."""
        rule = ACLRule(callers=["*"], targets=["*"], effect="deny")
        assert rule.description == ""
        assert rule.conditions is None

    def test_equality_comparison(self) -> None:
        """ACLRule instances with identical fields are equal."""
        rule1 = ACLRule(callers=["mod.a"], targets=["mod.b"], effect="allow")
        rule2 = ACLRule(callers=["mod.a"], targets=["mod.b"], effect="allow")
        rule3 = ACLRule(callers=["mod.a"], targets=["mod.b"], effect="deny")
        assert rule1 == rule2
        assert rule1 != rule3
