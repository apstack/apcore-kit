/**
 * Official-layer error code registration and pipeline errors for `apcore-kit/config`.
 */

import {
  ConfigurationError,
  ErrorCodeRegistry,
  ModuleError,
  type ErrorOptions,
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


export class ConfigNotFoundError extends ModuleError {
  static override readonly DEFAULT_RETRYABLE: boolean | null = false;

  constructor(configPath: string, options?: ErrorOptions) {
    super(
      "CONFIG_NOT_FOUND",
      `Configuration file not found: ${configPath}`,
      { configPath },
      options?.cause,
      options?.traceId,
      options?.retryable,
      options?.aiGuidance,
      options?.userFixable,
      options?.suggestion,
    );
    this.name = "ConfigNotFoundError";
  }
}

export class ConfigError extends ModuleError {
  static override readonly DEFAULT_RETRYABLE: boolean | null = false;

  constructor(message: string, options?: ErrorOptions) {
    super(
      "CONFIG_INVALID",
      message,
      options?.details ?? {},
      options?.cause,
      options?.traceId,
      options?.retryable,
      options?.aiGuidance,
      options?.userFixable,
      options?.suggestion,
    );
    this.name = "ConfigError";
  }
}

export class ConfigNamespaceDuplicateError extends ModuleError {
  static override readonly DEFAULT_RETRYABLE: boolean | null = false;

  constructor(namespace: string, options?: ErrorOptions) {
    super(
      "CONFIG_NAMESPACE_DUPLICATE",
      `Namespace already registered: '${namespace}'`,
      { namespace },
      options?.cause,
      options?.traceId,
      options?.retryable,
      options?.aiGuidance,
      options?.userFixable,
      options?.suggestion,
    );
    this.name = "ConfigNamespaceDuplicateError";
  }
}

export class ConfigNamespaceReservedError extends ModuleError {
  static override readonly DEFAULT_RETRYABLE: boolean | null = false;

  constructor(namespace: string, options?: ErrorOptions) {
    super(
      "CONFIG_NAMESPACE_RESERVED",
      `Namespace is reserved and cannot be registered: '${namespace}'`,
      { namespace },
      options?.cause,
      options?.traceId,
      options?.retryable,
      options?.aiGuidance,
      options?.userFixable,
      options?.suggestion,
    );
    this.name = "ConfigNamespaceReservedError";
  }
}

export class ConfigEnvPrefixConflictError extends ModuleError {
  static override readonly DEFAULT_RETRYABLE: boolean | null = false;

  constructor(envPrefix: string, options?: ErrorOptions) {
    super(
      "CONFIG_ENV_PREFIX_CONFLICT",
      `Environment variable prefix already in use or reserved: '${envPrefix}'`,
      { envPrefix },
      options?.cause,
      options?.traceId,
      options?.retryable,
      options?.aiGuidance,
      options?.userFixable,
      options?.suggestion,
    );
    this.name = "ConfigEnvPrefixConflictError";
  }
}

export class ConfigEnvMapConflictError extends ModuleError {
  static override readonly DEFAULT_RETRYABLE: boolean | null = false;

  constructor(envVar: string, owner: string, options?: ErrorOptions) {
    super(
      "CONFIG_ENV_MAP_CONFLICT",
      `Environment variable '${envVar}' is already mapped by '${owner}'`,
      { envVar, owner },
      options?.cause,
      options?.traceId,
      options?.retryable,
      options?.aiGuidance,
      options?.userFixable,
      options?.suggestion,
    );
    this.name = "ConfigEnvMapConflictError";
  }
}

export class ConfigMountError extends ModuleError {
  static override readonly DEFAULT_RETRYABLE: boolean | null = false;

  constructor(message: string, options?: ErrorOptions) {
    super(
      "CONFIG_MOUNT_ERROR",
      message,
      {},
      options?.cause,
      options?.traceId,
      options?.retryable,
      options?.aiGuidance,
      options?.userFixable,
      options?.suggestion,
    );
    this.name = "ConfigMountError";
  }
}

export class ConfigBindError extends ModuleError {
  static override readonly DEFAULT_RETRYABLE: boolean | null = false;

  constructor(message: string, options?: ErrorOptions) {
    super(
      "CONFIG_BIND_ERROR",
      message,
      {},
      options?.cause,
      options?.traceId,
      options?.retryable,
      options?.aiGuidance,
      options?.userFixable,
      options?.suggestion,
    );
    this.name = "ConfigBindError";
  }
}

export class ACLRuleError extends ModuleError {
  static override readonly DEFAULT_RETRYABLE: boolean | null = false;

  constructor(message: string, options?: ErrorOptions) {
    super(
      "ACL_RULE_ERROR",
      message,
      {},
      options?.cause,
      options?.traceId,
      options?.retryable,
      options?.aiGuidance,
      options?.userFixable ?? true,
      options?.suggestion,
    );
    this.name = "ACLRuleError";
  }
}

export class PipelineConfigurationError extends ConfigurationError {
  constructor(message: string, details?: Record<string, unknown>) {
    super(message);
    if (details !== undefined) Object.assign(this.details, details);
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
