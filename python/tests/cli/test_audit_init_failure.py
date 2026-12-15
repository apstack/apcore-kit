"""CLI audit logger initialization failure blocks dispatch instead of disabling audit."""

from __future__ import annotations

from typing import Any
from unittest.mock import patch

import pytest

from apcore_kit.cli.factory import EXIT_CONFIG_NOT_FOUND, create_cli


def test_audit_logger_init_failure_exits_with_config_error(tmp_path: Any, capsys: Any) -> None:
    extensions = tmp_path / "extensions"
    extensions.mkdir()
    with patch("apcore_kit.cli.factory.AuditLogger", side_effect=OSError("read-only home")):
        with pytest.raises(SystemExit) as exc:
            create_cli(extensions_dir=str(extensions), prog_name="apcore-cli")
    assert exc.value.code == EXIT_CONFIG_NOT_FOUND
    captured = capsys.readouterr()
    assert "Failed to initialize audit logger" in captured.err
