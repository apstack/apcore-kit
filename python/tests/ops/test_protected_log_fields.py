"""Regression test for OBS-009: protected correlation-ID log fields."""

from __future__ import annotations

import io
import json

from apcore_kit.ops.logging import (
    PROTECTED_LOG_FIELDS,
    ContextLogger,
    LoggingObserver,
    RedactionConfig,
)


class TestProtectedLogFields:
    """trace_id / caller_id / module_id are never user-redactable."""

    def test_protected_log_fields_constant_present(self) -> None:
        assert "trace_id" in PROTECTED_LOG_FIELDS
        assert "span_id" in PROTECTED_LOG_FIELDS
        assert "caller_id" in PROTECTED_LOG_FIELDS
        assert "module_id" in PROTECTED_LOG_FIELDS
        assert "target_id" in PROTECTED_LOG_FIELDS

    def test_user_pattern_does_not_redact_span_or_target_id(self) -> None:
        """A field_pattern of ``*id*`` leaves span_id/target_id intact."""
        config = RedactionConfig(
            field_patterns=["*id*"],
            value_patterns=[],
            replacement="***REDACTED***",
        )
        buf = io.StringIO()
        logger = ContextLogger(name="t", output=buf)
        obs = LoggingObserver(logger=logger, log_inputs=True, redaction_config=config)
        obs.observe(
            {
                "module_id": "executor.x",
                "module_outcome": "ok",
                "redacted_inputs": {
                    "span_id": "s1",
                    "target_id": "t1",
                    "user_id": "xyz",
                },
            }
        )
        entry = json.loads(buf.getvalue().strip())
        inputs = entry["extra"]["inputs"]
        assert inputs["user_id"] == "***REDACTED***"
        assert inputs["span_id"] == "s1"
        assert inputs["target_id"] == "t1"

    def test_user_pattern_does_not_redact_trace_id(self) -> None:
        """A field_pattern of ``*_id`` redacts user_id but NOT trace_id."""
        config = RedactionConfig(
            field_patterns=["*_id"],
            value_patterns=[],
            replacement="***REDACTED***",
        )
        buf = io.StringIO()
        logger = ContextLogger(name="t", output=buf)
        obs = LoggingObserver(logger=logger, log_inputs=True, redaction_config=config)
        obs.observe(
            {
                "module_id": "executor.x",
                "module_outcome": "ok",
                "redacted_inputs": {
                    "trace_id": "abc",
                    "user_id": "xyz",
                    "caller_id": "c",
                    "module_id": "m",
                },
            }
        )
        entry = json.loads(buf.getvalue().strip())
        inputs = entry["extra"]["inputs"]
        assert inputs["user_id"] == "***REDACTED***"
        assert inputs["trace_id"] == "abc"
        assert inputs["caller_id"] == "c"
        assert inputs["module_id"] == "m"

    def test_protected_fields_intact_with_explicit_match(self) -> None:
        """Even an exact-name pattern should not redact a protected field."""
        config = RedactionConfig(
            field_patterns=["trace_id"],
            value_patterns=[],
        )
        buf = io.StringIO()
        logger = ContextLogger(name="t", output=buf)
        obs = LoggingObserver(logger=logger, log_inputs=True, redaction_config=config)
        obs.observe(
            {
                "module_id": "mod.a",
                "module_outcome": "ok",
                "redacted_inputs": {
                    "trace_id": "kept",
                    "other": "v",
                },
            }
        )
        entry = json.loads(buf.getvalue().strip())
        inputs = entry["extra"]["inputs"]
        assert inputs["trace_id"] == "kept"
