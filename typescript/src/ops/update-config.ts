/**
 * Pure in-memory `system.control.update_config` module (zero disk overrides).
 * Conforms to `schemas/sys-control-update-config.schema.json` and
 * `conformance/ops/in_memory_update_config.json`.
 */

import { InvalidInputError, ModuleError, REDACTED_VALUE, createAnnotations, type Context } from "apcore-js";
import type { AuditStore } from "./audit.js";
import { ConfigKeyRestrictedError } from "./errors.js";
import { auditPayloadExtras, extractActorId } from "./identity.js";
import { globMatch } from "./logging.js";
import type { OpsEventEmitterLike } from "./toggle.js";

export const RESTRICTED_CONFIG_PREFIXES: readonly string[] = Object.freeze([
  "apcore",
  "acl",
  "sys_modules",
  "extensions",
  "version",
  "project",
  "security",
  "audit",
  "toggle",
]);

const FORBIDDEN_KEY_SEGMENTS = new Set(["__proto__", "constructor", "prototype"]);

const SENSITIVE_KEY_SEGMENTS: readonly string[] = Object.freeze([
  "secret",
  "password",
  "passwd",
  "token",
  "api_key",
  "apikey",
  "private_key",
  "credential",
  "auth",
  "bearer",
  "cookie",
  "session",
  "key",
]);

function effectiveConfigKey(key: string): string {
  return key.startsWith("apcore.executor.") ? key.slice("apcore.".length) : key;
}

export function isRestrictedConfigKey(key: string): boolean {
  const normalized = effectiveConfigKey(key.trim().toLowerCase());
  if (!normalized) return true;
  const parts = normalized.split(".");
  if (parts.some((p) => !p || FORBIDDEN_KEY_SEGMENTS.has(p))) {
    return true;
  }
  const first = parts[0]!;
  const unprefixed = first === "apcore" && parts.length > 1 ? parts[1]! : first;
  return RESTRICTED_CONFIG_PREFIXES.includes(first) || RESTRICTED_CONFIG_PREFIXES.includes(unprefixed);
}

function isSensitiveKey(key: string): boolean {
  return key.split(".").some((segment) => SENSITIVE_KEY_SEGMENTS.some((sensitive) =>
    segment === sensitive || segment.startsWith(`${sensitive}_`) ||
    segment.endsWith(`_${sensitive}`) || segment.includes(`_${sensitive}_`),
  ));
}

function redactConfigValue(value: unknown, path: string, sensitiveKeys: ReadonlySet<string>): unknown {
  const lowerPath = path.toLowerCase();
  const lastDot = lowerPath.lastIndexOf(".");
  const leaf = lastDot >= 0 ? lowerPath.slice(lastDot + 1) : lowerPath;
  const configured = [...sensitiveKeys].some((pattern) => globMatch(pattern, lowerPath) || globMatch(pattern, leaf));
  if (configured || isSensitiveKey(lowerPath)) {
    return value !== null && value !== undefined ? REDACTED_VALUE : value;
  }
  if (Array.isArray(value)) {
    return value.map((item) => redactConfigValue(item, path, sensitiveKeys));
  }
  if (isPlainObject(value)) {
    return Object.fromEntries(Object.entries(value).map(([key, item]) => [
      key, redactConfigValue(item, path ? `${path}.${key}` : key, sensitiveKeys),
    ]));
  }
  return value;
}

export interface ConfigStoreLike {
  get(key: string, defaultValue?: unknown): unknown;
  set(key: string, value: unknown): void;
}

export interface UpdateConfigModuleOptions {
  auditStore?: AuditStore | null;
  emitter?: OpsEventEmitterLike | null;
  sensitiveKeys?: Iterable<string>;
}

function isPlainObject(v: unknown): v is Record<string, unknown> {
  return typeof v === "object" && v !== null && !Array.isArray(v);
}

function hasOwn(obj: Record<string, unknown>, key: string): boolean {
  return Object.prototype.hasOwnProperty.call(obj, key);
}

function validatePathSegments(key: string): string[] {
  const parts = key.split(".");
  for (const part of parts) {
    if (!part || FORBIDDEN_KEY_SEGMENTS.has(part)) {
      throw new InvalidInputError(`Unsafe configuration key segment '${part}' in '${key}'`);
    }
  }
  return parts;
}

function readNested(obj: Record<string, unknown>, key: string): unknown {
  if (hasOwn(obj, key)) return obj[key];
  let cur: unknown = obj;
  for (const part of key.split(".")) {
    if (FORBIDDEN_KEY_SEGMENTS.has(part)) return null;
    if (!isPlainObject(cur) || !hasOwn(cur, part)) return null;
    cur = cur[part];
  }
  return cur;
}

function writeNested(obj: Record<string, unknown>, key: string, value: unknown): void {
  const parts = validatePathSegments(key);
  let cur: Record<string, unknown> = obj;
  for (let i = 0; i < parts.length - 1; i++) {
    const part = parts[i]!;
    if (!hasOwn(cur, part) || !isPlainObject(cur[part])) {
      cur[part] = Object.create(null) as Record<string, unknown>;
    }
    cur = cur[part] as Record<string, unknown>;
  }
  cur[parts[parts.length - 1]!] = value;
}

export class UpdateConfigModule {
  readonly moduleId = "system.control.update_config";
  readonly description = "Update a runtime configuration key in memory without mutating files on disk.";
  readonly inputSchema = {
    type: "object",
    required: ["key", "value"],
    additionalProperties: false,
    properties: {
      key: { type: "string", minLength: 1 },
      value: { type: ["string", "number", "boolean", "object", "array", "null"], "x-sensitive": true },
      reason: { type: "string" },
    },
  };
  readonly outputSchema = {
    type: "object",
    required: ["success", "key", "old_value", "new_value"],
    additionalProperties: false,
    properties: {
      success: { type: "boolean" },
      key: { type: "string" },
      old_value: { type: ["string", "number", "boolean", "object", "array", "null"] },
      new_value: { type: ["string", "number", "boolean", "object", "array", "null"] },
    },
  };
  readonly annotations = createAnnotations({
    readonly: false,
    destructive: false,
    idempotent: true,
    requiresApproval: true,
    openWorld: false,
  });

  private readonly _backing: ConfigStoreLike | Record<string, unknown> | null;
  private readonly _overrides = new Map<string, unknown>();
  private readonly _auditStore: AuditStore | null;
  private readonly _emitter: OpsEventEmitterLike | null;
  private readonly _sensitiveKeys: ReadonlySet<string>;

  constructor(
    backing?: ConfigStoreLike | Record<string, unknown> | null,
    options: UpdateConfigModuleOptions = {},
  ) {
    this._backing = backing ?? null;
    this._auditStore = options.auditStore ?? null;
    this._emitter = options.emitter ?? null;
    const keys = new Set<string>();
    if (options.sensitiveKeys) {
      for (const k of options.sensitiveKeys) {
        const trimmed = k.trim().toLowerCase();
        if (trimmed) keys.add(trimmed);
      }
    }
    this._sensitiveKeys = keys;
  }

  getValue(key: string): unknown {
    key = effectiveConfigKey(key);
    if (this._overrides.has(key)) return this._overrides.get(key);
    if (!this._backing) return null;
    if (typeof (this._backing as ConfigStoreLike).get === "function") {
      return (this._backing as ConfigStoreLike).get(key, null) ?? null;
    }
    return readNested(this._backing as Record<string, unknown>, key);
  }

  execute(inputs: Record<string, unknown>, context?: Context): Record<string, unknown> {
    const key = inputs.key;
    if (typeof key !== "string" || !key.trim()) {
      throw new InvalidInputError("key must be a non-empty string");
    }
    if (!("value" in inputs)) {
      throw new InvalidInputError("value is required");
    }
    const newValue = inputs.value;
    if (key === "extensions.root" && (typeof newValue !== "string" || !newValue.trim())) {
      throw new ModuleError("CONFIG_INVALID", "extensions.root must be a non-empty path", { key });
    }
    if (isRestrictedConfigKey(key)) {
      throw new ConfigKeyRestrictedError(key);
    }
    const writeKey = effectiveConfigKey(key);
    if ((writeKey === "executor.default_timeout" || writeKey === "executor.global_timeout") &&
        (typeof newValue !== "number" || !Number.isSafeInteger(newValue) || newValue < 0)) {
      throw new ModuleError("CONFIG_INVALID", `${key} must be a non-negative integer`, { key });
    }

    const reason = typeof inputs.reason === "string" ? inputs.reason : "";
    const oldValue = this.getValue(key);

    if (this._backing) {
      if (typeof (this._backing as ConfigStoreLike).set === "function") {
        (this._backing as ConfigStoreLike).set(writeKey, newValue);
      } else {
        writeNested(this._backing as Record<string, unknown>, writeKey, newValue);
      }
    }
    this._overrides.set(writeKey, newValue);

    const shownOld = redactConfigValue(oldValue, writeKey, this._sensitiveKeys);
    const shownNew = redactConfigValue(newValue, writeKey, this._sensitiveKeys);

    if (this._auditStore) {
      this._auditStore.append({
        timestamp: new Date().toISOString(),
        action: "update_config",
        targetModuleId: this.moduleId,
        actorId: extractActorId(context),
        actorType: context?.identity?.type ?? "unknown",
        traceId: context?.traceId ?? "",
        change: { key, old_value: shownOld, new_value: shownNew, reason },
        correlationId: "",
      });
    }

    if (this._emitter) {
      this._emitter.emit({
        eventType: "apcore.config.updated",
        moduleId: this.moduleId,
        timestamp: new Date().toISOString(),
        severity: "info",
        data: Object.freeze({
          key,
          old_value: shownOld,
          new_value: shownNew,
          reason,
          ...auditPayloadExtras(context),
        }),
      });
    }

    return {
      success: true,
      key,
      old_value: shownOld,
      new_value: shownNew,
    };
  }
}
