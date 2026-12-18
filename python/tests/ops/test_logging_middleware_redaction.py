"""PROTOCOL_SPEC §10.6.1 requirement 5 (D-131) — built-in LoggingObserver logs
the captured redacted values.

Every case drives a REAL executor call on a module whose input AND output
schemas mark a field ``x-sensitive``, with no ``RedactionConfig`` supplied, and
asserts the emitted log record. The field names are deliberately outside the
default ``obs.redaction.sensitive_keys`` list, so the logger's own key-based pass
cannot hide an observer that logs the raw value.
"""

from __future__ import annotations

import io
import json
from typing import Any

from pydantic import BaseModel, Field

from apcore import Executor, Registry
from apcore.audit import InMemoryAuditSink
from apcore.authorizer import AllowAllAuthorizer
from apcore.context import Context
import apcore_kit.ops as kit_ops
import apcore_kit.runtime as kit_runtime
from apcore_kit.ops.logging import ContextLogger, LoggingObserver

SSN = "123-45-6789"
DIAGNOSIS = "confidential-diagnosis-value"
MARKER = "***REDACTED***"


class _In(BaseModel):
    patient: str
    ssn: str = Field(json_schema_extra={"x-sensitive": True})


class _Out(BaseModel):
    patient: str
    diagnosis: str = Field(json_schema_extra={"x-sensitive": True})


class _Lookup:
    input_schema = _In
    output_schema = _Out
    description = "Returns a sensitive diagnosis for a sensitive identifier."

    def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
        return {"patient": inputs["patient"], "diagnosis": DIAGNOSIS}


def _run(observer: Any) -> None:
    registry = Registry()
    registry.register("clinic.lookup", _Lookup())
    executor = Executor(
        registry,
        outcome_observers=[observer],
        authorizer=AllowAllAuthorizer(),
        audit_sink=InMemoryAuditSink(),
    )
    try:
        assert executor.call("clinic.lookup", {"patient": "p-1", "ssn": SSN})["diagnosis"] == DIAGNOSIS
    finally:
        executor.close()


def test_obs_logging_middleware_redacts_x_sensitive_input_and_output_without_config() -> None:
    buf = io.StringIO()
    _run(LoggingObserver(logger=ContextLogger(name="d131", output=buf)))

    text = buf.getvalue()
    assert SSN not in text, "an x-sensitive INPUT field reached the log unredacted"
    assert DIAGNOSIS not in text, "an x-sensitive OUTPUT field reached the log unredacted"
    records = [json.loads(line) for line in text.splitlines() if line.strip()]
    completed = next(r for r in records if r["message"] == "Module call completed")
    assert completed["extra"]["inputs"] == {"patient": "p-1", "ssn": MARKER}
    assert completed["extra"]["output"] == {"patient": "p-1", "diagnosis": MARKER}


def test_retired_logging_middlewares_are_absent() -> None:
    assert not hasattr(kit_ops, "ObsLoggingMiddleware")
    assert not hasattr(kit_runtime, "LoggingMiddleware")


def test_logging_observer_never_logs_unredacted_raw_keys() -> None:
    """LoggingObserver only reads redacted_inputs/redacted_output, never raw inputs/output."""
    buf = io.StringIO()
    obs = LoggingObserver(logger=ContextLogger(name="d131", output=buf))
    obs.observe(
        {
            "module_id": "clinic.lookup",
            "module_outcome": "ok",
            "inputs": {"ssn": SSN},
            "output": {"diagnosis": DIAGNOSIS},
        }
    )

    text = buf.getvalue()
    assert SSN not in text and DIAGNOSIS not in text
