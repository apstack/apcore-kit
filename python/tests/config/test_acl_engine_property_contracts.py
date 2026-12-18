"""Rule-engine properties at the Kit ACL boundary."""

from apcore_kit.config import ACL, ACLRule


class TestACLCheckProperties:
    """Property contract tests for ACL.check."""

    def test_acl_check_property_no_raise_for_deny(self) -> None:
        """Tests acl.check.property.no_raise_for_deny

        ACL.check() must return False for a denied call, NOT raise ACLDeniedError.
        Raises are the executor's responsibility, not the ACL layer.
        """
        acl = ACL(rules=[], default_effect="deny")
        result = acl.check(caller_id="some.caller", target_id="some.target")
        # Must return False — not raise
        assert result is False

    def test_acl_check_property_return_bool_allow(self) -> None:
        """Tests acl.check.property.return_bool

        ACL.check() must return a plain Python bool (True) for allowed calls.
        """
        acl = ACL(
            rules=[ACLRule(callers=["test.*"], targets=["*"], effect="allow")],
            default_effect="deny",
        )
        result = acl.check(caller_id="test.module", target_id="other.module")
        assert isinstance(result, bool)
        assert result is True

    def test_acl_check_property_return_bool_deny(self) -> None:
        """Tests acl.check.property.return_bool

        ACL.check() must return a plain Python bool (False) for denied calls.
        """
        acl = ACL(rules=[], default_effect="deny")
        result = acl.check(caller_id="test.module", target_id="other.module")
        assert isinstance(result, bool)
        assert result is False

    def test_acl_check_property_idempotent_allow(self) -> None:
        """Tests acl.check.property.idempotent

        Identical inputs to ACL.check() must always produce the same decision.
        Called three times to confirm stability.
        """
        acl = ACL(
            rules=[ACLRule(callers=["api.*"], targets=["data.*"], effect="allow")],
            default_effect="deny",
        )
        caller = "api.handler"
        target = "data.reader"
        results = [acl.check(caller_id=caller, target_id=target) for _ in range(3)]
        # All results must be the same
        assert len(set(results)) == 1
        assert results[0] is True

    def test_acl_check_property_idempotent_deny(self) -> None:
        """Tests acl.check.property.idempotent

        Identical denied inputs must always produce False on repeated calls.
        """
        acl = ACL(rules=[], default_effect="deny")
        caller = "unknown.caller"
        target = "protected.resource"
        results = [acl.check(caller_id=caller, target_id=target) for _ in range(3)]
        assert len(set(results)) == 1
        assert results[0] is False
