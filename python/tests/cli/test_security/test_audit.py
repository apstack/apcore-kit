"""Tests for AuditLogger (FE-05)."""

import json
import logging
import os
import sys
from pathlib import Path
from unittest.mock import patch

import pytest

from apcore_kit.cli.security.audit import AuditLogger


class TestAuditLogger:
    def test_log_execution_success(self, tmp_path):
        log_path = tmp_path / "audit.jsonl"
        logger = AuditLogger(path=log_path)
        logger.log_execution("math.add", {"a": 5}, "success", 0, 42)
        lines = log_path.read_text(encoding="utf-8").strip().split("\n")
        entry = json.loads(lines[0])
        assert entry["module_id"] == "math.add"
        assert entry["status"] == "success"
        assert entry["exit_code"] == 0
        assert entry["duration_ms"] == 42

    def test_log_execution_error(self, tmp_path):
        log_path = tmp_path / "audit.jsonl"
        logger = AuditLogger(path=log_path)
        logger.log_execution("math.add", {}, "error", 1, 100)
        entry = json.loads(log_path.read_text(encoding="utf-8").strip())
        assert entry["status"] == "error"
        assert entry["exit_code"] == 1

    def test_log_creates_directory(self, tmp_path):
        log_path = tmp_path / "subdir" / "deep" / "audit.jsonl"
        AuditLogger(path=log_path)
        assert log_path.parent.exists()

    def test_log_input_hash(self, tmp_path):
        log_path = tmp_path / "audit.jsonl"
        logger = AuditLogger(path=log_path)
        logger.log_execution("mod", {"a": 1}, "success", 0, 10)
        logger.log_execution("mod", {"a": 1}, "success", 0, 10)
        lines = log_path.read_text(encoding="utf-8").strip().split("\n")
        hash1 = json.loads(lines[0])["input_hash"]
        hash2 = json.loads(lines[1])["input_hash"]
        # Each invocation uses a random salt — same input must NOT produce the same hash
        assert hash1 != hash2
        # Hash must be a valid SHA-256 hex digest (64 chars)
        assert len(hash1) == 64
        assert all(c in "0123456789abcdef" for c in hash1)

    def test_log_write_failure_warns(self, tmp_path, caplog):
        log_path = Path("/nonexistent/readonly/audit.jsonl")
        logger = AuditLogger.__new__(AuditLogger)
        logger._path = log_path
        logger._write_failure_warned = False
        with caplog.at_level(logging.WARNING, logger="apcore_kit.cli.security"):
            logger.log_execution("mod", {}, "success", 0, 10)
        assert "Could not write audit log" in caplog.text

    def test_log_write_failure_warns_only_once(self, tmp_path, caplog):
        """D11-010: write-failure warning is deduplicated per logger instance,
        matching TS ``writeFailureWarned`` flag for cross-SDK parity."""
        log_path = Path("/nonexistent/readonly/audit.jsonl")
        logger = AuditLogger.__new__(AuditLogger)
        logger._path = log_path
        logger._write_failure_warned = False
        with caplog.at_level(logging.WARNING, logger="apcore_kit.cli.security"):
            logger.log_execution("mod", {}, "success", 0, 10)
            logger.log_execution("mod", {}, "success", 0, 10)
            logger.log_execution("mod", {}, "success", 0, 10)
        write_failure_warnings = [rec for rec in caplog.records if "Could not write audit log" in rec.getMessage()]
        assert (
            len(write_failure_warnings) == 1
        ), f"expected exactly 1 write-failure warning, got {len(write_failure_warnings)}"

    def test_get_user_fallback_pwd(self):
        pwd = pytest.importorskip("pwd")
        audit_logger = AuditLogger.__new__(AuditLogger)
        with patch("os.getlogin", side_effect=OSError):
            assert audit_logger._get_user() == pwd.getpwuid(os.geteuid()).pw_name

    @pytest.mark.parametrize(
        ("environment", "expected"),
        [
            ({"USER": "primary", "LOGNAME": "secondary", "USERNAME": "tertiary"}, "primary"),
            ({"LOGNAME": "secondary", "USERNAME": "tertiary"}, "secondary"),
            ({"USERNAME": "tertiary"}, "tertiary"),
            ({}, "unknown"),
        ],
    )
    def test_get_user_falls_back_to_environment_without_pwd(self, monkeypatch, environment, expected):
        # pwd is not available on Windows. Exercise the same fallback chain everywhere.
        monkeypatch.setitem(sys.modules, "pwd", None)
        for key in ("USER", "LOGNAME", "USERNAME"):
            monkeypatch.delenv(key, raising=False)
        for key, value in environment.items():
            monkeypatch.setenv(key, value)
        audit_logger = AuditLogger.__new__(AuditLogger)
        with patch("os.getlogin", side_effect=OSError):
            assert audit_logger._get_user() == expected

    def test_log_entry_format(self, tmp_path):
        log_path = tmp_path / "audit.jsonl"
        logger = AuditLogger(path=log_path)
        logger.log_execution("math.add", {"a": 1}, "success", 0, 42)
        entry = json.loads(log_path.read_text(encoding="utf-8").strip())
        expected_keys = {
            "timestamp",
            "user",
            "module_id",
            "input_hash",
            "status",
            "exit_code",
            "duration_ms",
        }
        assert set(entry.keys()) == expected_keys

    def test_cli_error_path_records_elapsed_duration_ms(self):
        """D11-006: Error-path audit calls record elapsed time, not a hardcoded zero."""
        from unittest.mock import MagicMock

        from click.testing import CliRunner

        from apcore_kit.cli.cli import build_module_command, set_audit_logger

        mock_audit = MagicMock()
        set_audit_logger(mock_audit)
        module_def = MagicMock()
        module_def.module_id = "test.module"
        module_def.description = "A test module"
        module_def.input_schema = {"properties": {}, "required": []}
        module_def.annotations = None
        module_def.tags = []
        executor = MagicMock()

        executor.call.side_effect = RuntimeError("simulated error")
        cmd = build_module_command(module_def, executor)
        try:
            with patch("apcore_kit.cli.cli.time") as clock:
                clock.monotonic.side_effect = [100.0, 100.125]
                CliRunner().invoke(cmd, [])
        finally:
            set_audit_logger(None)
        executor.call.assert_called_once()

        assert mock_audit.log_execution.called, "log_execution must be called on error"
        call_args = mock_audit.log_execution.call_args
        positional = call_args[0]
        duration_ms = positional[4] if len(positional) >= 5 else call_args[1].get("duration_ms", 0)
        assert duration_ms == 125


@pytest.mark.skipif(os.name != "posix", reason="POSIX permission bits")
def test_existing_parent_directory_permissions_are_not_tightened(tmp_path):
    log_dir = tmp_path / "shared"
    log_dir.mkdir()
    log_dir.chmod(0o755)
    AuditLogger(path=log_dir / "audit.jsonl")
    assert (log_dir.stat().st_mode & 0o777) == 0o755


@pytest.mark.skipif(os.name != "posix", reason="POSIX permission bits")
def test_created_parent_directory_is_owner_only(tmp_path):
    log_dir = tmp_path / "created" / "nested"
    AuditLogger(path=log_dir / "audit.jsonl")
    assert (log_dir.stat().st_mode & 0o777) == 0o700


@pytest.mark.skipif(os.name != "posix", reason="POSIX permission bits")
def test_new_audit_file_is_owner_only_at_open(tmp_path):
    log_path = tmp_path / "audit.jsonl"
    logger = AuditLogger(path=log_path)
    modes_at_open = []
    original_open = open

    def inspect_open(path, *args, **kwargs):
        file = original_open(path, *args, **kwargs)
        if path == log_path:
            modes_at_open.append(os.fstat(file.fileno()).st_mode & 0o777)
        return file

    with patch("builtins.open", side_effect=inspect_open):
        logger.log_execution("test.mod", {}, "success", 0, 0)

    assert len(modes_at_open) == 1
    assert modes_at_open[0] & 0o077 == 0
    assert json.loads(log_path.read_text(encoding="utf-8"))["module_id"] == "test.mod"


@pytest.mark.skipif(os.name != "posix", reason="POSIX permission bits")
def test_existing_audit_file_is_owner_only_before_serializing_record(tmp_path):
    log_path = tmp_path / "audit.jsonl"
    log_path.touch()
    log_path.chmod(0o644)
    logger = AuditLogger(path=log_path)
    modes_at_serialization = []
    serialize = json.dumps

    def inspect_dumps(entry, **kwargs):
        if "module_id" in entry:
            modes_at_serialization.append(log_path.stat().st_mode & 0o777)
        return serialize(entry, **kwargs)

    with patch("apcore_kit.cli.security.audit.json.dumps", side_effect=inspect_dumps):
        logger.log_execution("test.mod", {}, "success", 0, 0)

    assert modes_at_serialization == [0o600]
    assert json.loads(log_path.read_text(encoding="utf-8"))["module_id"] == "test.mod"
