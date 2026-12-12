"""Tests for the YAML binding example shipped with Kit."""

import runpy
import sys
from pathlib import Path

import yaml

EXAMPLE = Path(__file__).resolve().parents[2] / "examples" / "bindings" / "format_date"


def test_binding_example_yaml() -> None:
    document = yaml.safe_load((EXAMPLE / "format_date.binding.yaml").read_text(encoding="utf-8"))
    assert isinstance(document["bindings"], list)
    assert document["bindings"][0]["module_id"] == "utils.format_date"
    assert document["bindings"][0]["target"] == "format_date:format_date_string"


def test_binding_example_runs(monkeypatch, capsys) -> None:
    monkeypatch.setattr(sys, "path", sys.path.copy())
    runpy.run_path(str(EXAMPLE / "run.py"))
    assert capsys.readouterr().out.strip() == "{'formatted': 'January 15, 2024'}"
