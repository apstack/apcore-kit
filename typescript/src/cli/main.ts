/** Standalone and host-configured CLI assembly. */

import * as path from "node:path";
import { existsSync } from "node:fs";
import {
  Registry as CoreRegistry,
} from 'apcore-js';
import { ConfigError, ConfigNotFoundError } from '../config/errors.js';
import { type Command, CommanderError } from "commander";
import { VERSION } from "../version.js";
import { ACLAuthorizer, Config, type ACL } from "../config/index.js";
import { exitCodeForError, InvalidCliInputError } from "./errors.js";
import { exitWith } from "./exit.js";
import { ConfigResolver, registerConfigNamespace } from "./config.js";
import { GLOBAL_ACL_FILENAME, loadAclOrExit, noteNoAclConfigured, resolveAclRoot } from "./acl-loader.js";
import { registerOpenapiCommand } from "./openapi-cmd.js";
import { registerLoginCommand } from "./security/device-login.js";
import { warn as logWarn } from "./logger.js";
import { bindingDisplayMap } from "./binding-display.js";
import { buildCliProgram, type CliHost, type CreateCliOptions } from "./program.js";

export * from "./program.js";
export { clearBindingDisplayMap, lookupBindingDisplay } from "./binding-display.js";

/** Check if --all-options is present in process.argv (pre-parse, before Commander). */
function hasVerboseFlag(): boolean {
  return process.argv.includes("--all-options");
}

/**
 * Read a `--flag VALUE` / `--flag=VALUE` pair out of `process.argv` before
 * Commander parses it.
 *
 * `createCli` has to resolve the ACL during construction — `registerAclCommand`
 * takes the loaded ACL, and `executor.setAcl` must happen before any action
 * runs — but Commander only parses argv inside `program.parse()`, long after
 * `createCli` returns. Same pre-scan precedent as {@link hasVerboseFlag}.
 */
function argvOptionValue(flag: string): string | undefined {
  const argv = process.argv;
  let value: string | undefined;
  for (let i = 2; i < argv.length && argv[i] !== "--"; i++) {
    const arg = argv[i];
    if (arg === flag) {
      const next = argv[i + 1];
      value = next !== undefined && !next.startsWith("-") ? next : undefined;
    } else if (arg.startsWith(`${flag}=`)) {
      value = arg.slice(flag.length + 1);
    }
  }
  return value;
}

function createHost(config?: Config, standalone = false): CliHost {
  return {
    registerConfigNamespace,
    readApcliConfig: () => config?.get("apcli") ?? new ConfigResolver().resolveObject("apcli"),
    loadAcl: (acl, registryInjected, executorInjected) =>
      resolveHostAcl(acl, registryInjected, executorInjected, config, standalone),
    authorize: (acl) => new ACLAuthorizer(acl),
    registerOpenapiCommand,
    registerLoginCommand,
    applyToolkitIntegration,
  };
}

export function resolveHostAcl(
  aclOption: string | object | undefined,
  registryInjected: boolean,
  executorInjected: boolean,
  config: Config | undefined,
  standalone: boolean,
): [ACL | null, string | null] {
  let cliAcl: ACL | null = null;
  let aclSource: string | null = null;
  if (typeof aclOption === "object" && aclOption !== null) {
    // A pre-built ACL is explicit host configuration. Governed executors
    // must receive it through their Authorizer at construction time.
    cliAcl = aclOption as ACL;
    aclSource = null;
  } else if ((!standalone || config) && (!executorInjected || typeof aclOption === "string")) {
    const flagPath =
      typeof aclOption === "string" && aclOption !== ""
        ? aclOption
        : registryInjected
          ? undefined
          : argvOptionValue("--acl");
    let resolver: ConfigResolver | null = null;
    try {
      resolver = new ConfigResolver(undefined, config?.sourcePath ?? undefined);
    } catch {
      resolver = null;
    }
    const configured = config;
    const declaredAcl = configured?.getConfigured("acl.root");
    if (configured && (flagPath === "" ||
      (flagPath === undefined && declaredAcl !== undefined && (typeof declaredAcl !== "string" || !declaredAcl.trim())))) {
      throw new ConfigError("ACL root must be a non-empty path");
    }
    const envAcl = process.env.APCORE_ACL_ROOT?.trim() || undefined;
    let root = configured
      ? flagPath ?? envAcl ?? (declaredAcl !== undefined ? (configured.resolvePath("acl.root") ?? null) : null)
      : resolver ? resolveAclRoot(resolver, flagPath) : flagPath ?? null;
    if (root === null && configured) {
      // Conventional Tier 4 layout: use ./acl relative to the project root only
      // when the standard policy file actually exists.
      const conventionalDir = path.join(configured.projectRoot, "acl");
      if (existsSync(path.join(conventionalDir, GLOBAL_ACL_FILENAME))) {
        root = conventionalDir;
      }
    }
    if (root !== null) {
      // The resolver is threaded through so `acl.audit.*` (FE-14 §4.8) is read
      // from the same `apcore.yaml` the root came from, rather than a second
      // parse of a file that may have changed underneath.
      const [loaded, source] = loadAclOrExit(root, resolver);
      cliAcl = loaded;
      aclSource = source;
    } else {
      noteNoAclConfigured(null);
    }
  }

  return [cliAcl, aclSource];
}

/**
 * Build and return the top-level Commander program.
 *
 * @param extensionsDirOrOpts  Path to extensions directory, or a CreateCliOptions object.
 * @param progName       Program name shown in help (default: apcore-cli)
 * @param allOptions     Show all options in help output (controls `--all-options` behaviour;
 *                       parameter was named `verbose` prior to v0.9.0)
 */
export function createCli(
  extensionsDirOrOpts?: string | CreateCliOptions,
  progName?: string,
  allOptions = false,
): Command {
  return buildCliProgram(extensionsDirOrOpts, progName, allOptions, createHost());
}

/**
 * Optionally apply apcore-toolkit features (DisplayResolver, RegistryWriter).
 *
 * Uses dynamic import so the dependency remains optional — if apcore-toolkit
 * is not installed, a warning is printed and the CLI continues without it.
 */
/**
 * Module-level binding display overlay map: moduleId → resolved `display`
 * metadata (as produced by `DisplayResolver.resolve()`). Consulted by
 * `getDisplay()` when a `ModuleDescriptor`'s own `metadata.display` is absent.
 */
/** Options bag for {@link applyToolkitIntegration}. */
export interface ApplyToolkitIntegrationOptions {
  /**
   * Allowlist of module-path prefixes forwarded to apcore-toolkit's
   * `RegistryWriter.write` when registering scanned/loaded modules. Mirrors
   * the Python factory's `allowed_prefixes` kwarg.
   */
  allowedPrefixes?: string[];
}

export async function applyToolkitIntegration(
  commandsDir?: string,
  bindingPath?: string,
  options: ApplyToolkitIntegrationOptions = {},
): Promise<void> {
  if (!commandsDir && !bindingPath) {
    return;
  }

  // ConventionScanner has no TypeScript equivalent (the Python adapter is
  // pydantic-specific and does not port cleanly). See the upstream
  // apcore-toolkit README for the tri-language parity note.
  if (commandsDir) {
    logWarn("Convention scanning not available in the TypeScript toolkit");
  }

  if (bindingPath) {
    try {
      await loadBindingDisplayOverlay(bindingPath, options.allowedPrefixes);
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      logWarn(`apcore-toolkit: failed to load binding '${bindingPath}': ${msg}`);
    }
  }
}

/**
 * Parse a `.binding.yaml` (or directory thereof) and populate the module-level
 * `bindingDisplayMap` with resolved display overlay entries. Uses the
 * apcore-toolkit `BindingLoader` + `DisplayResolver` pipeline so the overlay
 * produced here is identical to what apcore-toolkit's registry-writer would
 * emit at scan time.
 */
async function loadBindingDisplayOverlay(
  bindingPath: string,
  allowedPrefixes?: string[],
): Promise<void> {
  const { BindingLoader, DisplayResolver } = await import("../toolkit/index.js");
  const loader = new BindingLoader();
  const scanned = loader.load(bindingPath);
  const resolver = new DisplayResolver();
  const resolved = resolver.resolve(scanned, { bindingPath });

  // Mirrors Python's RegistryWriter `allowed_prefixes` gate: any entry whose
  // `target:` path is outside the allowlist is dropped before its display
  // overlay reaches the runtime — the TS overlay path doesn't go through
  // RegistryWriter, so we apply the same check inline.
  const prefixes = allowedPrefixes && allowedPrefixes.length > 0 ? allowedPrefixes : null;
  const isTargetAllowed = (target: unknown): boolean => {
    if (!prefixes) return true;
    if (typeof target !== "string" || target.length === 0) return true;
    return prefixes.some((p) => target.startsWith(p));
  };

  for (const mod of resolved) {
    if (!mod || typeof mod !== "object") continue;
    const entry = mod as { moduleId?: unknown; metadata?: unknown; target?: unknown };
    const id = typeof entry.moduleId === "string" ? entry.moduleId : null;
    if (!id) continue;
    if (!isTargetAllowed(entry.target)) {
      logWarn(
        `apcore-toolkit: dropped binding entry '${id}' — target '${String(entry.target)}' ` +
          `is outside allowedPrefixes`,
      );
      continue;
    }
    const meta = (entry.metadata as Record<string, unknown> | undefined) ?? {};
    const display = meta.display;
    if (display && typeof display === "object" && !Array.isArray(display)) {
      bindingDisplayMap.set(id, display as Record<string, unknown>);
    }
  }
}

// ---------------------------------------------------------------------------
// main
// ---------------------------------------------------------------------------

/**
 * Parse argv and run the CLI. Handles top-level error catching and exit codes.
 */
export async function main(progName?: string): Promise<void> {
  try {
    const args = process.argv.slice(2);
    const reportOnly = args.length > 0 && args.every((arg) =>
      ["--help", "-h", "--all-options", "--man", "--version", "-V"].includes(arg));
    let config: Config | undefined;
    let registry = new CoreRegistry();
    if (!reportOnly) {
      registerConfigNamespace();
      try {
        config = Config.discover();
      } catch (error) {
        if (error instanceof ConfigNotFoundError) throw error;
        throw new ConfigError(error instanceof Error ? error.message : String(error));
      }
      const envRoot = process.env.APCORE_EXTENSIONS_ROOT;
      const cliRoot = argvOptionValue("--extensions-dir");
      if (cliRoot === "") throw new InvalidCliInputError("--extensions-dir must be a non-empty path");
      const override = cliRoot ?? (envRoot?.trim() ? envRoot : undefined);
      const root = override || config.get<string>("extensions.root") || "./extensions";
      const hasRootList = Boolean(config.get<readonly unknown[]>("extensions.roots")?.length);
      const defaultPath = path.resolve(config.projectRoot, "extensions");
      const resolved = override ? path.resolve(root) : config.resolvePath("extensions.root") ?? defaultPath;
      if (override || hasRootList || resolved !== defaultPath || existsSync(resolved)) {
        if ((override || !hasRootList) && !existsSync(resolved)) {
          throw new ConfigNotFoundError(`Extensions root does not exist: ${resolved}`);
        }
        const { createDiscoveryRegistry } = await import("../toolkit/discovery.js");
        registry = await createDiscoveryRegistry(override ? [resolved] : undefined, { config });
      }
    }
    const program = buildCliProgram({
      registry,
      progName,
      allOptions: hasVerboseFlag(),
      version: VERSION,
      description: `${progName ?? "apcore-cli"} — execute modules from the command line`,
    }, undefined, false, createHost(config, true), true);
    await program.parseAsync(process.argv);
  } catch (error: unknown) {
    if (error instanceof CommanderError) {
      // Commander already printed the error message
      exitWith(error.exitCode);
    }
    const code = exitCodeForError(error);
    if (error instanceof Error) {
      process.stderr.write(`Error: ${error.message}\n`);
    }
    exitWith(code);
  }
}
