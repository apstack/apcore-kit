"""Kit declarative governance gate checks."""

import pytest

from apcore.builtin_steps import BuiltinACLCheck
from apcore.registry import Registry
from apcore_kit.config import PipelineConfigurationError, build_strategy_from_config


def test_acl_check_default_pure_true_is_accepted() -> None:
    """``acl_check`` is pure by default (validate() runs it); writing the default is accepted."""
    strategy = build_strategy_from_config({"configure": {"acl_check": {"pure": True}}}, registry=Registry())
    gate = next(step for step in strategy.steps if isinstance(step, BuiltinACLCheck))
    assert gate.pure is True


def test_config_error_names_every_offending_key() -> None:
    with pytest.raises(PipelineConfigurationError) as excinfo:
        build_strategy_from_config(
            {"configure": {"approval_gate": {"ignore_errors": True, "match_modules": ["x.*"], "pure": True}}},
            registry=Registry(),
        )
    message = str(excinfo.value)
    for needle in ("approval_gate", "ignore_errors", "match_modules", "pure"):
        assert needle in message
