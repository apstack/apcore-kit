"""Shared failure handling for module commands.

The per-module commands and ``apcli exec`` must behave identically for an
embedding host: same classification, same envelope, same destination, and the
same host hooks (``on_error`` / ``exit_codes`` / ``exit`` / ``error_stream``).
Keeping that in one module also avoids a cli <-> discovery import cycle.
"""

from __future__ import annotations

import json
import sys
from collections.abc import Callable, Mapping
from dataclasses import dataclass
from typing import Any, NoReturn, TextIO

from apcore.audit import AuditRecoveryPayload

from apcore_kit.cli.exit import exit_with
from apcore_kit.cli.exit_codes import EXIT_INVALID_INPUT, EXIT_SIGINT, exit_code_for_error

ErrorStream = TextIO | str | None


@dataclass(frozen=True)
class ModuleErrorContext:
    """Context handed to ``on_error`` before the process exits."""

    error: BaseException
    exit_code: int
    code: str | None
    module_id: str


def resolve_error_stream(spec: ErrorStream) -> TextIO:
    """Resolve the destination for a failure envelope.

    ``"stdout"`` lets an agent-facing host honour the "stdout carries exactly
    one document" contract. The default remains stderr.
    """
    if spec is None or spec == "stderr":
        return sys.stderr
    if spec == "stdout":
        return sys.stdout
    return spec


def policy_error_diagnostic(error: BaseException) -> tuple[str, bool] | None:
    """Return the public message and retryability for a Core policy outcome."""
    code = getattr(error, "code", None)
    code = getattr(code, "value", code)
    if code == "POLICY_DENIED":
        return "Policy denied the validated invocation", False
    if code == "POLICY_EVALUATION_ERROR":
        return "Policy evaluation failed", True
    return None


def emit_error_json(
    e: BaseException, exit_code: int, file: TextIO | None = None, *, audit: AuditRecoveryPayload | None = None
) -> None:
    """Emit the single-line JSON error document (F3)."""
    dest = file or sys.stderr
    code = getattr(e, "code", None)
    policy = policy_error_diagnostic(e)
    payload: dict[str, Any] = {
        "error": True,
        "code": code or "UNKNOWN",
        "message": policy[0] if policy else str(e),
        "exit_code": exit_code,
    }
    if audit is not None:
        public_code = code or ("EXECUTION_CANCELLED" if isinstance(e, KeyboardInterrupt) else "MODULE_EXECUTE_ERROR")
        payload.update(
            code=public_code,
            message=_audit_message(audit),
            recovery={**audit.to_dict(), "error_code": public_code},
            retryable=audit.retryable,
        )
    elif policy:
        payload["retryable"] = policy[1]
    else:
        for field in ("details", "suggestion", "ai_guidance", "retryable", "user_fixable"):
            val = getattr(e, field, None)
            if val is not None:
                payload[field] = val
    dest.write(json.dumps(payload, default=str) + "\n")
    dest.flush()


def emit_error_tty(
    e: BaseException, exit_code: int, file: TextIO | None = None, *, audit: AuditRecoveryPayload | None = None
) -> None:
    """Emit the human-readable error with guidance fields (F3)."""
    dest = file or sys.stderr
    code = getattr(e, "code", None)
    if audit is not None:
        public_code = code or ("EXECUTION_CANCELLED" if isinstance(e, KeyboardInterrupt) else "MODULE_EXECUTE_ERROR")
        dest.write(f"Error [{public_code}]: {_audit_message(audit)}\n")
        dest.write(f"  Audit ID: {audit.audit_id}\n  Attempt ID: {audit.attempt_id}\n  Exit code: {exit_code}\n")
        dest.flush()
        return
    policy = policy_error_diagnostic(e)
    message = policy[0] if policy else str(e)
    header = f"Error [{code}]: {message}" if code else f"Error: {message}"
    dest.write(header + "\n")

    details = None if policy else getattr(e, "details", None)
    if details and isinstance(details, dict):
        dest.write("\n  Details:\n")
        for k, v in details.items():
            dest.write(f"    {k}: {v}\n")

    suggestion = None if policy else getattr(e, "suggestion", None)
    if suggestion:
        dest.write(f"\n  Suggestion: {suggestion}\n")

    retryable = policy[1] if policy else getattr(e, "retryable", None)
    if retryable is not None:
        label = "Yes" if retryable else "No (same input will fail again)"
        dest.write(f"  Retryable: {label}\n")

    dest.write(f"\n  Exit code: {exit_code}\n")
    dest.flush()


def _audit_message(audit: AuditRecoveryPayload) -> str:
    if audit.audit_status == "reservation_failed":
        return "Audit reservation failed before execution."
    if audit.audit_status == "recorded":
        return "Execution cancelled."
    return "Invocation audit failed. Reconcile the execution outcome without retrying this attempt."


def emit_audit_diagnostic(audit: AuditRecoveryPayload | None) -> None:
    """Keep a successful result on stdout and report audit loss on stderr."""
    if audit is not None and audit.audit_status == "dropped_fail_open":
        sys.stderr.write(json.dumps({"audit_diagnostic": audit.to_dict()}) + "\n")
        sys.stderr.flush()


class InvalidCliInputError(ValueError):
    """Invalid arguments detected by the CLI before calling the executor."""

    code = "GENERAL_INVALID_INPUT"


def resolve_exit_code(
    e: BaseException,
    exit_codes: Mapping[str, int] | None = None,
    explicit_code: int | None = None,
    *,
    audit: AuditRecoveryPayload | None = None,
) -> int:
    """Classify a failure, honouring a host-provided code translation."""
    code = getattr(e, "code", None)
    if exit_codes and isinstance(code, str) and code in exit_codes:
        return int(exit_codes[code])
    if explicit_code is not None:
        return explicit_code
    if audit is not None and audit.module_outcome == "cancelled":
        return EXIT_SIGINT
    if isinstance(e, InvalidCliInputError):
        return EXIT_INVALID_INPUT
    return int(exit_code_for_error(e))


def handle_module_error(
    e: BaseException,
    *,
    module_id: str,
    output_format: str | None = None,
    on_error: Callable[[ModuleErrorContext], None] | None = None,
    exit_codes: Mapping[str, int] | None = None,
    exit: Callable[[int], None] | None = None,
    error_stream: ErrorStream = None,
    explicit_code: int | None = None,
    audit: AuditRecoveryPayload | None = None,
) -> NoReturn:
    """Report a module failure through the host hooks and exit.

    Order matches the TypeScript SDK: on_error -> envelope -> exit. A host can
    replace the exit with ``exit`` (raise to unwind) or globally with
    :func:`apcore_kit.cli.exit.set_exit_handler`.
    """
    code = getattr(e, "code", None)
    exit_code = resolve_exit_code(e, exit_codes, explicit_code, audit=audit)

    if on_error is not None:
        on_error(
            ModuleErrorContext(
                error=e,
                exit_code=exit_code,
                code=code if isinstance(code, str) else None,
                module_id=module_id,
            )
        )

    stream = resolve_error_stream(error_stream)
    if output_format == "json" or not sys.stderr.isatty():
        emit_error_json(e, exit_code, stream, audit=audit)
    else:
        emit_error_tty(e, exit_code, stream, audit=audit)
    if audit is not None and stream is not sys.stderr:
        sys.stderr.write(f"{_audit_message(audit)} Audit ID: {audit.audit_id}\n")
        sys.stderr.flush()

    (exit or exit_with)(exit_code)
    raise SystemExit(exit_code)
