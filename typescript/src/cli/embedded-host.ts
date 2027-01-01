import { Command, CommanderError } from "commander";
import { GroupedModuleGroup, listAllDefinitions, type Executor, type Registry } from "./cli.js";
import {
  buildCliProgram,
  buildModuleCommand,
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

export interface CommandMapping {
  /** One literal per level, excluding the executable. */
  path?: readonly string[];
  /** Additional routes. Strings denote a single literal, including legacy colons. */
  aliases?: readonly (string | readonly string[])[];
  positional?: readonly string[];
  /** Schema property to option name, without leading dashes. */
  flags?: Readonly<Record<string, string>>;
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
}

export type RunCliOptions = Omit<
  EmbeddedCliOptions,
  "onError" | "onResult" | "printResult" | "errorStream" | "exit" | "extraCommands" | "apcli" | "builtins"
> & {
  /** Translate a payload or classified error exactly once at the host boundary. */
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

function assemble(
  options: EmbeddedCliOptions,
  routes: Map<Command, Route>,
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
  const scope: EmbeddedScope = {
    identity: null,
    stdout: options.stdout,
    stderr: options.stderr,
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
          const [group, name] = GroupedModuleGroup.resolveGroup(moduleId, definition, 1);
          const path =
            mapping.path ??
            (stripPrefix && moduleId.startsWith(stripPrefix + ".")
              ? moduleId.slice(stripPrefix.length + 1).split(".")
              : group
                ? [group, name]
                : [name]);
          const { aliases = [], flags = {}, positional } = mapping;
          const properties = { ...(inputSchema?.properties as Record<string, Record<string, unknown>>) };
          for (const [key, flag] of Object.entries(flags)) {
            if (!Object.hasOwn(properties, key) || !/^[a-zA-Z][a-zA-Z0-9_-]*$/.test(flag)) {
              throw new InvalidCliInputError(`Invalid flag mapping for '${moduleId}.${key}'`);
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
          const projected = positional
            ? { ...definition, inputSchema: { ...inputSchema, properties } }
            : definition;
          const route: Route = {
            moduleId,
            path,
            aliases,
            inputSchema: inputSchema ?? {},
            outputSchema: outputSchema ?? {},
            annotations: annotations ?? null,
            flags,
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
              const command = buildModuleCommand(
                projected,
                executor,
                1000,
                part,
                options.allOptions ?? options.verbose ?? false,
                {
                  ...dispatch,
                  flagNames: flags,
                  defaults: options.defaults,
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
  root.parseAsync = (...args) => embeddedScope.run({ ...scope }, () => parseAsync(...args));
  root.parse = (...args) => embeddedScope.run({ ...scope }, () => parse(...args));
  return root;
}

/** Build a Commander program. A library exit throws instead of terminating the process. */
export function createCli(options: EmbeddedCliOptions): Command {
  return assemble(options, new Map());
}

function errorOutcome(code: string, message: string, exitCode: number): CliOutcome {
  return { ok: false, exitCode, result: { error: true, code, message, exit_code: exitCode } };
}

/** Execute user arguments (no node or bin prefix) as one JSON request. */
export async function runCli(options: RunCliOptions, args: readonly string[]): Promise<CliOutcome> {
  const routes = new Map<Command, Route>();
  let outcome: CliOutcome | undefined;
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
        onResult(result, moduleId) {
          outcome = { ok: true, exitCode: 0, result, moduleId };
        },
      },
      routes,
      (failure, document) => {
        outcome = { ok: false, exitCode: failure.exitCode, result: document, moduleId: failure.moduleId };
      },
    );
    const watch = (cmd: Command) => {
      cmd.on("--help", () => {
        help = cmd;
      });
      cmd.commands.forEach(watch);
    };
    watch(program);
    await program.parseAsync([...args], { from: "user" });
  } catch (error) {
    if (program && error instanceof CommanderError && error.exitCode === 0) {
      const commands = [...new Set(routes.values())].map(({ path, aliases, moduleId, description }) => ({
        path,
        aliases,
        moduleId,
        description,
      }));
      const result =
        error.code === "commander.version"
          ? { version: options.version }
          : ((help && routes.get(help)) ?? { name: program.name(), version: options.version ?? null, commands });
      outcome = { ok: true, exitCode: 0, result };
    } else {
      const code = error instanceof CommanderError ? error.code : "GENERAL_INVALID_INPUT";
      outcome = errorOutcome(
        code,
        error instanceof Error ? error.message : String(error),
        options.exitCodes?.[code] ?? (error instanceof CliExit ? error.code : 2),
      );
    }
  }
  let response = outcome ?? errorOutcome("GENERAL_INVALID_INPUT", "Expected a command", 2);
  let text: string;
  try {
    if (options.adapt) response = options.adapt(response);
    if (
      !Number.isInteger(response.exitCode) ||
      response.exitCode < 0 ||
      response.exitCode > 255 ||
      typeof response.ok !== "boolean" ||
      response.result === undefined
    )
      throw new Error("Invalid response");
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
    response = errorOutcome("CLI_OUTPUT_INVALID", "Could not serialize CLI output", 1);
    text = JSON.stringify(options.envelope ? response : response.result);
  }
  await options.stdout?.write(text + "\n");
  return response;
}
