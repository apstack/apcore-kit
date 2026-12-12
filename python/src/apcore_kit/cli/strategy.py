"""Pipeline strategy commands — describe-pipeline (FE-11)."""

from __future__ import annotations

import json
import logging
import sys
from typing import Any

import click

from apcore_kit.cli.output import resolve_format

logger = logging.getLogger(__name__)

def _render_pipeline_table(
    steps_info: list[dict[str, Any]],
    fmt: str,
    strategy_name: str,
    step_count: int,
) -> None:
    """Render pipeline steps as JSON or a table.

    When fmt == "json" (or stdout is not a TTY), emits JSON.
    Otherwise renders a full-metadata table (pure/removable/timeout columns) when
    any step carries non-default metadata; renders a name-only table otherwise.
    """
    if fmt == "json" or not sys.stdout.isatty():
        payload = {
            "strategy": strategy_name,
            "step_count": step_count,
            "steps": [{"index": i + 1, **s} for i, s in enumerate(steps_info)],
        }
        click.echo(json.dumps(payload, indent=2))
        return

    click.echo(f"Pipeline: {strategy_name} ({step_count} steps)\n")
    has_metadata = steps_info and any(
        s.get("pure") is not False or s.get("removable") is not True or s.get("timeout_ms") for s in steps_info
    )

    if has_metadata:
        click.echo(f"  {'#':<4} {'Step':<28} {'Pure':<6} {'Removable':<11} Timeout")
        click.echo(f"  {'-' * 4} {'-' * 28} {'-' * 6} {'-' * 11} {'-' * 8}")
        for i, s in enumerate(steps_info, 1):
            pure = "yes" if s.get("pure") else "no"
            removable = "yes" if s.get("removable", True) else "no"
            timeout = f"{s['timeout_ms']}ms" if s.get("timeout_ms") else "\u2014"
            click.echo(f"  {i:<4} {s['name']:<28} {pure:<6} {removable:<11} {timeout}")
    else:
        click.echo(f"  {'#':<4} {'Step':<28}")
        click.echo(f"  {'-' * 4} {'-' * 28}")
        for i, s in enumerate(steps_info, 1):
            click.echo(f"  {i:<4} {s['name']:<28}")


def register_pipeline_command(cli: click.Group, executor: Any) -> None:
    """Register the describe-pipeline command."""

    @cli.command("describe-pipeline")
    @click.option(
        "--format",
        "output_format",
        type=click.Choice(["table", "json", "csv", "yaml", "jsonl"]),
        default=None,
    )
    def _describe_pipeline_cmd(output_format: str | None) -> None:  # pyright: ignore[reportUnusedVariable]
        """Show the fixed governed execution pipeline."""
        describe = getattr(executor, "describe_pipeline", None)
        if not callable(describe):
            raise click.ClickException("The supplied executor does not describe its pipeline")
        info = describe()
        steps = [{"name": name, "removable": False} for name in info.step_names]
        _render_pipeline_table(steps, resolve_format(output_format), info.name, info.step_count)
