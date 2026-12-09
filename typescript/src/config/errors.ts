/**
 * Official-layer error code registration and pipeline errors for `apcore-kit/config`.
 */

import {
  ErrorCodeRegistry,
  ModuleError,
  type OfficialLayerToken,
} from "apcore-js";

export const CONFIG_ERROR_CODES: readonly string[] = Object.freeze([
  "CONFIG_NOT_FOUND",
  "CONFIG_INVALID",
  "CONFIG_KEY_RESTRICTED",
  "CONFIG_NAMESPACE_DUPLICATE",
  "CONFIG_NAMESPACE_RESERVED",
  "CONFIG_ENV_PREFIX_CONFLICT",
  "CONFIG_MOUNT_ERROR",
  "CONFIG_BIND_ERROR",
  "CONFIG_ENV_MAP_CONFLICT",
  "ACL_RULE_ERROR",
]);

export const CONFIG_ERROR_RECOVERY_METADATA: Readonly<
  Record<string, Readonly<{ retryable: boolean; userFixable: boolean }>>
> = Object.freeze(
  Object.fromEntries(
    CONFIG_ERROR_CODES.map((code) => [code, Object.freeze({ retryable: false, userFixable: true })]),
  ),
);

export function registerConfigErrorCodes(
  registry: ErrorCodeRegistry,
  token: OfficialLayerToken,
): void {
  registry.registerOfficialLayer(token, "config", CONFIG_ERROR_CODES, {
    recoveryMetadata: CONFIG_ERROR_RECOVERY_METADATA,
  });
}

export class PipelineConfigurationError extends ModuleError {
  constructor(message: string, details?: Record<string, unknown>) {
    super("PIPELINE_CONFIGURATION_ERROR", message, details, undefined, undefined, false);
    this.name = "PipelineConfigurationError";
  }
}

export class StrategyNotFoundError extends ModuleError {
  constructor(strategyName: string, available: readonly string[] = []) {
    super(
      "STRATEGY_NOT_FOUND",
      `Unknown pipeline strategy '${strategyName}'. Available strategies: [${available.join(", ")}]`,
      { strategy_name: strategyName, available: [...available] },
      undefined,
      undefined,
      false,
    );
    this.name = "StrategyNotFoundError";
  }
}
