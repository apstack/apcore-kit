/**
 * Structured ContextLogger, RedactionConfig, and ObsLoggingMiddleware for `apcore-kit/ops`.
 *
 * Preserves correlation fields (`trace_id`, `span_id`, `caller_id`, `module_id`, `target_id`)
 * unconditionally regardless of redaction rules.
 */

import {
  createRedactionRules, DEFAULT_REDACTION_FIELD_PATTERNS, Middleware,
  type Context, type RedactionRuleOptions, type RedactionRules,
} from "apcore-js";

import { readRedactionOptions } from "../config/executor-settings.js";

export const PROTECTED_LOG_FIELDS: ReadonlySet<string> = new Set([
  "trace_id",
  "span_id",
  "caller_id",
  "module_id",
  "target_id",
]);

export const DEFAULT_SENSITIVE_KEYS: readonly string[] = Object.freeze([
  ...DEFAULT_REDACTION_FIELD_PATTERNS,
  "ssn",
  "credit_card",
]);

export function globMatch(pattern: string, text: string): boolean {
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

export interface RedactionConfigOptions extends RedactionRuleOptions {
  enabled?: boolean;
}

export class RedactionConfig {
  readonly enabled: boolean;
  readonly sensitiveKeys: readonly string[];
  readonly regexPatterns: readonly RegExp[];
  readonly replacement: string;
  readonly maxRegexScanLength: number;
  private readonly _rules: RedactionRules;

  constructor(options: RedactionConfigOptions = {}) {
    this.enabled = options.enabled ?? true;
    this.sensitiveKeys = Object.freeze([...(options.sensitiveKeys ?? DEFAULT_SENSITIVE_KEYS)]);
    this._rules = createRedactionRules({ ...options, sensitiveKeys: this.sensitiveKeys });
    this.regexPatterns = this._rules.valuePatterns;
    this.replacement = this._rules.replacement;
    this.maxRegexScanLength = this._rules.maxRegexScanLength;
  }

  static default(): RedactionConfig {
    return new RedactionConfig();
  }

  static fromConfig(config: { get(key: string): unknown }): RedactionConfig {
    const options = readRedactionOptions(config);
    return new RedactionConfig({
      ...options,
      sensitiveKeys: options.sensitiveKeys ?? DEFAULT_REDACTION_FIELD_PATTERNS,
    });
  }

  apply(data: Record<string, unknown>): Record<string, unknown> {
    return this.enabled ? this._rules.apply(data) : { ...data };
  }

  redact(value: unknown): unknown {
    return this.enabled ? this._rules.redact(value) : value;
  }

  redactValue(value: unknown): unknown {
    return typeof value === "string" ? this.redact(value) : value;
  }

  redactMapping(data: Record<string, unknown>): Record<string, unknown> {
    return this.enabled ? this._rules.redact(data) as Record<string, unknown> : { ...data };
  }
}

const LEVELS: Record<string, number> = {
  trace: 0,
  debug: 10,
  info: 20,
  warn: 30,
  error: 40,
  fatal: 50,
};

interface WritableOutput {
  write(s: string): void;
}

function stringifyLogEntry(entry: Record<string, unknown>): string {
  const ancestors: object[] = [];
  return JSON.stringify(entry, function (_key, value: unknown): unknown {
    if (typeof value === 'bigint') return value.toString();
    if (value === null || typeof value !== 'object') return value;
    while (ancestors.length > 0 && ancestors.at(-1) !== this) ancestors.pop();
    if (ancestors.includes(value)) return '[Circular]';
    if (ancestors.length > 33) return '[Truncated]';
    ancestors.push(value);
    return value;
  });
}

export type LogLevel = "trace" | "debug" | "info" | "warn" | "error" | "fatal";
export type LogSink = (level: "info" | "warn" | "error", message: string, fields: Record<string, unknown>) => void;

export interface ContextLoggerOptions {
  sink?: LogSink;
  redaction?: RedactionConfig;
  name?: string;
  level?: LogLevel;
  format?: "json" | "text";
  output?: WritableOutput;
  redactSensitive?: boolean;
}

export class ContextLogger {
  private readonly _redaction: RedactionConfig;
  private readonly _level: number;
  private readonly _options: Readonly<ContextLoggerOptions>;
  private _context: Context<unknown> | null = null;

  constructor(options: ContextLoggerOptions = {}) {
    this._options = { ...options };
    this._redaction = options.redaction ?? RedactionConfig.default();
    this._level = LEVELS[options.level ?? "info"];
  }

  static fromContext(context: Context<unknown>, name: string, options: ContextLoggerOptions = {}): ContextLogger {
    const logger = new ContextLogger({ ...options, name });
    logger._context = context;
    return logger;
  }

  private _emit(
    level: LogLevel,
    message: string,
    fields: Record<string, unknown> = {},
    context: Context<unknown> | null = this._context,
  ): Record<string, unknown> {
    const merged = { ...fields };
    for (const [key, value] of Object.entries(fields)) {
      if (value === fields) merged[key] = merged;
    }
    if (context?.traceId && merged.trace_id === undefined) merged.trace_id = context.traceId;
    if (context?.callerId && merged.caller_id === undefined) merged.caller_id = context.callerId;
    const moduleId = context?.callChain.at(-1) ?? null;
    if (moduleId !== null && merged.module_id === undefined) merged.module_id = moduleId;

    const extra = this._options.redactSensitive === false ? merged : this._redaction.redactMapping(merged);
    if (LEVELS[level] < this._level) return extra;

    if (level === "info" || level === "warn" || level === "error") {
      this._options.sink?.(level, message, extra);
    }
    const output = this._options.output;
    if (output) {
      const entry = {
        timestamp: new Date().toISOString(),
        level,
        message,
        trace_id: extra.trace_id ?? null,
        module_id: extra.module_id ?? null,
        caller_id: extra.caller_id ?? null,
        logger: this._options.name ?? "apcore",
        extra,
      };
      const line = this._options.format === "text"
        ? `${entry.timestamp} [${level.toUpperCase()}] [trace=${entry.trace_id ?? "none"}] [module=${entry.module_id ?? "none"}] ${message}` +
          Object.entries(extra).map(([key, value]) => ` ${key}=${value}`).join("")
        : stringifyLogEntry(entry);
      output.write(line + "\n");
    }
    return extra;
  }

  trace(message: string, fields?: Record<string, unknown>): void {
    this._emit("trace", message, fields);
  }

  debug(message: string, fields?: Record<string, unknown>): void {
    this._emit("debug", message, fields);
  }

  info(message: string, fields?: Record<string, unknown>, context?: Context<unknown> | null): Record<string, unknown> {
    return this._emit("info", message, fields, context);
  }

  warn(message: string, fields?: Record<string, unknown>, context?: Context<unknown> | null): Record<string, unknown> {
    return this._emit("warn", message, fields, context);
  }

  error(message: string, fields?: Record<string, unknown>, context?: Context<unknown> | null): Record<string, unknown> {
    return this._emit("error", message, fields, context);
  }

  fatal(message: string, fields?: Record<string, unknown>): void {
    this._emit("fatal", message, fields);
  }

  /** Create a logger using the same sink and formatting with invocation logging rules. */
  withRedaction(redaction: RedactionConfig): ContextLogger {
    const logger = new ContextLogger({ ...this._options, redaction });
    logger._context = this._context;
    return logger;
  }
}

export interface ObsLoggingMiddlewareOptions {
  logger?: ContextLogger;
  logInputs?: boolean;
  logOutputs?: boolean;
  redactionConfig?: RedactionConfig | null;
  priority?: number;
}

export class ObsLoggingMiddleware extends Middleware {
  private readonly _logger: ContextLogger;
  private readonly _logInputs: boolean;
  private readonly _logOutputs: boolean;
  private readonly _startedAt = new WeakMap<object, number>();

  constructor(options?: ContextLogger | ObsLoggingMiddlewareOptions, priority = 700) {
    const settings = options instanceof ContextLogger ? { logger: options } : options ?? {};
    super(settings.priority ?? priority);
    const logger = settings.logger ?? new ContextLogger();
    this._logger = settings.redactionConfig ? logger.withRedaction(settings.redactionConfig) : logger;
    this._logInputs = settings.logInputs ?? true;
    this._logOutputs = settings.logOutputs ?? true;
  }

  override before(moduleId: string, _inputs: Record<string, unknown>, context: Context): null {
    this._startedAt.set(context.cancelToken ?? context, performance.now());
    const fields: Record<string, unknown> = { module_id: moduleId };
    if (this._logInputs && context.redactedInputs != null) fields.inputs = context.redactedInputs;
    this._logger.info("Module call started", fields, context);
    return null;
  }

  private _durationMs(context: Context): number {
    const scope = context.cancelToken ?? context;
    const start = this._startedAt.get(scope);
    this._startedAt.delete(scope);
    return context.executionDurationMs ?? (start === undefined ? 0 : Math.max(0, performance.now() - start));
  }

  override after(
    moduleId: string,
    _inputs: Record<string, unknown>,
    _output: Record<string, unknown>,
    context: Context,
  ): null {
    const fields: Record<string, unknown> = { module_id: moduleId, duration_ms: this._durationMs(context) };
    if (this._logInputs && context.executionDurationMs !== undefined && context.redactedInputs != null) {
      fields.inputs = context.redactedInputs;
    }
    if (this._logOutputs && context.redactedOutput != null) fields.output = context.redactedOutput;
    this._logger.info("Module call completed", fields, context);
    return null;
  }

  override onError(
    moduleId: string,
    _inputs: Record<string, unknown>,
    error: Error,
    context: Context,
  ): null {
    this._logger.error("Module call failed", {
      module_id: moduleId,
      duration_ms: this._durationMs(context),
      error_type: error.constructor.name,
      error_message: String(error),
      ...(this._logInputs && context.redactedInputs != null ? { inputs: context.redactedInputs } : {}),
    }, context);
    return null;
  }
}
