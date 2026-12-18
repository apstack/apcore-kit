"""JSONL, diagnostics and audit with a real completion-capable Executor."""

from __future__ import annotations

import json
import os
import signal
import subprocess
import sys
import time
from collections.abc import AsyncIterator, Iterator
from pathlib import Path
from typing import Any

import click
import pytest
from apcore import Context, Executor, ModuleAnnotations, ModuleExecuteError, Observer, Registry
from apcore.audit import AuditAck, AuditFailurePolicy, AuditRecord, InMemoryAuditSink
from apcore.authorizer import AllowAllAuthorizer
from apcore.cancel import ExecutionCancelledError
from click.testing import CliRunner
from pydantic import BaseModel

from apcore_kit.cli.cli import build_module_command
from apcore_kit.cli.discovery import register_exec_command
from apcore_kit.cli.exit_codes import EXIT_INVALID_INPUT, EXIT_SCHEMA_VALIDATION_ERROR
from apcore_kit.cli.security.audit import AuditLogger, get_audit_logger, set_audit_logger

_HAS_COMPLETION = callable(getattr(Executor, "stream_with_completion", None))


class _Input(BaseModel):
    pass


class _Output(BaseModel):
    value: int


class _Module:
    annotations = ModuleAnnotations(streaming=True)
    description = "Return two partial outputs"
    input_schema = _Input
    output_schema = _Output

    def __init__(self, last_value: object) -> None:
        self.last_value = last_value
        self.entries = 0

    async def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
        self.entries += 1
        return {"value": self.last_value}

    async def stream(self, inputs: dict[str, Any], context: Context) -> AsyncIterator[dict[str, Any]]:
        self.entries += 1
        yield {"value": 1}
        yield {"value": self.last_value}


@pytest.fixture
def audit_log(tmp_path: Path) -> Iterator[Path]:
    file = tmp_path / "audit.jsonl"
    previous = get_audit_logger()
    set_audit_logger(AuditLogger(file))
    try:
        yield file
    finally:
        set_audit_logger(previous)


def _setup(
    module: _Module, *, generic: bool = False, legacy: bool = False, observer: Observer | None = None,
    sink: InMemoryAuditSink | None = None, failure_policy: AuditFailurePolicy = "fail_closed", error_stream: str | None = None,
) -> tuple[click.Command, list[str]]:
    class LegacyExecutor(Executor):
        stream_with_completion = None  # type: ignore[assignment]

    registry = Registry()
    registry.register("test.stream", module)
    executor_type = LegacyExecutor if legacy else Executor
    executor = executor_type(
        registry, authorizer=AllowAllAuthorizer(), audit_sink=sink if sink is not None else InMemoryAuditSink(),
        audit_failure_policy=failure_policy,
    )
    if observer is not None:
        executor.add_outcome_observer(observer)
    if generic:
        group = click.Group("apcli")
        register_exec_command(group, registry, executor, error_stream=error_stream)
        return group, ["exec", "test.stream", "--input", "{}"]
    descriptor = registry.get_definition("test.stream")
    assert descriptor is not None
    return build_module_command(descriptor, executor, error_stream=error_stream), []


@pytest.mark.parametrize("generic", [False, True])
@pytest.mark.parametrize("mode", [[], ["--trace"], ["--stream"], ["--strict-stream"]])
@pytest.mark.parametrize(
    ("policy", "dropped_phase", "status", "executed", "error_code"),
    [
        ("fail_closed", "intent", "reservation_failed", False, "AUDIT_RESERVATION_FAILED"),
        ("fail_closed", "outcome", "post_commit_failed", True, "AUDIT_POST_COMMIT_FAILED"),
        ("fail_open", "intent", "dropped_fail_open", True, None),
        ("fail_open", "outcome", "dropped_fail_open", True, None),
    ],
)
def test_governed_invocation_audit_on_cli(generic, mode, policy, dropped_phase, status, executed, error_code):
    class Sink(InMemoryAuditSink):
        async def record(self, entry: AuditRecord) -> AuditAck:
            await super().record(entry)
            return AuditAck(entry.phase != dropped_phase)

    sink = Sink()
    module = _Module(2)
    cli, args = _setup(module, generic=generic, sink=sink, failure_policy=policy)
    result = CliRunner().invoke(cli, [*args, "--format", "json", *mode])
    assert result.exit_code == int(error_code is not None), result.output
    diagnostic = json.loads(result.stderr)["recovery" if error_code else "audit_diagnostic"]
    record = next(record for record in sink.records if record.phase == dropped_phase)
    assert diagnostic == {
        **({"error_code": error_code} if error_code else {}),
        "audit_status": status,
        "execution_state": "executed" if executed else "not_executed",
        "commit_state": "not_applicable",
        "executed": executed,
        "audit_id": record.audit_id,
        "attempt_id": record.attempt_id,
        "trace_id": record.trace_id,
        "idempotency_key": None,
        "module_outcome": "ok" if executed else "unknown",
        "module_error_code": None,
        "retryable": False,
    }
    assert module.entries == int(executed)
    if not error_code and mode in (["--stream"], ["--strict-stream"]):
        assert [json.loads(line) for line in result.stdout.splitlines()] == [{"value": 1}, {"value": 2}]
    elif not error_code:
        assert json.loads(result.stdout)["value"] == 2
    elif not executed:
        assert result.stdout == ""


@pytest.mark.parametrize("generic", [False, True])
@pytest.mark.parametrize("acknowledged", [False, True])
def test_governed_cli_cancellation_retains_unknown_audit_outcome(generic, acknowledged):
    class Sink(InMemoryAuditSink):
        async def record(self, entry: AuditRecord) -> AuditAck:
            await super().record(entry)
            return AuditAck(entry.phase == "intent" or acknowledged)

    class Cancelled(_Module):
        async def execute(self, inputs, context):
            self.entries += 1
            raise ExecutionCancelledError()

    sink = Sink()
    module = Cancelled(2)
    cli, args = _setup(module, generic=generic, sink=sink)
    result = CliRunner().invoke(cli, [*args, "--format", "json"])
    assert result.exit_code == 130
    assert result.stdout == ""
    recovery = json.loads(result.stderr)["recovery"]
    assert recovery["error_code"] == ("EXECUTION_CANCELLED" if acknowledged else "AUDIT_POST_COMMIT_FAILED")
    assert recovery["execution_state"] == "unknown"
    assert recovery["executed"] is None
    assert recovery["audit_id"] == sink.records[-1].audit_id
    assert recovery["module_outcome"] == "cancelled"
    assert recovery["retryable"] is False
    assert module.entries == 1


def test_cli_recovery_uses_core_fields_without_module_credentials() -> None:
    class Failing(_Module):
        async def execute(self, inputs, context):
            raise ModuleExecuteError(
                module_id="test.stream", message="sensitive-resume-token",
                details={"audit_id": "forged", "approval_id": "sensitive-resume-token"},
                retryable=True,
            )

    sink = InMemoryAuditSink(acknowledge=False)
    cli, args = _setup(Failing(2), sink=sink, failure_policy="fail_open")
    result = CliRunner().invoke(cli, [*args, "--format", "json"])
    assert result.exit_code == 1
    assert "sensitive-resume-token" not in result.stderr
    assert result.stdout == ""
    recovery = json.loads(result.stderr)["recovery"]
    assert recovery["audit_id"] == sink.records[-1].audit_id
    assert recovery["module_error_code"] == "MODULE_EXECUTE_ERROR"
    assert recovery["module_outcome"] == "error"
    assert recovery["retryable"] is False


def test_cli_stdout_error_envelope_keeps_stderr_reconciliation() -> None:
    sink = InMemoryAuditSink(acknowledge=False)
    cli, args = _setup(_Module(2), sink=sink, error_stream="stdout")
    result = CliRunner().invoke(cli, [*args, "--format", "json"])
    assert result.exit_code == 1
    recovery = json.loads(result.stdout)["recovery"]
    assert recovery["error_code"] == "AUDIT_RESERVATION_FAILED"
    assert recovery["audit_id"] in result.stderr


@pytest.mark.skipif(os.name == "nt", reason="POSIX process SIGINT delivery")
def test_governed_cli_sigint_completes_audit_before_exiting(tmp_path: Path) -> None:
    import textwrap

    ready = tmp_path / "module-entered"
    script = textwrap.dedent(
        """
        import asyncio
        import sys
        from pathlib import Path

        from apcore import APCore, APCoreOptions, AllowAllAuthorizer
        from apcore.audit import AuditAck, InMemoryAuditSink
        from apcore_kit.cli.cli import build_module_command

        class Sink(InMemoryAuditSink):
            async def record(self, entry):
                await super().record(entry)
                return AuditAck(entry.phase == "intent")

        core = APCore(options=APCoreOptions(authorizer=AllowAllAuthorizer(), audit_sink=Sink()))

        @core.module("test.interrupt")
        async def wait() -> dict:
            Path(sys.argv[1]).touch()
            await asyncio.Future()
            return {}

        descriptor = core.registry.get_definition("test.interrupt")
        build_module_command(descriptor, core.executor).main(["--format", "json"])
        """
    )
    with subprocess.Popen(
        [sys.executable, "-c", script, str(ready)], stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
    ) as process:
        try:
            deadline = time.monotonic() + 5
            while not ready.is_file() and process.poll() is None and time.monotonic() < deadline:
                time.sleep(0.01)
            assert ready.is_file()
            process.send_signal(signal.SIGINT)
            stdout, stderr = process.communicate(timeout=5)
        finally:
            if process.poll() is None:
                process.kill()
                process.communicate(timeout=5)
    assert stdout == ""
    assert process.returncode == 130
    recovery = json.loads(stderr)["recovery"]
    assert recovery["error_code"] == "AUDIT_POST_COMMIT_FAILED"
    assert recovery["execution_state"] == "unknown"
    assert recovery["module_outcome"] == "cancelled"
    assert recovery["retryable"] is False


@pytest.mark.parametrize("generic", [False, True])
@pytest.mark.parametrize("value", [2, "not an integer"])
@pytest.mark.skipif(not _HAS_COMPLETION, reason="run with the A2 wheel for the completion path")
def test_strict_jsonl_exit_and_audit_follow_completion(audit_log: Path, generic: bool, value: object) -> None:
    module = _Module(value)
    cli, args = _setup(module, generic=generic)
    result = CliRunner().invoke(cli, [*args, "--strict-stream"])
    expected_chunks = [{"value": 1}, {"value": 2}] if value == 2 else [{"value": 1}]
    assert [json.loads(line) for line in result.stdout.splitlines()] == expected_chunks
    records = [json.loads(line) for line in audit_log.read_text(encoding="utf-8").splitlines()]
    assert len(records) == 1
    if value == 2:
        assert result.exit_code == 0, result.output
        assert records[0]["status"] == "success"
        assert result.stderr == ""
    else:
        assert result.exit_code == EXIT_SCHEMA_VALIDATION_ERROR, result.output
        assert records[0]["status"] == "error"
        assert "validation" in result.stderr.lower()
    assert records[0]["exit_code"] == result.exit_code
    assert module.entries == 1


@pytest.mark.parametrize("generic", [False, True])
def test_old_core_refuses_strict_before_invocation(generic: bool) -> None:
    module = _Module(2)
    cli, args = _setup(module, generic=generic, legacy=True)
    result = CliRunner().invoke(cli, [*args, "--strict-stream"])
    assert result.exit_code == EXIT_INVALID_INPUT
    assert "completion" in result.stderr
    assert result.stdout == ""
    assert module.entries == 0


def test_stream_preserves_emitted_lines_and_reports_invalid_final_output(audit_log: Path) -> None:
    module = _Module("not an integer")
    cli, args = _setup(module)
    result = CliRunner().invoke(cli, [*args, "--stream"])
    assert result.exit_code == EXIT_SCHEMA_VALIDATION_ERROR, result.output
    assert [json.loads(line) for line in result.stdout.splitlines()] == [{"value": 1}]
    assert json.loads(audit_log.read_text(encoding="utf-8"))["status"] == "error"
    assert module.entries == 1


@pytest.mark.parametrize("unsupported", [["--sandbox"], ["--trace"], ["--strategy", "standard"]])
def test_strict_rejects_modes_without_completion_before_execution(unsupported: list[str]) -> None:
    module = _Module(2)
    cli, args = _setup(module)
    result = CliRunner().invoke(cli, [*args, "--strict-stream", *unsupported])
    assert result.exit_code == EXIT_INVALID_INPUT
    expected_error = "No such option '--strategy'" if unsupported[0] == "--strategy" else "cannot be combined"
    assert expected_error in result.stderr
    assert module.entries == 0


@pytest.mark.skipif(not _HAS_COMPLETION, reason="run with the A2 wheel for the completion path")
def test_ignored_after_observer_preserves_successful_strict_stream(audit_log: Path) -> None:
    class FailingAfter(Observer):
        def observe(self, redacted_outcome: dict[str, Any]) -> None:
            raise ModuleExecuteError(redacted_outcome["module_id"], "private diagnostic")

    module = _Module(2)
    cli, args = _setup(module, observer=FailingAfter())
    result = CliRunner().invoke(cli, [*args, "--strict-stream"])
    assert result.exit_code == 0, result.output
    assert [json.loads(line) for line in result.stdout.splitlines()] == [{"value": 1}, {"value": 2}]
    assert result.stderr == ""
    assert json.loads(audit_log.read_text(encoding="utf-8"))["status"] == "success"
    assert module.entries == 1
