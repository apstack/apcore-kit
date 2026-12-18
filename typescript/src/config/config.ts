/**
 * In-memory and YAML/ENV Configuration Bus for `apcore-kit/config`.
 * Depends strictly on `apcore-js` (zero runtime/ops/toolkit/surface imports).
 */

import fs from "node:fs";
import { homedir } from "node:os";
import path from "node:path";
import { loadYamlParser } from "../internal/optional-yaml.js";
import {
  negotiateDocumentVersion,
} from 'apcore-js';
import { ConfigError, ConfigEnvMapConflictError, ConfigEnvPrefixConflictError, ConfigNamespaceDuplicateError, ConfigNamespaceReservedError, ConfigNotFoundError } from './errors.js';
import { PATH_TYPED_CONFIG_KEYS, collectUndeclaredFrameworkKeys } from "./config-key-surface.js";

interface NamespaceRegistration {
  name: string;
  envPrefix: string;
  defaults: Record<string, unknown>;
  hasSchema: boolean;
  envStyle: "nested" | "flat" | "auto";
  maxDepth: number;
  envMap: Record<string, string>;
}

const GLOBAL_NS_REGISTRY = new Map<string, NamespaceRegistration>();
const GLOBAL_ENV_MAP = new Map<string, string>();
const DEFAULT_ENV_DEPTH = 5;

export interface ConfigNamespaceOptions {
  name: string;
  schema?: object | string | null;
  envPrefix?: string | null;
  defaults?: Record<string, unknown> | null;
  envStyle?: string | null;
  maxDepth?: number | null;
  envMap?: Record<string, string> | null;
}

export interface ConfigLoadOptions {
  filePath?: string;
  env?: Record<string, string | undefined>;
  allowUnknownNamespaces?: boolean;
  projectRoot?: string;
}

const RESERVED_NAMESPACES = new Set([
  "_config",
  "apcore",
  "obs",
  "acl",
  "bindings",
  "executor",
  "extensions",
  "id_map",
  "logging",
  "observability",
  "pipeline",
  "project",
  "schema",
  "security",
  "stream",
  "sys_modules",
  "validation",
  "version",
]);

const DEFAULT_DATA: Readonly<Record<string, unknown>> = Object.freeze({
  extensions: Object.freeze({
    root: "./extensions",
    auto_discover: true,
    max_depth: 8,
    follow_symlinks: false,
  }),
  schema: Object.freeze({
    root: "./schemas",
    strategy: "yaml_first",
    max_ref_depth: 32,
  }),
  acl: Object.freeze({
    root: "./acl",
    default_effect: "deny",
  }),
  executor: Object.freeze({
    default_timeout: 30_000,
    global_timeout: 60_000,
    max_call_depth: 32,
    max_module_repeat: 3,
  }),
  sys_modules: Object.freeze({
    enabled: false,
  }),
  observability: Object.freeze({
    tracing: Object.freeze({
      enabled: false,
      sampling_rate: 1.0,
      strategy: "full",
      exporter: "stdout",
      otlp_endpoint: null,
    }),
    metrics: Object.freeze({ enabled: false }),
  }),
  stream: Object.freeze({
    max_merge_depth: 32,
  }),
  validation: Object.freeze({
    binding: Object.freeze({ version_require_semver: false }),
  }),
  bindings: Object.freeze({
    dir: "./bindings",
    pattern: "*.binding.yaml",
  }),
});

function isPlainObject(v: unknown): v is Record<string, unknown> {
  return typeof v === "object" && v !== null && !Array.isArray(v);
}

function deepClone<T>(value: T): T {
  if (Array.isArray(value)) {
    return value.map((item) => deepClone(item)) as unknown as T;
  }
  if (isPlainObject(value)) {
    const out: Record<string, unknown> = {};
    for (const [k, v] of Object.entries(value)) {
      if (k === "__proto__" || k === "constructor" || k === "prototype") continue;
      out[k] = deepClone(v);
    }
    return out as T;
  }
  return value;
}

function deepMerge(target: Record<string, unknown>, source: Record<string, unknown>): Record<string, unknown> {
  const result = deepClone(target);
  for (const [k, v] of Object.entries(source)) {
    if (k === "__proto__" || k === "constructor" || k === "prototype") continue;
    if (isPlainObject(v) && isPlainObject(result[k])) {
      result[k] = deepMerge(result[k] as Record<string, unknown>, v);
    } else {
      result[k] = deepClone(v);
    }
  }
  return result;
}

function parseEnvScalar(raw: string): unknown {
  const trimmed = raw.trim();
  if (trimmed === "true") return true;
  if (trimmed === "false") return false;
  if (trimmed === "null") return null;
  if (/^-?\d+$/.test(trimmed)) {
    const n = Number(trimmed);
    if (Number.isSafeInteger(n)) return n;
  }
  if (/^-?\d+\.\d+$/.test(trimmed)) {
    const n = Number(trimmed);
    if (Number.isFinite(n)) return n;
  }
  return raw;
}

function resolveEnvironmentKey(suffix: string): string {
  return suffix.toLowerCase().split("__").map((segment) => segment.replaceAll("_", ".")).join("_");
}

function matchDefaultPath(suffix: string, defaults: Record<string, unknown>, depth: number): string | undefined {
  if (Object.hasOwn(defaults, suffix)) return suffix;
  if (depth <= 1) return undefined;
  for (const [key, value] of Object.entries(defaults)) {
    if (!isPlainObject(value) || !suffix.startsWith(`${key}_`)) continue;
    const rest = matchDefaultPath(suffix.slice(key.length + 1), value, depth - 1);
    if (rest !== undefined) return `${key}.${rest}`;
  }
  return undefined;
}

function resolveNamespaceEnvKey(suffix: string, registration: NamespaceRegistration): string {
  const lower = suffix.toLowerCase();
  if (registration.envStyle === "flat") return lower;
  if (registration.envStyle === "auto") {
    const matching = matchDefaultPath(lower, registration.defaults, registration.maxDepth);
    if (matching !== undefined) return matching;
  }
  let remaining = registration.maxDepth - 1;
  return lower.replace(/__|_/g, (token) => {
    if (token === "__" || remaining === 0) return "_";
    remaining -= 1;
    return ".";
  })
    .replace(/^\.+|\.+$/g, "");
}

function isSafeConfigPath(key: string): boolean {
  return key.split(".").every((part) => part && !["__proto__", "constructor", "prototype"].includes(part));
}

for (const [name, envPrefix] of [
  ["observability", "APCORE_OBSERVABILITY"],
  ["sys_modules", "APCORE_SYS"],
  ["obs", "APCORE_OBS"],
] as const) {
  GLOBAL_NS_REGISTRY.set(name, {
    name,
    envPrefix,
    defaults: deepClone((DEFAULT_DATA[name] ?? {}) as Record<string, unknown>),
    hasSchema: true,
    envStyle: "auto",
    maxDepth: DEFAULT_ENV_DEPTH,
    envMap: {},
  });
}

function mappedNamespaceOwner(envKey: string): string | undefined {
  return [...GLOBAL_NS_REGISTRY.values()].find((entry) => Object.hasOwn(entry.envMap, envKey))?.name;
}

export class Config {
  private _data: Record<string, unknown>;
  private _declared: Record<string, unknown>;
  private _runtimeConfigured = new Set<string>();
  private readonly _namespaces = new Map<string, Record<string, unknown>>();
  private readonly _projectRoot: string;
  private _sourcePath: string | null = null;
  private _reloadOptions: ConfigLoadOptions | null = null;
  private _validateOnLoad = true;
  private _namespaceMode = false;

  constructor(data?: Record<string, unknown>, projectRoot?: string) {
    const incoming = deepClone(data ?? {});
    const framework = incoming.apcore;
    if (isPlainObject(framework)) {
      this._namespaceMode = true;
      this._declared = deepMerge(incoming, framework);
    } else {
      this._declared = incoming;
    }
    this._data = deepMerge(DEFAULT_DATA as Record<string, unknown>, this._declared);
    this._projectRoot = path.resolve(projectRoot ?? process.cwd());
  }

  private _readNested(root: Record<string, unknown>, dotted: string): unknown {
    let cur: unknown = root;
    for (const part of dotted.split(".")) {
      if (!isPlainObject(cur) || !(part in cur)) return undefined;
      cur = cur[part];
    }
    return cur;
  }

  /** Return a value only if it was explicitly declared in the authored document/data (excluding defaults). */
  getDeclared<T = unknown>(key: string): T | undefined {
    const direct = this._readNested(this._declared, key);
    if (direct !== undefined) return direct as T;
    if (this._namespaceMode) {
      const nsVal = this._readNested(this._declared, `apcore.${key}`);
      if (nsVal !== undefined) return nsVal as T;
    }
    return undefined;
  }

  /**
   * Read a value that was declared in the document, written by the environment,
   * or set programmatically, excluding SDK defaults merged beneath it.
   *
   * Mirrors Python's `_get_configured` and Rust's declared+set view: env
   * overrides and `Config.set()` count as configuration even though they are
   * not part of the authored document snapshot.
   */
  getConfigured<T = unknown>(key: string): T | undefined {
    const paths = this._namespaceMode ? [key, `apcore.${key}`] : [key];
    for (const candidate of paths) {
      const configured = this._readNested(this._declared, candidate) !== undefined ||
        [...this._runtimeConfigured].some((changed) =>
          candidate === changed ||
          candidate.startsWith(`${changed}.`) ||
          changed.startsWith(`${candidate}.`),
        );
      if (configured) {
        return this._readNested(this._data, candidate) as T | undefined;
      }
    }
    return undefined;
  }

  /**
   * Register a host namespace. Supports both Kit's positional form and the
   * legacy Core object form used by downstream surface packages.
   */
  static registerNamespace(
    nameOrOptions: string | ConfigNamespaceOptions,
    defaults: Record<string, unknown> = {},
  ): void {
    const options: ConfigNamespaceOptions =
      typeof nameOrOptions === "string"
        ? { name: nameOrOptions, defaults }
        : nameOrOptions;
    const name = options.name;
    if (!name || typeof name !== "string") {
      throw new ConfigError("Namespace registration requires a non-empty name");
    }
    if (RESERVED_NAMESPACES.has(name)) {
      throw new ConfigNamespaceReservedError(name);
    }
    const envPrefix = options.envPrefix ?? name.toUpperCase().replace(/-/g, "_");
    if (envPrefix === "APCORE") {
      throw new ConfigNamespaceReservedError(name);
    }
    if (GLOBAL_NS_REGISTRY.has(name)) {
      const existing = GLOBAL_NS_REGISTRY.get(name)!;
      if (existing.envPrefix !== envPrefix) {
        throw new ConfigNamespaceDuplicateError(name);
      }
      return;
    }
    if ([...GLOBAL_NS_REGISTRY.values()].some((entry) => entry.envPrefix === envPrefix)) {
      throw new ConfigEnvPrefixConflictError(envPrefix);
    }
    const envStyle = options.envStyle ?? "auto";
    const maxDepth = options.maxDepth ?? DEFAULT_ENV_DEPTH;
    if (!["auto", "flat", "nested"].includes(envStyle) || !Number.isSafeInteger(maxDepth) || maxDepth < 1) {
      throw new ConfigError(`Invalid environment dispatch options for namespace '${name}'`);
    }
    const envMap = { ...options.envMap };
    for (const envKey of Object.keys(envMap)) {
      const owner = mappedNamespaceOwner(envKey) ?? (GLOBAL_ENV_MAP.has(envKey) ? "global" : undefined);
      if (owner !== undefined) throw new ConfigEnvMapConflictError(envKey, owner);
    }
    GLOBAL_NS_REGISTRY.set(name, {
      name,
      envPrefix,
      defaults: { ...(options.defaults ?? {}) },
      hasSchema: options.schema != null,
      envStyle: envStyle === "flat" || envStyle === "nested" ? envStyle : "auto",
      maxDepth,
      envMap,
    });
  }

  static envMap(mapping: Record<string, string>): void {
    const entries = Object.entries(mapping);
    for (const [key, value] of entries) {
      const existing = GLOBAL_ENV_MAP.get(key);
      const owner = mappedNamespaceOwner(key) ?? (existing !== undefined && existing !== value ? "global" : undefined);
      if (owner !== undefined) throw new ConfigEnvMapConflictError(key, owner);
    }
    for (const [key, value] of entries) GLOBAL_ENV_MAP.set(key, value);
  }

  static registeredNamespaces(): Array<{
    name: string;
    envPrefix: string | null;
    hasSchema: boolean;
  }> {
    return Array.from(GLOBAL_NS_REGISTRY.values()).map((entry) => ({
      name: entry.name,
      envPrefix: entry.envPrefix,
      hasSchema: entry.hasSchema,
    }));
  }

  static pathTypedKeys(): ReadonlySet<string> {
    return new Set(PATH_TYPED_CONFIG_KEYS);
  }

  get projectRoot(): string {
    return this._projectRoot;
  }

  /** File this configuration was loaded from, or `null` for defaults/env only. */
  get sourcePath(): string | null {
    return this._sourcePath;
  }

  resolvePath(key: string): string | undefined {
    const raw = this.get<string>(key);
    if (typeof raw !== "string" || !raw) return undefined;
    return this.resolvePathValue(raw);
  }

  /** Resolve a path value obtained from configuration, including list entries. */
  resolvePathValue(raw: string): string {
    if (!raw) throw new ConfigError("Cannot resolve an empty filesystem path");
    if (path.isAbsolute(raw)) return raw;
    const segments = raw.split(process.platform === "win32" ? /[\\/]/ : /\//);
    const preserve = segments.includes("..") || segments.slice(1).includes(".") || segments.at(-1) === "";
    if (!preserve) return path.resolve(this._projectRoot, raw);
    const separator = this._projectRoot.endsWith("/") || this._projectRoot.endsWith("\\") ? "" : "/";
    return `${this._projectRoot}${separator}${raw}`;
  }

  static discover(options: { validate?: boolean } = {}): Config {
    if (process.env.APCORE_CONFIG_FILE) return Config.load(process.env.APCORE_CONFIG_FILE, options);
    const local = ["project.yaml", "project.yml", "apcore.yaml", "apcore.yml"].find((name) => fs.existsSync(name));
    if (local) return Config.load(local, options);
    const home = homedir();
    const modern = process.platform === "darwin"
      ? path.join(home, "Library", "Application Support", "apcore", "config.yaml")
      : path.join(home, ".config", "apcore", "config.yaml");
    const user = [modern, path.join(home, ".apcore", "config.yaml")].find((name) => fs.existsSync(name));
    return Config.load({ filePath: user, projectRoot: process.cwd() }, options);
  }

  static load(
    optionsOrPath: ConfigLoadOptions | string = {},
    legacyOptions: { validate?: boolean } = {},
  ): Config {
    const options: ConfigLoadOptions =
      typeof optionsOrPath === "string"
        ? { filePath: optionsOrPath }
        : optionsOrPath;
    const env = options.env ?? process.env;
    const resolvedPath = options.filePath ?? env.APCORE_CONFIG_FILE;
    let doc: Record<string, unknown> = {};
    let projectRoot = options.projectRoot ?? process.cwd();

    if (resolvedPath) {
      const absPath = path.resolve(resolvedPath);
      if (!fs.existsSync(absPath)) {
        throw new ConfigNotFoundError(`Configuration file not found: ${absPath}`);
      }
      projectRoot = options.projectRoot ?? path.dirname(absPath);
      const raw = fs.readFileSync(absPath, "utf8");
      const parsed = loadYamlParser("apcore-kit/config").load(raw);
      if (parsed !== null && parsed !== undefined) {
        if (!isPlainObject(parsed)) {
          throw new ConfigError("Configuration document root must be a YAML mapping");
        }
        doc = parsed;
      }
    }

    const framework = doc.apcore;
    if (framework !== undefined && !isPlainObject(framework)) {
      throw new ConfigError("The apcore configuration namespace must be a mapping");
    }
    const meta = isPlainObject(doc._config) ? doc._config : {};
    const strict = meta.strict === true;
    let unregistered: string[] = [];
    if (isPlainObject(framework)) {
      unregistered = Object.keys(doc)
        .filter((key) => key !== "apcore" && key !== "_config" && !GLOBAL_NS_REGISTRY.has(key))
        .sort();
      if (!strict && unregistered.length > 0) {
        if ((options.allowUnknownNamespaces ?? meta.allow_unknown) === false) {
          for (const key of unregistered) delete doc[key];
        } else {
          console.warn(`Configuration namespaces that no package has registered: ${unregistered.join(", ")}`);
        }
      }
      doc = deepMerge(doc, framework);
    }
    const cfg = new Config(doc, projectRoot);
    cfg._namespaceMode = isPlainObject(framework);
    cfg._sourcePath = resolvedPath ? path.resolve(resolvedPath) : null;
    if (cfg._sourcePath !== null) {
      cfg._reloadOptions = { ...options, filePath: cfg._sourcePath, projectRoot: cfg.projectRoot };
      cfg._validateOnLoad = legacyOptions.validate !== false;
    }
    for (const ns of GLOBAL_NS_REGISTRY.values()) {
      const current = cfg.get(ns.name);
      if (current === undefined && (!resolvedPath || framework !== undefined)) {
        cfg._setValue(ns.name, { ...ns.defaults }, false);
      } else if (isPlainObject(current) && (!resolvedPath || framework !== undefined)) {
        cfg._setValue(ns.name, deepMerge(ns.defaults, current as Record<string, unknown>), false);
      }
    }
    cfg._applyEnvironment(env, isPlainObject(framework));
    if (strict) {
      const data = isPlainObject(framework) ? cfg.namespace("apcore") : cfg.toJSON();
      const unknown = collectUndeclaredFrameworkKeys(data);
      const errors = [
        ...unregistered.map((key) => `Unknown namespace '${key}'`),
        ...unknown.map((key) => `Unknown key '${key}'`),
      ];
      if (errors.length > 0) throw new ConfigError(errors.join(", "));
    }
    if (legacyOptions.validate !== false) {
      cfg.validate();
    }
    return cfg;
  }

  /** Validate effective field values before adopting a host configuration. */
  validate(): void {
    const errors: string[] = [];
    for (const key of ["version", "project.name"]) {
      const value = this.get(key);
      if (value != null && typeof value !== "string") errors.push(`'${key}' must be a string`);
    }
    for (const [key, minimum] of [
      ["executor.default_timeout", 0],
      ["executor.global_timeout", 0],
      ["executor.max_call_depth", 1],
      ["executor.max_module_repeat", 1],
      ["obs.redaction.max_regex_scan_length", 0],
    ] as const) {
      const value = this.get(key);
      if (value != null && (typeof value !== "number" || !Number.isSafeInteger(value) || value < minimum)) {
        errors.push(`'${key}' must be ${minimum === 0 ? "a non-negative" : "a positive"} integer`);
      }
    }
    const patternsKey = "obs.redaction.regex_patterns";
    const legacyPatternsKey = "observability.redaction.value_patterns";
    const canonicalPatterns = this.get(patternsKey);
    const patterns = canonicalPatterns ?? this.get(legacyPatternsKey);
    const effectiveKey = canonicalPatterns == null ? legacyPatternsKey : patternsKey;
    if (patterns != null && !Array.isArray(patterns)) {
      errors.push(`'${effectiveKey}' must be a list of regular expressions`);
    }
    if (Array.isArray(patterns)) {
      patterns.forEach((pattern: unknown, index) => {
        if (typeof pattern !== "string") {
          errors.push(`'${effectiveKey}[${index}]' must be a string`);
          return;
        }
        try {
          new RegExp(pattern, "i");
        } catch {
          errors.push(`'${effectiveKey}[${index}]' must be a valid regular expression`);
        }
      });
    }
    if (this.get("schema.strategy") === "yaml_only") {
      const root = this.get("schema.root") || "./schemas";
      if (typeof root !== "string" || !fs.statSync(this.resolvePathValue(root), { throwIfNoEntry: false })?.isDirectory()) {
        errors.push("'schema.root' must be an existing directory for the yaml_only strategy");
      }
    }
    if (errors.length > 0) throw new ConfigError(errors.join("\n"));
    const version = this.get("version");
    if (typeof version === "string") negotiateDocumentVersion(version);
  }

  /** Reload the selected YAML file and replace the current values after validation. */
  reload(): void {
    if (this._reloadOptions === null) {
      throw new ConfigError("Cannot reload: Config was not loaded from a YAML file");
    }
    const next = Config.load(this._reloadOptions, { validate: this._validateOnLoad });
    for (const [name, defaults] of this._namespaces) {
      const current = next.get(name);
      if (current === undefined) {
        next._setValue(name, defaults, false);
      } else if (isPlainObject(current)) {
        next._setValue(name, deepMerge(defaults, current), false);
      }
    }
    this._data = next._data;
    this._declared = next._declared;
    this._namespaceMode = next._namespaceMode;
    this._runtimeConfigured = new Set(next._runtimeConfigured);
  }

  private _applyEnvironment(env: Record<string, string | undefined>, namespaceMode: boolean): void {
    const namespaces = [...GLOBAL_NS_REGISTRY.values()].sort((a, b) => b.envPrefix.length - a.envPrefix.length);
    for (const [key, value] of Object.entries(env)) {
      if (value === undefined || key === "APCORE_CONFIG_FILE") continue;
      const global = GLOBAL_ENV_MAP.get(key);
      if (global !== undefined) {
        this._setEnvironmentValue(global, value, false, key);
        continue;
      }
      const mapped = namespaces.find((ns) => Object.hasOwn(ns.envMap, key));
      if (mapped !== undefined) {
        this._setEnvironmentValue(`${mapped.name}.${mapped.envMap[key]}`, value, false, key);
        continue;
      }
      const namespace = namespaces.find((ns) => key.startsWith(`${ns.envPrefix}_`));
      if (namespace !== undefined) {
        const suffix = key.slice(namespace.envPrefix.length + 1);
        const target = resolveNamespaceEnvKey(suffix, namespace);
        if (target) this._setEnvironmentValue(`${namespace.name}.${target}`, value, false, key);
      } else if (key.startsWith("APCORE_")) {
        this._setEnvironmentValue(resolveEnvironmentKey(key.slice("APCORE_".length)), value, namespaceMode, key);
      }
    }
  }

  private _setEnvironmentValue(key: string, raw: string, mirrorFramework: boolean, envKey: string): void {
    if (!isSafeConfigPath(key)) return;
    const path = key.startsWith("apcore.") ? key.slice("apcore.".length) : key;
    // List-valued extension roots have no scalar environment encoding.
    if (path === "extensions.roots") return;
    const pathTyped = PATH_TYPED_CONFIG_KEYS.includes(path);
    if (pathTyped && raw.trim() === "") {
      console.warn(`PROTOCOL_SPEC §9.2.1: ignored empty ${envKey} for path key '${path}'`);
      return;
    }
    const value = pathTyped ? raw : parseEnvScalar(raw);
    this.set(key, value);
    if (mirrorFramework) this.set(`apcore.${key}`, value);
  }

  get<T = unknown>(key: string, defaultValue?: T): T | undefined {
    const parts = key.split(".");
    let cur: unknown = this._data;
    for (const part of parts) {
      if (!isPlainObject(cur) || !Object.prototype.hasOwnProperty.call(cur, part)) {
        return defaultValue;
      }
      cur = cur[part];
    }
    return cur as T;
  }

  namespace(name: string): Record<string, unknown> {
    const value = this.get(name);
    return isPlainObject(value) ? deepClone(value) : {};
  }

  set(key: string, value: unknown): void {
    this._setValue(key, value, true);
  }

  private _setValue(key: string, value: unknown, trackConfigured: boolean): void {
    if (!isSafeConfigPath(key)) {
      throw new ConfigError(`Invalid configuration key: '${key}'`);
    }
    const parts = key.split(".");
    let cur: Record<string, unknown> = this._data;
    for (let i = 0; i < parts.length - 1; i++) {
      const part = parts[i]!;
      const next = Object.prototype.hasOwnProperty.call(cur, part) ? cur[part] : undefined;
      if (!isPlainObject(next)) {
        cur[part] = {};
      }
      cur = cur[part] as Record<string, unknown>;
    }
    cur[parts[parts.length - 1]!] = deepClone(value);
    if (trackConfigured) {
      this._runtimeConfigured.add(key);
    }
    if (
      this._namespaceMode &&
      parts[0] !== "apcore" &&
      parts[0] !== "_config" &&
      !GLOBAL_NS_REGISTRY.has(parts[0]!) &&
      isPlainObject(this._data.apcore)
    ) {
      let apcoreCur = this._data.apcore as Record<string, unknown>;
      for (let i = 0; i < parts.length - 1; i++) {
        const part = parts[i]!;
        const next = Object.prototype.hasOwnProperty.call(apcoreCur, part) ? apcoreCur[part] : undefined;
        if (!isPlainObject(next)) apcoreCur[part] = {};
        apcoreCur = apcoreCur[part] as Record<string, unknown>;
      }
      const fullKey = `apcore.${key}`;
      apcoreCur[parts[parts.length - 1]!] = deepClone(value);
      if (trackConfigured) {
        this._runtimeConfigured.add(fullKey);
      }
    }
  }

  registerNamespace(name: string, defaults: Record<string, unknown> = {}): void {
    const normalized = name.trim().toLowerCase();
    if (!normalized) {
      throw new ConfigError("Namespace name must be a non-empty string");
    }
    if (RESERVED_NAMESPACES.has(normalized)) {
      throw new ConfigNamespaceReservedError(normalized);
    }
    if (this._namespaces.has(normalized)) {
      throw new ConfigNamespaceDuplicateError(normalized);
    }
    this._namespaces.set(normalized, deepClone(defaults));
    if (!Object.prototype.hasOwnProperty.call(this._data, normalized)) {
      this._data[normalized] = deepClone(defaults);
    }
  }

  toJSON(): Record<string, unknown> {
    return deepClone(this._data);
  }
}
