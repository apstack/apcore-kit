"""Tests for pipeline strategy command (FE-11)."""

from __future__ import annotations

import json
from io import StringIO
from unittest.mock import MagicMock, patch

from apcore import Executor, Registry
from click.testing import CliRunner

from apcore_kit.cli.strategy import _render_pipeline_table, register_pipeline_command


def _build_cli_with_executor(executor):
    import click

    @click.group()
    def cli() -> None:
        pass

    register_pipeline_command(cli, executor)
    return cli


def test_describe_pipeline_uses_the_assembled_executor() -> None:
    executor = Executor(Registry())
    cli = _build_cli_with_executor(executor)
    result = CliRunner().invoke(cli, ["describe-pipeline", "--format", "json"])
    assert result.exit_code == 0, result.output
    info = executor.describe_pipeline()
    data = json.loads(result.output)
    assert data["strategy"] == info.name == "governed"
    assert data["step_count"] == info.step_count
    assert [step["name"] for step in data["steps"]] == list(info.step_names)
    assert [step["index"] for step in data["steps"]] == list(range(1, info.step_count + 1))
    assert all(not step["removable"] for step in data["steps"])


def test_describe_pipeline_rejects_retired_strategy_flag() -> None:
    cli = _build_cli_with_executor(Executor(Registry()))
    result = CliRunner().invoke(cli, ["describe-pipeline", "--strategy", "standard"])
    assert result.exit_code == 2
    assert "No such option '--strategy'" in result.output


def test_describe_pipeline_requires_the_public_description() -> None:
    cli = _build_cli_with_executor(MagicMock(spec=[]))
    result = CliRunner().invoke(cli, ["describe-pipeline"])
    assert result.exit_code == 1
    assert "The supplied executor does not describe its pipeline" in result.output


class TestRenderPipelineTableHelper:
    """Unit tests for the _render_pipeline_table helper."""

    def test_json_format_emits_json(self) -> None:
        steps = [{"name": "execute", "pure": False, "removable": True, "timeout_ms": None}]
        output = StringIO()
        with (
            patch("click.echo", side_effect=lambda s, **kw: output.write(str(s) + "\n")),
            patch("apcore_kit.cli.strategy.sys.stdout") as mock_stdout,
        ):
            # Fake isatty to return True so TTY branch would be taken if format were "table"
            mock_stdout.isatty.return_value = True
            _render_pipeline_table(steps, "json", "test", 1)
        data = json.loads(output.getvalue())
        assert data["strategy"] == "test"
        assert data["step_count"] == 1

    def test_table_name_only_when_all_defaults(self) -> None:
        """When all steps have default metadata, render name-only table (no Pure/Removable/Timeout cols)."""
        steps = [
            {"name": "context_creation", "pure": False, "removable": True, "timeout_ms": None},
            {"name": "execute", "pure": False, "removable": True, "timeout_ms": None},
        ]
        output_lines: list[str] = []
        with (
            patch("click.echo", side_effect=lambda s, **kw: output_lines.append(str(s))),
            patch("apcore_kit.cli.strategy.sys.stdout") as mock_stdout,
        ):
            mock_stdout.isatty.return_value = True
            _render_pipeline_table(steps, "table", "standard", 2)
        combined = "\n".join(output_lines)
        # Name-only mode: should NOT have Pure/Removable columns
        assert "Pure" not in combined
        assert "Removable" not in combined
        assert "context_creation" in combined

    def test_table_full_metadata_when_non_defaults(self) -> None:
        """When any step has non-default metadata, render full-metadata table."""
        steps = [
            {"name": "execute", "pure": True, "removable": True, "timeout_ms": None},
        ]
        output_lines: list[str] = []
        with (
            patch("click.echo", side_effect=lambda s, **kw: output_lines.append(str(s))),
            patch("apcore_kit.cli.strategy.sys.stdout") as mock_stdout,
        ):
            mock_stdout.isatty.return_value = True
            _render_pipeline_table(steps, "table", "custom", 1)
        combined = "\n".join(output_lines)
        assert "Pure" in combined
        assert "Removable" in combined
