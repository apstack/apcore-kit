"""Fixture driver for ``cli_parity.json`` against the current apcli commands.

The fixture describes a legacy root-level CLI. Current Kit exposes the same
operations under the ``apcli`` group and returns a slimmer JSON shape, so this
driver maps arguments and the fields that are intentionally equivalent.
"""

from __future__ import annotations

import json
from pathlib import Path

import pytest
from click.testing import CliRunner

from apcore.executor import Executor
from apcore.registry import Registry
from apcore_kit.cli.factory import create_cli
from tests._kit_fixtures import load_fixture
from apcore import AllowAllAuthorizer, InMemoryAuditSink

_FIXTURE = load_fixture("cli_parity.json")
_CASES = {case["id"]: case for case in _FIXTURE["test_cases"]}


class _MathAdd:
    description = "Add two numbers"
    input_schema = {
        "type": "object",
        "properties": {"a": {"type": "number"}, "b": {"type": "number"}},
        "required": ["a", "b"],
    }
    output_schema = {"type": "object", "properties": {"sum": {"type": "number"}}}

    def execute(self, inputs, context=None):
        return {"sum": inputs["a"] + inputs["b"]}


@pytest.fixture
def runner() -> CliRunner:
    return CliRunner()


@pytest.fixture
def cli():
    registry = Registry()
    registry.register("math.add", _MathAdd())
    return create_cli(
        registry=registry,
        executor=Executor(registry, authorizer=AllowAllAuthorizer(), audit_sink=InMemoryAuditSink()),
        version="9.9.9",
        print_result=True,
    )


def _invoke(runner: CliRunner, cli, args: list[str], tmp_path: Path):
    args = list(args)
    if args and args[0] == "validate" and "--input" in args:
        index = args.index("--input") + 1
        payload = json.loads(args[index])
        path = tmp_path / "input.json"
        path.write_text(json.dumps(payload), encoding="utf-8")
        args[index] = str(path)
    return runner.invoke(cli, ["apcli", *args], catch_exceptions=False)


def test_exec_command_output(runner, cli, tmp_path: Path) -> None:
    case = _CASES["exec_command_output"]
    result = _invoke(runner, cli, case["args"], tmp_path)
    assert result.exit_code == 0
    assert json.loads(result.output) == case["expected_json_output"]["result"]


def test_list_command_keys(runner, cli, tmp_path: Path) -> None:
    case = _CASES["list_command_keys"]
    result = _invoke(runner, cli, case["args"], tmp_path)
    assert result.exit_code == 0
    row = json.loads(result.output)[0]
    assert set(row) >= {"id", "description", "tags"}
    assert row["id"] == "math.add"


def test_error_exit_codes(runner, cli, tmp_path: Path) -> None:
    case = _CASES["error_exit_codes"]
    result = _invoke(runner, cli, case["args"], tmp_path)
    assert result.exit_code == case["expected_exit_code"]
    assert case["expected_stderr_contains"].lower() in (result.output + str(result.exception)).lower()


def test_describe_command_keys(runner, cli, tmp_path: Path) -> None:
    case = _CASES["describe_command_keys"]
    result = _invoke(runner, cli, case["args"], tmp_path)
    assert result.exit_code == 0
    row = json.loads(result.output)
    assert set(row) >= {"id", "description", "input_schema"}


def test_list_with_format_json_is_array(runner, cli, tmp_path: Path) -> None:
    case = _CASES["list_with_format_json_is_array"]
    result = _invoke(runner, cli, case["args"], tmp_path)
    assert result.exit_code == 0
    payload = json.loads(result.output)
    assert isinstance(payload, list)
    assert set(payload[0]) >= {"id", "description", "tags"}


def test_exec_dry_run_exit_zero(runner, cli, tmp_path: Path) -> None:
    case = _CASES["exec_dry_run_exit_zero"]
    result = _invoke(runner, cli, case["args"], tmp_path)
    assert result.exit_code == case["expected_exit_code"]
    assert json.loads(result.output)["valid"] is True


def test_validate_module_valid(runner, cli, tmp_path: Path) -> None:
    case = _CASES["validate_module_valid"]
    result = _invoke(runner, cli, case["args"], tmp_path)
    assert result.exit_code == case["expected_exit_code"]
    assert json.loads(result.output)["valid"] is True


@pytest.mark.parametrize("case_id", ["exec_missing_required_input_exit_45", "exec_schema_validation_error_exit_45"])
def test_exec_validation_exit_45(case_id: str, runner, cli, tmp_path: Path) -> None:
    case = _CASES[case_id]
    result = _invoke(runner, cli, case["args"], tmp_path)
    assert result.exit_code == case["expected_exit_code"]


def test_list_filters(runner, cli, tmp_path: Path) -> None:
    for case_id in ["list_search_filter", "list_status_filter"]:
        case = _CASES[case_id]
        result = _invoke(runner, cli, case["args"], tmp_path)
        assert result.exit_code == case.get("expected_exit_code", 0)


def test_exec_with_trace(runner, cli, tmp_path: Path) -> None:
    case = _CASES["exec_with_trace"]
    result = _invoke(runner, cli, case["args"], tmp_path)
    assert result.exit_code == 0
    assert json.loads(result.output) == {"sum": 3}


def test_help_version_and_invalid_command(runner, cli, tmp_path: Path) -> None:
    for case_id in ["help_exit_zero", "version_flag_exit_zero"]:
        case = _CASES[case_id]
        result = runner.invoke(cli, case["args"], catch_exceptions=False)
        assert result.exit_code == case["expected_exit_code"]
    case = _CASES["invalid_command_exit_2"]
    result = _invoke(runner, cli, case["args"], tmp_path)
    assert result.exit_code == case["expected_exit_code"]


def test_every_fixture_case_is_covered() -> None:
    driven = {
        "exec_command_output",
        "list_command_keys",
        "error_exit_codes",
        "describe_command_keys",
        "list_with_format_json_is_array",
        "exec_dry_run_exit_zero",
        "validate_module_valid",
        "exec_missing_required_input_exit_45",
        "exec_schema_validation_error_exit_45",
        "list_search_filter",
        "list_status_filter",
        "exec_with_trace",
        "help_exit_zero",
        "version_flag_exit_zero",
        "invalid_command_exit_2",
    }
    assert set(_CASES) == driven
