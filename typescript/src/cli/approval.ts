/**
 * Interactive approval prompts with timeout.
 *
 * Protocol spec: Approval workflow
 */

import * as readline from "node:readline";
import { AsyncLocalStorage } from "node:async_hooks";
import { createApprovalResult, type ApprovalRequest, type GovernedApprovalHandler } from "apcore-js";
import type { ModuleDescriptor } from "./cli.js";
import { getAnnotation } from "./annotations.js";
import { ApprovalDeniedError, ApprovalTimeoutError } from "./errors.js";

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/**
 * Read APCORE_CLI_APPROVAL_TIMEOUT env var (positive integer seconds).
 * Returns undefined on absent/empty/invalid values.
 */
function readTimeoutFromEnv(): number | undefined {
  const raw = process.env.APCORE_CLI_APPROVAL_TIMEOUT;
  if (raw === undefined || raw === "") return undefined;
  const parsed = parseInt(raw, 10);
  if (!Number.isFinite(parsed) || parsed <= 0) return undefined;
  return parsed;
}

const invocationApproval = new AsyncLocalStorage<{
  moduleId: string;
  autoApprove: boolean;
  timeout?: number;
}>();

export function withCliApproval<T>(
  moduleId: string,
  autoApprove: boolean,
  timeout: number | undefined,
  invoke: () => T,
): T {
  return invocationApproval.run({ moduleId, autoApprove, timeout }, invoke);
}

/** Immediate terminal decisions never issue resumable approval credentials. */
export class GovernedCliApprovalHandler implements GovernedApprovalHandler {
  async requestApproval(request: ApprovalRequest) {
    const current = invocationApproval.getStore();
    const chain = request.context.callChain;
    const options = current?.moduleId === request.moduleId && request.callerId === null &&
      chain.length === 1 && chain[0] === request.moduleId ? current : undefined;
    try {
      await checkApproval(
        { moduleId: request.moduleId, annotations: request.annotations } as ModuleDescriptor,
        options?.autoApprove ?? false,
        options?.timeout,
        true,
      );
      return createApprovalResult({ status: "approved" });
    } catch (error) {
      const status = error instanceof ApprovalTimeoutError ? "timeout" : "rejected";
      const reason = error instanceof ApprovalDeniedError || error instanceof ApprovalTimeoutError
        ? error.message : "CLI approval prompt failed";
      return createApprovalResult({ status, reason });
    }
  }

  async verifyApproval() {
    return { valid: false, status: "rejected" as const };
  }

  async consumeApproval() {
    return { consumed: false, status: "rejected" as const };
  }
}

// ---------------------------------------------------------------------------
// CliApprovalHandler — implements apcore ApprovalHandler protocol (FE-11 §3.5)
// ---------------------------------------------------------------------------

/**
 * CLI ApprovalHandler that prompts in TTY, auto-denies in non-TTY.
 *
 * Implements the apcore ApprovalHandler protocol:
 * - `requestApproval(request) -> ApprovalResult`
 * - `checkApproval(approvalId) -> ApprovalResult`
 *
 * Use `GovernedCliApprovalHandler` when assembling a Core executor.
 */
export class CliApprovalHandler {
  autoApprove: boolean;
  timeout: number;

  constructor(autoApprove = false, timeout?: number) {
    this.autoApprove = autoApprove;
    const resolved = timeout ?? readTimeoutFromEnv() ?? 60;
    this.timeout = Math.max(1, Math.min(resolved, 3600));
  }

  async requestApproval(request: Record<string, unknown>): Promise<Record<string, unknown>> {
    const moduleId = (request.module_id as string) ?? "unknown";

    // D11-014 (2026-05-12): defense-in-depth — short-circuit when the request
    // explicitly declares it does not require approval. Matches Rust
    // approval.rs:421 (`if !get_requires_approval(module_def) { return Approved::not_required }`)
    // and Python approval.py request_approval.
    if (request.requires_approval === false) {
      return { status: "approved", approved_by: "not_required" };
    }
    const moduleDef = request.module_def as { annotations?: Record<string, unknown> } | undefined;
    const annotationsForCheck = moduleDef?.annotations;
    if (annotationsForCheck && (annotationsForCheck as Record<string, unknown>).requires_approval === false) {
      return { status: "approved", approved_by: "not_required" };
    }

    if (this.autoApprove) {
      return { status: "approved", approved_by: "auto_approve" };
    }

    const envVal = process.env.APCORE_CLI_AUTO_APPROVE ?? "";
    if (envVal === "1") {
      return { status: "approved", approved_by: "env_auto_approve" };
    }
    if (envVal !== "" && envVal !== "1") {
      process.stderr.write(
        `Warning: APCORE_CLI_AUTO_APPROVE is set to '${envVal}', expected '1'. Ignoring.\n`,
      );
    }

    if (!process.stdin.isTTY) {
      return { status: "rejected", reason: "Non-interactive session without --yes" };
    }

    // TTY prompt
    const annotations = request.annotations as Record<string, unknown> | undefined;
    const extra = (annotations?.extra as Record<string, unknown>) ?? {};
    const message = (extra.approval_message as string) ?? `Module '${moduleId}' requires approval to execute.`;

    process.stderr.write(message + "\n");
    try {
      await promptWithTimeout({ moduleId } as unknown as ModuleDescriptor, this.timeout);
      return { status: "approved", approved_by: "tty_user" };
    } catch {
      return { status: "rejected", reason: "User rejected or timed out" };
    }
  }

  async checkApproval(_approvalId: string): Promise<Record<string, unknown>> {
    return { status: "rejected", reason: "CLI does not support async approval polling" };
  }
}

// ---------------------------------------------------------------------------
// checkApproval (legacy function wrapper)
// ---------------------------------------------------------------------------

/**
 * Check if module requires approval and handle accordingly.
 * Returns normally if approved (or approval not required).
 * Throws ApprovalDeniedError or ApprovalTimeoutError on denial/timeout so the
 * caller (buildModuleCommand action) can run audit flush and tear-down before
 * the process exits via the shared error path.
 */
export async function checkApproval(
  moduleDef: ModuleDescriptor,
  autoApprove: boolean,
  timeout?: number,
  aclRequiresApproval = false,
): Promise<void> {
  const annotations = moduleDef.annotations;

  // Check if approval is required
  let requiresApproval: boolean;
  if (moduleDef.requiresApproval !== undefined) {
    requiresApproval = moduleDef.requiresApproval;
  } else if (annotations) {
    requiresApproval = getAnnotation(annotations, "requires_approval", false) === true;
  } else {
    requiresApproval = false; // No annotations of its own
  }

  // FE-14 §4.10 — union with the ACL-sourced requirement, exactly as apcore's
  // own Step-5 gate composes them for an in-process call. Without this, the
  // same `approval: required` rule would demand a human on one execution path
  // and not on the other. A module annotated `requires_approval: false` can
  // therefore legitimately reach the prompt.
  requiresApproval = requiresApproval || aclRequiresApproval;

  if (!requiresApproval) {
    return;
  }

  const moduleId = moduleDef.moduleId;

  // Bypass: autoApprove flag (highest priority)
  if (autoApprove) {
    return;
  }

  // Bypass: APCORE_CLI_AUTO_APPROVE env var
  const envVal = process.env.APCORE_CLI_AUTO_APPROVE ?? "";
  if (envVal === "1") {
    return;
  }
  if (envVal !== "" && envVal !== "1") {
    process.stderr.write(
      `Warning: APCORE_CLI_AUTO_APPROVE is set to '${envVal}', expected '1'. Ignoring.\n`,
    );
  }

  // Non-TTY check — throw so caller can audit-flush before exit
  if (!process.stdin.isTTY) {
    throw new ApprovalDeniedError(
      `Module '${moduleId}' requires approval but no interactive terminal is available. ` +
        "Use --yes or set APCORE_CLI_AUTO_APPROVE=1 to bypass.",
    );
  }

  // TTY prompt — throws on deny/timeout
  const effectiveTimeout = timeout ?? readTimeoutFromEnv() ?? 60;
  await promptWithTimeout(moduleDef, effectiveTimeout);
}

/**
 * Display approval prompt with timeout.
 */
async function promptWithTimeout(
  moduleDef: ModuleDescriptor,
  timeout: number,
): Promise<void> {
  // Clamp timeout
  timeout = Math.max(1, Math.min(timeout, 3600));

  const moduleId = moduleDef.moduleId;
  const annotations = moduleDef.annotations;
  const message =
    (annotations
      ? (getAnnotation(annotations, "approval_message") as string | undefined)
      : undefined) ??
    `Module '${moduleId}' requires approval to execute.`;

  process.stderr.write(message + "\n");

  const rl = readline.createInterface({
    input: process.stdin,
    output: process.stderr,
  });

  let timer: ReturnType<typeof setTimeout> | undefined;

  try {
    const answer = await Promise.race([
      new Promise<string>((resolve) => {
        rl.question("Proceed? [y/N] ", (ans) => resolve(ans));
      }),
      new Promise<never>((_, reject) => {
        timer = setTimeout(() => {
          reject(new ApprovalTimeoutError(
            `Approval prompt timed out after ${timeout} seconds.`,
          ));
        }, timeout * 1000);
      }),
    ]);

    // Clear the timeout — prompt resolved before timeout fired
    if (timer) clearTimeout(timer);

    const normalized = answer.trim().toLowerCase();
    if (normalized === "y" || normalized === "yes") {
      return;
    }

    throw new ApprovalDeniedError("Approval denied");
  } catch (err) {
    if (timer) clearTimeout(timer);
    // ApprovalTimeoutError and ApprovalDeniedError bubble up so the caller
    // (buildModuleCommand action) can run AuditLogger flush / tear-down
    // before the process-level error path exits via exitCodeForError.
    throw err;
  } finally {
    rl.close();
  }
}
