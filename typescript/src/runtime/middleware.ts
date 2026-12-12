/**
 * Resilience and logging middlewares for `apcore-kit/runtime`.
 *
 * Zero dependency on `apcore-kit/config` — exports plain dependency-free builder
 * callbacks via `builtinMiddlewareFactories()` for host / `app` registration.
 */

import {
  ContextKey,
  Middleware,
  ModuleTimeoutError,
  RetrySignal,
  type Context,
} from 'apcore-js';
import { CircuitBreakerOpenError } from './errors.js';
import { waitForBackoff } from "./backoff.js";
import type { EventEmitter } from "./events.js";

export const CTX_CIRCUIT_STATE = "_apcore.mw.circuit.state";

export enum CircuitBreakerState {
  CLOSED = "CLOSED",
  OPEN = "OPEN",
  HALF_OPEN = "HALF_OPEN",
}

export interface CircuitBreakerOptions {
  openThreshold?: number;
  recoveryWindowMs?: number;
  windowSize?: number;
  minSamples?: number;
  emitter?: Pick<EventEmitter, "emit"> | null;
  priority?: number;
  clock?: () => number;
}

interface CircuitRecord {
  state: CircuitBreakerState;
  window: boolean[];
  openedAt: number | null;
  probe: { context: Context; unsubscribe: () => void } | null;
}

export class CircuitBreakerMiddleware extends Middleware {
  private readonly _openThreshold: number;
  private readonly _recoveryWindowMs: number;
  private readonly _windowSize: number;
  private readonly _minSamples: number;
  private readonly _emitter: Pick<EventEmitter, "emit"> | null;
  private readonly _clock: () => number;
  private readonly _circuits = new Map<string, CircuitRecord>();

  constructor(options: CircuitBreakerOptions = {}) {
    super(options.priority ?? 100);
    const openThreshold = options.openThreshold ?? 0.5;
    const recoveryWindowMs = options.recoveryWindowMs ?? 30_000;
    const windowSize = options.windowSize ?? 20;
    const minSamples = Math.min(options.minSamples ?? 5, windowSize);
    if (!(openThreshold >= 0 && openThreshold <= 1)) {
      throw new RangeError(`openThreshold must be in [0, 1], got ${openThreshold}`);
    }
    if (recoveryWindowMs < 0) {
      throw new RangeError(`recoveryWindowMs must be >= 0, got ${recoveryWindowMs}`);
    }
    if (windowSize < 1) {
      throw new RangeError(`windowSize must be >= 1, got ${windowSize}`);
    }
    if (minSamples < 1) {
      throw new RangeError(`minSamples must be >= 1, got ${minSamples}`);
    }
    this._openThreshold = openThreshold;
    this._recoveryWindowMs = recoveryWindowMs;
    this._windowSize = windowSize;
    this._minSamples = minSamples;
    this._emitter = options.emitter ?? null;
    this._clock = options.clock ?? (() => Date.now());
  }

  getState(moduleId: string, callerId?: string | null): CircuitBreakerState {
    const rec = this._getRecord(this._makeKey(moduleId, callerId ?? ""));
    this._maybeHalfOpen(rec);
    return rec.state;
  }

  reset(moduleId: string, callerId?: string | null): void {
    const rec = this._getRecord(this._makeKey(moduleId, callerId ?? ""));
    rec.state = CircuitBreakerState.CLOSED;
    rec.window.length = 0;
    rec.openedAt = null;
    this._clearProbe(rec);
  }

  override before(
    moduleId: string,
    _inputs: Record<string, unknown>,
    context: Context,
  ): Record<string, unknown> | null {
    const callerId = context.callerId ?? "";
    const rec = this._getRecord(this._makeKey(moduleId, callerId));
    this._maybeHalfOpen(rec);

    if (rec.state === CircuitBreakerState.OPEN) {
      this._writeState(context, CircuitBreakerState.OPEN);
      throw new CircuitBreakerOpenError(moduleId, callerId || undefined);
    }
    if (rec.state === CircuitBreakerState.HALF_OPEN) {
      if (rec.probe !== null) {
        this._writeState(context, CircuitBreakerState.OPEN);
        throw new CircuitBreakerOpenError(moduleId, callerId || undefined);
      }
      const unsubscribe = context.onExecutionSettled(() => {
        if (rec.probe?.context === context) this._clearProbe(rec);
      });
      rec.probe = { context, unsubscribe };
    }
    this._writeState(context, rec.state);
    return null;
  }

  override after(
    moduleId: string,
    _inputs: Record<string, unknown>,
    _output: Record<string, unknown>,
    context: Context,
  ): Record<string, unknown> | null {
    const callerId = context.callerId ?? "";
    const rec = this._getRecord(this._makeKey(moduleId, callerId));
    rec.window.push(true);
    while (rec.window.length > this._windowSize) rec.window.shift();
    if (rec.state === CircuitBreakerState.HALF_OPEN && rec.probe?.context === context) {
      rec.state = CircuitBreakerState.CLOSED;
      rec.window.length = 0;
      rec.openedAt = null;
      this._clearProbe(rec);
      this._writeState(context, rec.state);
      this._emit("apcore.circuit.closed", moduleId, callerId, 0, "info");
    }
    return null;
  }

  override onError(
    moduleId: string,
    _inputs: Record<string, unknown>,
    error: Error,
    context: Context,
  ): Record<string, unknown> | RetrySignal | null {
    if (error instanceof CircuitBreakerOpenError) return null;
    const callerId = context.callerId ?? "";
    const rec = this._getRecord(this._makeKey(moduleId, callerId));
    rec.window.push(false);
    while (rec.window.length > this._windowSize) rec.window.shift();
    const errors = rec.window.filter((ok) => !ok).length;
    const rate = rec.window.length > 0 ? errors / rec.window.length : 0;

    const shouldOpen =
      rec.state === CircuitBreakerState.HALF_OPEN
        ? rec.probe?.context === context
        : rec.state === CircuitBreakerState.CLOSED &&
          rec.window.length >= this._minSamples &&
          rate >= this._openThreshold;

    if (shouldOpen) {
      rec.state = CircuitBreakerState.OPEN;
      rec.openedAt = this._clock();
      if (context.cancelToken === null) this._clearProbe(rec);
      this._writeState(context, rec.state);
      this._emit("apcore.circuit.opened", moduleId, callerId, rate, "warn");
    }
    return null;
  }

  private _makeKey(moduleId: string, callerId: string): string {
    return `${moduleId}\u0000${callerId}`;
  }

  private _getRecord(key: string): CircuitRecord {
    let rec = this._circuits.get(key);
    if (!rec) {
      rec = {
        state: CircuitBreakerState.CLOSED,
        window: [],
        openedAt: null,
        probe: null,
      };
      this._circuits.set(key, rec);
    }
    return rec;
  }

  private _maybeHalfOpen(rec: CircuitRecord): void {
    if (rec.state !== CircuitBreakerState.OPEN || rec.openedAt === null) return;
    if (this._clock() - rec.openedAt >= this._recoveryWindowMs) {
      rec.state = CircuitBreakerState.HALF_OPEN;
    }
  }

  private _clearProbe(rec: CircuitRecord): void {
    rec.probe?.unsubscribe();
    rec.probe = null;
  }

  private _writeState(context: Context, state: CircuitBreakerState): void {
    if (context && typeof context.data === "object" && context.data !== null) {
      context.data[CTX_CIRCUIT_STATE] = state;
    }
  }

  private _emit(
    eventType: string,
    moduleId: string,
    callerId: string,
    errorRate: number,
    severity: string,
  ): void {
    try {
      this._emitter?.emit(
        Object.freeze({
          eventType,
          moduleId,
          timestamp: new Date().toISOString(),
          severity,
          data: Object.freeze({
            module_id: moduleId,
            caller_id: callerId || null,
            error_rate: errorRate,
          }),
        }),
      );
    } catch {
      // Delivery failures must not change circuit state or an invocation outcome.
    }
  }
}

export interface RetryConfig {
  maxRetries?: number;
  strategy?: "exponential" | "fixed";
  baseDelayMs?: number;
  maxDelayMs?: number;
  jitter?: boolean;
}

const NON_RETRYABLE_EXECUTION_STATES = new Set(["executed", "unknown"]);
const RETRY_COUNT_BASE = new ContextKey<number>("_apcore.mw.retry.count");

function extractExecutionState(error: unknown): string | null {
  if (!error || typeof error !== "object") return null;
  const rec = error as Record<string, unknown>;
  if (typeof rec.executionState === "string") return rec.executionState;
  if (typeof rec.execution_state === "string") return rec.execution_state;
  const details = rec.details;
  if (details && typeof details === "object") {
    const d = details as Record<string, unknown>;
    if (typeof d.execution_state === "string") return d.execution_state;
    if (typeof d.executionState === "string") return d.executionState;
  }
  return null;
}

export class RetryMiddleware extends Middleware {
  private readonly _maxRetries: number;
  private readonly _strategy: "exponential" | "fixed";
  private readonly _baseDelayMs: number;
  private readonly _maxDelayMs: number;
  private readonly _jitter: boolean;

  constructor(config: RetryConfig = {}, priority = 100) {
    super(priority);
    this._maxRetries = config.maxRetries ?? 3;
    this._strategy = config.strategy ?? "exponential";
    this._baseDelayMs = config.baseDelayMs ?? 100;
    this._maxDelayMs = config.maxDelayMs ?? 5000;
    this._jitter = config.jitter ?? true;
  }

  override async onError(
    moduleId: string,
    inputs: Record<string, unknown>,
    error: Error,
    context: Context,
  ): Promise<RetrySignal | null> {
    // Core publishes execution timing to its governed outcome observers.
    // A dispatched attempt must not spend retry budget or block on backoff.
    if (context.executionDurationMs !== undefined) return null;

    // Also honor explicit outcomes when a host asks for a retry decision.
    const execState = extractExecutionState(error);
    if (execState && NON_RETRYABLE_EXECUTION_STATES.has(execState)) {
      return null;
    }
    const retryable = (error as { retryable?: unknown }).retryable;
    if (retryable !== true) return null;

    const retryKey = RETRY_COUNT_BASE.scoped(moduleId);
    const count = (retryKey.get(context) as number | undefined) ?? 0;
    if (count >= this._maxRetries) return null;

    let delayMs =
      this._strategy === "fixed"
        ? this._baseDelayMs
        : Math.min(this._baseDelayMs * 2 ** count, this._maxDelayMs);
    if (this._jitter && delayMs > 0) {
      delayMs = Math.floor(delayMs * (0.5 + Math.random()));
    }
    const signal = error instanceof ModuleTimeoutError && context.signal.aborted
      ? context.cancelToken?.parentSignal
      : context.signal;
    await waitForBackoff(delayMs, signal);
    retryKey.set(context, count + 1);
    return new RetrySignal({ ...inputs });
  }

  override after(
    moduleId: string,
    _inputs: Record<string, unknown>,
    _output: Record<string, unknown>,
    context: Context,
  ): Record<string, unknown> | null {
    RETRY_COUNT_BASE.scoped(moduleId).delete(context);
    return null;
  }
}

export interface LoggingMiddlewareOptions {
  log?: (level: "info" | "error", message: string, fields: Record<string, unknown>) => void;
  logInputs?: boolean;
  logOutputs?: boolean;
  logErrors?: boolean;
  priority?: number;
}

export class LoggingMiddleware extends Middleware {
  private readonly _log: (level: "info" | "error", message: string, fields: Record<string, unknown>) => void;
  private readonly _logInputs: boolean;
  private readonly _logOutputs: boolean;
  private readonly _logErrors: boolean;
  private readonly _startedAt = new WeakMap<object, number>();

  constructor(options: LoggingMiddlewareOptions = {}) {
    super(options.priority ?? 700);
    this._log = options.log ?? (() => undefined);
    this._logInputs = options.logInputs ?? true;
    this._logOutputs = options.logOutputs ?? true;
    this._logErrors = options.logErrors ?? true;
  }

  override before(moduleId: string, _inputs: Record<string, unknown>, context: Context): null {
    this._startedAt.set(context.cancelToken ?? context, performance.now());
    if (this._logInputs) {
      this._log("info", `[${context.traceId}] START ${moduleId}`, {
        trace_id: context.traceId,
        module_id: moduleId,
        caller_id: context.callerId,
        ...(context.redactedInputs == null ? {} : { inputs: context.redactedInputs }),
      });
    }
    return null;
  }

  override after(
    moduleId: string,
    _inputs: Record<string, unknown>,
    _output: Record<string, unknown>,
    context: Context,
  ): null {
    const scope = context.cancelToken ?? context;
    const start = this._startedAt.get(scope);
    this._startedAt.delete(scope);
    const durationMs = context.executionDurationMs ?? (start === undefined ? 0 : performance.now() - start);
    const includeInputs = start === undefined && this._logInputs && context.redactedInputs != null;
    if (this._logOutputs || includeInputs) {
      this._log("info", `[${context.traceId}] END ${moduleId} (${durationMs.toFixed(2)}ms)`, {
        trace_id: context.traceId,
        module_id: moduleId,
        duration_ms: durationMs,
        ...(includeInputs ? { inputs: context.redactedInputs } : {}),
        ...(!this._logOutputs || context.redactedOutput == null ? {} : { output: context.redactedOutput }),
      });
    }
    return null;
  }

  override onError(
    moduleId: string,
    _inputs: Record<string, unknown>,
    error: Error,
    context: Context,
  ): null {
    this._startedAt.delete(context.cancelToken ?? context);
    if (this._logErrors) {
      this._log("error", `[${context.traceId}] ERROR ${moduleId}: ${error.message}`, {
        trace_id: context.traceId,
        module_id: moduleId,
        error: error.message,
        ...(!this._logInputs || context.redactedInputs == null ? {} : { inputs: context.redactedInputs }),
      });
    }
    return null;
  }
}

export function builtinMiddlewareFactories(): Record<string, (params: Record<string, unknown>) => Middleware> {
  return {
    circuit_breaker: (params) =>
      new CircuitBreakerMiddleware({
        openThreshold: typeof params.open_threshold === "number" ? params.open_threshold : undefined,
        recoveryWindowMs: typeof params.recovery_window_ms === "number" ? params.recovery_window_ms : undefined,
        windowSize: typeof params.window_size === "number" ? params.window_size : undefined,
        minSamples: typeof params.min_samples === "number" ? params.min_samples : undefined,
        priority: typeof params.priority === "number" ? params.priority : undefined,
      }),
    retry: (params) =>
      new RetryMiddleware(
        {
          maxRetries: typeof params.max_retries === "number" ? params.max_retries : undefined,
          strategy: params.strategy === "fixed" ? "fixed" : "exponential",
          baseDelayMs: typeof params.base_delay_ms === "number" ? params.base_delay_ms : undefined,
          maxDelayMs: typeof params.max_delay_ms === "number" ? params.max_delay_ms : undefined,
          jitter: typeof params.jitter === "boolean" ? params.jitter : undefined,
        },
        typeof params.priority === "number" ? params.priority : 100,
      ),
    logging: (params) =>
      new LoggingMiddleware({
        logInputs: typeof params.log_inputs === "boolean" ? params.log_inputs : undefined,
        logOutputs: typeof params.log_outputs === "boolean" ? params.log_outputs : undefined,
        logErrors: typeof params.log_errors === "boolean" ? params.log_errors : undefined,
        priority: typeof params.priority === "number" ? params.priority : undefined,
      }),
  };
}
