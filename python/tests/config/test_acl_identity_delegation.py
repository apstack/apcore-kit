"""Concrete ACL decisions for delegated identities on each policy entry point."""

import pytest

from apcore.context import Context
from apcore_kit.config import ACL, ACLRule

from tests._kit_fixtures import case_ids, load_fixture

FIXTURE = "acl_identity_delegation.json"


@pytest.mark.asyncio
@pytest.mark.parametrize("case", load_fixture(FIXTURE)["test_cases"], ids=case_ids(FIXTURE))
async def test_acl_identity_delegation(case) -> None:
    inputs, expected = case["input"], case["expected"]
    context = Context.deserialize({"identity": inputs["identity"]})
    acl = ACL([ACLRule(**rule) for rule in inputs["rules"]], default_effect=inputs.get("default_effect", "deny"))
    assert acl.check_access(None, "delegation.target", context).access == expected["effect"]
    assert (await acl.async_check_access(None, "delegation.target", context)).access == expected["effect"]
    assert acl.evaluate_visibility(None, "delegation.target", context).visible is (expected["effect"] == "allow")
