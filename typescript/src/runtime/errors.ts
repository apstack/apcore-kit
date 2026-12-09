/**
 * Official-layer error code registration for `apcore-kit/runtime`.
 */

import { ErrorCodeRegistry, type OfficialLayerToken } from "apcore-js";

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
