"""Generated CLI options use JSON containers before invoking the Executor."""

from __future__ import annotations

import json
from copy import deepcopy
from importlib.metadata import version
from pathlib import Path
from typing import Any

import click
import pytest
from tests._paths import shared_fixtures
from apcore import Context, Executor, Registry
from click.testing import CliRunner

from apcore_kit.cli.cli import build_module_command
from apcore_kit.cli.exit_codes import EXIT_SCHEMA_VALIDATION_ERROR
from apcore import AllowAllAuthorizer, InMemoryAuditSink

_FIXTURE = json.loads(
    (shared_fixtures("cli") / "structured_flags.json").read_text(encoding="utf-8")
)


class _CaptureModule:
    description = "Capture the inputs received by the module"
    output_schema = {"type": "object"}

    def __init__(self, input_schema: dict[str, Any]) -> None:
        self.input_schema = input_schema
        self.calls: list[dict[str, Any]] = []

    def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
        self.calls.append(inputs)
        return inputs


def _command(schema: dict[str, Any]) -> tuple[click.Command, _CaptureModule]:
    module = _CaptureModule(schema)
    registry = Registry()
    registry.register("test.structured_flags", module)
    descriptor = registry.get_definition("test.structured_flags")
    assert descriptor is not None
    return build_module_command(descriptor, Executor(registry, authorizer=AllowAllAuthorizer(), audit_sink=InMemoryAuditSink())), module


@pytest.mark.parametrize("case", _FIXTURE["test_cases"], ids=lambda case: case["id"])
def test_shared_structured_flag_contract(case: dict[str, Any], tmp_path: Path) -> None:
    command, module = _command(case.get("schema", _FIXTURE["schema"]))
    args = case["args"]
    if "document" in case:
        path = tmp_path / "input.json"
        path.write_text(json.dumps(case["document"]), encoding="utf-8")
        args = ["--input", str(path), *args]
    result = CliRunner().invoke(command, args)
    expected = case["expected"]
    assert result.exit_code == expected["exit_code"], result.output
    assert len(module.calls) == expected["calls"]
    if expected["calls"]:
        assert module.calls == [expected["input"]]
    else:
        assert result.stderr


def test_embedded_local_validation_preserves_nullable_defaults() -> None:
    schema = {
        "type": "object",
        "properties": {
            "label": {"anyOf": [{"type": "string"}, {"type": "null"}], "default": None},
            "polish": {"anyOf": [{"type": "boolean"}, {"type": "null"}], "default": None},
        },
    }
    module = _CaptureModule(schema)
    registry = Registry()
    registry.register("test.embedded", module)
    descriptor = registry.get_definition("test.embedded")
    assert descriptor is not None

    class EmbeddedExecutor:
        def call(self, module_id, inputs, *args, **kwargs):
            return module.execute(inputs, None)

    command = build_module_command(descriptor, EmbeddedExecutor(), host_config=False)
    for args, expected in [([], None), (["--no-polish"], False), (["--polish"], True)]:
        result = CliRunner().invoke(command, args)
        assert result.exit_code == 0, result.output
        assert module.calls[-1] == {"label": None, "polish": expected}


@pytest.mark.skipif(version("apcore") == "0.33.0", reason="Core 0.33.0 loses root references inside unions")
def test_nullable_flag_resolves_a_referenced_container_branch() -> None:
    schema = deepcopy(_FIXTURE["schema"])
    schema["$defs"] = {"labels": {"type": "array", "items": {"type": "string"}}}
    schema["properties"]["maybe_labels"]["oneOf"][0] = {"$ref": "#/$defs/labels"}
    command, module = _command(schema)

    for value in ('["choice"]', "null"):
        invoked = CliRunner().invoke(command, ["--filters", "{}", "--labels", "[]", "--maybe-labels", value])
        assert invoked.exit_code == 0, invoked.output

    assert module.calls == [
        {"filters": {}, "labels": [], "maybe_labels": ["choice"]},
        {"filters": {}, "labels": [], "maybe_labels": None},
    ]


@pytest.mark.parametrize("source", ["stdin", "file"])
def test_structured_flags_override_input_without_reparsing_it(tmp_path: Path, source: str) -> None:
    schema = deepcopy(_FIXTURE["schema"])
    schema["properties"]["labels"]["default"] = ["default"]
    command, module = _command(schema)
    inline = json.dumps({"filters": {"from_input": True}, "labels": ["inline"], "note": "[]"})
    path = tmp_path / "payload.json"
    path.write_text(inline, encoding="utf-8")
    result = CliRunner().invoke(
        command,
        ["--input", "-" if source == "stdin" else str(path), "--filters", '{"from_flag":true}'],
        input=inline if source == "stdin" else None,
    )
    assert result.exit_code == 0, result.output
    assert module.calls == [{"filters": {"from_flag": True}, "labels": ["inline"], "note": "[]"}]


def test_structured_schema_defaults_stay_native() -> None:
    schema = deepcopy(_FIXTURE["schema"])
    schema["properties"]["filters"]["default"] = {"enabled": True}
    schema["properties"]["labels"]["default"] = ["default"]
    command, module = _command(schema)
    result = CliRunner().invoke(command, [])
    assert result.exit_code == 0, result.output
    assert module.calls == [{"filters": {"enabled": True}, "labels": ["default"]}]


def test_input_strings_are_not_decoded_as_structured_flags() -> None:
    command, module = _command(_FIXTURE["schema"])
    result = CliRunner().invoke(command, ["--input", "-"], input='{"filters":"{}","labels":[]}')
    assert result.exit_code == EXIT_SCHEMA_VALIDATION_ERROR, result.output
    assert module.calls == []


def test_non_json_literals_fail_before_execution() -> None:
    command, module = _command(_FIXTURE["schema"])
    result = CliRunner().invoke(command, ["--filters", '{"value": NaN}', "--labels", "[]"])
    assert result.exit_code == EXIT_SCHEMA_VALIDATION_ERROR, result.output
    assert module.calls == []


def test_object_flag_reads_bounded_utf8_json_file(tmp_path: Path) -> None:
    payload = '{"label":"é"}'
    path = tmp_path / "filters.json"
    path.write_text(payload, encoding="utf-8")
    command, module = _command(_FIXTURE["schema"])
    args = ["--filters", f"@{path}", "--labels", "one"]
    limit = len(payload.encode("utf-8"))
    runner = CliRunner()

    accepted = runner.invoke(command, [*args, "--max-input-bytes", str(limit)])
    rejected = runner.invoke(command, [*args, "--max-input-bytes", str(limit - 1)])
    assert accepted.exit_code == 0, accepted.output
    assert rejected.exit_code == EXIT_SCHEMA_VALIDATION_ERROR, rejected.output
    assert module.calls == [{"filters": {"label": "é"}, "labels": ["one"]}]


def test_generated_and_generic_stdin_limit_precedence(monkeypatch: pytest.MonkeyPatch, tmp_path: Path) -> None:
    from apcore_kit.cli.discovery import register_exec_command

    module = _CaptureModule(_FIXTURE["schema"])
    registry = Registry()
    registry.register("test.structured_flags", module)
    descriptor = registry.get_definition("test.structured_flags")
    assert descriptor is not None
    executor = Executor(registry, authorizer=AllowAllAuthorizer(), audit_sink=InMemoryAuditSink())
    command = build_module_command(descriptor, executor)
    group = click.Group()
    register_exec_command(group, registry, executor)
    payload = '{"filters":{},"labels":["é"]}'
    limit = len(payload.encode("utf-8"))
    monkeypatch.setenv("APCORE_CLI_STDIN_BUFFER_LIMIT", "1")
    monkeypatch.chdir(tmp_path)
    Path("apcore.yaml").write_text(f"cli:\n  stdin_buffer_limit: {limit}\n", encoding="utf-8")
    runner = CliRunner()
    for cli, prefix in ((command, []), (group, ["exec", "test.structured_flags"])):
        args = [*prefix, "--input", "-"]
        assert runner.invoke(cli, args, input=payload).exit_code == 2
        assert runner.invoke(cli, [*args, "--max-input-bytes", str(limit)], input=payload).exit_code == 0
        assert runner.invoke(cli, [*args, "--large-input"], input=payload).exit_code == 0
    monkeypatch.delenv("APCORE_CLI_STDIN_BUFFER_LIMIT")
    assert runner.invoke(command, ["--input", "-"], input=payload).exit_code == 0


def test_nullable_and_enum_container_flags_use_the_schema_validator() -> None:
    schema = deepcopy(_FIXTURE["schema"])
    schema["properties"]["filters"] = {"type": ["object", "null"]}
    schema["properties"]["labels"]["enum"] = [["allowed"]]
    command, module = _command(schema)
    accepted = CliRunner().invoke(command, ["--filters", "{}", "--labels", '["allowed"]'])
    nullable = CliRunner().invoke(command, ["--filters", "null", "--labels", '["allowed"]'])
    rejected = CliRunner().invoke(command, ["--filters", "{}", "--labels", '["other"]'])
    assert accepted.exit_code == 0, accepted.output
    assert nullable.exit_code == 0, nullable.output
    assert rejected.exit_code == EXIT_SCHEMA_VALIDATION_ERROR, rejected.output
    assert module.calls == [
        {"filters": {}, "labels": ["allowed"]},
        {"filters": None, "labels": ["allowed"]},
    ]


def test_omitted_boolean_has_no_implicit_default_in_help() -> None:
    command, _ = _command({"type": "object", "properties": {"enabled": {"type": "boolean"}}})
    result = CliRunner().invoke(command, ["--help"])
    assert result.exit_code == 0
    assert "--no-enabled" in result.output
    assert "default: no-enabled" not in result.output


_REDACTION = json.loads((shared_fixtures("cli") / "projection_and_redaction.json").read_text(encoding="utf-8"))


@pytest.mark.parametrize("args", _REDACTION["invalid_args"])
@pytest.mark.parametrize("sandbox", [False, True])
def test_sensitive_arguments_reject_before_dispatch(args, sandbox):
    command, module = _command(_REDACTION["schema"])
    result = CliRunner().invoke(command, (["--sandbox"] if sandbox else []) + args)
    assert "PRIVATE_" not in result.output
    assert result.exit_code == 2
    assert module.calls == []


@pytest.mark.parametrize("case", _REDACTION["composed"])
def test_composed_sensitive_choice_rejects_before_dispatch(case: dict[str, Any]) -> None:
    """P1-02. A later branch cannot clear the sensitivity of an enum flag."""
    command, module = _command(case["schema"])
    result = CliRunner().invoke(command, case["args"])
    assert result.exit_code == 2
    assert "Invalid choice." in result.stderr
    assert "PRIVATE_" not in result.output
    assert module.calls == []


@pytest.mark.parametrize("keyword", ["allOf", "anyOf", "oneOf"])
def test_sensitive_numeric_reference_in_composition(keyword: str) -> None:
    """P1-02. Preserve sensitivity from a reference target through composition."""
    schema = {
        "type": "object",
        "$defs": {"pin": {"type": "integer", "x-sensitive": True}},
        "properties": {"pin": {"$ref": "#/$defs/pin"}},
        keyword: [{"properties": {"pin": {"type": "integer", "minimum": 1, "x-sensitive": False}}}],
    }
    command, module = _command(schema)
    runner = CliRunner()
    rejected = runner.invoke(command, ["--pin", "PRIVATE_PIN"])
    assert rejected.exit_code == 2
    assert "PRIVATE_PIN" not in rejected.output
    assert "Invalid integer value." in rejected.stderr
    assert module.calls == []
    accepted = runner.invoke(command, ["--pin", "2"])
    assert accepted.exit_code == 0, accepted.output
    assert module.calls == [{"pin": 2}]


@pytest.mark.parametrize("site", ["reference", "composition"])
def test_sensitive_composition_sibling_keeps_shared_reference_private(site: str) -> None:
    """P1-02. Secondary composition keywords can also mark a shared type sensitive."""
    common = {"$ref": "#/$defs/count"}
    secret = {**common} if site == "reference" else {"type": "integer", "allOf": [common]}
    secret["anyOf"] = [{"type": "integer", "x-sensitive": True}]
    schema = {
        "type": "object",
        "$defs": {"count": {"type": "integer"}},
        "properties": {"pin": secret, "total": common},
    }
    command, module = _command(schema)
    runner = CliRunner()
    rejected = runner.invoke(command, ["--pin", "PRIVATE_PIN"])
    assert rejected.exit_code == 2
    assert "PRIVATE_PIN" not in rejected.output
    ordinary = runner.invoke(command, ["--total", "PUBLIC_COUNT"])
    assert ordinary.exit_code == 2
    assert "PUBLIC_COUNT" in ordinary.stderr
    assert module.calls == []


@pytest.mark.parametrize(
    "composition",
    [
        {"allOf": [{}], "anyOf": [{}], "oneOf": [{"properties": {"pin": {"x-sensitive": True}}}]},
        {
            "allOf": [
                {"properties": {"pin": {"x-sensitive": True}}},
                {"properties": {"pin": True}},
                {"properties": {"pin": {"type": "integer"}}},
            ]
        },
    ],
)
def test_sensitive_marker_survives_intermediate_branches(composition: dict[str, Any]) -> None:
    """P1-02. The marker is cumulative even when an intermediate branch omits a type."""
    command, module = _command({"type": "object", "properties": {"pin": {"type": "integer"}}, **composition})
    result = CliRunner().invoke(command, ["--pin", "PRIVATE_PIN"])
    assert result.exit_code == 2
    assert "PRIVATE_PIN" not in result.output
    assert module.calls == []


@pytest.mark.parametrize("key", ["token_file", "credential"])
@pytest.mark.parametrize("positional", [False, True])
def test_sensitive_file_parameter_keeps_path_validation(tmp_path: Path, key: str, positional: bool) -> None:
    """P1-05. Both file conventions validate paths without disclosing rejected values."""
    prop = {"type": "string", "x-sensitive": True, "x-cli-positional": 1}
    if key == "credential":
        prop["x-cli-file"] = True
    command, module = _command({"type": "object", "properties": {key: prop}})
    path = tmp_path / "PRIVATE_PATH"
    args = [str(path)] if positional else ["--" + key.replace("_", "-"), str(path)]
    runner = CliRunner()
    rejected = runner.invoke(command, args)
    assert rejected.exit_code == 2
    assert "Invalid value" in rejected.stderr
    assert "PRIVATE_PATH" not in rejected.output
    assert module.calls == []
    path.touch()
    accepted = runner.invoke(command, args)
    assert accepted.exit_code == 0, accepted.output
    assert module.calls == [{key: str(path)}]


@pytest.mark.parametrize("case", _REDACTION["projection"])
def test_explicit_fields_projection(case, capsys):
    from apcore_kit.cli.output import format_exec_result

    format_exec_result({"data": 42, "other": "unselected"}, "json", fields=case["fields"])
    assert json.loads(capsys.readouterr().out) == case["expected"]


def test_sensitive_stdin_validation_omits_instance_in_sandbox():
    command, module = _command(_REDACTION["schema"])
    result = CliRunner().invoke(command, ["--sandbox", "--input", "-"], input='{"tier":"PRIVATE_TIER"}')
    assert result.exit_code == EXIT_SCHEMA_VALIDATION_ERROR
    assert "PRIVATE_TIER" not in result.output
    assert module.calls == []
