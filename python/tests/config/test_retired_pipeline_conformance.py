"""Run the migrated pipeline fixtures through Kit 0.3 app assembly."""

import pytest
from apcore.errors import InvalidInputError

from apcore_kit.app import create_app
from apcore_kit.config import Config
from tests._kit_fixtures import load_fixture


@pytest.mark.parametrize(
    "case",
    load_fixture("gate_step_configure.json")["test_cases"]
    + load_fixture("pipeline_failfast_config.json")["test_cases"],
    ids=lambda case: case["id"],
)
def test_retired_pipeline_fails_at_assembly(case: dict) -> None:
    inputs = case["input"]
    config = inputs["yaml"] if "yaml" in inputs else {"pipeline": inputs["strategy"]}
    with pytest.raises(InvalidInputError, match="pipeline") as exc_info:
        create_app(config=Config(config), enable_runtime=False, enable_ops=False, enable_toolkit=False)
    assert exc_info.value.code == case["expected"]["error_code"]
