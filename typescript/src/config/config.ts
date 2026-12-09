/**
 * In-memory and YAML/ENV Configuration Bus for `apcore-kit/config`.
 * Depends strictly on `apcore-js` (zero runtime/ops/toolkit/surface imports).
 */

import fs from "node:fs";
import path from "node:path";
import yaml from "js-yaml";
import {
  ConfigError,
  ConfigNamespaceDuplicateError,
  ConfigNamespaceReservedError,
  ConfigNotFoundError,
} from "apcore-js";

export interface ConfigLoadOptions {
  filePath?: string;
  env?: Record<string, string | undefined>;
  allowUnknownNamespaces?: boolean;
  projectRoot?: string;
}

const PATH_TYPED_KEYS: readonly string[] = Object.freeze([
  "acl.root",
  "bindings.dir",
  "extensions.root",
  "extensions.roots[]",
  "id_map.overrides",
  "schema.root",
]);

const RESERVED_NAMESPACES = new Set([
  "_config",
  "apcore",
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

export class Config {
  private _data: Record<string, unknown>;
  private readonly _namespaces = new Map<string, Record<string, unknown>>();
  private readonly _projectRoot: string;

  constructor(data?: Record<string, unknown>, projectRoot?: string) {
    this._data = deepMerge(DEFAULT_DATA as Record<string, unknown>, data ?? {});
    this._projectRoot = path.resolve(projectRoot ?? process.cwd());
  }

  static pathTypedKeys(): ReadonlySet<string> {
    return new Set(PATH_TYPED_KEYS);
  }

  get projectRoot(): string {
    return this._projectRoot;
  }

  resolvePath(key: string): string | undefined {
    const raw = this.get<string>(key);
    if (typeof raw !== "string" || !raw) return undefined;
    return path.isAbsolute(raw) ? raw : path.resolve(this._projectRoot, raw);
  }

  static load(options: ConfigLoadOptions = {}): Config {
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
      const parsed = yaml.load(raw);
      if (parsed !== null && parsed !== undefined) {
        if (!isPlainObject(parsed)) {
          throw new ConfigError("Configuration document root must be a YAML mapping");
        }
        doc = parsed;
      }
    }

    const cfg = new Config(doc, projectRoot);
    for (const [key, value] of Object.entries(env)) {
      if (typeof value !== "string" || !key.startsWith("APCORE_") || key === "APCORE_CONFIG_FILE") {
        continue;
      }
      const dotPath = key
        .slice("APCORE_".length)
        .toLowerCase()
        .replace(/__/g, ".");
      if (dotPath === "extensions.roots") {
        // PROTOCOL_SPEC §9.2.1: list-valued extensions.roots has no scalar env encoding.
        continue;
      }
      if (dotPath) {
        cfg.set(dotPath, parseEnvScalar(value));
      }
    }
    return cfg;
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

  set(key: string, value: unknown): void {
    const parts = key.split(".");
    if (parts.some((p) => !p || p === "__proto__" || p === "constructor" || p === "prototype")) {
      throw new ConfigError(`Invalid configuration key: '${key}'`);
    }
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
