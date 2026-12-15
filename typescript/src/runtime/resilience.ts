/**
 * APCore Kit 0.3 resilience primitives: Step 8 CircuitBreakerGuard & Outer RetryDriver.
 *
 * Implements Core's Step 8 pure-memory AdmissionGuard / AdmissionPermit protocol
 * and an outer, default-off RetryDriver obeying Core's five-dimension InvocationOutcome
 * retry invariants (EX-01..EX-10).
 */

import {
  ExecutionCancelledError,
  RETRYABLE_CANDIDATE_CODES,
  SystemClock,
  type AdmissionGuard,
  type AdmissionPermit,
  type AdmissionView,
  type CancelToken,
  type Clock,
  type InvocationOutcome,
  type PermitOutcomeFacts,
} from "apcore-js";
import { CircuitBreakerOpenError } from "./errors.js";
import type { EventEmitter } from "./events.js";
import { CircuitBreakerState } from "./middleware.js";

export interface CircuitBreakerGuardOptions {
  openThreshold?: number;
  recoveryWindowMs?: number;
  windowSize?: number;
  minSamples?: number;
  emitter?: Pick<EventEmitter, "emit"> | null;
  clock?: Clock;
  /** Maximum distinct (partition, module, caller) buckets retained. Default: 1024. */
  maxBuckets?: number;
}

interface BucketRecord {
  state: CircuitBreakerState;
  window: boolean[];
  openedAtMs: number | null;
  probeInFlight: boolean;
  unsettledPermits: number;
}

export class CircuitBreakerGuard implements AdmissionGuard {
  private readonly _openThreshold: number;
  private readonly _recoveryWindowMs: number;
  private readonly _windowSize: number;
  private readonly _minSamples: number;
  private readonly _emitter: Pick<EventEmitter, "emit"> | null;
  private readonly _clock: Clock;
  private readonly _maxBuckets: number;
  private readonly _buckets = new Map<string, BucketRecord>();

  constructor(options: CircuitBreakerGuardOptions = {}) {
    const openThreshold = options.openThreshold ?? 0.5;
    const recoveryWindowMs = options.recoveryWindowMs ?? 30_000;
    const windowSize = options.windowSize ?? 20;
    const minSamples = Math.min(options.minSamples ?? 5, windowSize);
    const maxBuckets = options.maxBuckets ?? 1024;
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
    if (!Number.isSafeInteger(maxBuckets) || maxBuckets < 1) {
      throw new RangeError(`maxBuckets must be a positive integer, got ${maxBuckets}`);
    }
    this._openThreshold = openThreshold;
    this._recoveryWindowMs = recoveryWindowMs;
    this._windowSize = windowSize;
    this._minSamples = minSamples;
    this._emitter = options.emitter ?? null;
    this._clock = options.clock ?? new SystemClock();
    this._maxBuckets = maxBuckets;
  }

  /** Number of tracked (partition, module, caller) buckets. */
  get bucketCount(): number {
    return this._buckets.size;
  }

  private _bucketKey(partitionId: string, moduleId: string, callerId: string | null): string {
    return `${partitionId || "default"}\u0000${moduleId}\u0000${callerId ?? ""}`;
  }

  private _getBucket(key: string): BucketRecord | undefined {
    let rec = this._buckets.get(key);
    if (rec) {
      this._buckets.delete(key);
      this._buckets.set(key, rec);
      return rec;
    }
    if (this._buckets.size >= this._maxBuckets) {
      // Never drop an open circuit, outstanding probe, or pending outcome.
      for (const [candidateKey, candidate] of this._buckets) {
        if (candidate.state === CircuitBreakerState.CLOSED && candidate.unsettledPermits === 0) {
          this._buckets.delete(candidateKey);
          break;
        }
      }
      if (this._buckets.size >= this._maxBuckets) return undefined;
    }
    rec = {
      state: CircuitBreakerState.CLOSED,
      window: [],
      openedAtMs: null,
      probeInFlight: false,
      unsettledPermits: 0,
    };
    this._buckets.set(key, rec);
    return rec;
  }

  private _effectiveState(rec: BucketRecord): CircuitBreakerState {
    const recoverable = rec.state === CircuitBreakerState.OPEN && rec.openedAtMs !== null &&
      this._clock.monotonicMs() - rec.openedAtMs >= this._recoveryWindowMs;
    return recoverable ? CircuitBreakerState.HALF_OPEN : rec.state;
  }

  getState(moduleId: string, callerId?: string | null, partitionId = "default"): CircuitBreakerState {
    const rec = this._buckets.get(this._bucketKey(partitionId, moduleId, callerId ?? null));
    return rec ? this._effectiveState(rec) : CircuitBreakerState.CLOSED;
  }

  reset(moduleId: string, callerId?: string | null, partitionId = "default"): void {
    const rec = this._buckets.get(this._bucketKey(partitionId, moduleId, callerId ?? null));
    if (!rec) return;
    rec.state = CircuitBreakerState.CLOSED;
    rec.window.length = 0;
    rec.openedAtMs = null;
    rec.probeInFlight = false;
  }

  acquire(view: AdmissionView): AdmissionPermit {
    const partitionId = view.partitionId || "default";
    const key = this._bucketKey(partitionId, view.moduleId, view.callerId);
    const rec = this._getBucket(key);
    if (!rec) {
      throw new CircuitBreakerOpenError(view.moduleId, view.callerId ?? undefined);
    }
    rec.state = this._effectiveState(rec);
    if (rec.state === CircuitBreakerState.OPEN) {
      throw new CircuitBreakerOpenError(view.moduleId, view.callerId ?? undefined);
    }
    let isProbe = false;
    if (rec.state === CircuitBreakerState.HALF_OPEN) {
      if (rec.probeInFlight) {
        throw new CircuitBreakerOpenError(view.moduleId, view.callerId ?? undefined);
      }
      rec.probeInFlight = true;
      isProbe = true;
    }

    rec.unsettledPermits += 1;
    let recorded = false;
    let released = false;
    let retired = false;
    const self = this;
    const retire = (): void => {
      if (retired || !recorded || !released) return;
      retired = true;
      rec.unsettledPermits -= 1;
      if (isProbe) rec.probeInFlight = false;
    };

    return {
      recordOutcome(facts: PermitOutcomeFacts): void {
        if (recorded) return;
        recorded = true;
        try {
          if (!facts.dispatched) {
            // EX-03: Pre-dispatch aborts never pollute circuit breaker window/state.
            return;
          }
          const isSuccess =
            facts.moduleOutcome === "ok" &&
            facts.errorCode === null &&
            (facts.commitState === "committed" || facts.commitState === "not_applicable");

          rec.window.push(isSuccess);
          while (rec.window.length > self._windowSize) rec.window.shift();
          const errors = rec.window.filter((ok) => !ok).length;
          const rate = rec.window.length > 0 ? errors / rec.window.length : 0;

          if (isSuccess) {
            if (rec.state === CircuitBreakerState.HALF_OPEN && isProbe) {
              rec.state = CircuitBreakerState.CLOSED;
              rec.window.length = 0;
              rec.openedAtMs = null;
              self._emit("apcore.circuit.closed", partitionId, view.moduleId, view.callerId, 0, "info");
            }
          } else if (rec.state === CircuitBreakerState.HALF_OPEN && isProbe) {
            rec.state = CircuitBreakerState.OPEN;
            rec.openedAtMs = self._clock.monotonicMs();
            self._emit("apcore.circuit.opened", partitionId, view.moduleId, view.callerId, rate, "warn");
          } else if (
            rec.state === CircuitBreakerState.CLOSED &&
            rec.window.length >= self._minSamples &&
            rate >= self._openThreshold
          ) {
            rec.state = CircuitBreakerState.OPEN;
            rec.openedAtMs = self._clock.monotonicMs();
            self._emit("apcore.circuit.opened", partitionId, view.moduleId, view.callerId, rate, "warn");
          }
        } finally {
          retire();
        }
      },
      releaseCapacity(): void {
        if (released) return;
        released = true;
        retire();
      },
    };
  }

  private _emit(
    eventType: string,
    partitionId: string,
    moduleId: string,
    callerId: string | null,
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
            partition_id: partitionId,
            module_id: moduleId,
            caller_id: callerId,
            error_rate: errorRate,
          }),
        }),
      );
    } catch {
      // Isolated: emitter faults never alter breaker state or invocation outcome.
    }
  }
}

// ---------------------------------------------------------------------------
// Outer Retry Driver (EX-05, EX-06, EX-07)
// ---------------------------------------------------------------------------

const EXTRA_RETRY_CODES: readonly string[] = Object.freeze([
  "CIRCUIT_BREAKER_OPEN",
  "CIRCUIT_OPEN",
  "RATE_LIMITED",
  "CONCURRENCY_LIMIT_EXCEEDED",
  "RESOURCE_ACQUISITION_FAILED",
  "TRANSACTION_BEGIN_FAILED",
  "DEPENDENCY_UNAVAILABLE",
  "SERVICE_UNAVAILABLE",
]);

export function shouldRetryOutcome(outcome: InvocationOutcome<unknown>): boolean {
  if (outcome.status === "succeeded") return false;
  if (outcome.executionState !== "not_executed") return false;
  if (outcome.commitState !== "not_applicable" && outcome.commitState !== "not_started") return false;
  if (outcome.retryable !== true) return false;
  if (outcome.auditStatus !== "recorded" && outcome.auditStatus !== "disabled") return false;
  const code = outcome.error?.code;
  if (!code) return false;
  return RETRYABLE_CANDIDATE_CODES.includes(code) || EXTRA_RETRY_CODES.includes(code);
}

export interface OuterRetryConfig {
  maxRetries?: number;
  strategy?: "exponential" | "fixed";
  baseDelayMs?: number;
  maxDelayMs?: number;
  jitter?: boolean;
}

export class OuterRetryDriver {
  private readonly _maxRetries: number;
  private readonly _strategy: "exponential" | "fixed";
  private readonly _baseDelayMs: number;
  private readonly _maxDelayMs: number;
  private readonly _jitter: boolean;
  private readonly _clock: Clock;

  constructor(config: OuterRetryConfig = {}, clock?: Clock) {
    this._maxRetries = config.maxRetries ?? 3;
    this._strategy = config.strategy ?? "exponential";
    this._baseDelayMs = config.baseDelayMs ?? 100;
    this._maxDelayMs = config.maxDelayMs ?? 5000;
    this._jitter = config.jitter ?? false;
    if (this._maxRetries < 0) throw new RangeError("maxRetries must be >= 0");
    if (this._baseDelayMs < 0 || this._maxDelayMs < 0) throw new RangeError("delays must be >= 0");
    this._clock = clock ?? new SystemClock();
  }

  private _computeDelayMs(attemptIndex: number): number {
    let delay =
      this._strategy === "fixed"
        ? this._baseDelayMs
        : Math.min(this._baseDelayMs * 2 ** attemptIndex, this._maxDelayMs);
    if (this._jitter && delay > 0) {
      delay = Math.floor(delay * (0.5 + Math.random()));
    }
    return Math.max(0, delay);
  }

  private async _sleepCancellable(delayMs: number, cancelToken?: CancelToken | null): Promise<boolean> {
    if (delayMs <= 0) return !(cancelToken?.isCancelled ?? false);
    if (cancelToken?.isCancelled) return false;
    const targetMs = this._clock.monotonicMs() + delayMs;
    const controller = new AbortController();
    const onAbort = () => controller.abort();
    cancelToken?.signal.addEventListener("abort", onAbort, { once: true });
    try {
      await this._clock.sleepUntilMs(targetMs, controller.signal);
      return !(cancelToken?.isCancelled ?? false);
    } catch {
      return false;
    } finally {
      cancelToken?.signal.removeEventListener("abort", onAbort);
    }
  }

  async run<T>(
    invokeOnce: (attemptIndex: number) => Promise<InvocationOutcome<T>>,
    options: { cancelToken?: CancelToken | null; externalRetryOwner?: boolean } = {},
  ): Promise<InvocationOutcome<T>> {
    const maxAttempts = options.externalRetryOwner ? 1 : 1 + this._maxRetries;
    let lastOutcome!: InvocationOutcome<T>;
    for (let attempt = 0; attempt < maxAttempts; attempt += 1) {
      if (options.cancelToken?.isCancelled) {
        throw new ExecutionCancelledError();
      }
      const outcome = await invokeOnce(attempt);
      lastOutcome = outcome;
      if (!shouldRetryOutcome(outcome) || attempt + 1 >= maxAttempts) {
        return outcome;
      }
      const ok = await this._sleepCancellable(this._computeDelayMs(attempt), options.cancelToken);
      if (!ok) {
        return outcome;
      }
    }
    return lastOutcome;
  }
}
