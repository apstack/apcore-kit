import { requireExactRuntime } from "../internal/exact-numbers.js";
import { containsExactKeyword } from "../internal/exact-schema.js";
import * as apcoreCore from "apcore-js/core";
import { writeError, writeOutput } from "./embedded-scope.js";
/**
 * Commander program assembly and module dispatch.
 *
 * Protocol spec: CLI bootstrapping & command registration
 * Implements: F1 (dry-run), F3 (enhanced errors), F4 (trace),
 * F5 (approval handler), F6 (stream), F8 (strategy), F9 (output formats),
 * F11 (extra commands)
 */

import * as path from "node:path";
import { Executor as CoreExecutor, Registry as CoreRegistry, type Authorizer, type AuditRecoveryPayload } from "apcore-js";
import { Argument, Command, Option } from "commander";
import { VERSION } from "../version.js";
import { EXIT_CODES, MaxDepthExceededError, CircularRefError, UnresolvableRefError, SchemaValidationError, ModuleExecutionError, InvalidCliInputError } from "./errors.js";
import { exitAfterPreflight, exitWith } from "./exit.js";
import { emitAuditDiagnostic, failureDocument, reportModuleError, resolveModuleError } from "./error-output.js";
import type { ErrorStream } from "./error-output.js";
import { resolveRefs } from "./ref-resolver.js";
import { decodeStructuredFlag, getPositionalOptions, schemaToCliOptions } from "./schema-parser.js";
import { parseMaxInputBytes, readInputText, resolveInputLimit } from "./input-limits.js";
import { checkApproval, GovernedCliApprovalHandler, withCliApproval } from "./approval.js";
import { getAnnotation } from "./annotations.js";
import { formatExecResult, formatPreflightResult, preflightExitCode as preflightExitCodeFor, resolveFormat } from "./output.js";
import { setLogLevel, warn as logWarn } from "./logger.js";
import { registerInitCommand } from "./init-cmd.js";
import { getCliDescriptions, getCliDisplay } from "./display-helpers.js";
import { configureManHelp, registerCompletionCommand } from "./shell.js";
import {
  registerDescribeCommand,
  registerExecCommand,
  registerListCommand,
  registerValidateCommand,
} from "./discovery.js";
import {
  registerConfigCommand,
  registerDisableCommand,
  registerEnableCommand,
  registerHealthCommand,
  registerReloadCommand,
  registerUsageCommand,
} from "./system-cmd.js";
import { registerPipelineCommand } from "./strategy.js";
import { registerAclCommand } from "./acl-cmd.js";
import { executeStream, executeStrictStream, validateStrictStreamOptions } from "./strict-stream.js";
import { beginCliInvocation, type CliInvocation } from "./invocation.js";
import {
  assertDelegatedAccess,
  buildCliContext,
  collectRole,
  IDENTITY_FLAGS,
  setAttachedAcl,
  setCliIdentity,
  warnStrategyBypassesAcl,
} from "./access.js";
import { ApcliGroup, setReservedGroupNames } from "./builtin-group.js";
import type { ACL } from "../config/acl.js";
import type { ApcliConfig } from "./builtin-group.js";
import { ExposureFilter } from "./exposure.js";
import { AuditLogger, setAuditLogger } from "./security/audit.js";
import { GroupedModuleGroup } from "./cli.js";
import type { Executor, LegacyCliTrace, ModuleDescriptor, Registry } from "./cli.js";
import { canonicalFormatHelp } from "./canonical-help.js";

/**
 * Whether --all-options was passed (controls help detail level).
 *
 * Module-private mutable flag. The setter `setVerboseHelp` is the sanctioned
 * public API; raw `let`-binding access from outside this module is an audit
 * violation (D9-W1) and unstable across bundlers.
 */
let verboseHelp = false;

/** Set the all-options help flag. When false, built-in options are hidden from help. */
export function setAllOptionsHelp(allOptions: boolean): void {
  verboseHelp = allOptions;
}

/** @deprecated Use {@link setAllOptionsHelp} instead. Kept for backward compatibility. */
export function setVerboseHelp(verbose: boolean): void {
  setAllOptionsHelp(verbose);
}

/**
 * Base URL for online documentation. Null means no docs link shown.
 *
 * Module-private. Use the setter `setDocsUrl` from outside this module.
 */
let docsUrl: string | null = null;

/**
 * Set the base URL for online documentation links shown in help and man pages.
 * Pass null to disable. Command-level help appends `/commands/{module path}`
 * automatically. A trailing slash on the base URL is removed so the link never
 * contains `//`.
 *
 * @example setDocsUrl("https://docs.apcore.dev/cli");
 */
export function setDocsUrl(url: string | null): void {
  docsUrl = url === null ? null : url.replace(/\/+$/, "");
}

/**
 * Resolve a positive-integer option: CLI flag > env var > default.
 * Invalid env values (non-integer, zero, negative) are ignored with a warning
 * so users aren't silently downgraded to the default.
 */
export function resolveIntOption(
  cliValue: number | undefined,
  envValue: string | undefined,
  defaultValue: number,
): number {
  if (cliValue !== undefined && Number.isFinite(cliValue) && cliValue > 0) {
    return cliValue;
  }
  if (envValue !== undefined && envValue !== "") {
    const parsed = parseInt(envValue, 10);
    if (Number.isFinite(parsed) && parsed > 0) {
      return parsed;
    }
    writeError(
      `Warning: invalid integer env value '${envValue}'; using default ${defaultValue}.\n`,
    );
  }
  return defaultValue;
}

/**
 * Resolve a string option: CLI flag > env var > undefined.
 * Empty strings are treated as absent.
 */
export function resolveStringOption(
  cliValue: unknown,
  envValue: string | undefined,
): string | undefined {
  if (typeof cliValue === "string" && cliValue !== "") {
    return cliValue;
  }
  if (envValue !== undefined && envValue !== "") {
    return envValue;
  }
  return undefined;
}

/** Pass CLI identity through the governed trace call. */
export function callCliWithTrace(
  executor: Executor,
  moduleId: string,
  input: Record<string, unknown>,
  strategy?: string,
  context = buildCliContext(),
) {
  if (executor instanceof CoreExecutor && executor.isGoverned) {
    if (strategy && strategy !== "standard" && strategy !== "governed") {
      throw new InvalidCliInputError("Governed execution does not support changing the pipeline strategy");
    }
    return executor.callWithTrace(moduleId, input, context);
  }
  const legacyTrace = executor.callWithTrace as LegacyCliTrace;
  return legacyTrace.call(executor, moduleId, input, strategy ? { strategy } : undefined);
}

/** Reject execution options that the sandbox runner cannot honor. */
export function validateSandboxOptions(
  sandbox: boolean,
  trace: boolean,
  stream: boolean,
  strategy?: string,
): void {
  if (sandbox && (trace || stream || strategy)) {
    throw new InvalidCliInputError("--sandbox cannot be combined with --trace, --stream, or --strategy.");
  }
}


// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

/** Configuration for a single Commander option derived from a JSON Schema property. */
export interface OptionConfig {
  /** The property name from the schema. */
  name: string;
  /** Commander flags string (e.g. "--my-flag <value>" or "--flag, --no-flag"). */
  flags: string;
  /** Help text for the option. */
  description: string;
  /** Default value. */
  defaultValue?: unknown;
  /** Whether the field is required (for display only). */
  required: boolean;
  /** Enum choices (string values). */
  choices?: string[];
  /** Whether this is a boolean flag pair (--flag/--no-flag). */
  isBooleanFlag?: boolean;
  /** Maps string enum value → original type name ("int", "float", "bool"). */
  enumOriginalTypes?: Record<string, string>;
  /** Maps string enum representation → exact original enum members for source-aware matching. */
  enumMembers?: Record<string, unknown[]>;
  /** Parser function for Commander (e.g. parseInt, parseFloat). */
  parseArg?: (value: string) => unknown;
  /** Decode an explicit structured option in the module command's error boundary. */
  parseStructuredArg?: (value: string) => unknown;
  /** Item type of a plain scalar array that accepts repeated arguments. */
  structuredArrayItemType?: string;
  /** Whether an object option supports a JSON file with the @file convention. */
  structuredFileInput?: boolean;
}

// ---------------------------------------------------------------------------
// Pre-execute input validation
// ---------------------------------------------------------------------------

/**
 * Validate input against a JSON Schema's required fields and basic types.
 * Returns the first error message, or null on success.
 *
 * Mirrors Python `jsonschema.validate` and Rust `validate_against_schema` so
 * missing required fields produce exit 45 instead of a TypeError inside execute.
 */
function validateInputSchema(
  schema: Record<string, unknown>,
  input: Record<string, unknown>,
): string | null {
  const required = schema.required as string[] | undefined;
  if (required && Array.isArray(required)) {
    for (const field of required) {
      if (!Object.hasOwn(input, field) || input[field] === undefined) {
        return `'${field}' is required`;
      }
    }
  }
  const properties = schema.properties as Record<string, Record<string, unknown>> | undefined;
  if (properties) {
    for (const [field, propSchema] of Object.entries(properties)) {
      const val = input[field];
      if (val === undefined) continue;
      if (typeof val !== "object" && propSchema["x-sensitive"] === true &&
          Array.isArray(propSchema.enum) && !propSchema.enum.includes(val)) {
        return `Invalid choice for '${field}'`;
      }
      const expectedType = propSchema.type;
      if (val === null) {
        // A required field may be present with a nullable value. Leave
        // schemas without an explicit type to Core's full validation.
        const acceptsNull = Array.isArray(expectedType) ? expectedType.includes("null") : expectedType === "null";
        if (expectedType !== undefined && !acceptsNull) return `'${field}' does not accept null`;
        continue;
      }
      if (typeof expectedType !== "string") continue;
      const actualType = typeof val;
      if (expectedType === "string" && actualType !== "string") {
        return `'${field}' must be a string, got ${actualType}`;
      }
      if ((expectedType === "integer" || expectedType === "number") && actualType !== "number") {
        return `'${field}' must be a number, got ${actualType}`;
      }
      if (expectedType === "boolean" && actualType !== "boolean") {
        return `'${field}' must be a boolean, got ${actualType}`;
      }
    }
  }
  return null;
}

// Validation details can include nested enum literals and whole object
// instances. Inspect the original schema so projection cannot hide markers.
function hasSensitiveAnnotation(schema: unknown, seen = new Set<object>()): boolean {
  if (!schema || typeof schema !== "object" || seen.has(schema)) return false;
  seen.add(schema);
  if ("x-sensitive" in schema && schema["x-sensitive"] === true) return true;
  return Object.values(schema).some(child => hasSensitiveAnnotation(child, seen));
}

// ---------------------------------------------------------------------------
// createCli
// ---------------------------------------------------------------------------

/**
 * APCore unified client facade (apcore-js >= 0.18.0).
 * Exposes registry and executor as top-level properties.
 */
export interface APCore {
  registry: Registry;
  executor: Executor;
}

export type { ErrorStream } from "./error-output.js";

/** Context handed to {@link ModuleResultOptions.onError} before the exit runs. */
export interface ModuleErrorContext {
  /** The error that failed the call (validation, approval, execution, ...). */
  error: unknown;
  /** Effective exit code, after {@link ModuleResultOptions.exitCodes} mapping. */
  exitCode: number;
  /** The apcore error code, when the failure carries one. */
  code: string | null;
  /** Canonical ID of the module that was invoked. */
  moduleId: string;
}

/** Controls how a successful, non-streaming module result is delivered. */
export interface ModuleResultOptions {
  /** Print the result to stdout. Defaults to true. */
  printResult?: boolean;
  /** Receives the raw result and canonical module ID before success is audited. */
  onResult?: (result: unknown, moduleId: string) => void | Promise<void>;
  /**
   * Called after a failure has been classified and before the process exits.
   * Embedded hosts use this to log, translate, or replace the exit entirely
   * (pair it with {@link exit}). Awaited.
   */
  onError?: (context: ModuleErrorContext) => void | Promise<void>;
  /**
   * Translate apcore error codes into host exit codes. Keys are the values of
   * `error.code` (`SCHEMA_VALIDATION_ERROR`, `MODULE_TIMEOUT`, ...). Unmapped
   * codes keep the CLI's own mapping.
   */
  exitCodes?: Record<string, number>;
  /**
   * Replace the exit action for this command. Defaults to the process-wide
   * handler installed with `setExitHandler()` (which defaults to
   * `process.exit`). Pass a function that throws or records the code to keep
   * the host process alive.
   */
  exit?: (code: number) => void;
  /**
   * Where the JSON / human-readable failure envelope is written. Defaults to
   * stderr. Agent-facing hosts that require "stdout contains exactly one
   * document on failure" set this to `"stdout"`.
   */
  errorStream?: ErrorStream;
  /**
   * Extra input merged after stdin / CLI keyword input and before schema
   * validation. Use it to inject host-level flags (e.g. a program-level
   * `--json`) that are part of the module's input contract. A function
   * receives the command so it can read `command.optsWithGlobals()`.
   */
  extraInput?:
    | Record<string, unknown>
    | ((command: Command) => Record<string, unknown> | Promise<Record<string, unknown>>);
}

export interface ModuleDispatchOptions extends ModuleResultOptions {
  /** Read standalone defaults and allow CLI-owned subprocess dispatch. */
  hostConfig?: boolean;
  flagNames?: Readonly<Record<string, string>>;
  captureResult?: (result: unknown, moduleId: string, fields: string | undefined, audit: AuditRecoveryPayload | null) => void;
  captureFailure?: (failure: ModuleErrorContext, document: Record<string, unknown>) => void;
  defaults?: (moduleId: string) => Record<string, unknown>;
}

/** Options for createCli. Result options apply to the built-in exec command. */
export interface CreateCliOptions extends ModuleResultOptions {
  extensionsDir?: string;
  progName?: string;
  /**
   * Show all options in help output (controls `--all-options` behaviour;
   * parameter was named `verbose` prior to v0.9.0).
   */
  allOptions?: boolean;
  /** @deprecated Use {@link allOptions} instead. Kept for backward compatibility with pre-v0.9.0 callers. */
  verbose?: boolean;
  /**
   * APCore unified client instance (apcore-js >= 0.18.0).
   * Mutually exclusive with registry/executor — providing app alongside
   * either of those will throw.
   */
  app?: APCore;
  /** Pre-populated Registry instance. Skips filesystem discovery when provided. */
  registry?: Registry;
  /** Pre-built Executor instance. Used alongside registry. */
  executor?: Executor;
  /** Extra commands to register after built-in commands (FE-11 F11). */
  extraCommands?: Command[];
  /** Exposure filter config or instance (FE-12). */
  expose?: Record<string, unknown> | import("./exposure.js").ExposureFilter;
  /** Path to convention-based commands directory (apcore-toolkit ConventionScanner). */
  commandsDir?: string;
  /** Path to binding.yaml for display overlay (apcore-toolkit DisplayResolver). */
  bindingPath?: string;
  /**
   * Optional allowlist of module-path prefixes forwarded to
   * apcore-toolkit's `RegistryWriter.write` when registering convention-scanned
   * or binding-loaded modules. When set, the writer rejects any `target:`
   * path outside the listed prefixes — mitigates arbitrary-code-execution via
   * forged binding YAML (e.g. `target: "os:system"`).
   *
   * Mirrors the Python SDK's `allowed_prefixes` kwarg
   * (apcore-cli-python/src/apcore_cli/factory.py).
   */
  allowedPrefixes?: string[];
  /**
   * Built-in apcli group configuration (FE-13).
   *
   * Accepts:
   *  - `true` / `false` (shorthand for `{mode: "all"}` / `{mode: "none"}`)
   *  - A config object (see {@link ApcliConfig})
   *  - A pre-built {@link ApcliGroup} instance (Tier 1 override)
   *
   * When absent, Tier 3 (apcore.yaml `apcli:` block) is consulted, falling
   * back to auto-detect: standalone → visible, embedded → hidden.
   */
  apcli?: ApcliConfig | ApcliGroup;
  /**
   * Override the name of the built-in command group (default `"apcli"`).
   * Downstream branded CLIs that want their built-ins under a custom
   * namespace (e.g. `mycorp-cli admin health`) pass a different value
   * here. Must match `/^[a-z][a-z0-9_-]*$/` — non-empty, lowercase,
   * alphanumeric + `_` / `-`. Invalid values cause exit code 2.
   *
   * Note: env var `APCORE_CLI_APCLI` and config keys `apcli.*` remain
   * stable regardless of this rename — they are apcore-cli-internal
   * toggles, not user-facing. Mirrors Python
   * `create_cli(builtin_group_name=)`. Cross-SDK parity: 2026-05-08.
   */
  builtinGroupName?: string;
  /**
   * Host application version printed by `-V, --version`.
   *
   * When omitted, the `--version` flag is NOT registered — embedded CLIs
   * that do not opt in will not surface the SDK's own version. The
   * standalone `apcore-cli` binary entry point passes its package version
   * explicitly (see `main()`).
   */
  version?: string;
  /**
   * Top-level CLI description shown at the head of `--help`. Defaults to
   * `${progName} CLI` when omitted, so embedded CLIs do not leak the
   * "apcore" framework name into their own help output.
   */
  description?: string;
  /**
   * ACL governance (FE-14 §4.1 tier 1).
   *
   * Accepts either a **path** (file or directory, resolved exactly as
   * `acl.root` is) or a pre-built apcore `ACL` instance.
   *
   * Passing this is an INSTRUCTION and is always honoured. Without it, an
   * embedded host that supplied its own `executor` keeps its own governance:
   * the CLI does not attach a discovered ACL behind the host's back
   * (FE-14 §4.2).
   *
   * There is deliberately no `acl: false` kill switch — to disable
   * enforcement, point the root at a path that does not exist (FE-14 §5).
   */
  acl?: string | object;
}

export interface CliHost {
  registerConfigNamespace(): void;
  readApcliConfig(): unknown;
  loadAcl(acl: string | object | undefined, registryInjected: boolean, executorInjected: boolean): [ACL | null, string | null];
  authorize(acl: ACL): Authorizer;
  registerOpenapiCommand(apcliGroup: Command): void;
  registerLoginCommand(apcliGroup: Command): void;
  applyToolkitIntegration(commandsDir?: string, bindingPath?: string, options?: { allowedPrefixes?: string[] }): Promise<void>;
}

export function buildCliProgram(
  extensionsDirOrOpts: string | CreateCliOptions | undefined,
  progName?: string,
  allOptions = false,
  host?: CliHost,
  standalone = false,
  projection?: {
    builtins: boolean;
    singleRequest: boolean;
    register: (root: Command, exposure: ExposureFilter, dispatch: ModuleDispatchOptions) => void;
  },
): Command {
  // Normalise overloaded first argument.
  let registry: Registry | undefined;
  let executor: Executor | undefined;
  let extraCommands: Command[] | undefined;
  let app: APCore | undefined;
  let expose: Record<string, unknown> | import("./exposure.js").ExposureFilter | undefined;
  let apcliOption: ApcliConfig | ApcliGroup | undefined;
  let appVersion: string | undefined;
  let appDescription: string | undefined;
  let allowedPrefixes: string[] | undefined;
  let builtinGroupName: string | undefined;
  let aclOption: string | object | undefined;
  let resultOptions: ModuleDispatchOptions | undefined;
  if (typeof extensionsDirOrOpts === "object" && extensionsDirOrOpts !== null) {
    progName = extensionsDirOrOpts.progName ?? progName;
    // D1-W5: prefer the canonical `allOptions`; fall back to legacy `verbose`
    // for one MINOR cycle (slated for removal in v0.10). Matches the
    // setAllOptionsHelp/setVerboseHelp deprecation pair.
    allOptions = extensionsDirOrOpts.allOptions ?? extensionsDirOrOpts.verbose ?? allOptions;
    app = extensionsDirOrOpts.app;
    registry = extensionsDirOrOpts.registry;
    executor = extensionsDirOrOpts.executor;
    extraCommands = extensionsDirOrOpts.extraCommands;
    expose = extensionsDirOrOpts.expose;
    apcliOption = extensionsDirOrOpts.apcli;
    appVersion = extensionsDirOrOpts.version;
    appDescription = extensionsDirOrOpts.description;
    builtinGroupName = extensionsDirOrOpts.builtinGroupName;
    allowedPrefixes = extensionsDirOrOpts.allowedPrefixes;
    aclOption = extensionsDirOrOpts.acl;
    const {
      printResult,
      onResult,
      onError,
      exitCodes,
      exit,
      errorStream,
      extraInput,
    } = extensionsDirOrOpts;
    resultOptions = { printResult, onResult, onError, exitCodes, exit, errorStream, extraInput, hostConfig: host !== undefined };
  }

  if (!projection) verboseHelp = allOptions;
  // Register Config Bus namespace (apcore >= 0.15.0)
  host?.registerConfigNamespace();

  // Initialize audit logger (parity with apcore-cli-python __main__.py).
  // Silently disabled if initialization fails (e.g., unwritable audit path).
  let auditLogger: AuditLogger | undefined;
  if (host) {
    try {
      auditLogger = new AuditLogger();
      setAuditLogger(auditLogger);
    } catch {
      // audit logging unavailable — non-fatal
    }
  }

  // Resolve program name
  const resolvedProgName = progName ?? path.basename(process.argv[1] ?? "apcore-cli") ?? "apcore-cli";

  // Resolve log level
  if (host) {
    const cliLogLevel = process.env.APCORE_CLI_LOGGING_LEVEL ?? process.env.APCORE_LOGGING_LEVEL ?? "WARNING";
    setLogLevel(cliLogLevel);
  }

  // Validate parameter combination: app is mutually exclusive with registry/executor.
  if (app && (registry || executor)) {
    writeError("Error: app is mutually exclusive with registry/executor\n");
    exitWith(EXIT_CODES.INVALID_CLI_INPUT);
  }

  // Extract registry/executor from APCore unified client when provided.
  if (app) {
    registry = app.registry;
    executor = app.executor;
  }

  // Validate parameter combination: executor without registry is invalid.
  if (executor && !registry) {
    writeError("Error: executor requires registry — pass both or neither\n");
    exitWith(EXIT_CODES.INVALID_CLI_INPUT);
  }

  const registryInjected = registry !== undefined && !standalone;
  // FE-14 §4.2: an embedded host that constructed its own Executor owns its
  // own governance. Silently attaching a CLI-discovered ACL over the host's
  // configuration would change enforcement behind its back.
  const executorInjected = executor !== undefined;

  const program = new Command(resolvedProgName)
    .exitOverride()
    .helpOption("-h, --help", "Print help")
    .addHelpCommand("help [command]", "Print this message or the help of the given subcommand(s)")
    .description(appDescription ?? `${resolvedProgName} CLI`)
    .option("--log-level <level>", "Logging level (DEBUG|INFO|WARNING|ERROR)", "WARNING")
    .option("--all-options", "Show all options in help output (including built-in options)");
  if (appVersion) {
    program.version(appVersion, "-V, --version", "Print version");
  }
  program.configureHelp({ formatHelp: canonicalFormatHelp });

  // Discovery flags are standalone-only (FE-13 T-APCLI-27/28). `--acl` joins
  // them for the same reason: an embedded host configures governance through
  // its own Executor, not through this CLI's argv (FE-14 §4.1 tier 1).
  if (!registryInjected) {
    program.option("--extensions-dir <path>", "Path to extensions directory");
    program.option("--commands-dir <path>", "Path to convention-based commands directory");
    program.option("--binding <path>", "Path to binding.yaml for display overlay");
    program.option("--acl <path>", "Path to the ACL file or directory (default: ./acl)");
  }

  // FE-14 §4.3 identity flags. They build the `Identity` that the `roles` and
  // `identity_types` conditions read; `Context.callerId` is NEVER settable
  // from argv, so a real invocation is always the effective caller
  // `@external` (§7.2).
  //
  // These are UNAUTHENTICATED assertions, and the help text says so because
  // §7.1 requires each flag to carry the warning: a rule set that grants on
  // `roles: [admin]` is trivially satisfied by anyone who can run the binary.
  program.option(IDENTITY_FLAGS.id.flags, IDENTITY_FLAGS.id.description);
  program.option(IDENTITY_FLAGS.type.flags, IDENTITY_FLAGS.type.description);
  program.option(
    IDENTITY_FLAGS.role.flags,
    IDENTITY_FLAGS.role.description,
    collectRole,
    [] as string[],
  );

  // Build ApcliGroup via 3-source dispatch (FE-13 §4.8):
  //   1) Pre-built ApcliGroup instance (pass-through)
  //   2) CliConfig boolean/object (Tier 1, fromCliConfig)
  //   3) Tier 3 yaml via ConfigResolver.resolveObject (fromYaml)
  let apcliCfg: ApcliGroup;
  try {
    if (apcliOption instanceof ApcliGroup) {
      // Pre-built ApcliGroup wins; surface a conflict if the caller also
      // passed builtinGroupName with a different value.
      if (
        builtinGroupName !== undefined
        && builtinGroupName !== "apcli"
        && apcliOption.name !== builtinGroupName
      ) {
        throw new Error(
          `builtinGroupName=${JSON.stringify(builtinGroupName)} conflicts with `
            + `the name on the supplied ApcliGroup (${JSON.stringify(apcliOption.name)}). Pass only one.`,
        );
      }
      apcliCfg = apcliOption;
    } else if (apcliOption !== undefined) {
      apcliCfg = ApcliGroup.fromCliConfig(apcliOption, {
        registryInjected,
        name: builtinGroupName,
      });
    } else if (!host) {
      apcliCfg = ApcliGroup.fromCliConfig({ disableEnv: true }, { registryInjected, name: builtinGroupName });
    } else {
      let yamlVal: unknown = null;
      try {
        yamlVal = host.readApcliConfig();
      } catch {
        yamlVal = null;
      }
      apcliCfg = ApcliGroup.fromYaml(yamlVal, {
        registryInjected,
        name: builtinGroupName,
      });
    }
  } catch (e) {
    // ApcliGroup name validation failure or conflict — exit 2.
    writeError(`Error: ${e instanceof Error ? e.message : String(e)}\n`);
    exitWith(EXIT_CODES.INVALID_CLI_INPUT);
  }

  // Sync the module-level reserved-group cache so cli.ts's `assertNotReserved`
  // and `listCommands` filter against the live (possibly renamed) name. Reset
  // to the default afterwards is the createCli caller's responsibility — in
  // practice processes invoke createCli once at startup, so this is fine.
  if (!projection) setReservedGroupNames(new Set([apcliCfg.name]));

  // Construct the apcli sub-group. Hidden when visibility resolves to "none".
  // Group name resolves from `apcliCfg.name` so downstream branded CLIs
  // that overrode `builtinGroupName` see their custom namespace.
  const apcliGroup = projection?.builtins === false ? undefined : program
    .command(apcliCfg.name, { hidden: !apcliCfg.isGroupVisible() })
    .description("Built-in commands");

  // Build exposure filter (FE-12) BEFORE the apcli dispatcher table so
  // registerListCommand can consult the filter for --exposure. fromConfig
  // throws on malformed shape (e.g. { mode: "bogus" }) — catch and exit with
  // INVALID_CLI_INPUT so the caller sees a friendly message and the documented
  // exit code, matching ApcliGroup._build's contract (review fix #1).
  let exposureFilter: ExposureFilter;
  try {
    if (expose instanceof ExposureFilter) {
      exposureFilter = expose;
    } else if (typeof expose === "object" && expose !== null) {
      exposureFilter = ExposureFilter.fromConfig({ expose });
    } else {
      exposureFilter = new ExposureFilter();
    }
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err);
    writeError(`Error: invalid 'expose' option — ${msg}\n`);
    exitWith(EXIT_CODES.INVALID_CLI_INPUT);
  }

  // -------------------------------------------------------------------------
  // FE-14 — resolve, load and attach the ACL (§4.1, §4.2)
  // -------------------------------------------------------------------------
  //
  // An absent ACL preserves unrestricted offline invocations for the
  // registry-only CLI. Injected executors retain their own governance.
  const [cliAcl, aclSource] = host?.loadAcl(aclOption, registryInjected, executorInjected) ?? [null, null];

  if (!executorInjected && registry instanceof CoreRegistry) {
    executor = new CoreExecutor({
      registry,
      authorizer: host && cliAcl ? host.authorize(cliAcl) : null,
      approvalHandler: new GovernedCliApprovalHandler(),
      auditSink: auditLogger?.governedSink() ?? null,
      auditDisabled: auditLogger == null,
      localZeroConfig: !(host && cliAcl),
    });
  }
  if (executorInjected && executor?.isGoverned && cliAcl) {
    writeError("Error: configure ACL on the supplied governed executor before creating the CLI\n");
    exitWith(EXIT_CODES.ACL_RULE_ERROR);
  }
  if (cliAcl && executor && !executor.isGoverned) {
    writeError("Error: configure ACL on the supplied executor before creating the CLI\n");
    exitWith(EXIT_CODES.ACL_RULE_ERROR);
  }
  if (cliAcl && executor?.isGoverned) {
    // Also held CLI-side: §4.10's delegated execution paths (`--sandbox`)
    // build their own executor and must be gated from the parent, which is
    // the only process that reliably holds the rule set.
    setAttachedAcl(cliAcl);
  } else if (host) {
    setAttachedAcl(null);
  }

  if (registry) {
    (program as unknown as Record<string, unknown>)._registry = registry;
    if (executor) (program as unknown as Record<string, unknown>)._executor = executor;
  }

  if (apcliGroup) _registerApcliSubcommands(
    apcliGroup,
    apcliCfg,
    registry,
    executor,
    exposureFilter,
    cliAcl,
    aclSource,
    resultOptions,
    host,
  );

  if (projection && resultOptions) projection.register(program, exposureFilter, resultOptions);
  else if ((standalone || !host) && registry && executor) {
    const modules = new GroupedModuleGroup(registry, executor, undefined, exposureFilter, host ? undefined : 1, resultOptions);
    for (const name of modules.listCommands()) {
      const command = modules.getCommand(name);
      if (command) program.addCommand(command);
    }
  }

  // Footer hints for discoverability
  program.addHelpText("after", [
    "",
    "Use --help --all-options to show all options (including built-in options).",
    ...(projection?.singleRequest ? [] : ["Use --help --man to display a formatted man page."]),
  ].join("\n"));

  // Register --help --man support (stays at root — spec §4.1).
  // The man page reflects the host app's version when supplied; otherwise
  // falls back to the SDK version so the manpage still has a stamp.
  if (!projection?.singleRequest) configureManHelp(program, resolvedProgName, appVersion ?? VERSION);

  // Register extra commands (F11) — validate no name collisions with live
  // Commander tree (root + apcli group subcommands). FE-13 moved the old
  // per-command constant into a live-tree walk; collision detection now
  // reads the actual program shape. Reserved-name (`apcli`) and
  // live-collision cases are hard exit 2 (FE-13 §4.10 / §7 FR-13-09).
  if (extraCommands && extraCommands.length > 0) {
    // Reserved-name set follows the resolved built-in-group name, not the
    // static default. When a downstream branded CLI renames the group via
    // `builtinGroupName`, an extraCommands entry that shadows the renamed
    // group is the same kind of collision and is rejected here.
    const _reservedForExtra: ReadonlySet<string> = new Set(apcliGroup ? [apcliCfg.name] : []);
    for (const cmd of extraCommands) {
      const cmdName = cmd.name();
      if (_reservedForExtra.has(cmdName)) {
        writeError(
          `Error: extraCommands name '${cmdName}' is reserved\n`,
        );
        exitWith(EXIT_CODES.INVALID_CLI_INPUT);
      }
      const existing = program.commands.find((c) => c.name() === cmdName);
      if (existing) {
        writeError(
          `Error: extraCommands name '${cmdName}' collides with an existing command\n`,
        );
        exitWith(EXIT_CODES.INVALID_CLI_INPUT);
      }
      program.addCommand(cmd);
    }
  }

  // Hook to apply optional toolkit integration before command execution.
  // Commander actions are async, so we can set up toolkit state lazily.
  program.hook("preAction", async (thisCommand) => {
    const opts = thisCommand.opts();
    // FE-14 §4.3 — record the asserted identity before any action runs, so
    // `apcli exec` / `apcli validate` / module dispatch can hand apcore a
    // Context carrying it. When none of the three flags is given, nothing is
    // recorded and no Identity is constructed at all.
    const roles = Array.isArray(opts.role) ? (opts.role as string[]) : [];
    setCliIdentity({
      id: opts.identityId as string | undefined,
      type: opts.identityType as string | undefined,
      roles: roles.length > 0 ? roles : undefined,
    });
    const commandsDir = opts.commandsDir as string | undefined;
    const bindingPath = opts.binding as string | undefined;
    await host?.applyToolkitIntegration(commandsDir, bindingPath, { allowedPrefixes });
  });

  return program;
}

// ---------------------------------------------------------------------------
// FE-13 apcli subcommand dispatcher (§4.9)
// ---------------------------------------------------------------------------

/**
 * Subcommand names that are registered regardless of the resolved visibility
 * mode's include/exclude filter. `exec` is the documented always-registered
 * escape hatch (spec §4.9) so that downstream callers can always invoke modules
 * by ID even when the apcli group is configured with a minimal surface.
 */
const _ALWAYS_REGISTERED: ReadonlySet<string> = new Set<string>(["exec"]);

interface _RegistrarEntry {
  name: string;
  requiresExecutor: boolean;
  register: (
    apcliGroup: Command,
    registry: Registry | undefined,
    executor: Executor | undefined,
  ) => void;
}

/**
 * Central dispatcher for the canonical apcli subcommands. Called once per
 * createCli invocation after the apcli Commander group is built. Honors
 * {@link ApcliGroup.resolveVisibility} for include/exclude modes, and skips
 * entries whose `requiresExecutor: true` flag is not satisfied.
 */
function _registerApcliSubcommands(
  apcliGroup: Command,
  apcliCfg: ApcliGroup,
  registry: Registry | undefined,
  executor: Executor | undefined,
  exposureFilter: ExposureFilter,
  acl: ACL | null = null,
  aclSource: string | null = null,
  resultOptions?: ModuleDispatchOptions,
  host?: CliHost,
): void {
  // Standalone-mode fallback registry. Previously returned an empty list +
  // null; that silently masked the "no registry wired" contract gap — users
  // saw empty `apcli list` output with no clue the CLI was unwired. The
  // erroring fallback below surfaces the gap with a clear message + exit code
  // whenever list/describe actions actually reach into registry methods.
  const emitUnwiredError = (): never => {
    writeError(
      "Error: no module registry wired. In standalone mode, pass " +
        "--extensions-dir <path> to enable module discovery.\n",
    );
    exitWith(EXIT_CODES.CONFIG_INVALID);
  };
  const effectiveRegistry: Registry = registry ?? {
    list: () => emitUnwiredError(),
    getDefinition: () => emitUnwiredError(),
  };

  const TABLE: _RegistrarEntry[] = [
    { name: "list",              requiresExecutor: false, register: (g) => registerListCommand(g, effectiveRegistry, exposureFilter) },
    { name: "describe",          requiresExecutor: false, register: (g) => registerDescribeCommand(g, effectiveRegistry) },
    { name: "exec",              requiresExecutor: true,  register: (g, _r, ex) => registerExecCommand(g, effectiveRegistry, ex!, resultOptions) },
    { name: "validate",          requiresExecutor: true,  register: (g, _r, ex) => registerValidateCommand(g, effectiveRegistry, ex!, host !== undefined) },
    { name: "init",              requiresExecutor: false, register: (g) => registerInitCommand(g) },
    { name: "health",            requiresExecutor: true,  register: (g, _r, ex) => registerHealthCommand(g, ex!) },
    { name: "usage",             requiresExecutor: true,  register: (g, _r, ex) => registerUsageCommand(g, ex!) },
    { name: "enable",            requiresExecutor: true,  register: (g, _r, ex) => registerEnableCommand(g, ex!) },
    { name: "disable",           requiresExecutor: true,  register: (g, _r, ex) => registerDisableCommand(g, ex!) },
    { name: "reload",            requiresExecutor: true,  register: (g, _r, ex) => registerReloadCommand(g, ex!) },
    { name: "config",            requiresExecutor: true,  register: (g, _r, ex) => registerConfigCommand(g, ex!) },
    { name: "completion",        requiresExecutor: false, register: (g) => registerCompletionCommand(g) },
    { name: "describe-pipeline", requiresExecutor: true,  register: (g, _r, ex) => registerPipelineCommand(g, ex!) },
    // FE-14 — `acl status` reads Executor.governanceState(), so the group
    // needs the executor even though list/check/validate do not.
    { name: "acl",               requiresExecutor: true,  register: (g, _r, ex) => registerAclCommand(g, ex!, acl, aclSource) },
  ];
  if (host) {
    TABLE.push(
      { name: "openapi", requiresExecutor: false, register: (g) => host.registerOpenapiCommand(g) },
      { name: "login", requiresExecutor: false, register: (g) => host.registerLoginCommand(g) },
    );
  }

  // The host CLI registers all six system commands together. Embedded health
  // only needs the supplied executor and the host's output writers.
  // the registry-lookup probe is used instead of `executor.validate` because
  // `validate` is async in TS and cannot be awaited during synchronous registration.
  const _SYSTEM_COMMANDS = new Set(["health", "usage", "enable", "disable", "reload", "config"]);
  const systemModulesAvailable = ((): boolean => {
    if (!executor) return false;
    const reg = executor.registry ?? registry;
    if (!reg) return false;
    try {
      return reg.getDefinition("system.health.summary") != null;
    } catch {
      return false;
    }
  })();

  const mode = apcliCfg.resolveVisibility();
  for (const entry of TABLE) {
    // Determine whether this entry would be registered BEFORE short-circuiting
    // on missing executor — otherwise _ALWAYS_REGISTERED never gets consulted
    // for executor-required entries (e.g. "exec"), which violates spec §4.9.
    let shouldRegister: boolean;
    if (mode === "all" || mode === "none") {
      // mode:"none" still registers all subcommands — the group itself is
      // hidden, but subcommands remain individually reachable (spec §4.6).
      shouldRegister = true;
    } else {
      shouldRegister =
        _ALWAYS_REGISTERED.has(entry.name) || apcliCfg.isSubcommandIncluded(entry.name);
    }
    if (!shouldRegister) continue;

    if (_SYSTEM_COMMANDS.has(entry.name) && !systemModulesAvailable) continue;
    if (!host && _SYSTEM_COMMANDS.has(entry.name) && entry.name !== "health") continue;
    if (!host && entry.name === "init") continue;

    // Executor-required entry but no executor wired. Silent skip for ordinary
    // entries — loud WARN for _ALWAYS_REGISTERED entries since the spec §4.9
    // contract says they are always registered, and silently dropping them
    // would mask a legitimate wiring gap for the caller.
    if (entry.requiresExecutor && !executor) {
      if (_ALWAYS_REGISTERED.has(entry.name)) {
        logWarn(
          `apcli.${entry.name} is in _ALWAYS_REGISTERED but no executor is wired — ` +
            `subcommand unavailable. Pass executor to createCli() or avoid ${entry.name} invocations.`,
        );
      }
      continue;
    }

    entry.register(apcliGroup, registry, executor);
  }

  const builtins = [...apcliGroup.commands];
  for (const command of builtins) {
    const help = command.configureHelp();
    if (!help.formatHelp) command.configureHelp({ ...help, formatHelp: canonicalFormatHelp });
    builtins.push(...command.commands);
  }
}

// ---------------------------------------------------------------------------
// applyToolkitIntegration
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// buildModuleCommand
// ---------------------------------------------------------------------------

/** Resolve the CLI projection once so host mapping and argument parsing see the same properties. */
export function resolveCommandSchema({ inputSchema, moduleId }: ModuleDescriptor): Record<string, unknown> {
  if (!inputSchema) return {};
  try {
    return resolveRefs(inputSchema, 32, moduleId);
  } catch (err) {
    if (err instanceof MaxDepthExceededError || err instanceof CircularRefError) {
      writeError(`Error: ${err.message}\n`);
      exitWith(EXIT_CODES.SCHEMA_CIRCULAR_REF);
    }
    if (err instanceof UnresolvableRefError) {
      writeError(`Error: ${err.message}\n`);
      exitWith(EXIT_CODES.SCHEMA_VALIDATION_ERROR);
    }
    throw err;
  }
}

/**
 * Build a Commander Command for a single apcore module.
 *
 * Includes --dry-run, --trace, --stream, --strict-stream, --strategy,
 * --approval-timeout, --approval-token, --fields, and enhanced --format choices.
 */
export function buildModuleCommand(
  moduleDef: ModuleDescriptor,
  executor: Executor,
  helpTextMaxLength = 1000,
  cmdName?: string,
  verbose = verboseHelp,
  resultOptions: ModuleDispatchOptions = {},
): Command {
  return buildProjectedCommand(moduleDef, resolveCommandSchema(moduleDef), executor,
    helpTextMaxLength, cmdName, verbose, resultOptions);
}

export function buildProjectedCommand(
  moduleDef: ModuleDescriptor,
  resolvedSchema: Record<string, unknown>,
  executor: Executor,
  helpTextMaxLength: number,
  cmdName: string | undefined,
  verbose: boolean,
  resultOptions: ModuleDispatchOptions,
): Command {
  const { printResult = true, onResult, hostConfig = true } = resultOptions;
  const exit = resultOptions.exit ?? exitWith;
  const moduleId = moduleDef.moduleId;
  requireExactRuntime(moduleDef, executor);
  const schemaOptions = schemaToCliOptions(resolvedSchema, helpTextMaxLength, resultOptions.flagNames);

  // Resolve display overlay fields
  const cliDisplay = getCliDisplay(moduleDef);
  const alias = typeof cliDisplay.alias === "string" ? cliDisplay.alias : undefined;
  const effectiveCmdName = cmdName ?? alias ?? moduleId;
  const { description, summary } = getCliDescriptions(moduleDef);

  const cmd = new Command(effectiveCmdName)
    .exitOverride()
    .description(description)
    .summary(summary)
    .configureHelp({ formatHelp: canonicalFormatHelp });

  // Built-in options (hidden unless --all-options)
  const inputOpt = new Option("--input <source>", "Read JSON input from a file path, or use '-' to read from stdin pipe");
  const yesOpt = new Option("-y, --yes", "Skip interactive approval prompts (for scripts and CI)").default(false);
  const largeInputOpt = new Option("--large-input", "Disable the byte limit for stdin and JSON files.").default(false);
  const maxInputBytesOpt = new Option("--max-input-bytes <bytes>", "Maximum bytes per stdin or JSON file input (default 10 MiB).")
    .argParser(parseMaxInputBytes);
  // Commander normally maps this to maxInputBytes, which can also be a
  // module's schema option. Schema attribute names cannot contain hyphens.
  const maxInputBytesKey = "--max-input-bytes";
  maxInputBytesOpt.attributeName = () => maxInputBytesKey;
  const formats = resultOptions.captureFailure ? ["json"] : ["json", "table", "csv", "yaml", "jsonl"];
  const formatOpt = new Option("--format <format>", `Output format: ${formats.join(", ")}.`).choices(formats);
  const fieldsOpt = new Option("--fields <fields>", "Comma-separated dot-paths to select from the result (e.g., 'status,data.count').");
  // --sandbox is always hidden (not yet implemented)
  const sandboxOpt = new Option("--sandbox", "Run module in an isolated subprocess with restricted filesystem and env access").default(false).hideHelp();
  // F1: --dry-run
  const dryRunOpt = new Option("--dry-run", "Run preflight checks without executing the module. Shows validation results.").default(false);
  // F4: --trace
  const traceOpt = new Option("--trace", "Show execution pipeline trace with per-step timing after the result.").default(false);
  // F6: --stream
  const streamOpt = new Option("--stream", "Stream module output as JSONL (one JSON object per line, flushed immediately).").default(false);
  const strictStreamOpt = new Option("--strict-stream", "Stream JSONL and require a successful completion receipt.").default(false);
  const strictStreamKey = "--strict-stream";
  strictStreamOpt.attributeName = () => strictStreamKey;
  // F8: --strategy
  const strategyOpt = new Option("--strategy <name>", "Execution pipeline strategy: standard (default), internal, testing, performance.")
    .choices(["standard", "internal", "testing", "performance", "minimal"]);
  // F5: --approval-timeout, --approval-token
  const approvalTimeoutOpt = new Option("--approval-timeout <seconds>", "Override approval prompt timeout in seconds (default: 60).").argParser(parseInt);
  const approvalTokenOpt = new Option("--approval-token <token>", "Resume a pending approval with the given token (for async approval flows).");

  if (!verbose) {
    inputOpt.hideHelp();
    yesOpt.hideHelp();
    largeInputOpt.hideHelp();
    maxInputBytesOpt.hideHelp();
    formatOpt.hideHelp();
    fieldsOpt.hideHelp();
    dryRunOpt.hideHelp();
    traceOpt.hideHelp();
    streamOpt.hideHelp();
    strictStreamOpt.hideHelp();
    strategyOpt.hideHelp();
    approvalTimeoutOpt.hideHelp();
    approvalTokenOpt.hideHelp();
  }

  cmd.addOption(inputOpt);
  cmd.addOption(yesOpt);
  cmd.addOption(largeInputOpt);
  cmd.addOption(maxInputBytesOpt);
  cmd.addOption(formatOpt);
  cmd.addOption(fieldsOpt);
  if (!resultOptions.captureFailure) {
    cmd.addOption(sandboxOpt);
    cmd.addOption(dryRunOpt);
    cmd.addOption(traceOpt);
    cmd.addOption(streamOpt);
    cmd.addOption(strictStreamOpt);
  }
  cmd.addOption(strategyOpt);
  cmd.addOption(approvalTimeoutOpt);
  cmd.addOption(approvalTokenOpt);

  // Help footer: --all-options hint + optional docs link
  const footerParts: string[] = [];
  if (!verbose) {
    footerParts.push("Use --all-options to show all options (including built-in options).");
  }
  if (!resultOptions.captureFailure && docsUrl) {
    // Use the canonical module path, not the command name: hosts that nest a
    // module under a group pass `cmdName` as the leaf (`add`), which would
    // drop the `series.asset` prefix from the documentation link.
    footerParts.push(`Docs: ${docsUrl}/commands/${moduleId}`);
  }
  if (footerParts.length > 0) {
    cmd.addHelpText("after", "\n" + footerParts.join("\n") + "\n");
  }

  // Commander gives each flag its camelCase option key. Preserve the
  // original schema property name separately for the module input.
  const schemaFlags: [OptionConfig, string][] = [];
  const properties = resolvedSchema.properties as Record<string, Record<string, unknown>>;
  for (const opt of schemaOptions) {
    const flagBase = opt.flags.split(/[ ,]/, 1)[0].slice(2);
    const option = new Option(opt.isBooleanFlag ? `--${flagBase}` : opt.flags, opt.description);
    if (opt.structuredArrayItemType) {
      option.argParser((value: string, previous: string[] = []) => {
        previous.push(value);
        return previous;
      });
    } else if (!opt.isBooleanFlag || Object.hasOwn(properties[opt.name], "default")) {
      option.default(opt.defaultValue);
    }
    // Commander strips "no-" from the key by default. Keep it on declarations
    // from the schema so only the generated boolean counterparts negate flags.
    if (option.negate) {
      const suffix = option.attributeName();
      option.negate = false;
      option.attributeName = () => `no${suffix.charAt(0).toUpperCase()}${suffix.slice(1)}`;
    }
    // Commander handles positional choices. Enum flags retain their
    // module-level validation error and exit mapping.
    if (opt.parseArg && !opt.choices) option.argParser(opt.parseArg);
    const key = option.attributeName();
    const collides = cmd.options.some(existing => existing.attributeName() === key);
    const schemaCollision = schemaFlags.some(([, existing]) => existing === key);
    if (!hostConfig && (["help", "version", "json", "identity-id", "identity-type", "role", "log-level", "all-options", "man"].includes(flagBase) ||
        (collides && !schemaCollision))) {
      throw new InvalidCliInputError(`Flag conflict for '${moduleId}.${opt.name}' (--${flagBase}). Provide a different flag name.`);
    }
    // Distinct spellings such as --useCache and --use-cache share a Commander key.
    // Use the unique long flag for the second option and its negative counterpart.
    if (collides) option.attributeName = () => `--${flagBase}`;
    cmd.addOption(option);
    schemaFlags.push([opt, option.attributeName()]);
    if (opt.isBooleanFlag) {
      // Commander needs a separate negative option for the same attribute.
      const negative = new Option(`--no-${flagBase}`).hideHelp();
      negative.attributeName = option.attributeName.bind(option);
      cmd.addOption(negative);
    }
  }

  let positionals: typeof schemaFlags;
  try {
    positionals = getPositionalOptions(resolvedSchema, schemaFlags);
  } catch (error) {
    if (!(error instanceof SchemaValidationError)) throw error;
    writeError(`Error: Module '${moduleId}' schema error: ${error.message}\n`);
    exitWith(EXIT_CODES.INVALID_CLI_INPUT);
  }
  for (const [positional] of positionals) {
    const name = positional.name.replace(/_/g, "-");
    const argument = new Argument(`[${name}]`, positional.description);
    if (positional.choices && properties[positional.name]?.["x-sensitive"] !== true) {
      argument.choices(positional.choices);
    }
    if (positional.parseArg) argument.argParser(positional.parseArg);
    cmd.addArgument(argument);
  }

  // Action callback
  cmd.action(async (...args: unknown[]) => {
    const options = cmd.opts<Record<string, unknown>>();
    // Pop built-in options
    const stdinFlag = options.input as string | undefined;
    const autoApprove = options.yes as boolean;
    const largeInput = options.largeInput as boolean;
    const maxInputBytes = options[maxInputBytesKey] as string | undefined;
    const outputFormat = !hostConfig && cmd.optsWithGlobals().json ? "json" : options.format as string | undefined;
    const outputFields = options.fields as string | undefined;
    const sandboxEnabled = options.sandbox as boolean;
    const dryRun = options.dryRun as boolean;
    const traceFlag = options.trace as boolean;
    const streamFlag = options.stream as boolean;
    const strictStreamFlag = options[strictStreamKey] as boolean;
    const strategyName = resolveStringOption(options.strategy, hostConfig ? process.env.APCORE_CLI_STRATEGY : undefined);
    const approvalTimeout = resolveIntOption(
      options.approvalTimeout as number | undefined,
      hostConfig ? process.env.APCORE_CLI_APPROVAL_TIMEOUT : undefined,
      60,
    );
    const approvalToken = options.approvalToken as string | undefined;

    let merged: Record<string, unknown> = {};
    let preflightExitCode: number | undefined;
    let invocation: CliInvocation | undefined;
    const startTime = performance.now();

    try {
      if (!dryRun) {
        if (sandboxEnabled && (!hostConfig || executor.isGoverned)) {
          throw new InvalidCliInputError("--sandbox requires a dedicated governed subprocess host");
        }
        validateSandboxOptions(sandboxEnabled, traceFlag, streamFlag, strategyName);
        if (strictStreamFlag) validateStrictStreamOptions(executor, sandboxEnabled, traceFlag, strategyName);
      }
      // 1. Collect and merge input
      const inputLimit = await resolveInputLimit(largeInput, maxInputBytes, hostConfig);
      const schemaKwargs: Record<string, unknown> = {};
      const structuredFlags: Record<string, unknown> = {};
      const schemaDefaults: Record<string, unknown> = {};
      for (const [opt, key] of schemaFlags) {
        const value = options[key];
        if (cmd.getOptionValueSource(key) !== "cli") {
          const property = properties[opt.name];
          if (Object.hasOwn(property, "default")) schemaDefaults[opt.name] = structuredClone(property.default);
        } else if (opt.parseStructuredArg) {
          structuredFlags[opt.name] = await decodeStructuredFlag(opt, value as string | string[], inputLimit);
        } else {
          schemaKwargs[opt.name] = value;
        }
      }
      for (const [index, [positional, key]] of positionals.entries()) {
        const value = args[index];
        if (value === undefined) continue;
        if (cmd.getOptionValueSource(key) === "cli") {
          const flag = positional.flags.split(" ")[0];
          throw new SchemaValidationError(`Provide '${flag}' either as a flag or a positional argument.`);
        }
        schemaKwargs[positional.name] = value;
      }
      // Reconvert ONLY explicit CLI argv enum strings before merging JSON/defaults/structured flags
      const cliKwargs = reconvertEnumValues(schemaKwargs, schemaOptions);
      // The command may have been cached across a registry replacement.
      requireExactRuntime(executor.registry?.getDefinition?.(moduleId), executor);
      merged = {
        ...schemaDefaults,
        ...resultOptions.defaults?.(moduleId),
        ...await mergeModuleInput(stdinFlag, cliKwargs, inputLimit),
        ...structuredFlags,
      };

      // 2b. Host-injected input (program-level flags, envelope fields). Merged
      // before validation so the values are validated like any other input.
      if (resultOptions.extraInput !== undefined) {
        const extra =
          typeof resultOptions.extraInput === "function"
            ? await resultOptions.extraInput(cmd)
            : resultOptions.extraInput;
        if (extra === null || typeof extra !== "object" || Array.isArray(extra)) {
          throw new InvalidCliInputError("extraInput must resolve to a plain object");
        }
        merged = { ...merged, ...extra };
      }

      // -- Dry-run: preflight validation only, no execution (F1) --
      if (dryRun) {
        if (!executor.validate) {
          throw new ModuleExecutionError("Executor does not support validate.");
        }
        const preflight = await executor.validate(moduleId, merged, buildCliContext());
        formatPreflightResult(preflight, outputFormat);
        // --trace --dry-run: show pipeline preview
        if (traceFlag) {
          const pureSteps = new Set([
            "context_creation", "call_chain_guard", "module_lookup", "acl_check", "input_validation",
          ]);
          const allSteps = [
            "context_creation", "call_chain_guard", "module_lookup", "acl_check",
            "approval_gate", "middleware_before", "input_validation", "execute",
            "output_validation", "middleware_after", "return_result",
          ];
          writeError("\nPipeline preview (dry-run):\n");
          for (const s of allSteps) {
            if (pureSteps.has(s)) {
              writeError(`  \u2713 ${s.padEnd(24)} (pure \u2014 would execute)\n`);
            } else {
              writeError(`  \u25cb ${s.padEnd(24)} (impure \u2014 skipped in dry-run)\n`);
            }
          }
        }
        preflightExitCode = preflightExitCodeFor(preflight);
        return;
      }

      // 3. Pre-execute schema validation (parity with Python jsonschema.validate
      // and Rust validate_against_schema). Catches missing required fields before
      // they reach executor.call() and produce an opaque TypeError.
      if (!executor.isGoverned && (resolvedSchema.properties || containsExactKeyword(moduleDef.inputSchema))) {
        if (containsExactKeyword(moduleDef.inputSchema)) {
          const core = apcoreCore as unknown as {
            jsonSchemaToTypeBox(s: Record<string, unknown>): unknown;
            SchemaValidator: new () => { validate(d: unknown, s: unknown): { valid: boolean; errors?: Array<{ keyword?: string }> } };
          };
          const tb = core.jsonSchemaToTypeBox(moduleDef.inputSchema as Record<string, unknown>);
          const res = new core.SchemaValidator().validate(merged, tb);
          if (!res.valid) {
            const keyword = res.errors?.[0]?.keyword ?? "schema";
            throw new SchemaValidationError(`Input validation failed (${keyword}).`);
          }
        } else {
          const validationErr = validateInputSchema(resolvedSchema, merged);
          if (validationErr) {
            throw new SchemaValidationError(`Validation failed: ${validationErr}`);
          }
        }
      }

      // -- Inject approval token if provided (F5) --
      if (approvalToken) {
        merged._approval_token = approvalToken;
      }

      // 4. Check approval.
      //
      // FE-14 §4.10 — when the call is about to be delegated to an execution
      // path that carries no ACL, the decision is reached here, before the
      // gate, so an ACL-sourced `approval: required` composes with the
      // module's annotation. A denial throws ACLDeniedError and exits 77
      // before anything is spawned.
      const aclRequiresApproval = sandboxEnabled
        ? assertDelegatedAccess(moduleId, merged)
        : false;
      if (!executor.isGoverned) {
        await checkApproval(moduleDef, autoApprove, approvalTimeout, aclRequiresApproval);
      }
      const invoke = <T>(dispatch: () => T) => withCliApproval(moduleId, autoApprove, approvalTimeout, dispatch);

      // 5. Execute with timing
      invocation = beginCliInvocation(executor, hostConfig);
      const { context, diagnostic } = invocation;

      if (strictStreamFlag) {
        await invoke(() => executeStrictStream(executor, moduleId, merged, startTime, context));
        emitAuditDiagnostic(diagnostic());
        return;
      }

      // -- Streaming execution (F6) --
      if (streamFlag) {
        // Streaming always outputs JSONL; --format table is ignored (spec §3.6.2)
        if (resolveFormat(outputFormat) === "table") {
          writeError("Warning: Streaming mode always outputs JSONL; --format table is ignored.\n");
        }
        const isStreaming = getAnnotation(moduleDef.annotations, "streaming", false) === true;
        if (!isStreaming) {
          writeError(
            `Warning: Module '${moduleId}' does not declare streaming support. Falling back to standard execution.\n`,
          );
        }

        const stream = executor.stream;
        if (isStreaming && stream) {
          await invoke(() => executeStream(executor, moduleId, merged, executor.isGoverned ? context : undefined, printResult));
          const durationMs = Math.round(performance.now() - startTime);

          // Audit log (success)
          const auditLogger = hostConfig ? (await import("./security/audit.js")).getAuditLogger() : null;
          if (auditLogger) {
            auditLogger.logExecution(moduleId, merged, "success", 0, durationMs);
          }
          emitAuditDiagnostic(diagnostic());
          return;
        }
        // else: fall through to normal execution
      }

      // -- Traced execution (F4) --
      if (traceFlag && executor.callWithTrace) {
        const [result, trace] = await invoke(() => callCliWithTrace(executor, moduleId, merged, strategyName, context));
        const durationMs = Math.round(performance.now() - startTime);

        // Print result
        const traceToStderr = resolveFormat(outputFormat) !== "json" && process.stdout.isTTY;
        if (printResult && !traceToStderr) {
          // Merge _trace into JSON output. JSON keys remain snake_case to
          // match the cross-language CLI output contract; runtime reads use
          // the camelCase shape returned by apcore-js PipelineTrace.
          const traceData = {
            strategy: trace.strategyName,
            total_duration_ms: trace.totalDurationMs,
            success: trace.success,
            steps: trace.steps.map((s) => ({
              name: s.name,
              duration_ms: s.durationMs,
              skipped: s.skipped,
              ...(s.skipped ? { skip_reason: s.skipReason ?? null } : {}),
            })),
          };
          let output: Record<string, unknown>;
          if (typeof result === "object" && result !== null && !Array.isArray(result)) {
            output = { ...(result as Record<string, unknown>), _trace: traceData };
          } else {
            output = { result, _trace: traceData };
          }
          writeOutput(JSON.stringify(output, null, 2) + "\n");
        } else if (traceToStderr) {
          if (printResult) formatExecResult(result, outputFormat, outputFields);
          // Print trace to stderr
          const stepCount = trace.steps.length;
          writeError(
            `\nPipeline Trace (strategy: ${trace.strategyName}, ` +
            `${stepCount} steps, ${trace.totalDurationMs.toFixed(1)}ms)\n`,
          );
          for (const s of trace.steps) {
            if (s.skipped) {
              const reason = s.skipReason ?? "n/a";
              writeError(`  \u25cb ${s.name.padEnd(24)} ${"\u2014".padStart(8)}  skipped (${reason})\n`);
            } else {
              writeError(`  \u2713 ${s.name.padEnd(24)} ${(s.durationMs.toFixed(1) + "ms").padStart(8)}\n`);
            }
          }
        }
        if (onResult) await onResult(result, moduleId);
        // Audit log AFTER format (canonical ordering: format \u2192 audit on success)
        const { getAuditLogger: getAL2 } = await import("./security/audit.js");
        const al2 = hostConfig ? getAL2() : null;
        if (al2) {
          al2.logExecution(moduleId, merged, "success", 0, durationMs);
        }
        emitAuditDiagnostic(diagnostic());
        return;
      }

      // -- Standard execution (with optional strategy F8) --
      let result: unknown;
      if (strategyName && executor.callWithTrace) {
        // Strategy requires callWithTrace to pass strategy param
        const [res] = await invoke(() => callCliWithTrace(executor, moduleId, merged, strategyName, context));
        result = res;
        if (strategyName !== "standard" && process.stderr.isTTY) {
          writeError(`Warning: Using '${strategyName}' strategy.\n`);
        }
        // FE-14 §6.2 — bypassing a *configured* ACL is a materially different
        // event from running with no rules at all, and is reported even when
        // stderr is not a terminal.
        if (!executor.isGoverned) warnStrategyBypassesAcl(strategyName);
      } else if (sandboxEnabled) {
        const { Sandbox } = await import("./security/sandbox.js");
        result = await invoke(() => new Sandbox(true).execute(moduleId, merged, executor, context));
      } else {
        result = await invoke(() =>
          context === undefined ? executor.call(moduleId, merged) : executor.call(moduleId, merged, context));
      }
      const durationMs = Math.round(performance.now() - startTime);

      // 6. Format and print result first (canonical order: format → audit)
      if (printResult) formatExecResult(result, outputFormat, outputFields);
      if (!resultOptions.captureResult && onResult) await onResult(result, moduleId);

      // 7. Audit log (success) — called AFTER format so formatter exceptions
      //    suppress the success entry (matches Python canonical ordering).
      const auditLogger = hostConfig ? (await import("./security/audit.js")).getAuditLogger() : null;
      if (auditLogger) {
        auditLogger.logExecution(moduleId, merged, "success", 0, durationMs);
      }
      // The embedded host owns diagnostic delivery after dispatch. A
      // broken writer cannot turn a completed invocation into a module error.
      if (resultOptions.captureResult) {
        resultOptions.captureResult(result, moduleId, outputFields, diagnostic());
      } else {
        await emitAuditDiagnostic(diagnostic());
      }
    } catch (err: unknown) {
      const audit = invocation?.diagnostic();
      const failure = resolveModuleError(err, moduleId, resultOptions.exitCodes, strictStreamFlag, audit);
      // Core validates the original schema, including every union branch.
      // Its messages and details can contain enum literals or instance data.
      if (failure.code?.startsWith("SCHEMA_") && hasSensitiveAnnotation(moduleDef.inputSchema)) {
        const retryable = (err as { retryable?: unknown }).retryable;
        failure.error = Object.assign(new Error("Schema validation failed."), {
          code: failure.code,
          ...(typeof retryable === "boolean" ? { retryable } : {}),
        });
      }
      const durationMs = Math.round(performance.now() - startTime);

      // Audit log (error) with real elapsed duration_ms
      try {
        const auditLogger = hostConfig ? (await import("./security/audit.js")).getAuditLogger() : null;
        if (auditLogger) {
          auditLogger.logExecution(moduleId, merged, "error", failure.exitCode, durationMs);
        }
      } catch {
        // Ignore audit failures during error handling
      }

      if (resultOptions.captureFailure) {
        resultOptions.captureFailure(failure, failureDocument(failure, audit));
        return;
      }
      await reportModuleError(failure, strictStreamFlag ? { ...resultOptions, errorStream: "stderr" } : resultOptions, outputFormat, audit);
    } finally {
      invocation?.close();
      // A preflight already wrote its result. Keep the host's exit outside
      // the dispatch catch so an exception from it is never reported again.
      if (preflightExitCode !== undefined) await exitAfterPreflight(preflightExitCode, exit);
    }
  });

  return cmd;
}

// ---------------------------------------------------------------------------
// validateModuleId — see src/validate.ts (extracted to mirror Python/Rust layout, audit D8-W2)
// ---------------------------------------------------------------------------

export { validateModuleId } from "./validate.js";

// ---------------------------------------------------------------------------
// collectInput
// ---------------------------------------------------------------------------

/**
 * Collect module input from stdin and/or CLI keyword arguments.
 */
export async function collectInput(
  stdinFlag?: string,
  cliKwargs: Record<string, unknown> = {},
  largeInput?: boolean,
  hostConfig = true,
): Promise<Record<string, unknown>> {
  try {
    return await readModuleInput(stdinFlag, cliKwargs, largeInput, undefined, hostConfig);
  } catch (error) {
    if (!(error instanceof InvalidCliInputError)) throw error;
    writeError(`Error: ${error.message}\n`);
    exitWith(EXIT_CODES.INVALID_CLI_INPUT);
  }
}

/** Collect input for a dispatch that owns its error output and exit. */
export async function readModuleInput(
  stdinFlag: string | undefined,
  cliKwargs: Record<string, unknown>,
  largeInput?: boolean,
  maxInputBytes?: string,
  hostConfig = true,
): Promise<Record<string, unknown>> {
  return mergeModuleInput(stdinFlag, cliKwargs, await resolveInputLimit(largeInput, maxInputBytes, hostConfig));
}

async function mergeModuleInput(
  stdinFlag: string | undefined,
  cliKwargs: Record<string, unknown>,
  inputLimit: number | undefined,
): Promise<Record<string, unknown>> {
  // Remove null/undefined values from CLI kwargs
  const cliKwargsNonNull: Record<string, unknown> = {};
  for (const [k, v] of Object.entries(cliKwargs)) {
    if (v !== null && v !== undefined) {
      cliKwargsNonNull[k] = v;
    }
  }

  if (!stdinFlag) {
    return cliKwargsNonNull;
  }

  const source = stdinFlag === "-" ? "STDIN" : `file '${stdinFlag}'`;
  const raw = await readInputText(stdinFlag, source, inputLimit);

  if (!raw) {
    return cliKwargsNonNull;
  }

  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    throw new InvalidCliInputError(`${source} does not contain valid JSON.`);
  }

  if (typeof parsed !== "object" || parsed === null || Array.isArray(parsed)) {
    throw new InvalidCliInputError(
      `${source} JSON must be an object, got ${Array.isArray(parsed) ? "array" : typeof parsed}.`,
    );
  }

  // CLI flags override stdin/file for duplicate keys
  return { ...(parsed as Record<string, unknown>), ...cliKwargsNonNull };
}

// ---------------------------------------------------------------------------
// reconvertEnumValues
// ---------------------------------------------------------------------------

/**
 * Re-convert CLI string values back to their schema-typed equivalents
 * based on the option configs.
 */
export function reconvertEnumValues(
  kwargs: Record<string, unknown>,
  options: OptionConfig[],
): Record<string, unknown> {
  const result = { ...kwargs };
  for (const opt of options) {
    if (!opt.enumMembers && !opt.enumOriginalTypes) continue;
    const paramName = opt.name;
    if (!(paramName in result) || result[paramName] === null || result[paramName] === undefined) {
      continue;
    }
    const rawVal = result[paramName];
    // Never re-parse already-typed values (JSON numbers, arrays, booleans, etc.)
    if (typeof rawVal !== "string") {
      continue;
    }
    if (opt.enumMembers) {
      const matches = opt.enumMembers[rawVal];
      if (!matches || matches.length === 0) continue;
      if (matches.length > 1) {
        throw new InvalidCliInputError(
          `Ambiguous enum value for '--${paramName.replace(/_/g, "-")}'; use --input JSON to specify the exact type.`,
        );
      }
      if (matches[0] === null) {
        throw new InvalidCliInputError("Use --input JSON to specify null.");
      }
      result[paramName] = matches[0];
      continue;
    }
    const origType = opt.enumOriginalTypes?.[rawVal];
    if (origType === "int") {
      result[paramName] = Number(rawVal);
    } else if (origType === "float") {
      result[paramName] = Number(rawVal);
    } else if (origType === "bool") {
      result[paramName] = rawVal.toLowerCase() === "true";
    }
  }
  return result;
}
