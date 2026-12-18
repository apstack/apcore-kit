"""Regex scans are bounded consistently at payload capture and log emission."""

import io
import json
import re
from typing import Any

import pytest

from apcore import (
    APCore, APCoreOptions, AllowAllAuthorizer, ExecutorSettings, InMemoryAuditSink, REDACTED_VALUE,
    redact_sensitive,
)
from apcore_kit.ops.logging import ContextLogger, RedactionConfig
from apcore.utils.redaction import AuditRedactionSettings


def test_regex_scan_cap_redacts_all_oversized_values_and_counts_utf8_bytes() -> None:
    data = {"values": ["éé", "ééx", "matches"], "trace_id": "oversized", "auth": "x", "private": "x"}
    schema = {"properties": {"private": {"x-sensitive": True}}}
    result = redact_sensitive(data, schema, regex_patterns=["^never$"], max_regex_scan_length=4)
    assert result == {
        "values": ["éé", REDACTED_VALUE, REDACTED_VALUE],
        "trace_id": "oversized",
        "auth": REDACTED_VALUE,
        "private": REDACTED_VALUE,
    }
    assert redact_sensitive(data, {}, max_regex_scan_length=0)["values"] == data["values"]


def test_configured_cap_applies_to_logger_and_executor_capture() -> None:
    output = io.StringIO()
    logger = ContextLogger("test", output=output, redaction_config=RedactionConfig(regex_patterns=["never"], max_regex_scan_length=2))
    logger.info("message", {"payload": ["é", "éé"]})
    assert json.loads(output.getvalue())["extra"] == {"payload": ["é", REDACTED_VALUE]}

    sink = InMemoryAuditSink()
    client = APCore(options=APCoreOptions(
        authorizer=AllowAllAuthorizer(),
        audit_sink=sink,
        settings=ExecutorSettings(audit_redaction=AuditRedactionSettings(
            compiled_regex_patterns=(re.compile("never"),),
            max_regex_scan_length=2,
        )),
    ))

    @client.module("redaction.check")
    def check(value: str) -> str:
        return value

    try:
        assert client.call("redaction.check", {"value": "éé"}) == {"result": "éé"}
        outcome = sink.records[-1]
        assert outcome.redacted_inputs == {"value": REDACTED_VALUE}
        assert outcome.redacted_output == {"result": REDACTED_VALUE}
    finally:
        client.close()


@pytest.mark.parametrize("invalid", [-1, True, 1.5, "2", 1 << 53])
def test_invalid_regex_scan_cap_is_rejected(invalid: Any) -> None:
    with pytest.raises(ValueError, match="max_regex_scan_length"):
        redact_sensitive({}, {}, max_regex_scan_length=invalid)
