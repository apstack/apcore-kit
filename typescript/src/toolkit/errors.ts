/**
 * Official-layer error code registration and binding errors for `apcore-kit/toolkit`.
 *
 * Browser-safe (zero `node:*` or YAML imports).
 */

import {
  ErrorCodeRegistry,
  ModuleError,
  type OfficialLayerToken,
} from 'apcore-js';

export const TOOLKIT_ERROR_CODES: readonly string[] = Object.freeze([
  'BINDING_INVALID_TARGET',
  'BINDING_MODULE_NOT_FOUND',
  'BINDING_CALLABLE_NOT_FOUND',
  'BINDING_NOT_CALLABLE',
  'BINDING_SCHEMA_MISSING',
  'BINDING_SCHEMA_INFERENCE_FAILED',
  'BINDING_SCHEMA_MODE_CONFLICT',
  'BINDING_STRICT_SCHEMA_INCOMPATIBLE',
  'BINDING_FILE_INVALID',
]);

export const TOOLKIT_ERROR_RECOVERY_METADATA: Readonly<
  Record<string, Readonly<{ retryable: boolean; userFixable: boolean }>>
> = Object.freeze(
  Object.fromEntries(
    TOOLKIT_ERROR_CODES.map((code) => [code, Object.freeze({ retryable: false, userFixable: true })]),
  ),
);

/**
 * Register all official `toolkit` (`BINDING_*`) error codes with Core's trusted
 * `ErrorCodeRegistry.registerOfficialLayer(...)` seam.
 */
export function registerToolkitErrorCodes(
  registry: ErrorCodeRegistry,
  token: OfficialLayerToken,
): void {
  registry.registerOfficialLayer(token, 'toolkit', TOOLKIT_ERROR_CODES, {
    recoveryMetadata: TOOLKIT_ERROR_RECOVERY_METADATA,
  });
}

export interface ToolkitBindingErrorOptions {
  cause?: unknown;
  traceId?: string;
  retryable?: boolean;
  aiGuidance?: string;
  userFixable?: boolean;
  suggestion?: string;
}

export class BindingStrictSchemaIncompatibleError extends ModuleError {
  static override readonly DEFAULT_RETRYABLE: boolean | null = false;

  constructor(
    moduleId: string,
    featuresListed: string[],
    filePath?: string,
    line?: number,
    options?: ToolkitBindingErrorOptions,
  ) {
    const loc = filePath ? (line !== undefined ? `${filePath}:${line}: ` : `${filePath}: `) : '';
    super(
      'BINDING_STRICT_SCHEMA_INCOMPATIBLE',
      `${loc}binding '${moduleId}' uses auto_schema: strict but inferred schema ` +
        `contains incompatible features: ${featuresListed.join(', ')}. ` +
        'See protocol-spec §5.12.5',
      { moduleId, featuresListed, filePath, line },
      options?.cause as Error | undefined,
      options?.traceId,
      options?.retryable ?? false,
      options?.aiGuidance,
      options?.userFixable ?? true,
      options?.suggestion,
    );
    this.name = 'BindingStrictSchemaIncompatibleError';
  }
}

export class BindingFileInvalidError extends ModuleError {
  static override readonly DEFAULT_RETRYABLE: boolean | null = false;

  constructor(filePath: string, reason: string, options?: ToolkitBindingErrorOptions) {
    super(
      'BINDING_FILE_INVALID',
      `Invalid binding file '${filePath}': ${reason}`,
      { filePath, reason },
      options?.cause as Error | undefined,
      options?.traceId,
      options?.retryable ?? false,
      options?.aiGuidance,
      options?.userFixable ?? true,
      options?.suggestion,
    );
    this.name = 'BindingFileInvalidError';
  }
}

export class BindingInvalidTargetError extends ModuleError {
  static override readonly DEFAULT_RETRYABLE: boolean | null = false;

  constructor(target: string, reason?: string, options?: ToolkitBindingErrorOptions) {
    super(
      'BINDING_INVALID_TARGET',
      reason
        ? `Invalid binding target '${target}': ${reason}`
        : `Invalid binding target '${target}'`,
      { target, ...(reason ? { reason } : {}) },
      options?.cause as Error | undefined,
      options?.traceId,
      options?.retryable ?? false,
      options?.aiGuidance,
      options?.userFixable ?? true,
      options?.suggestion,
    );
    this.name = 'BindingInvalidTargetError';
  }
}

export class BindingModuleNotFoundError extends ModuleError {
  static override readonly DEFAULT_RETRYABLE: boolean | null = false;

  constructor(modulePath: string, options?: ToolkitBindingErrorOptions) {
    super(
      'BINDING_MODULE_NOT_FOUND',
      `Binding target module '${modulePath}' could not be imported`,
      { modulePath },
      options?.cause as Error | undefined,
      options?.traceId,
      options?.retryable ?? false,
      options?.aiGuidance,
      options?.userFixable ?? true,
      options?.suggestion,
    );
    this.name = 'BindingModuleNotFoundError';
  }
}

export class BindingCallableNotFoundError extends ModuleError {
  static override readonly DEFAULT_RETRYABLE: boolean | null = false;

  constructor(modulePath: string, callableName: string, options?: ToolkitBindingErrorOptions) {
    super(
      'BINDING_CALLABLE_NOT_FOUND',
      `Callable '${callableName}' not found in module '${modulePath}'`,
      { modulePath, callableName },
      options?.cause as Error | undefined,
      options?.traceId,
      options?.retryable ?? false,
      options?.aiGuidance,
      options?.userFixable ?? true,
      options?.suggestion,
    );
    this.name = 'BindingCallableNotFoundError';
  }
}

export class BindingNotCallableError extends ModuleError {
  static override readonly DEFAULT_RETRYABLE: boolean | null = false;

  constructor(target: string, options?: ToolkitBindingErrorOptions) {
    super(
      'BINDING_NOT_CALLABLE',
      `Binding target '${target}' is not callable`,
      { target },
      options?.cause as Error | undefined,
      options?.traceId,
      options?.retryable ?? false,
      options?.aiGuidance,
      options?.userFixable ?? true,
      options?.suggestion,
    );
    this.name = 'BindingNotCallableError';
  }
}

export class BindingSchemaModeConflictError extends ModuleError {
  static override readonly DEFAULT_RETRYABLE: boolean | null = false;

  constructor(moduleId: string, reason: string, options?: ToolkitBindingErrorOptions);
  constructor(moduleId: string, modes: readonly string[], filePath?: string, options?: ToolkitBindingErrorOptions);
  constructor(moduleId: string, reasonOrModes: string | readonly string[], source?: string | ToolkitBindingErrorOptions, fourth?: ToolkitBindingErrorOptions) {
    const legacy = typeof reasonOrModes === 'string';
    const filePath = typeof source === 'string' ? source : undefined;
    const options = legacy && typeof source === 'object' ? source : fourth;
    const message = legacy
      ? `Binding '${moduleId}' has conflicting schema configuration: ${reasonOrModes}`
      : `${filePath ? `${filePath}: ` : ''}binding '${moduleId}' specifies multiple schema modes (${reasonOrModes.join(', ')}). Choose one. See protocol-spec §5.12.2`;
    super(
      'BINDING_SCHEMA_MODE_CONFLICT',
      message,
      legacy ? { moduleId, reason: reasonOrModes } : { moduleId, modesListed: reasonOrModes, filePath },
      options?.cause as Error | undefined,
      options?.traceId,
      options?.retryable ?? false,
      options?.aiGuidance,
      options?.userFixable ?? true,
      options?.suggestion,
    );
    this.name = 'BindingSchemaModeConflictError';
  }
}

export class BindingSchemaInferenceFailedError extends ModuleError {
  static override readonly DEFAULT_RETRYABLE: boolean | null = false;

  constructor(target: string, moduleId: string, filePath: string) {
    super(
      'BINDING_SCHEMA_INFERENCE_FAILED',
      `${filePath}: binding '${moduleId}' auto schema inference failed for target '${target}'. ` +
        'no schema source detected. Provide one of: target input/output as TypeBox schemas, zod schemas, ' +
        'class-validator-decorated DTO, or use the typia adapter. ' +
        'Alternatively specify input_schema/output_schema explicitly. See protocol-spec §5.12.5',
      { target, moduleId, filePath },
    );
    this.name = 'BindingSchemaInferenceFailedError';
  }
}

export class BindingSchemaMissingError extends BindingSchemaInferenceFailedError {
  constructor(
    target: string,
    moduleId = '',
    filePath = '',
    _remediation?: string,
    _options?: ToolkitBindingErrorOptions,
  ) {
    super(target, moduleId, filePath);
    this.name = 'BindingSchemaMissingError';
  }
}
