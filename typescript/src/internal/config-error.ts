import { ModuleError, type ErrorOptions } from "apcore-js";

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
