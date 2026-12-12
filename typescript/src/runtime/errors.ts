/**
 * Official-layer error code registration for `apcore-kit/runtime`.
 */

import { ErrorCodeRegistry, ModuleError, type ErrorOptions, type OfficialLayerToken } from "apcore-js";

/** Typed constants for Kit-owned runtime error codes. Core's `ErrorCodes` does not contain these. */
export const RUNTIME_ERROR_CODE = Object.freeze({
  CIRCUIT_OPEN: "CIRCUIT_OPEN",
  CIRCUIT_BREAKER_OPEN: "CIRCUIT_BREAKER_OPEN",
  TASK_LIMIT_EXCEEDED: "TASK_LIMIT_EXCEEDED",
  TASK_STORE_UNAVAILABLE: "TASK_STORE_UNAVAILABLE",
  REAPER_ALREADY_RUNNING: "REAPER_ALREADY_RUNNING",
} as const);

export const RUNTIME_ERROR_CODES: readonly string[] = Object.freeze([
  "CIRCUIT_OPEN",
  "CIRCUIT_BREAKER_OPEN",
  "TASK_LIMIT_EXCEEDED",
  "TASK_STORE_UNAVAILABLE",
  "REAPER_ALREADY_RUNNING",
]);

export const RUNTIME_ERROR_RECOVERY_METADATA: Readonly<
  Record<string, Readonly<{ retryable: boolean; userFixable: boolean }>>
> = Object.freeze({
  CIRCUIT_OPEN: Object.freeze({ retryable: true, userFixable: false }),
  CIRCUIT_BREAKER_OPEN: Object.freeze({ retryable: true, userFixable: false }),
  TASK_LIMIT_EXCEEDED: Object.freeze({ retryable: true, userFixable: false }),
  TASK_STORE_UNAVAILABLE: Object.freeze({ retryable: true, userFixable: false }),
  REAPER_ALREADY_RUNNING: Object.freeze({ retryable: false, userFixable: false }),
});

export function registerRuntimeErrorCodes(
  registry: ErrorCodeRegistry,
  token: OfficialLayerToken,
): void {
  registry.registerOfficialLayer(token, "runtime", RUNTIME_ERROR_CODES, {
    recoveryMetadata: RUNTIME_ERROR_RECOVERY_METADATA,
  });
}

export class TaskLimitExceededError extends ModuleError {
  static override readonly DEFAULT_RETRYABLE: boolean | null = true;

  constructor(maxTasks: number, options?: ErrorOptions) {
    super(
      'TASK_LIMIT_EXCEEDED',
      `Task limit reached (${maxTasks})`,
      { maxTasks },
      options?.cause,
      options?.traceId,
      options?.retryable,
      options?.aiGuidance,
      options?.userFixable,
      options?.suggestion,
    );
    this.name = 'TaskLimitExceededError';
  }
}

export class CircuitBreakerOpenError extends ModuleError {
  static override readonly DEFAULT_RETRYABLE: boolean | null = true;

  constructor(moduleId: string, callerId: string | null = null, options?: ErrorOptions) {
    super(
      'CIRCUIT_BREAKER_OPEN',
      `Circuit breaker OPEN for module '${moduleId}' (caller: ${callerId ?? 'unknown'}). Wait for the recovery window.`,
      { moduleId, callerId },
      options?.cause,
      options?.traceId,
      options?.retryable,
      options?.aiGuidance ??
        `The circuit breaker for '${moduleId}' is open due to high error rates. The module call was short-circuited. Wait for the recovery window to elapse before retrying.`,
      options?.userFixable,
      options?.suggestion,
    );
    this.name = 'CircuitBreakerOpenError';
  }
}

/** A task-store backend refused an operation or could not be reached. */
export class TaskStoreError extends ModuleError {
  static override readonly DEFAULT_RETRYABLE: boolean | null = true;

  constructor(operation = '', reason = '', options?: ErrorOptions) {
    let detail = operation
      ? `TaskStore operation '${operation}' failed`
      : 'TaskStore is unavailable';
    if (reason) detail = `${detail}: ${reason}`;
    const details: Record<string, unknown> = {};
    if (operation) details['operation'] = operation;
    if (reason) details['reason'] = reason;
    super(
      'TASK_STORE_UNAVAILABLE',
      detail,
      Object.keys(details).length > 0 ? details : undefined,
      options?.cause,
      options?.traceId,
      options?.retryable,
      options?.aiGuidance,
      options?.userFixable,
      options?.suggestion,
    );
    this.name = 'TaskStoreError';
  }
}
