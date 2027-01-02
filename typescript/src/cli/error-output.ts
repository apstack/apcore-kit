import { writeError, embeddedScope } from "./embedded-scope.js";
/**
 * Failure-envelope rendering.
 *
 * Both `buildModuleCommand()` and the built-in `apcli exec` command need to
 * render a classified failure the same way, and both need to honour a host's
 * choice of destination: stderr (CLI default) or stdout (agent-facing hosts
 * whose contract is "on failure stdout contains exactly one document").
 */

import { inspect } from "node:util";
import { auditRecoveryToDetails, type AuditRecoveryPayload } from "apcore-js";
import { EXIT_CODES, exitCodeForError, StreamOutputError } from "./errors.js";
import { exitWith } from "./exit.js";
import type { ModuleErrorContext, ModuleResultOptions } from "./main.js";

/** Where a structured/human-readable failure envelope is written. */
export type ErrorStream = "stdout" | "stderr" | { write(chunk: string): unknown };

/** Minimal writable shape shared by `process.stdout`, `process.stderr` and hosts. */
export type ErrorWriter = { write(chunk: string): unknown };

/**
 * Resolve the destination for a failure envelope. `stdout` lets an
 * agent-facing host honour the "stdout carries exactly one document" contract;
 * the default remains stderr so ordinary CLI pipelines are unaffected.
 */
export function resolveErrorStream(spec: ErrorStream | undefined): ErrorWriter {
  if (spec === "stdout") return embeddedScope.getStore()?.stdout ?? process.stdout;
  if (spec === undefined || spec === "stderr") return embeddedScope.getStore()?.stderr ?? process.stderr;
  return spec;
}

export function resolveModuleError(
  error: unknown,
  moduleId: string,
  exitCodes: ModuleResultOptions["exitCodes"],
  requireNonZero = false,
  audit?: AuditRecoveryPayload | null,
): ModuleErrorContext {
  const value = error as { code?: unknown } | null;
  const code = typeof value?.code === "string" ? value.code : null;
  const mapped = code !== null && exitCodes && Object.hasOwn(exitCodes, code)
    ? exitCodes[code]
    : undefined;
  const usableOverride = mapped !== undefined &&
    (!requireNonZero || (Number.isInteger(mapped) && mapped > 0 && mapped <= 255));
  const defaultCode = audit?.moduleOutcome === "cancelled" && !(error instanceof StreamOutputError)
    ? EXIT_CODES.KEYBOARD_INTERRUPT
    : exitCodeForError(error);
  return { error, code, moduleId, exitCode: usableOverride ? mapped : defaultCode };
}

export async function reportModuleError(
  failure: ModuleErrorContext,
  options: ModuleResultOptions,
  format?: string,
  audit?: AuditRecoveryPayload | null,
): Promise<void> {
  await options.onError?.(failure);
  const output = resolveErrorStream(options.errorStream);
  if (audit) {
    const document = failureDocument(failure, audit);
    const {code, message} = document;
    if (format === "json" || !process.stderr.isTTY) {
      output.write(JSON.stringify(document) + "\n");
    } else {
      output.write(`Error [${code}]: ${message}\n  Audit ID: ${audit.auditId}\n  Attempt ID: ${audit.attemptId}\n  Exit code: ${failure.exitCode}\n`);
    }
    if (output !== process.stderr) writeError(`${message} Audit ID: ${audit.auditId}\n`);
    (options.exit ?? exitWith)(failure.exitCode);
    return;
  }
  if (format === "json" || !process.stderr.isTTY) {
    emitErrorJson(failure.error, failure.exitCode, output);
  } else {
    emitErrorTty(failure.error, failure.exitCode, output);
  }
  (options.exit ?? exitWith)(failure.exitCode);
}

function auditMessage(audit: AuditRecoveryPayload): string {
  if (audit.auditStatus === "reservation_failed") return "Audit reservation failed before execution.";
  if (audit.auditStatus === "recorded") return "Execution cancelled.";
  return "Invocation audit failed. Reconcile the execution outcome without retrying this attempt.";
}

export function emitAuditDiagnostic(audit: AuditRecoveryPayload | null): unknown {
  if (audit?.auditStatus === "dropped_fail_open") {
    return writeError(JSON.stringify({ audit_diagnostic: auditRecoveryToDetails(audit) }) + "\n");
  }
}

export function policyErrorDiagnostic(error: unknown): { message: string; retryable: boolean } | undefined {
  const code = (error as { code?: unknown } | null)?.code;
  switch (code) {
    case "POLICY_DENIED":
      return { message: "Policy denied the validated invocation", retryable: false };
    case "POLICY_EVALUATION_ERROR":
      return { message: "Policy evaluation failed", retryable: true };
    default:
      return undefined;
  }
}

/** Emit the single-line JSON error document (F3). */
export function emitErrorJson(e: unknown, exitCode: number, out: ErrorWriter = process.stderr): void {
  const doc = errorDocument(e, exitCode);
  let serialized: string;
  try {
    serialized = JSON.stringify(doc);
  } catch {
    serialized = JSON.stringify({
      error: true,
      code: String(doc.code ?? "UNKNOWN"),
      message: String(doc.message ?? ""),
      exit_code: exitCode,
    });
  }
  out.write(serialized + "\n");
}

export function failureDocument(failure: ModuleErrorContext, audit?: AuditRecoveryPayload | null) {
  if (!audit) return errorDocument(failure.error, failure.exitCode);
  const code = failure.code ?? "MODULE_EXECUTE_ERROR";
  const message = audit.auditStatus === "recorded" && failure.error instanceof StreamOutputError
    ? failure.error.message
    : auditMessage(audit);
  return {
    error: true, code, message, exit_code: failure.exitCode, retryable: audit.retryable,
    recovery: { ...auditRecoveryToDetails(audit), error_code: code },
  };
}

function errorDocument(e: unknown, exitCode: number): Record<string, unknown> {
  const err = e instanceof Error ? e : new Error(String(e));
  const errRecord = err as unknown as Record<string, unknown>;
  const code = errRecord.code ?? "UNKNOWN";
  const policy = policyErrorDiagnostic(err);
  const payload: Record<string, unknown> = {
    error: true,
    code,
    message: policy?.message ?? err.message,
    exit_code: exitCode,
  };
  if (policy) {
    payload.retryable = policy.retryable;
  } else {
    for (const field of ["details", "suggestion", "ai_guidance", "retryable", "user_fixable"]) {
      const val = errRecord[field];
      if (val !== undefined && val !== null) {
        payload[field] = val;
      }
    }
  }
  return payload;
}

/** Emit the human-readable error with guidance fields (F3). */
export function emitErrorTty(e: unknown, exitCode: number, out: ErrorWriter = process.stderr): void {
  const err = e instanceof Error ? e : new Error(String(e));
  const errRecord = err as unknown as Record<string, unknown>;
  const code = errRecord.code;
  const policy = policyErrorDiagnostic(err);
  const message = policy?.message ?? err.message;
  const header = code ? `Error [${code}]: ${message}` : `Error: ${message}`;
  out.write(header + "\n");

  const details = policy ? undefined : errRecord.details;
  if (details && typeof details === "object" && !Array.isArray(details)) {
    out.write("\n  Details:\n");
    for (const [k, v] of Object.entries(details as Record<string, unknown>)) {
      let detail: string;
      try {
        detail = typeof v === "object" && v !== null ? JSON.stringify(v) ?? String(v) : String(v);
      } catch {
        detail = inspect(v, { depth: 4, customInspect: false });
      }
      out.write(`    ${k}: ${detail}\n`);
    }
  }

  const suggestion = policy ? undefined : errRecord.suggestion;
  if (suggestion) {
    out.write(`\n  Suggestion: ${suggestion}\n`);
  }

  const retryable = policy?.retryable ?? errRecord.retryable;
  if (retryable !== undefined && retryable !== null) {
    const label = retryable ? "Yes" : "No (same input will fail again)";
    out.write(`  Retryable: ${label}\n`);
  }

  out.write(`\n  Exit code: ${exitCode}\n`);
}
