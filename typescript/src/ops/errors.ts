/**
 * Official-layer error code registration for `apcore-kit/ops`.
 */

import { ErrorCodeRegistry, ModuleError, type OfficialLayerToken } from "apcore-js";

export const OPS_ERROR_CODES: readonly string[] = Object.freeze([
  "SYS_MODULE_REGISTRATION_FAILED",
  "SYS_MODULES_DISABLED",
]);

export const OPS_ERROR_RECOVERY_METADATA: Readonly<
  Record<string, Readonly<{ retryable: boolean; userFixable: boolean }>>
> = Object.freeze({
  SYS_MODULE_REGISTRATION_FAILED: Object.freeze({ retryable: false, userFixable: false }),
  SYS_MODULES_DISABLED: Object.freeze({ retryable: false, userFixable: true }),
});

export function registerOpsErrorCodes(
  registry: ErrorCodeRegistry,
  token: OfficialLayerToken,
): void {
  registry.registerOfficialLayer(token, "ops", OPS_ERROR_CODES, {
    recoveryMetadata: OPS_ERROR_RECOVERY_METADATA,
  });
}

export class ConfigKeyRestrictedError extends ModuleError {
  readonly key: string;

  constructor(key: string, message?: string) {
    super(
      "CONFIG_KEY_RESTRICTED",
      message ?? `Configuration key '${key}' is restricted from runtime mutation`,
      { key },
      undefined,
      undefined,
      false,
    );
    this.name = "ConfigKeyRestrictedError";
    this.key = key;
  }
}
