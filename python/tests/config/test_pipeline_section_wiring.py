"""Drive the Kit compiler and actual governed App from the paired Config cases."""

from __future__ import annotations

import json
from pathlib import Path
from typing import Any

import pytest

from apcore.audit import InMemoryAuditSink
from apcore.authorizer import AllowAllAuthorizer
from apcore.pipeline import BaseStep, PipelineContext, StepResult
from apcore_kit.app import create_app
from apcore_kit.config import (
    Config,
    PipelineCompileOptions,
    PipelineConfigurationError,
    compile_pipeline_config,
    register_step_type,
    unregister_step_type,
)

from tests._kit_fixtures import load_fixture

FIXTURE = load_fixture("pipeline_section_wiring.json")
CASES: dict[str, dict[str, Any]] = {tc["id"]: tc for tc in FIXTURE["test_cases"]}


class _ProbeStep(BaseStep):
    """No-op step registered under the fixture's `register_step_type` name."""

    async def execute(self, ctx: PipelineContext) -> StepResult:
        return StepResult(action="continue")


class _EchoModule:
    description = "Echo one validated value"
    input_schema = {"type": "object", "properties": {"message": {"type": "string"}}, "required": ["message"]}
    output_schema = input_schema

    def execute(self, inputs: dict[str, Any], context: Any) -> dict[str, Any]:
        return inputs


@pytest.fixture(params=list(CASES))
def pipeline_case(request: pytest.FixtureRequest, tmp_path: Path):
    case = CASES[request.param]
    config_path = tmp_path / "apcore.yaml"
    config_path.write_text(json.dumps(case["input"]["config"]), encoding="utf-8")
    type_name = case["input"].get("register_step_type")
    if type_name:
        register_step_type(type_name, lambda _config: _ProbeStep(type_name))
    try:
        yield case, config_path
    finally:
        if type_name:
            unregister_step_type(type_name)


def test_loaded_pipeline_compilation(pipeline_case: tuple[dict[str, Any], Path]) -> None:
    case, config_path = pipeline_case
    expected = case["expected"]
    config = Config.load(str(config_path))
    options = PipelineCompileOptions(governed=True)
    if "error_code" in expected:
        with pytest.raises(PipelineConfigurationError, match=expected["step"]) as caught:
            compile_pipeline_config(config.get("pipeline"), options)
        assert caught.value.code == expected["error_code"]
        return
    result = compile_pipeline_config(config.get("pipeline"), options)
    assert [step.name for step in result.strategy.steps] == expected["steps"]


def test_loaded_pipeline_gates_app_startup(pipeline_case: tuple[dict[str, Any], Path]) -> None:
    case, config_path = pipeline_case
    expected = case["expected"]
    audit = InMemoryAuditSink()
    options = dict(
        config_path=config_path,
        authorizer=AllowAllAuthorizer(),
        audit_sink=audit,
        enable_runtime=False,
        enable_ops=False,
        enable_toolkit=False,
    )
    if "error_code" in expected:
        with pytest.raises(PipelineConfigurationError, match=expected["step"]) as caught:
            create_app(**options)
        assert caught.value.code == expected["error_code"]
        return
    if "register_step_type" in case["input"]:
        with pytest.raises(PipelineConfigurationError, match="fixed governed pipeline"):
            create_app(**options)
        return

    app = create_app(**options)
    try:
        assert app.executor.is_governed
        app.registry.register("fixture.echo", _EchoModule())
        payload = {"message": "ready"}
        assert app.call("fixture.echo", payload) == payload
        assert [record.phase for record in audit.records] == ["intent", "outcome"]
    finally:
        app.close()


def test_every_fixture_case_is_driven() -> None:
    """A case added to the canonical fixture must fail here, not go unnoticed."""
    from tests._kit_fixtures import case_ids

    assert set(case_ids("pipeline_section_wiring.json")) == set(CASES)
