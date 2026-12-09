/**
 * Structured ContextLogger, RedactionConfig, and ObsLoggingMiddleware for `apcore-kit/ops`.
 *
 * Preserves correlation fields (`trace_id`, `span_id`, `caller_id`, `module_id`, `target_id`)
 * unconditionally regardless of redaction rules.
 */

import { LOGGING_START, Middleware, REDACTED_VALUE, type Context } from "apcore-js";

export const PROTECTED_LOG_FIELDS: ReadonlySet<string> = new Set([
  "trace_id",
  "span_id",
  "caller_id",
  "module_id",
  "target_id",
]);

export const DEFAULT_SENSITIVE_KEYS: readonly string[] = Object.freeze([
  "password",
  "passwd",
  "secret",
  "token",
  "api_key",
  "apikey",
  "access_key",
  "private_key",
  "authorization",
  "credential",
  "ssn",
  "credit_card",
  "_secret_*",
]);

function globMatch(pattern: string, text: string): boolean {
  let pi = 0;
  let ti = 0;
  let star = -1;
  let match = 0;
  while (ti < text.length) {
    if (pi < pattern.length && (pattern[pi] === "?" || pattern[pi] === text[ti])) {
      pi++;
      ti++;
    } else if (pi < pattern.length && pattern[pi] === "*") {
      star = pi;
      match = ti;
      pi++;
    } else if (star !== -1) {
      pi = star + 1;
      match++;
      ti = match;
    } else {
      return false;
    }
  }
  while (pi < pattern.length && pattern[pi] === "*") pi++;
  return pi === pattern.length;
}

function keyMatches(key: string, patterns: readonly string[]): boolean {
  const lower = key.toLowerCase();
  for (const pat of patterns) {
    const p = pat.toLowerCase();
    if (p.includes("*") || p.includes("?")) {
      if (globMatch(p, lower)) return true;
    } else if (lower.includes(p)) {
      return true;
    }
  }
  return false;
}

export interface RedactionConfigOptions {
  enabled?: boolean;
  sensitiveKeys?: readonly string[];
  regexPatterns?: readonly (string | RegExp)[];
  replacement?: string;
  maxRegexScanLength?: number;
}

export class RedactionConfig {
  readonly enabled: boolean;
  readonly sensitiveKeys: readonly string[];
  readonly regexPatterns: readonly RegExp[];
  readonly replacement: string;
  readonly maxRegexScanLength: number;

  constructor(options: RedactionConfigOptions = {}) {
    this.enabled = options.enabled ?? true;
    this.sensitiveKeys = Object.freeze([...(options.sensitiveKeys ?? DEFAULT_SENSITIVE_KEYS)]);
    this.regexPatterns = Object.freeze(
      (options.regexPatterns ?? []).map((p) => (p instanceof RegExp ? p : new RegExp(p, "i"))),
    );
    this.replacement = options.replacement ?? REDACTED_VALUE;
    this.maxRegexScanLength = options.maxRegexScanLength ?? 65_536;
  }

  redactValue(value: unknown): unknown {
    if (!this.enabled || this.regexPatterns.length === 0 || typeof value !== "string") {
      return value;
    }
    if (new TextEncoder().encode(value).byteLength > this.maxRegexScanLength) {
      return this.replacement;
    }
    for (const pat of this.regexPatterns) {
      if (pat.test(value)) return this.replacement;
    }
    return value;
  }

  redactMapping(data: Record<string, unknown>): Record<string, unknown> {
    if (!this.enabled) return { ...data };
    return this._redactObject(data, new Set());
  }

  private _redactObject(obj: Record<string, unknown>, seen: Set<object>): Record<string, unknown> {
    if (seen.has(obj)) return {};
    const nextSeen = new Set(seen);
    nextSeen.add(obj);
    const out: Record<string, unknown> = {};
    for (const [k, v] of Object.entries(obj)) {
      if (PROTECTED_LOG_FIELDS.has(k)) {
        out[k] = v;
        continue;
      }
      if (keyMatches(k, this.sensitiveKeys)) {
        out[k] = this.replacement;
      } else if (v !== null && typeof v === "object" && !Array.isArray(v)) {
        out[k] = this._redactObject(v as Record<string, unknown>, nextSeen);
      } else if (Array.isArray(v)) {
        out[k] = v.map((item) =>
          item !== null && typeof item === "object" && !Array.isArray(item)
            ? this._redactObject(item as Record<string, unknown>, nextSeen)
            : this.redactValue(item),
        );
      } else {
        out[k] = this.redactValue(v);
      }
    }
    return out;
  }
}

export type LogSink = (level: "info" | "warn" | "error", message: string, fields: Record<string, unknown>) => void;

export interface ContextLoggerOptions {
  sink?: LogSink;
  redaction?: RedactionConfig;
}

export class ContextLogger {
  private readonly _sink: LogSink;
  private readonly _redaction: RedactionConfig;

  constructor(options: ContextLoggerOptions = {}) {
    this._sink = options.sink ?? (() => undefined);
    this._redaction = options.redaction ?? new RedactionConfig();
  }

  private _buildFields(context: Context | null | undefined, fields: Record<string, unknown>): Record<string, unknown> {
    const merged: Record<string, unknown> = { ...fields };
    if (context) {
      if (context.traceId && merged.trace_id === undefined) merged.trace_id = context.traceId;
      if (context.callerId && merged.caller_id === undefined) merged.caller_id = context.callerId;
    }
    return this._redaction.redactMapping(merged);
  }

  info(message: string, fields: Record<string, unknown> = {}, context?: Context | null): Record<string, unknown> {
    const out = this._buildFields(context, fields);
    this._sink("info", message, out);
    return out;
  }

  warn(message: string, fields: Record<string, unknown> = {}, context?: Context | null): Record<string, unknown> {
    const out = this._buildFields(context, fields);
    this._sink("warn", message, out);
    return out;
  }

  error(message: string, fields: Record<string, unknown> = {}, context?: Context | null): Record<string, unknown> {
    const out = this._buildFields(context, fields);
    this._sink("error", message, out);
    return out;
  }
}

export class ObsLoggingMiddleware extends Middleware {
  private readonly _logger: ContextLogger;

  constructor(contextLogger?: ContextLogger, priority = 700) {
    super(priority);
    this._logger = contextLogger ?? new ContextLogger();
  }

  override before(moduleId: string, _inputs: Record<string, unknown>, context: Context): null {
    LOGGING_START.set(context, performance.now());
    this._logger.info(`START ${moduleId}`, { module_id: moduleId, inputs: context.redactedInputs }, context);
    return null;
  }

  override after(
    moduleId: string,
    _inputs: Record<string, unknown>,
    _output: Record<string, unknown>,
    context: Context,
  ): null {
    const start = LOGGING_START.get(context) as number | undefined;
    const durationMs = start !== undefined ? Math.max(0, performance.now() - start) : 0;
    this._logger.info(`END ${moduleId}`, { module_id: moduleId, duration_ms: durationMs }, context);
    return null;
  }

  override onError(
    moduleId: string,
    _inputs: Record<string, unknown>,
    error: Error,
    context: Context,
  ): null {
    const start = LOGGING_START.get(context) as number | undefined;
    const durationMs = start !== undefined ? Math.max(0, performance.now() - start) : 0;
    this._logger.error(
      `ERROR ${moduleId}: ${error.message}`,
      { module_id: moduleId, duration_ms: durationMs, error: error.message },
      context,
    );
    return null;
  }
}
