"""Fixture-backed logging behavior through the Kit output writer."""

from __future__ import annotations

import io
import json
from typing import Any

from apcore.context import Context
from apcore.trace_context import TraceParent
from apcore_kit.ops import LoggingObserver, RedactionConfig
from tests._kit_fixtures import load_fixture

_CASES = {case["id"]: case for case in load_fixture("structured_logging.json")["test_cases"]}


def _case(case_id: str) -> dict[str, Any]:
    return _CASES[case_id]


def _context_for(log_entry: dict[str, Any]) -> Context:
    """Build a Context carrying the log entry's declared correlation fields.

    ``trace_id`` is seeded through a W3C traceparent (the only supported entry
    point — ``Context.create`` takes no ``trace_id``), and ``caller_id`` comes
    from ``Context.child``, which is the only thing that sets it.
    """
    root = Context.create(
        trace_parent=TraceParent(
            version="00",
            trace_id=log_entry["trace_id"],
            parent_id="0123456789abcdef",
            trace_flags="01",
        )
    )
    caller = root.child(log_entry["caller_id"])
    return caller.child(log_entry["module_id"])


def _assert_redaction_case(case_id: str) -> None:
    from apcore_kit.ops.logging import ContextLogger

    case = _case(case_id)
    params, expected = case["input"], case["expected"]
    cfg = params["redaction_config"]
    entry = params["log_entry"]

    buf = io.StringIO()
    config = RedactionConfig(
        field_patterns=list(cfg["field_patterns"]),
        value_patterns=list(cfg["value_patterns"]),
        replacement=cfg["replacement"],
    )
    ctx = _context_for(entry)
    logger = ContextLogger.from_context(ctx, name="test", output=buf, output_format="json")
    obs = LoggingObserver(logger=logger, log_inputs=True, redaction_config=config)
    obs.observe(
        {
            "module_id": entry["module_id"],
            "trace_id": entry["trace_id"],
            "caller_id": entry["caller_id"],
            "module_outcome": "ok",
            "redacted_inputs": dict(entry["inputs"]),
        }
    )

    record = json.loads(buf.getvalue().strip())
    assert record["extra"]["inputs"] == expected["logged_inputs"], (
        f"[{case_id}] fixture declares logged_inputs={expected['logged_inputs']}, " f"got {record['extra']['inputs']}"
    )

    # Correlation fields must SURVIVE redaction — present and carrying the
    # value the log entry declared, not merely present as a null key.
    for field in ("trace_id", "caller_id", "module_id"):
        present = record.get(field) == entry[field]
        assert present is expected[f"{field}_present"], (
            f"[{case_id}] fixture declares {field}_present="
            f"{expected[f'{field}_present']}; the record carries {record.get(field)!r} "
            f"for a declared {entry[field]!r}"
        )


# ---------------------------------------------------------------------------
# 8. redaction_field_pattern_match
# ---------------------------------------------------------------------------


class TestRedactionFieldPatternMatch:
    """Case: redaction_field_pattern_match"""

    def test_field_matching_glob_is_redacted(self) -> None:
        """Field name matching the declared glob is replaced with the declared string."""
        _assert_redaction_case("redaction_field_pattern_match")

    def test_non_matching_field_not_redacted(self) -> None:
        """Fields not matching any pattern are logged unchanged."""
        config = RedactionConfig(field_patterns=["*secret*"], value_patterns=[])
        buf = io.StringIO()
        from apcore_kit.ops.logging import ContextLogger

        logger = ContextLogger(name="test", output=buf)
        obs = LoggingObserver(logger=logger, log_inputs=True, redaction_config=config)
        obs.observe(
            {
                "module_id": "mod.a",
                "module_outcome": "ok",
                "redacted_inputs": {"name": "alice", "age": "30"},
            }
        )

        log_entry = json.loads(buf.getvalue().strip())
        assert log_entry["extra"]["inputs"]["name"] == "alice"
        assert log_entry["extra"]["inputs"]["age"] == "30"


# ---------------------------------------------------------------------------
# 9. redaction_value_pattern_match
# ---------------------------------------------------------------------------


class TestRedactionValuePatternMatch:
    """Case: redaction_value_pattern_match"""

    def test_value_matching_regex_is_redacted(self) -> None:
        """Field value matching the declared regex is replaced with the declared string."""
        _assert_redaction_case("redaction_value_pattern_match")

    def test_non_matching_value_not_redacted(self) -> None:
        """Values not matching any pattern are logged unchanged."""
        config = RedactionConfig(sensitive_keys=[], value_patterns=[r"^sk-[A-Za-z0-9]+"])
        buf = io.StringIO()
        from apcore_kit.ops.logging import ContextLogger

        logger = ContextLogger(name="test", output=buf)
        obs = LoggingObserver(logger=logger, log_inputs=True, redaction_config=config)
        obs.observe(
            {
                "module_id": "mod.a",
                "module_outcome": "ok",
                "redacted_inputs": {"token": "not-an-sk-token"},
            }
        )

        log_entry = json.loads(buf.getvalue().strip())
        assert log_entry["extra"]["inputs"]["token"] == "not-an-sk-token"
