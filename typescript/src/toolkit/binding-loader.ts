/**
 * BindingLoader — parse binding files for inspection or register their targets.
 *
 * The `load` entry point is the inverse of {@link YAMLWriter}. Runtime target
 * resolution runs only through the explicit registration entry points.
 *
 * This file adds the filesystem-reading entry point (`load(filePath)`) on
 * top of the runtime-neutral parsing in `binding-parser.ts`. Consumers that
 * only need to parse already-loaded documents (browsers, edge runtimes,
 * workers) should use {@link BindingParser} or {@link parseBindingDocument}
 * from `apcore-toolkit/browser` instead.
 */

import { requireExactRuntime } from "../internal/exact-numbers.js";
import * as fs from 'node:fs';
import * as path from 'node:path';
import { pathToFileURL } from 'node:url';
import { loadYamlParser } from "../internal/optional-yaml.js";
import { resolvePhysicalPath } from "../internal/realpath.js";
import {
  FunctionModule,
  jsonSchemaToTypeBox,
  toStrictSchema,
  type Context,
  type Module,
  type Registry,
} from 'apcore-js';
import {
  BindingLoadError,
  BindingParser,
  parseBindingDocument,
} from './binding-parser.js';
import {
  BindingInvalidTargetError,
  BindingNotCallableError,
  BindingFileInvalidError,
  BindingModuleNotFoundError,
  BindingCallableNotFoundError,
  BindingSchemaInferenceFailedError,
  BindingSchemaModeConflictError,
} from './errors.js';
import { assertOpenAiStrictCompatible } from './openai-strict.js';
import { resolveTarget } from './resolve-target.js';
import { isWithinDirectory } from './schema-loader.js';
import type { ScannedModule } from './types.js';

export interface RegisterBindingsOptions {
  /**
   * Optional allowlist of module-path prefixes for `resolveTarget`.
   * Rejects any target outside these prefixes with `BindingInvalidTargetError`
   * before dynamic import.
   */
  trustedPackagePrefixes?: readonly string[];
  /**
   * Optional custom callable/module resolver. When provided, overrides the
   * default `resolveTarget` dynamic import.
   */
  targetResolver?: (
    target: string,
    mod: ScannedModule,
  ) => Promise<((inputs: Record<string, unknown>, context: Context) => unknown) | Module>;
  /**
   * When `'strict'`, runs OpenAI Structured Outputs compatibility validation
   * via `toolkit/openai-strict.ts` (throwing `BINDING_STRICT_SCHEMA_INCOMPATIBLE`
   * on incompatible schemas) and converts schemas with Core's `toStrictSchema`.
   * Individual modules may also opt into strict mode via `metadata.auto_schema === 'strict'`.
   */
  autoSchema?: boolean | 'permissive' | 'strict';
  /**
   * Optional source file path for error diagnostics.
   */
  filePath?: string;
}

export interface LoadAndRegisterOptions extends RegisterBindingsOptions {
  strict?: boolean;
  recursive?: boolean;
  pattern?: string;
}

export interface BindingConfigLike {
  get(key: string, defaultValue?: unknown): unknown;
  resolvePathValue?(value: string): string;
}

function configuredString(value: unknown): string | undefined {
  return typeof value === 'string' && value.length > 0 ? value : undefined;
}

function readBindingYaml(filePath: string): unknown {
  const parser = loadYamlParser('apcore-kit/toolkit');
  const stat = fs.statSync(filePath);
  if (!stat.isFile()) throw new Error('path is not a regular file');
  if (stat.size > MAX_BINDING_FILE_SIZE) {
    throw new Error(`file too large: ${stat.size} bytes exceeds limit of ${MAX_BINDING_FILE_SIZE} bytes (16 MiB)`);
  }
  return parser.load(fs.readFileSync(filePath, 'utf-8'));
}

function isMapping(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === 'object' && !Array.isArray(value);
}

const SEMVER_RE =
  /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-((?:0|[1-9]\d*|\d*[A-Za-z-][0-9A-Za-z-]*)(?:\.(?:0|[1-9]\d*|\d*[A-Za-z-][0-9A-Za-z-]*))*))?(?:\+([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?$/;

function validateBindingLimits(entry: Record<string, unknown>, filePath: string, config?: BindingConfigLike | null): void {
  if (config == null) return;
  const moduleId = String(entry.module_id ?? '<unknown>');
  for (const field of ['description', 'documentation'] as const) {
    const key = `validation.binding.${field}_max_length`;
    const max = config.get(key);
    const value = entry[field];
    if (typeof max !== 'number' || !Number.isInteger(max) || max < 0 || typeof value !== 'string') continue;
    const length = Array.from(value).length;
    if (length > max) {
      throw new BindingFileInvalidError(filePath, `binding '${moduleId}' field '${field}' is ${length} characters, over the ${max} configured by ${key}`);
    }
  }
  const pattern = config.get('validation.binding.tags_pattern');
  if (typeof pattern === 'string' && pattern && Array.isArray(entry.tags)) {
    let regex: RegExp;
    try {
      regex = new RegExp(pattern);
    } catch (error) {
      throw new BindingFileInvalidError(filePath, `validation.binding.tags_pattern ${JSON.stringify(pattern)} does not compile`, { cause: error });
    }
    for (const tag of entry.tags) {
      if (typeof tag === 'string' && !regex.test(tag)) {
        throw new BindingFileInvalidError(filePath, `binding '${moduleId}' tag ${JSON.stringify(tag)} does not match validation.binding.tags_pattern ${JSON.stringify(pattern)}`);
      }
    }
  }
  if (config.get('validation.binding.version_require_semver') === true &&
      typeof entry.version === 'string' && !SEMVER_RE.test(entry.version)) {
    throw new BindingFileInvalidError(filePath, `binding '${moduleId}' version ${JSON.stringify(entry.version)} is not SemVer, required by validation.binding.version_require_semver`);
  }
}

function readReferencedSchemas(reference: unknown, filePath: string, config?: BindingConfigLike | null): Record<string, unknown> {
  if (typeof reference !== 'string' || reference.trim() === '' ||
      path.isAbsolute(reference) || path.win32.isAbsolute(reference) || /^[A-Za-z][A-Za-z0-9+.-]*:/.test(reference)) {
    throw new BindingFileInvalidError(filePath, 'schema_ref must be a non-empty relative file path');
  }
  const directory = resolvePhysicalPath(path.dirname(filePath));
  const allowed = [directory];
  const configured = configuredString(config?.get('schema.root'));
  const sibling = path.join(path.dirname(directory), 'schemas');
  const schemas = configured ? config?.resolvePathValue?.(configured) ?? path.resolve(configured) : sibling;
  if (fs.existsSync(schemas)) {
    const physical = resolvePhysicalPath(schemas);
    if (configured || physical === sibling) allowed.push(physical);
  }
  let candidate: string;
  try {
    candidate = resolvePhysicalPath(`${directory}${path.sep}${reference}`);
  } catch {
    throw new BindingFileInvalidError(filePath, 'Schema reference file is not available');
  }
  if (!allowed.some((root) => isWithinDirectory(root, candidate))) {
    throw new BindingFileInvalidError(filePath, 'Schema reference is outside the allowed directories');
  }
  let data: unknown;
  try {
    data = readBindingYaml(candidate);
  } catch {
    throw new BindingFileInvalidError(filePath, 'Schema reference could not be read or parsed as YAML');
  }
  if (!isMapping(data)) throw new BindingFileInvalidError(filePath, 'Schema reference must be a mapping');
  for (const key of ['input_schema', 'output_schema']) {
    if (key in data && !isMapping(data[key])) {
      throw new BindingFileInvalidError(filePath, `Schema reference field '${key}' must be a mapping`);
    }
  }
  return data;
}

type BindingCallable = (inputs: Record<string, unknown>, context: Context) => unknown;
type BindingResources = NonNullable<ConstructorParameters<typeof FunctionModule>[0]['resources']>;

function buildFunctionModule(
  mod: ScannedModule, execute: BindingCallable,
  input: Record<string, unknown>, output: Record<string, unknown>, resources?: BindingResources,
): FunctionModule {
  requireExactRuntime({ inputSchema: input, outputSchema: output });
  return new FunctionModule({
    moduleId: mod.moduleId,
    execute,
    inputSchema: jsonSchemaToTypeBox(input),
    outputSchema: jsonSchemaToTypeBox(output),
    description: mod.description || undefined,
    documentation: mod.documentation ?? null,
    tags: mod.tags.length > 0 ? [...mod.tags] : null,
    version: mod.version,
    annotations: mod.annotations ?? null,
    resources,
    metadata: mod.metadata ?? null,
    examples: mod.examples.length > 0 ? [...mod.examples] : null,
    display: mod.display ?? null,
  });
}

function isModuleObject(candidate: unknown): candidate is Module {
  return (
    candidate !== null &&
    typeof candidate === 'object' &&
    typeof (candidate as Record<string, unknown>)['execute'] === 'function'
  );
}

// Re-export the runtime-neutral surface so the default package entry
// (`apcore-toolkit`) continues to expose exactly the same symbols it did
// before the split — existing consumers (`nestjs-apcore` etc.) see no
// change — plus the new {@link BindingParser} and
// {@link parseBindingDocument} additions that are now also available.
export { BindingLoadError, BindingParser, parseBindingDocument } from './binding-parser.js';
export type { BindingLoadOptions } from './binding-parser.js';

/** Maximum file size (bytes) that BindingLoader will read — matches Rust SDK's 16 MiB cap. */
const MAX_BINDING_FILE_SIZE = 16 * 1024 * 1024; // 16 MiB

/** Maximum number of .binding.yaml files per directory scan — matches Rust SDK's cap. */
const MAX_BINDING_FILES_PER_DIR = 10_000;

// Cap on directory recursion depth in `_collectRecursive`. Symlink loops
// (`a -> b -> a`) are ruled out upstream — traversal never descends into a
// symlinked directory (see {@link entryKind}) — so this bounds worst-case
// stack usage on legitimately-deep *real* trees, and backstops any future
// change to that policy. 64 is well above any realistic `.binding.yaml`
// layout.
const MAX_RECURSION_DEPTH = 64;

/**
 * Default `pattern` for {@link BindingLoader.load} — the canonical
 * `bindings.pattern` default from apcore's `schemas/defaults.schema.json`.
 */
export const DEFAULT_BINDING_PATTERN = '*.binding.yaml';

/**
 * Match a file **name** against a binding `pattern`.
 *
 * The normative algorithm is specified in
 * `apcore-toolkit/docs/features/binding-loader.md#normative-matching-algorithm`
 * and pinned across the Python / TypeScript / Rust SDKs by
 * `conformance/fixtures/binding_pattern.json`. It is the standard two-pointer
 * glob match with single-star backtracking:
 *
 * - `*` matches zero or more characters, including `.`
 * - `?` matches exactly one character
 * - everything else is a literal, including `[`, `]`, `{`, `}`, `!`, `^`, `-`
 *   (no character classes, no brace expansion)
 * - matching is case-sensitive on every platform and applies no Unicode
 *   normalization
 *
 * Backtracking resumes only from the most recent `*`, which bounds the match
 * at O(pattern x name) — the naive "try every split point" recursion is
 * exponential on inputs such as `*a*a*a*a*b`, and patterns arrive from
 * configuration.
 *
 * Comparison is over Unicode **code points**: both inputs are expanded with
 * `Array.from` before indexing, because indexing a JavaScript string yields
 * UTF-16 code units and would let a single astral character be consumed by
 * two `?`s.
 *
 * @param pattern - The file-name pattern. Every string is valid: `/`, `\\`,
 *   `[`, `]`, `{` and `}` are literals, so an odd pattern simply matches no
 *   file name rather than being rejected.
 * @param name - A bare file name — never a path.
 */
export function matchesBindingPattern(pattern: string, name: string): boolean {
  const pat = Array.from(pattern);
  const nam = Array.from(name);
  let p = 0;
  let n = 0;
  let star = -1;
  let mark = 0;

  while (n < nam.length) {
    if (p < pat.length && pat[p] === '?') {
      p += 1;
      n += 1;
    } else if (p < pat.length && pat[p] === '*') {
      // Consume zero characters for now; remember where to resume.
      star = p;
      mark = n;
      p += 1;
    } else if (p < pat.length && pat[p] === nam[n]) {
      p += 1;
      n += 1;
    } else if (star >= 0) {
      // Let the most recent '*' eat one more character.
      p = star + 1;
      mark += 1;
      n = mark;
    } else {
      return false;
    }
  }

  // Trailing stars may match nothing.
  while (p < pat.length && pat[p] === '*') p += 1;

  return p === pat.length;
}

/**
 * Resolve what a directory entry actually is, for the spec's "Directories are
 * never candidates" rule.
 *
 * **Test the target, not the link.** The type check uses a *following*
 * `statSync`, never `Dirent.isFile()`: a `Dirent` reports on the link itself,
 * so a guard built on it silently drops every symlinked binding file — a
 * data-loss-shaped regression with no error. It also reports `false` for both
 * `isFile()` and `isDirectory()` on filesystems that return `DT_UNKNOWN`.
 *
 * **Following file symlinks is not following directory symlinks.** A symlink
 * whose target is a directory is neither selected nor descended into — that is
 * where cycles and tree escape live. Only a *real* directory yields `'dir'`.
 *
 * Returns `null` for anything that is neither: a broken symlink (the stat
 * throws), a symlink to a directory, or a fifo / socket / device. `null`
 * entries are skipped, never fatal.
 */
function entryKind(full: string, entry: fs.Dirent): 'file' | 'dir' | null {
  const isLink = entry.isSymbolicLink();
  let st: fs.Stats;
  try {
    st = fs.statSync(full);
  } catch {
    // Broken symlink, or the entry vanished between readdir and stat.
    return null;
  }
  if (st.isFile()) return 'file';
  if (st.isDirectory()) return isLink ? null : 'dir';
  return null;
}

/**
 * Loads `.binding.yaml` files into `ScannedModule` objects.
 *
 * Extends {@link BindingParser} so `loadData(data)` (runtime-neutral parsing
 * of pre-loaded documents) is also available on every `BindingLoader`
 * instance — the class hierarchy mirrors the Python SDK's
 * `BindingLoader.load_data` method.
 *
 * @example
 * ```ts
 * const loader = new BindingLoader();
 * const modules = loader.load('./bindings');
 * const strict = loader.load('foo.binding.yaml', true, false);
 * ```
 */
export class BindingLoader extends BindingParser {
  private readonly _trustedPackagePrefixes?: readonly string[];

  constructor(options: Pick<RegisterBindingsOptions, 'trustedPackagePrefixes'> = {}) {
    super();
    this._trustedPackagePrefixes = options.trustedPackagePrefixes && [...options.trustedPackagePrefixes];
  }

  /** Load and validate every registration in one declaration before publishing it. */
  async loadBindings(
    filePath: string,
    registry: Registry,
    config?: BindingConfigLike | null,
  ): Promise<FunctionModule[]> {
    let raw: unknown;
    try {
      raw = readBindingYaml(filePath);
    } catch (error) {
      throw new BindingFileInvalidError(filePath, String(error));
    }
    if (!isMapping(raw)) {
      throw new BindingFileInvalidError(filePath, 'Top-level must be a mapping');
    }
    if (!Array.isArray(raw.bindings)) {
      throw new BindingFileInvalidError(filePath, "Missing or invalid top-level key 'bindings'");
    }
    const declarations = raw.bindings.map((entry) => {
      if (!isMapping(entry)) throw new BindingFileInvalidError(filePath, 'Binding entry must be a mapping');
      validateBindingLimits(entry, filePath, config);
      const { auto_schema: autoSchema, schema_ref: schemaRef, resources, ...descriptive } = entry;
      const modes: string[] = [];
      if ('auto_schema' in entry) {
        if (![true, false, 'true', 'permissive', 'strict'].some((value) => value === autoSchema)) {
          throw new BindingFileInvalidError(filePath, "auto_schema must be true, false, 'true', 'permissive', or 'strict'");
        }
        modes.push('auto_schema');
      }
      if ('input_schema' in descriptive || 'output_schema' in descriptive) {
        if (!isMapping(descriptive.input_schema) || !isMapping(descriptive.output_schema)) {
          throw new BindingFileInvalidError(filePath, 'input_schema and output_schema must be provided as mappings together');
        }
        modes.push('input_schema/output_schema');
      }
      if ('schema_ref' in entry) modes.push('schema_ref');
      if (modes.length > 1) throw new BindingSchemaModeConflictError(String(entry.module_id), modes, filePath);
      if ('display' in entry && !isMapping(entry.display)) {
        throw new BindingFileInvalidError(filePath, 'display must be a mapping');
      }
      if (resources !== undefined && !isMapping(resources)) {
        throw new BindingFileInvalidError(filePath, 'resources must be a mapping');
      }
      return { descriptive, autoSchema, schemaRef, mode: modes[0], resources: resources as BindingResources | undefined };
    });
    let scanned: ScannedModule[];
    try {
      scanned = parseBindingDocument({ ...raw, bindings: declarations.map((entry) => entry.descriptive) }, {}, filePath);
    } catch (error) {
      if (!(error instanceof BindingLoadError)) throw error;
      throw new BindingFileInvalidError(filePath, error.reason, { cause: error });
    }

    const prepared: FunctionModule[] = [];
    for (const [index, mod] of scanned.entries()) {
      const binding = declarations[index]!;
      if (binding.autoSchema === false) {
        throw new BindingSchemaInferenceFailedError(mod.target, mod.moduleId, filePath);
      }
      let input = mod.inputSchema;
      let output = mod.outputSchema;
      if (binding.mode === 'schema_ref') {
        const referenced = readReferencedSchemas(binding.schemaRef, filePath, config);
        input = (referenced.input_schema as Record<string, unknown> | undefined) ?? {};
        output = (referenced.output_schema as Record<string, unknown> | undefined) ?? {};
      }
      const { callable, module, symbol } = await this._resolveRegistrationTarget(mod.target, filePath);
      if (binding.mode !== 'schema_ref' && binding.mode !== 'input_schema/output_schema') {
        const inferredInput = module.inputSchema ?? module[`${symbol}InputSchema`];
        const inferredOutput = module.outputSchema ?? module[`${symbol}OutputSchema`];
        const isSchema = (value: unknown): value is Record<string, unknown> =>
          isMapping(value) && (Symbol.for('TypeBox.Kind') in value || 'type' in value || 'properties' in value);
        if (!isSchema(inferredInput) || !isSchema(inferredOutput)) {
          throw new BindingSchemaInferenceFailedError(mod.target, mod.moduleId, filePath);
        }
        input = inferredInput;
        output = inferredOutput;
      }
      if (binding.autoSchema === 'strict') {
        assertOpenAiStrictCompatible(input, { moduleId: mod.moduleId, side: 'input', filePath });
        assertOpenAiStrictCompatible(output, { moduleId: mod.moduleId, side: 'output', filePath });
        input = toStrictSchema(input);
        output = toStrictSchema(output);
      }
      prepared.push(buildFunctionModule(mod, callable, input, output, binding.resources));
    }
    for (const item of prepared) await registry.register(item.moduleId, item);
    return prepared;
  }

  /** Scan only the selected directory using values from the supplied host configuration. */
  async loadBindingDir(
    directory: string | undefined,
    registry: Registry,
    pattern?: string,
    config?: BindingConfigLike | null,
  ): Promise<FunctionModule[]> {
    const configured = configuredString(config?.get('bindings.dir')) ?? './bindings';
    const selected = directory ?? config?.resolvePathValue?.(configured) ?? configured;
    const physical = resolvePhysicalPath(selected);
    if (!fs.statSync(physical, { throwIfNoEntry: false })?.isDirectory()) {
      throw new BindingFileInvalidError(selected, 'Directory does not exist');
    }
    const effectivePattern = pattern ?? configuredString(config?.get('bindings.pattern')) ?? DEFAULT_BINDING_PATTERN;
    const files = fs.readdirSync(physical, { withFileTypes: true })
      .filter((entry) => matchesBindingPattern(effectivePattern, entry.name) && entryKind(path.join(physical, entry.name), entry) === 'file')
      .map((entry) => entry.name).sort();
    if (files.length > MAX_BINDING_FILES_PER_DIR) {
      throw new BindingFileInvalidError(selected, `Too many binding files (limit ${MAX_BINDING_FILES_PER_DIR})`);
    }
    const modules: FunctionModule[] = [];
    for (const file of files) modules.push(...await this.loadBindings(path.join(physical, file), registry, config));
    return modules;
  }

  /** Resolve a callable from a trusted binding target without registering it. */
  async resolveTarget(target: string): Promise<BindingCallable> {
    return (await this._resolveRegistrationTarget(target)).callable;
  }

  private async _resolveRegistrationTarget(target: string, filePath?: string): Promise<{
    callable: BindingCallable;
    module: Record<string, unknown>;
    symbol: string;
  }> {
    if (typeof target !== 'string') throw new BindingInvalidTargetError(String(target));
    const colon = target.lastIndexOf(':');
    const rawPath = target.slice(0, colon);
    const symbol = target.slice(colon + 1);
    const components = symbol.split('.');
    const ambiguousSpecifier = rawPath.includes(':') &&
      !/^node:[a-z][a-z0-9_/-]*$/.test(rawPath) && !path.isAbsolute(rawPath);
    if (colon < 1 || ambiguousSpecifier || rawPath.split(/[\\/]/).includes('..') ||
        symbol.includes('/') || symbol.includes('\\') || components.length > 2 || components.some((part) => !part)) {
      throw new BindingInvalidTargetError(target);
    }
    if (this._trustedPackagePrefixes && !this._trustedPackagePrefixes.some((prefix) => rawPath.startsWith(prefix))) {
      throw new BindingInvalidTargetError(target, 'Target does not match the trusted package prefixes');
    }
    const nativePath = rawPath.startsWith('.')
      ? path.resolve(filePath === undefined ? process.cwd() : path.dirname(filePath), rawPath)
      : rawPath;
    let module: Record<string, unknown>;
    try {
      module = await import(path.isAbsolute(nativePath) ? pathToFileURL(nativePath).href : nativePath);
    } catch (cause) {
      throw new BindingModuleNotFoundError(rawPath, { cause });
    }
    const [name, method] = components as [string, string?];
    let resolved = module[name];
    if (resolved == null) throw new BindingCallableNotFoundError(rawPath, name);
    if (method) {
      if (typeof resolved !== 'function') throw new BindingNotCallableError(target);
      let instance: Record<string, unknown>;
      try {
        instance = new (resolved as new () => Record<string, unknown>)();
      } catch (cause) {
        throw new BindingNotCallableError(target, { cause });
      }
      const member = instance[method];
      if (member == null) throw new BindingCallableNotFoundError(rawPath, symbol);
      if (typeof member !== 'function') throw new BindingNotCallableError(target);
      resolved = member.bind(instance);
    }
    if (typeof resolved !== 'function') throw new BindingNotCallableError(target);
    return { callable: resolved as BindingCallable, module, symbol };
  }

  /**
   * Load one file, or every file in a directory whose **name** matches
   * `pattern`.
   *
   * `recursive` and `pattern` are orthogonal: `recursive` governs *which
   * directories are traversed*, `pattern` governs *which file names match* at
   * whatever depth traversal reached. The caller never writes a `**\/` prefix
   * and the loader never synthesises one.
   *
   * @param filePath - Path to a single `.binding.yaml` file or a directory.
   * @param strict - When `true`, also require `input_schema` and `output_schema`. Default: `false`.
   * @param recursive - When `true`, recurse into subdirectories. Default: `false`.
   * @param pattern - File-name pattern; see {@link matchesBindingPattern}.
   *   Default: {@link DEFAULT_BINDING_PATTERN}. Ignored when `filePath` names
   *   a file — a caller that explicitly names one file has already made the
   *   selection.
   * @throws {BindingLoadError} when the path is missing, YAML is malformed,
   *   or any document or entry fails validation. Every string is a valid pattern.
   */
  load(
    filePath: string,
    strict?: boolean,
    recursive?: boolean,
    pattern?: string,
  ): ScannedModule[] {
    strict = strict ?? false;
    recursive = recursive ?? false;
    const namePattern = pattern ?? DEFAULT_BINDING_PATTERN;

    // No pattern validation: every string is a valid pattern and the loader
    // never raises on one for syntactic reasons, matching apcore's Algorithm
    // A25 requirement 2 (PROTOCOL_SPEC §9.2.3) and §5.12.6 clause 6. `/` and
    // `\\` are literals, so a pattern carrying one matches no file name.
    let stat: fs.Stats;
    try {
      stat = fs.statSync(filePath);
    } catch (exc) {
      const code = (exc as NodeJS.ErrnoException).code;
      const reason =
        code === 'ENOENT'
          ? 'path does not exist'
          : `cannot stat path (${code ?? 'unknown'})`;
      throw new BindingLoadError({ reason, filePath });
    }

    let files: string[];
    if (stat.isFile()) {
      files = [filePath];
    } else if (stat.isDirectory()) {
      if (recursive) {
        files = this._collectRecursive(filePath, namePattern).sort();
      } else {
        // Guard on entry type so a *directory* whose name matches the pattern
        // is never a candidate (spec: "Directories are never candidates").
        // Filtering on name alone would select it and then die at read time
        // with EISDIR — the exact three-way divergence fixture case 037 pins.
        // {@link entryKind} stats through symlinks, so a symlinked binding
        // file is still selected (case 040) while a symlinked directory is
        // not (case 041).
        let dirEntries: fs.Dirent[];
        try {
          dirEntries = fs.readdirSync(filePath, { withFileTypes: true });
        } catch (exc) {
          throw new BindingLoadError({
            reason: `failed to read directory: ${(exc as Error).message}`,
            filePath,
          });
        }
        files = dirEntries
          .filter(
            (e) =>
              matchesBindingPattern(namePattern, e.name) &&
              entryKind(path.join(filePath, e.name), e) === 'file',
          )
          .map((e) => e.name)
          .sort()
          .map((f) => path.join(filePath, f));
      }
      // Enforce the per-directory file-count cap on the merged list so the
      // recursive branch is bounded too. Rust and Python apply the cap
      // unconditionally; the previous TypeScript implementation only
      // checked the non-recursive branch (A-D-013).
      if (files.length > MAX_BINDING_FILES_PER_DIR) {
        throw new BindingLoadError({
          reason: `too many files in directory: ${files.length} exceeds limit of ${MAX_BINDING_FILES_PER_DIR}`,
          filePath,
        });
      }
    } else {
      throw new BindingLoadError({
        reason: 'path is neither a file nor a directory',
        filePath,
      });
    }

    const modules: ScannedModule[] = [];
    for (const f of files) {
      // Enforce per-file size cap before reading
      let fileStat: fs.Stats;
      try {
        fileStat = fs.statSync(f);
      } catch (exc) {
        throw new BindingLoadError({
          reason: `failed to stat file: ${(exc as Error).message}`,
          filePath: f,
        });
      }
      if (fileStat.size > MAX_BINDING_FILE_SIZE) {
        throw new BindingLoadError({
          reason: `file too large: ${fileStat.size} bytes exceeds limit of ${MAX_BINDING_FILE_SIZE} bytes (16 MiB)`,
          filePath: f,
        });
      }
      let content: string;
      try {
        content = fs.readFileSync(f, 'utf-8');
      } catch (exc) {
        throw new BindingLoadError({
          reason: `failed to read file: ${(exc as Error).message}`,
          filePath: f,
        });
      }
      let raw: unknown;
      try {
        raw = loadYamlParser("apcore-kit/toolkit").load(content);
      } catch (exc) {
        throw new BindingLoadError({
          reason: `failed to parse YAML: ${(exc as Error).message}`,
          filePath: f,
        });
      }
      if (raw == null) {
        console.warn(`BindingLoader: ${f} is empty, skipping`);
        continue;
      }
      modules.push(...parseBindingDocument(raw, { strict }, f));
    }
    return modules;
  }

  /**
   * Recursively collect files under `dir` whose **name** matches `pattern`
   * (directory names are never matched — traversal depth is this method's
   * job, name selection is `pattern`'s). Entry types are resolved by the
   * shared {@link entryKind}, so directories are never candidates, symlinked
   * files are followed and symlinked directories are not descended into —
   * identically in both branches — and recursion is capped at
   * {@link MAX_RECURSION_DEPTH}. Permission errors (`EACCES`/`EPERM`) on an
   * individual subdirectory are swallowed with a warning so one unreadable
   * subtree does not abort loading of the rest; all other `readdirSync`
   * failures (e.g. `EMFILE`, `ENOTDIR`) are wrapped in {@link BindingLoadError}
   * and thrown so systemic problems are not silently turned into partial
   * loads.
   */
  private _collectRecursive(dir: string, pattern: string, depth = 0): string[] {
    if (depth > MAX_RECURSION_DEPTH) {
      console.warn(
        `BindingLoader: max recursion depth (${MAX_RECURSION_DEPTH}) reached at ${dir}; stopping descent.`,
      );
      return [];
    }
    let entries: fs.Dirent[];
    try {
      entries = fs.readdirSync(dir, { withFileTypes: true });
    } catch (exc) {
      const code = (exc as NodeJS.ErrnoException).code;
      if (code === 'EACCES' || code === 'EPERM') {
        console.warn(
          `BindingLoader: cannot read ${dir}: ${(exc as Error).message}; skipping`,
        );
        return [];
      }
      throw new BindingLoadError({
        reason: `failed to read directory: ${(exc as Error).message}`,
        filePath: dir,
      });
    }
    const results: string[] = [];
    for (const entry of entries) {
      const full = path.join(dir, entry.name);
      const kind = entryKind(full, entry);
      if (kind === 'dir') {
        // A directory is descended into, never matched against `pattern` —
        // depth is this method's job, name selection is `pattern`'s.
        results.push(...this._collectRecursive(full, pattern, depth + 1));
      } else if (kind === 'file' && matchesBindingPattern(pattern, entry.name)) {
        results.push(full);
      }
    }
    return results;
  }

  /**
   * Trusted direct registration entry point: resolves callable targets for
   * parsed `ScannedModule` entries, validates OpenAI strict-mode compatibility
   * when `autoSchema === 'strict'` (emitting `BINDING_STRICT_SCHEMA_INCOMPATIBLE`
   * with zero `mcp` dependency), and registers each module into `registry`.
   *
   * Prepares all modules before mutating `registry` so validation or resolution
   * failures abort cleanly without partial registration.
   */
  async registerBindings(
    modules: readonly ScannedModule[],
    registry: Registry,
    options: RegisterBindingsOptions = {},
  ): Promise<Module[]> {
    const prepared: Array<[string, Module]> = [];

    for (const mod of modules) {
      const effectiveAutoSchema =
        options.autoSchema ??
        (mod.metadata?.['auto_schema'] as boolean | 'permissive' | 'strict' | undefined);

      let inputJsonSchema: Record<string, unknown> = mod.inputSchema ?? {
        type: 'object',
        properties: {},
      };
      let outputJsonSchema: Record<string, unknown> = mod.outputSchema ?? {
        type: 'object',
        properties: {},
      };

      if (effectiveAutoSchema === 'strict') {
        assertOpenAiStrictCompatible(inputJsonSchema, {
          moduleId: mod.moduleId,
          side: 'input',
          filePath: options.filePath,
        });
        assertOpenAiStrictCompatible(outputJsonSchema, {
          moduleId: mod.moduleId,
          side: 'output',
          filePath: options.filePath,
        });
        inputJsonSchema = toStrictSchema(inputJsonSchema);
        outputJsonSchema = toStrictSchema(outputJsonSchema);
      }

      let resolvedTarget: unknown;
      if (options.targetResolver) {
        resolvedTarget = await options.targetResolver(mod.target, mod);
      } else {
        const lastColon = mod.target.lastIndexOf(':');
        if (lastColon === -1) {
          throw new BindingInvalidTargetError(
            mod.target,
            'Expected "module/path:exportName"',
          );
        }
        const modulePath = mod.target.slice(0, lastColon);
        if (
          options.trustedPackagePrefixes &&
          options.trustedPackagePrefixes.length > 0 &&
          !options.trustedPackagePrefixes.some((prefix) => modulePath.startsWith(prefix))
        ) {
          throw new BindingInvalidTargetError(
            mod.target,
            `Target module '${modulePath}' is not under any trustedPackagePrefixes`,
          );
        }
        try {
          resolvedTarget = await resolveTarget(mod.target);
        } catch (err) {
          throw new BindingInvalidTargetError(
            mod.target,
            err instanceof Error ? err.message : String(err),
            { cause: err },
          );
        }
      }

      if (isModuleObject(resolvedTarget)) {
        requireExactRuntime(resolvedTarget);
        prepared.push([mod.moduleId, resolvedTarget]);
        continue;
      }

      if (typeof resolvedTarget !== 'function') {
        throw new BindingNotCallableError(mod.target);
      }

      const fnModule = buildFunctionModule(mod, resolvedTarget as BindingCallable, inputJsonSchema, outputJsonSchema);
      prepared.push([mod.moduleId, fnModule]);
    }

    const registered: Module[] = [];
    for (const [moduleId, instance] of prepared) {
      await registry.register(moduleId, instance);
      registered.push(instance);
    }
    return registered;
  }

  /**
   * Convenience trusted entry point combining metadata scan (`load`) and
   * direct registration (`registerBindings`).
   */
  async loadAndRegister(
    filePath: string,
    registry: Registry,
    options: LoadAndRegisterOptions = {},
  ): Promise<Module[]> {
    const scanned = this.load(
      filePath,
      options.strict,
      options.recursive,
      options.pattern,
    );
    return this.registerBindings(scanned, registry, {
      ...options,
      filePath: options.filePath ?? filePath,
    });
  }
}
