/**
 * Error classes and exit code mapping for apcore-cli.
 *
 * Protocol spec: Error handling & exit codes
 */

// ---------------------------------------------------------------------------
// Error classes
// ---------------------------------------------------------------------------

/** Thrown when the user does not approve module execution within the timeout. */
export class ApprovalTimeoutError extends Error {
  readonly code = "APPROVAL_TIMEOUT";
  constructor(message = "Approval timed out") {
    super(message);
    this.name = "ApprovalTimeoutError";
  }
}

/** Thrown when API key authentication fails or is missing. */
export class AuthenticationError extends Error {
  constructor(message = "Authentication failed") {
    super(message);
    this.name = "AuthenticationError";
  }
}

/** Thrown when encrypted config cannot be decrypted. */
export class ConfigDecryptionError extends Error {
  constructor(message = "Config decryption failed") {
    super(message);
    this.name = "ConfigDecryptionError";
  }
}

/** Thrown when module execution fails. */
export class ModuleExecutionError extends Error {
  readonly code = "MODULE_EXECUTE_ERROR";
  constructor(message = "Module execution failed") {
    super(message);
    this.name = "ModuleExecutionError";
  }
}

export class StreamOutputError extends ModuleExecutionError {
  constructor() {
    super("Streaming output failed");
    this.name = "StreamOutputError";
  }
}

/** Thrown when approval is denied by the user. */
export class ApprovalDeniedError extends Error {
  readonly code = "APPROVAL_DENIED";
  constructor(message = "Approval denied") {
    super(message);
    this.name = "ApprovalDeniedError";
  }
}

/** Thrown when schema validation fails. */
export class SchemaValidationError extends Error {
  readonly code = "SCHEMA_VALIDATION_ERROR";
  constructor(message = "Schema validation failed") {
    super(message);
    this.name = "SchemaValidationError";
  }
}

/** Thrown when $ref resolution depth exceeds the configured maximum. */
export class MaxDepthExceededError extends Error {
  constructor(message = "Schema $ref resolution depth exceeded") {
    super(message);
    this.name = "MaxDepthExceededError";
  }
}

/** Thrown when a circular $ref is detected during schema resolution. */
export class CircularRefError extends Error {
  constructor(message = "Circular $ref detected in schema") {
    super(message);
    this.name = "CircularRefError";
  }
}

/** Thrown when a $ref target cannot be found in $defs/definitions. */
export class UnresolvableRefError extends Error {
  constructor(message = "Unresolvable $ref in schema") {
    super(message);
    this.name = "UnresolvableRefError";
  }
}

/** Thrown when a module is not found. */
export class ModuleNotFoundError extends Error {
  readonly code = "MODULE_NOT_FOUND";
  constructor(message = "Module not found") {
    super(message);
    this.name = "ModuleNotFoundError";
  }
}

/** Raised for invalid dispatch arguments before calling the executor. */
export class InvalidCliInputError extends Error {
  readonly code = "GENERAL_INVALID_INPUT";
}

// ---------------------------------------------------------------------------
// Exit code map
// ---------------------------------------------------------------------------

export const EXIT_CODES = {
  SUCCESS: 0,
  MODULE_EXECUTE_ERROR: 1,
  MODULE_TIMEOUT: 1,
  INVALID_CLI_INPUT: 2,
  MODULE_NOT_FOUND: 44,
  MODULE_LOAD_ERROR: 44,
  MODULE_DISABLED: 44,
  DEPENDENCY_NOT_FOUND: 44,
  DEPENDENCY_VERSION_MISMATCH: 44,
  SCHEMA_VALIDATION_ERROR: 45,
  APPROVAL_DENIED: 46,
  APPROVAL_TIMEOUT: 46,
  CONFIG_NOT_FOUND: 47,
  CONFIG_INVALID: 47,
  /**
   * A structurally invalid ACL document (FE-14 §6.1).
   *
   * Deliberately 47 (CONFIG_INVALID) and not 77 (ACL_DENIED): the rule set
   * could not be *read*, which is a configuration fault, not an access
   * decision. Scripts branching on 77 must not see a broken config file.
   */
  ACL_RULE_ERROR: 47,
  SCHEMA_CIRCULAR_REF: 48,
  POLICY_EVALUATION_ERROR: 75,
  ACL_DENIED: 77,
  // Config Bus errors (apcore >= 0.15.0)
  CONFIG_NAMESPACE_RESERVED: 78,
  CONFIG_NAMESPACE_DUPLICATE: 78,
  CONFIG_ENV_PREFIX_CONFLICT: 78,
  CONFIG_ENV_MAP_CONFLICT: 78,
  CONFIG_MOUNT_ERROR: 66,
  CONFIG_BIND_ERROR: 65,
  ERROR_FORMATTER_DUPLICATE: 70,
  KEYBOARD_INTERRUPT: 130,
} as const;

export type ExitCode = (typeof EXIT_CODES)[keyof typeof EXIT_CODES];

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/**
 * Map a caught error to the appropriate process exit code.
 * Also checks for apcore error codes on the error object.
 */
export function exitCodeForError(error: unknown): ExitCode {
  if (error instanceof ApprovalTimeoutError) {
    return EXIT_CODES.APPROVAL_TIMEOUT;
  }
  if (error instanceof ApprovalDeniedError) {
    return EXIT_CODES.APPROVAL_DENIED;
  }
  if (error instanceof AuthenticationError) {
    return EXIT_CODES.ACL_DENIED;
  }
  if (error instanceof ConfigDecryptionError) {
    return EXIT_CODES.CONFIG_INVALID;
  }
  if (error instanceof SchemaValidationError) {
    return EXIT_CODES.SCHEMA_VALIDATION_ERROR;
  }
  if (error instanceof MaxDepthExceededError || error instanceof CircularRefError) {
    return EXIT_CODES.SCHEMA_CIRCULAR_REF;
  }
  if (error instanceof UnresolvableRefError) {
    return EXIT_CODES.SCHEMA_VALIDATION_ERROR;
  }
  if (error instanceof ModuleNotFoundError) {
    return EXIT_CODES.MODULE_NOT_FOUND;
  }
  if (error instanceof ModuleExecutionError) {
    return EXIT_CODES.MODULE_EXECUTE_ERROR;
  }
  if (error instanceof InvalidCliInputError) {
    return EXIT_CODES.INVALID_CLI_INPUT;
  }

  // Check for apcore error codes on the error object
  if (error instanceof Error) {
    const code = (error as unknown as Record<string, unknown>).code as string | undefined;
    const codeMap: Record<string, ExitCode> = {
      MODULE_NOT_FOUND: EXIT_CODES.MODULE_NOT_FOUND,
      EXECUTION_CANCELLED: EXIT_CODES.KEYBOARD_INTERRUPT,
      MODULE_LOAD_ERROR: EXIT_CODES.MODULE_LOAD_ERROR,
      MODULE_DISABLED: EXIT_CODES.MODULE_DISABLED,
      DEPENDENCY_NOT_FOUND: EXIT_CODES.DEPENDENCY_NOT_FOUND,
      DEPENDENCY_VERSION_MISMATCH: EXIT_CODES.DEPENDENCY_VERSION_MISMATCH,
      SCHEMA_VALIDATION_ERROR: EXIT_CODES.SCHEMA_VALIDATION_ERROR,
      SCHEMA_CIRCULAR_REF: EXIT_CODES.SCHEMA_CIRCULAR_REF,
      APPROVAL_DENIED: EXIT_CODES.APPROVAL_DENIED,
      APPROVAL_TIMEOUT: EXIT_CODES.APPROVAL_TIMEOUT,
      APPROVAL_PENDING: EXIT_CODES.APPROVAL_DENIED,
      CONFIG_NOT_FOUND: EXIT_CODES.CONFIG_NOT_FOUND,
      CONFIG_INVALID: EXIT_CODES.CONFIG_INVALID,
      MODULE_EXECUTE_ERROR: EXIT_CODES.MODULE_EXECUTE_ERROR,
      MODULE_TIMEOUT: EXIT_CODES.MODULE_TIMEOUT,
      ACL_DENIED: EXIT_CODES.ACL_DENIED,
      POLICY_DENIED: EXIT_CODES.ACL_DENIED,
      POLICY_EVALUATION_ERROR: EXIT_CODES.POLICY_EVALUATION_ERROR,
      // FE-14 §6.1 — a malformed ACL file is a config fault (47), never a
      // denial (77). Cross-SDK map parity: Python / Rust carry the same row.
      ACL_RULE_ERROR: EXIT_CODES.ACL_RULE_ERROR,
      // Config Bus errors (apcore >= 0.15.0)
      CONFIG_NAMESPACE_RESERVED: EXIT_CODES.CONFIG_NAMESPACE_RESERVED,
      CONFIG_NAMESPACE_DUPLICATE: EXIT_CODES.CONFIG_NAMESPACE_DUPLICATE,
      CONFIG_ENV_PREFIX_CONFLICT: EXIT_CODES.CONFIG_ENV_PREFIX_CONFLICT,
      CONFIG_ENV_MAP_CONFLICT: EXIT_CODES.CONFIG_ENV_MAP_CONFLICT,
      CONFIG_MOUNT_ERROR: EXIT_CODES.CONFIG_MOUNT_ERROR,
      CONFIG_BIND_ERROR: EXIT_CODES.CONFIG_BIND_ERROR,
      ERROR_FORMATTER_DUPLICATE: EXIT_CODES.ERROR_FORMATTER_DUPLICATE,
    };
    if (code && Object.hasOwn(codeMap, code)) {
      return codeMap[code];
    }
  }

  return EXIT_CODES.MODULE_EXECUTE_ERROR;
}
