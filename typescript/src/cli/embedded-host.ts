import { auditRecoveryToDetails } from "apcore-js";
import { Command, CommanderError } from "commander";
import { GroupedModuleGroup, listAllDefinitions, type Executor, type Registry } from "./cli.js";
import {
  buildCliProgram,
  buildProjectedCommand,
  resolveCommandSchema,
  type CreateCliOptions,
  type ModuleDispatchOptions,
} from "./program.js";
import { embeddedScope, type EmbeddedScope } from "./embedded-scope.js";
import { canonicalFormatHelp } from "./canonical-help.js";
import { CliExit } from "./exit.js";
import { InvalidCliInputError } from "./errors.js";
import { assertValidModuleId } from "./validate.js";
import { getCliDescriptions } from "./display-helpers.js";
import type { ErrorWriter } from "./error-output.js";
import { SensitiveArgumentError } from "./schema-parser.js";
import { selectFields } from "./output.js";

export type FlagNaming = "default" | "kebab-case";

export interface CommandMapping {
  /** One literal per level, excluding the executable. */
  path?: readonly string[];
  /** Additional routes. Strings denote a single literal, including legacy colons. */
  aliases?: readonly (string | readonly string[])[];
  positional?: readonly string[];
  /** Schema property to option name, without leading dashes. */
  flags?: Readonly<Record<string, string>>;
  /** Automatic flag naming strategy for properties not listed in `flags`. */
  flagNaming?: FlagNaming;
  examples?: readonly string[];
}

export type EmbeddedCliOptions = Omit<
  CreateCliOptions,
  "app" | "extensionsDir" | "commandsDir" | "bindingPath" | "allowedPrefixes" | "acl"
> & {
  registry: Registry;
  executor: Executor;
  /** Disable registration, independently of apcli help visibility. */
  builtins?: boolean;
  commands?: Readonly<Record<string, CommandMapping>>;
  /** Automatic flag naming strategy for schema properties (default: `"default"`). */
  flagNaming?: FlagNaming;
  stripPrefix?: string;
  defaults?: (moduleId: string) => Record<string, unknown>;
  stdout?: ErrorWriter;
  stderr?: ErrorWriter;
  stdin?: string;
  signal?: AbortSignal;
  timeoutMs?: number;
};

export interface CliOutcome {
  /** Whether CLI dispatch succeeded. A business payload can independently report failure. */
  ok: boolean;
  exitCode: number;
  moduleId?: string;
  result: unknown;
  /** Host-only recovery when a fail-open warning could not be delivered to stderr. */
  readonly auditDiagnostic?: Readonly<Record<string, unknown>>;
}

export type RunCliOptions = Omit<
  EmbeddedCliOptions,
  "onError" | "onResult" | "printResult" | "errorStream" | "exit" | "extraCommands" | "apcli" | "builtins"
> & {
  /** Classify the complete business result before projection. This status wins over adapt. */
  adaptStatus?: (outcome: Readonly<CliOutcome>) => Pick<CliOutcome, "ok" | "exitCode">;
  /** Translate the projected result or unfiltered protocol document once, as in 0.4.0. */
  adapt?: (outcome: CliOutcome) => CliOutcome;
  envelope?: boolean;
};

interface Route {
  moduleId: string;
  path: readonly string[];
  aliases: readonly (string | readonly string[])[];
  description: string;
  examples: readonly unknown[];
  inputSchema?: object;
  outputSchema?: object;
  annotations?: object | null;
  flags?: Readonly<Record<string, string>>;
  positional?: readonly string[];
}

const FLAG_NAME_PATTERN = /^[a-zA-Z][a-zA-Z0-9_-]*$/;

function toKebabCase(name: string): string {
  return name
    .replace(/([A-Z]+)([A-Z][a-z])/g, "$1-$2")
    .replace(/([a-z0-9])([A-Z])/g, "$1-$2")
    .replace(/_/g, "-")
    .replace(/-+/g, "-")
    .replace(/^-|-$/g, "")
    .toLowerCase();
}

function resolveFlagNaming(value: unknown, label: string): FlagNaming {
  if (value === undefined || value === "default") return "default";
  if (value === "kebab-case") return "kebab-case";
  throw new InvalidCliInputError(`Invalid flagNaming for ${label}: expected 'default' or 'kebab-case'`);
}

function lookupExitCode(exitCodes: Record<string, number> | undefined, code: string): number | undefined {
  if (!exitCodes || !Object.hasOwn(exitCodes, code)) return undefined;
  return exitCodes[code];
}

// Commander and synchronous assembly helpers discard writer return values.
// Observe rejections immediately, then surface the first I/O failure outside
// command classification. Each single-use tree owns its own writes.
class HostWrites {
  private readonly pending: Promise<void>[] = [];
  private failure?: { cause: unknown };

  track(writer: ErrorWriter): ErrorWriter {
    return { write: text => {
      try {
        const result = writer.write(text);
        if (result && typeof result === "object" && "then" in result) {
          this.pending.push(Promise.resolve(result).then(
            () => {},
            cause => { this.failure ??= { cause }; },
          ));
        }
      } catch (cause) {
        this.failure ??= { cause };
      }
    } };
  }

  async flush(): Promise<void> {
    await Promise.all(this.pending.splice(0));
    this.throwIfFailed();
  }

  throwIfFailed(): void {
    const failure = this.failure;
    this.failure = undefined;
    if (failure) throw failure.cause;
  }
}

function assemble(
  options: EmbeddedCliOptions,
  routes: Map<Command, Route>,
  writes: HostWrites,
  captureResult?: ModuleDispatchOptions["captureResult"],
  captureFailure?: ModuleDispatchOptions["captureFailure"],
): Command {
  const { registry, executor, stripPrefix, commands = {}, timeoutMs } = options;
  if (!registry || !executor) throw new TypeError("Embedded CLI requires a registry and executor");
  if (executor.registry && executor.registry !== registry)
    throw new TypeError("Executor and CLI must share the same registry");
  if (timeoutMs !== undefined && (!Number.isSafeInteger(timeoutMs) || timeoutMs <= 0 || timeoutMs > 2147483647)) {
    throw new TypeError("timeoutMs must be a positive 32-bit integer");
  }
  if (stripPrefix !== undefined) assertValidModuleId(stripPrefix);
  const hostFlagNaming = resolveFlagNaming(options.flagNaming, "CLI options");
  const scope: EmbeddedScope = {
    identity: null,
    stdout: options.stdout && writes.track(options.stdout),
    stderr: options.stderr && writes.track(options.stderr),
    stdin: options.stdin,
    exit: options.exit,
    signal: options.signal,
    timeoutMs,
  };
  const root = embeddedScope.run(scope, () =>
    buildCliProgram(options, undefined, false, undefined, false, {
      builtins: options.builtins !== false,
      singleRequest: captureFailure !== undefined,
      register(program, exposure, dispatch) {
        program.option("--json", "Use JSON output");
        const groups = new Set<Command>();
        const definitions = listAllDefinitions(registry);
        const known = new Set(definitions.map((def) => def.moduleId));
        for (const key of Object.keys(commands)) {
          if (!known.has(key)) throw new InvalidCliInputError(`Unknown command mapping '${key}'`);
        }
        for (const definition of definitions) {
          const { moduleId, inputSchema, outputSchema, annotations } = definition;
          if (!exposure.isExposed(moduleId)) continue;
          assertValidModuleId(moduleId);
          const mapping = Object.hasOwn(commands, moduleId) ? commands[moduleId] : {};
          const effectiveFlagNaming =
            mapping.flagNaming !== undefined
              ? resolveFlagNaming(mapping.flagNaming, `'${moduleId}'`)
              : hostFlagNaming;
          const [group, name] = GroupedModuleGroup.resolveGroup(moduleId, definition, 1);
          const path =
            mapping.path ??
            (stripPrefix && moduleId.startsWith(stripPrefix + ".")
              ? moduleId.slice(stripPrefix.length + 1).split(".")
              : group
                ? [group, name]
                : [name]);
          const { aliases = [], flags = {}, positional } = mapping;
          const resolved = resolveCommandSchema(definition);
          const properties = { ...(resolved.properties as Record<string, Record<string, unknown>>) };
          for (const [key, flag] of Object.entries(flags)) {
            if (!Object.hasOwn(properties, key) || !FLAG_NAME_PATTERN.test(flag)) {
              throw new InvalidCliInputError(`Invalid flag mapping for '${moduleId}.${key}'`);
            }
          }
          const effectiveFlags: Record<string, string> = { ...flags };
          if (effectiveFlagNaming === "kebab-case") {
            for (const key of Object.keys(properties)) {
              if (Object.hasOwn(flags, key)) continue;
              const derived = toKebabCase(key);
              if (!FLAG_NAME_PATTERN.test(derived)) {
                throw new InvalidCliInputError(`Invalid kebab-case flag derived for '${moduleId}.${key}'`);
              }
              if (derived !== key.replace(/_/g, "-")) {
                effectiveFlags[key] = derived;
              }
            }
          }
          if (positional) {
            if (
              new Set(positional).size !== positional.length ||
              positional.some((key) => !Object.hasOwn(properties, key))
            ) {
              throw new InvalidCliInputError(`Invalid positional mapping for '${moduleId}'`);
            }
            for (const [key, value] of Object.entries(properties)) {
              const schema = { ...value };
              delete schema["x-cli-positional"];
              if (positional.includes(key)) schema["x-cli-positional"] = positional.indexOf(key) + 1;
              properties[key] = schema;
            }
          }
          const projected = positional ? { ...resolved, properties } : resolved;
          const route: Route = {
            moduleId,
            path,
            aliases,
            inputSchema: inputSchema ?? {},
            outputSchema: outputSchema ?? {},
            annotations: annotations ?? null,
            flags: effectiveFlags,
            positional:
              positional ??
              Object.keys(properties)
                .filter((key) => Object.hasOwn(properties[key], "x-cli-positional"))
                .sort(
                  (a, b) => Number(properties[a]["x-cli-positional"]) - Number(properties[b]["x-cli-positional"]),
                ),
            description: getCliDescriptions(definition).description,
            examples:
              mapping.examples ??
              ("examples" in definition && Array.isArray(definition.examples) ? definition.examples : []),
          };
          for (const parts of [path, ...aliases.map((alias) => (typeof alias === "string" ? [alias] : alias))]) {
            if (
              !Array.isArray(parts) ||
              !parts.length ||
              parts.some((p) => typeof p !== "string" || !/^[a-zA-Z0-9_][a-zA-Z0-9_.:-]*$/.test(p) || p === "help")
            ) {
              throw new InvalidCliInputError(`Invalid command path for '${moduleId}'`);
            }
            let parent = program;
            for (const [index, part] of parts.entries()) {
              const existing = parent.commands.find((c) => c.name() === part || c.aliases().includes(part));
              const leaf = index === parts.length - 1;
              if (existing && (leaf || !groups.has(existing))) {
                const other =
                  routes.get(existing) ??
                  [...routes.entries()].find(([c]) => {
                    for (let p = c.parent; p; p = p.parent) if (p === existing) return true;
                    return false;
                  })?.[1];
                throw new InvalidCliInputError(
                  `Command conflict '${parts.join(" ")}' between ${moduleId} and ${other?.moduleId ?? part}`,
                );
              }
              if (!leaf) {
                parent =
                  existing ??
                  parent
                    .command(part)
                    .description(`${part} commands`)
                    .configureHelp({ formatHelp: canonicalFormatHelp });
                groups.add(parent);
                continue;
              }
              const command = buildProjectedCommand(
                definition,
                projected,
                executor,
                1000,
                part,
                options.allOptions ?? options.verbose ?? false,
                {
                  ...dispatch,
                  flagNames: effectiveFlags,
                  defaults: options.defaults,
                  captureResult,
                  captureFailure,
                },
              );
              if (mapping.examples?.length)
                command.addHelpText("after", "\nExamples\n  " + mapping.examples.join("\n  "));
              command.allowExcessArguments(false);
              parent.addCommand(command);
              routes.set(command, route);
            }
          }
        }
      },
    }),
  );

  function configure(command: Command): void {
    command.exitOverride().configureOutput({
      writeOut: (text) => (scope.stdout ?? process.stdout).write(text),
      writeErr: (text) => (scope.stderr ?? process.stderr).write(text),
    });
    for (const child of command.commands) configure(child);
  }
  configure(root);
  // Commander mutates the command during parsing. runCli builds a fresh tree
  // per invocation, including when several callers share one registry.
  const parseAsync = root.parseAsync.bind(root);
  const parse = root.parse.bind(root);
  function parserFailure(error: unknown): never {
    if (error instanceof SensitiveArgumentError) {
      root.error(`error: ${error.message}`, { code: "commander.invalidArgument", exitCode: 1 });
    }
    throw error;
  }
  root.parseAsync = (...args) => embeddedScope.run({ ...scope }, async () => {
    try {
      return await parseAsync(...args).catch(parserFailure);
    } finally {
      if (!captureFailure) await writes.flush();
    }
  });
  root.parse = (...args) => embeddedScope.run({ ...scope }, () => {
    try { return parse(...args); } catch (error) { return parserFailure(error); }
    finally { writes.throwIfFailed(); }
  });
  return root;
}

/** Build a Commander program. A library exit throws instead of terminating the process. */
export function createCli(options: EmbeddedCliOptions): Command {
  return assemble(options, new Map(), new HostWrites());
}

function errorOutcome(code: string, message: string, exitCode: number): CliOutcome {
  return { ok: false, exitCode, result: { error: true, code, message, exit_code: exitCode } };
}

type Captured =
  | { kind: "business"; outcome: CliOutcome; fields?: string }
  | { kind: "document"; outcome: CliOutcome };

function adaptOutcome(options: RunCliOptions, captured: Captured): CliOutcome {
  let response = captured.outcome;
  let status: Pick<CliOutcome, "ok" | "exitCode"> | undefined;
  if (captured.kind === "business") {
    if (options.adaptStatus) {
      const { ok, exitCode } = options.adaptStatus({ ...response });
      if (!ok && exitCode === 0) throw new Error("A failure requires a nonzero exit code");
      status = { ok, exitCode };
      response = { ...response, ...status };
    }
    const { result } = response;
    // 0.4.0 treated an empty string as absent before calling adapt.
    const legacyEmpty = captured.fields === "" && options.adapt && !options.adaptStatus;
    if (!legacyEmpty && captured.fields !== undefined && result && typeof result === "object" && !Array.isArray(result)) {
      response.result = selectFields(result as Record<string, unknown>, captured.fields);
    }
  }
  if (options.adapt) response = options.adapt(response);
  const { ok, exitCode } = status ?? response;
  if (!Number.isInteger(exitCode) || exitCode < 0 || exitCode > 255 ||
      typeof ok !== "boolean" || response.result === undefined) {
    throw new Error("Invalid response");
  }
  if (status && options.adapt) return outcomeView(response, status);
  // Preserve inherited status accessors in standard envelopes. Custom
  // serializers remain authoritative for the legacy wire representation.
  if (options.envelope && !("toJSON" in response) &&
      (!Object.hasOwn(response, "ok") || !Object.hasOwn(response, "exitCode"))) {
    return outcomeView(response, { ok, exitCode });
  }
  return response;
}

// A host can return a frozen instance shared by several requests. Forward
// reads to the original receiver (including private getters), and expose
// exactly its enumerable keys plus any explicitly overridden status.
function outcomeView(
  source: CliOutcome,
  status?: Pick<CliOutcome, "ok" | "exitCode">,
  warning?: CliOutcome["auditDiagnostic"],
): CliOutcome {
  const view = Object.create(source) as CliOutcome;
  for (const key of new Set([...Object.keys(source), "result", "moduleId", "ok", "exitCode"])) {
    if (key === "toJSON" || (status && (key === "ok" || key === "exitCode")) ||
        (warning && key === "auditDiagnostic") || !(key in source)) continue;
    Object.defineProperty(view, key, {
      enumerable: Object.prototype.propertyIsEnumerable.call(source, key),
      get: () => Reflect.get(source, key),
    });
  }
  if (status) {
    Object.defineProperties(view, {
      ok: { value: status.ok, enumerable: true },
      exitCode: { value: status.exitCode, enumerable: true },
    });
  }
  if (warning) Object.defineProperty(view, "auditDiagnostic", { value: warning });
  if ("toJSON" in source) {
    Object.defineProperty(view, "toJSON", { get() {
      const serialize = source.toJSON;
      if (typeof serialize !== "function") return serialize;
      return (key: string) => {
        const data = serialize.call(source, key);
        if (!status) return data;
        if (!data || typeof data !== "object" || Array.isArray(data)) throw new Error("Invalid envelope");
        return { ...data, ...status };
      };
    } });
  }
  return view;
}

/** Execute user arguments (no node or bin prefix) as one JSON request. */
export async function runCli(options: RunCliOptions, args: readonly string[]): Promise<CliOutcome> {
  const routes = new Map<Command, Route>();
  const writes = new HostWrites();
  let captured: Captured | undefined;
  let recovery: CliOutcome | undefined;
  let warning: Record<string, unknown> | undefined;
  let help: Command | undefined;
  let program: Command | undefined;
  try {
    program = assemble(
      {
        ...options,
        printResult: false,
        builtins: false,
        extraCommands: undefined,
        stdout: { write() {} },
        stderr: options.stderr ?? { write() {} },
      },
      routes,
      writes,
      (result, moduleId, fields, audit) => {
        if (audit?.auditStatus === "dropped_fail_open") warning = auditRecoveryToDetails(audit);
        captured = { kind: "business", fields, outcome: { ok: true, exitCode: 0, result, moduleId } };
      },
      (failure, document) => {
        captured = {
          kind: "document",
          outcome: { ok: false, exitCode: failure.exitCode, result: document, moduleId: failure.moduleId },
        };
        // Only failureDocument constructs recovery. Keep the trusted Core
        // snapshot separate from the mutable object handed to host code.
        if (Object.hasOwn(document, "recovery")) recovery = structuredClone(captured.outcome);
      },
    );
    const watch = (cmd: Command) => {
      cmd.on("--help", () => {
        help = cmd;
      });
      cmd.commands.forEach(watch);
      if (routes.has(cmd)) return;
      // Commander's implicit help command consumes just one path component.
      // Resolve paths only within the projected tree, never as dispatch arguments.
      cmd.helpCommand(false);
      cmd.command("help [path...]").action((path: string[]) => {
        let target = cmd;
        for (const name of path) {
          const next = target.commands.find(child => child.name() === name && name !== "help");
          if (!next) cmd.error(`error: unknown command '${name}'`, { code: "commander.unknownCommand" });
          target = next;
        }
        help = target;
        target.help();
      });
    };
    watch(program);
    await program.parseAsync([...args], { from: "user" });
  } catch (error) {
    if (program && error instanceof CommanderError && error.exitCode === 0) {
      const toSummary = ({ path, aliases, moduleId, description }: Route) => ({
        path,
        aliases,
        moduleId,
        description,
      });
      const isDescendant = (cmd: Command, ancestor: Command): boolean => {
        for (let p = cmd.parent; p; p = p.parent) if (p === ancestor) return true;
        return false;
      };
      const helpGroup = help && help !== program && !routes.has(help) ? help : undefined;
      const scopedRoutes = helpGroup
        ? [...new Set([...routes.entries()].filter(([cmd]) => isDescendant(cmd, helpGroup)).map(([, route]) => route))]
        : [...new Set(routes.values())];
      const commands = scopedRoutes.map(toSummary);
      const result =
        error.code === "commander.version"
          ? { version: options.version }
          : ((help && routes.get(help)) ?? { name: program.name(), version: options.version ?? null, commands });
      captured = { kind: "document", outcome: { ok: true, exitCode: 0, result } };
    } else {
      const code = error instanceof CommanderError ? error.code : "GENERAL_INVALID_INPUT";
      const mapped = lookupExitCode(options.exitCodes, code);
      const outcome = errorOutcome(
        code,
        error instanceof Error ? error.message : String(error),
        mapped ?? (error instanceof CliExit ? error.code : 2),
      );
      captured = { kind: "document", outcome };
    }
  }
  await writes.flush();
  let response: CliOutcome;
  let text: string;
  try {
    response = adaptOutcome(options, captured ?? {
      kind: "document",
      outcome: errorOutcome("GENERAL_INVALID_INPUT", "Expected a command", 2),
    });
    // Optional properties follow JSON object semantics. Reject array holes
    // and non-finite numbers instead of silently substituting null.
    text = JSON.stringify(options.envelope ? response : response.result, function (_, value: unknown) {
      if (
        (typeof value === "number" && !Number.isFinite(value)) ||
        (value === undefined && Array.isArray(this)) ||
        typeof value === "function" ||
        typeof value === "symbol"
      )
        throw new Error("Expected JSON data");
      return value;
    });
    if (text === undefined) throw new Error("Missing JSON value");
  } catch {
    const mappedInvalid = lookupExitCode(options.exitCodes, "CLI_OUTPUT_INVALID");
    const invalidCode =
      mappedInvalid !== undefined && Number.isInteger(mappedInvalid) && mappedInvalid > 0 && mappedInvalid <= 255
        ? mappedInvalid
        : 1;
    response = recovery ?? errorOutcome("CLI_OUTPUT_INVALID", "Could not serialize CLI output", invalidCode);
    text = JSON.stringify(options.envelope ? response : response.result);
  }
  if (warning && options.stderr) {
    try {
      await options.stderr.write(JSON.stringify({ audit_diagnostic: warning }) + "\n");
      warning = undefined;
    } catch {
      // Execution is complete. Preserve the warning on the host return value.
    }
  }
  if (warning) response = outcomeView(response, undefined, warning);
  await options.stdout?.write(text + "\n");
  return response;
}
