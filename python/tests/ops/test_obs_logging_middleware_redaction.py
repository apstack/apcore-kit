"""The redaction contract at the surface an operator configures via LoggingObserver."""

from __future__ import annotations

import io
import json
from typing import Any

import pytest

from apcore_kit.ops.logging import (
    ContextLogger,
    LoggingObserver,
    RedactionConfig,
)

SECRET = "sk-abcdef123456"


class Harness:
    def __init__(self, config: RedactionConfig | None) -> None:
        self.buf = io.StringIO()
        logger = ContextLogger(name="test", output=self.buf)
        self.obs = LoggingObserver(logger=logger, redaction_config=config)

    def records(self) -> list[dict[str, Any]]:
        return [json.loads(line) for line in self.buf.getvalue().splitlines() if line.strip()]


@pytest.fixture
def payload() -> dict[str, Any]:
    return {"top": SECRET, "items": [SECRET], "nested": {"key": SECRET}}


def _value_rule() -> RedactionConfig:
    return RedactionConfig(sensitive_keys=[], regex_patterns=[r"sk-[A-Za-z0-9]{6,}"])


def test_a_logged_input_is_redacted_at_every_position(payload: dict[str, Any]) -> None:
    h = Harness(_value_rule())
    h.obs.observe(
        {
            "module_id": "executor.x.y",
            "module_outcome": "ok",
            "redacted_inputs": payload,
            "redacted_output": {},
        }
    )

    inputs = h.records()[0]["extra"]["inputs"]
    assert inputs["top"] == "***REDACTED***"
    assert inputs["items"] == ["***REDACTED***"]
    assert inputs["nested"] == {"key": "***REDACTED***"}


def test_a_logged_output_is_redacted_at_every_position(payload: dict[str, Any]) -> None:
    h = Harness(_value_rule())
    h.obs.observe(
        {
            "module_id": "executor.x.y",
            "module_outcome": "ok",
            "redacted_inputs": {},
            "redacted_output": payload,
        }
    )

    output = h.records()[0]["extra"]["output"]
    assert output["top"] == "***REDACTED***"
    assert output["items"] == ["***REDACTED***"]
    assert output["nested"] == {"key": "***REDACTED***"}


def test_a_narrowed_rule_set_is_not_widened_again_by_the_logger_default() -> None:
    h = Harness(RedactionConfig(sensitive_keys=[], regex_patterns=[]))
    h.obs.observe(
        {
            "module_id": "executor.x.y",
            "module_outcome": "ok",
            "redacted_inputs": {"password": "hunter2"},
            "redacted_output": {},
        }
    )

    assert h.records()[0]["extra"]["inputs"]["password"] == "hunter2"


def test_with_no_config_the_shipped_defaults_still_apply() -> None:
    h = Harness(None)
    payload = {"password": "hunter2", "nested": {"token": "abc"}}
    h.obs.observe(
        {
            "module_id": "executor.x.y",
            "module_outcome": "ok",
            "redacted_inputs": payload,
            "redacted_output": {},
        }
    )

    inputs = h.records()[0]["extra"]["inputs"]
    assert inputs["password"] == "***REDACTED***"
    assert inputs["nested"] == {"token": "***REDACTED***"}
