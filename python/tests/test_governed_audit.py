"""The governed CLI audit sink records intent/outcome without host payloads."""

from __future__ import annotations

import asyncio
import json
from datetime import UTC, datetime

from apcore.audit import AuditRecord
from apcore_kit._governed_audit import GovernedAuditLog


def _record() -> AuditRecord:
    return AuditRecord(
        audit_id="aud-1",
        attempt_id="att-1",
        phase="outcome",
        trace_id="trace-1",
        module_id="flowvane.test",
        module_version="1.0.0",
        version_slot=None,
        registration_generation=1,
        caller_id="alice",
        identity={"id": "alice", "type": "user"},
        idempotency_key=None,
        canonical_args_digest="digest",
        redacted_inputs={"query": "kept-out"},
        redacted_output={"created_at": datetime.now(UTC)},
        auth_verdict="allow",
        auth_rule_id=None,
        approval_status="not_required",
        approval_correlation_id=None,
        execution_state="executed",
        outcome="ok",
        error_code=None,
        duration_ms=3,
        monotonic_ms=10,
    )


def test_governed_audit_acknowledges_and_drops_host_payloads(tmp_path) -> None:
    path = tmp_path / "audit.governed.jsonl"
    sink = GovernedAuditLog.open(path)

    ack = asyncio.run(sink.record(_record()))

    assert ack.acknowledged is True
    row = json.loads(path.read_text(encoding="utf-8").strip())
    assert row["module_id"] == "flowvane.test"
    assert "redacted_inputs" not in row
    assert "redacted_output" not in row
