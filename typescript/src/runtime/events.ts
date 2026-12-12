/**
 * Minimal in-memory EventEmitter and Core Observer bridge for `apcore-kit/runtime`.
 *
 * Retired in 0.3.0 (not included): webhook/file/stdout/filter subscribers,
 * subscriber factories, and duplicate event circuit breakers.
 */

import type { LifecycleCallbacks, ObservationEvent, Observer } from "apcore-js";

export interface ApCoreEvent {
  readonly eventType: string;
  readonly moduleId: string | null;
  readonly timestamp: string;
  readonly severity: string;
  readonly data: Readonly<Record<string, unknown>>;
}

export interface EventRetryConfig {
  readonly maxAttempts: number;
  readonly initialBackoffMs: number;
  readonly maxBackoffMs: number;
  readonly backoffMultiplier: number;
}

export const DEFAULT_EVENT_RETRY: EventRetryConfig = Object.freeze({
  maxAttempts: 3,
  initialBackoffMs: 100,
  maxBackoffMs: 30_000,
  backoffMultiplier: 2.0,
});

export function computeEventRetryDelayMs(cfg: EventRetryConfig, attempt: number): number {
  return Math.min(cfg.maxBackoffMs, Math.floor(cfg.initialBackoffMs * cfg.backoffMultiplier ** attempt));
}

export interface EventSubscriber {
  subscriberId?: string;
  readonly subscriberType?: string;
  readonly eventPattern?: string;
  readonly retry?: Partial<EventRetryConfig>;
  onEvent(event: ApCoreEvent): Promise<void> | void;
  onFailure?(event: ApCoreEvent, error: unknown, attemptCount: number): Promise<void> | void;
}

const DLQ_EVENT_TYPE = "apcore.event.delivery_failed";
const subscriberCounters = new Map<string, number>();

/** Glob-dialect A25 matcher: only `*` and `?` are wildcards; every other char is literal. */
export function matchGlobA25(pattern: string, target: string): boolean {
  let pi = 0;
  let ti = 0;
  let starIdx = -1;
  let matchIdx = 0;

  while (ti < target.length) {
    if (pi < pattern.length && (pattern[pi] === "?" || pattern[pi] === target[ti])) {
      pi++;
      ti++;
    } else if (pi < pattern.length && pattern[pi] === "*") {
      starIdx = pi;
      matchIdx = ti;
      pi++;
    } else if (starIdx !== -1) {
      pi = starIdx + 1;
      matchIdx++;
      ti = matchIdx;
    } else {
      return false;
    }
  }
  while (pi < pattern.length && pattern[pi] === "*") {
    pi++;
  }
  return pi === pattern.length;
}

function ensureSubscriberId(sub: EventSubscriber): string {
  if (sub.subscriberId && typeof sub.subscriberId === "string") {
    return sub.subscriberId;
  }
  const typeName = sub.subscriberType || "subscriber";
  const next = subscriberCounters.get(typeName) ?? 0;
  subscriberCounters.set(typeName, next + 1);
  const generated = `${typeName}-${next}`;
  try {
    sub.subscriberId = generated;
  } catch {
    // Frozen subscriber objects keep working without caching.
  }
  return generated;
}

function resolveRetry(sub: EventSubscriber): EventRetryConfig {
  return {
    maxAttempts: sub.retry?.maxAttempts ?? DEFAULT_EVENT_RETRY.maxAttempts,
    initialBackoffMs: sub.retry?.initialBackoffMs ?? DEFAULT_EVENT_RETRY.initialBackoffMs,
    maxBackoffMs: sub.retry?.maxBackoffMs ?? DEFAULT_EVENT_RETRY.maxBackoffMs,
    backoffMultiplier: sub.retry?.backoffMultiplier ?? DEFAULT_EVENT_RETRY.backoffMultiplier,
  };
}

function matchesEvent(sub: EventSubscriber, eventType: string, isDlq: boolean): boolean {
  const pattern = typeof sub.eventPattern === "string" ? sub.eventPattern : "*";
  if (isDlq && pattern === "*") return false;
  return matchGlobA25(pattern, eventType);
}

function sleep(ms: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

export class EventEmitter {
  private readonly _subscribers: EventSubscriber[] = [];
  private _pending: Promise<void> = Promise.resolve();
  private _shutdown = false;

  constructor(private readonly callbacks?: LifecycleCallbacks) {}

  waitError(): Error | undefined {
    return this.callbacks?.waitError([this]);
  }

  private _deliver<T>(callback: () => T): T {
    return this.callbacks ? this.callbacks.run([this], callback) : callback();
  }

  subscribe(subscriber: EventSubscriber): void {
    if (!subscriber || typeof subscriber.onEvent !== "function") {
      throw new TypeError("Subscriber must define an onEvent(event) method");
    }
    ensureSubscriberId(subscriber);
    this._subscribers.push(subscriber);
  }

  unsubscribe(subscriber: EventSubscriber): void {
    const idx = this._subscribers.indexOf(subscriber);
    if (idx !== -1) this._subscribers.splice(idx, 1);
  }

  emit(event: ApCoreEvent): void {
    if (this._shutdown || this._subscribers.length === 0) return;
    const snapshot = [...this._subscribers];
    const isDlq = event.eventType === DLQ_EVENT_TYPE;
    this._pending = this._pending.then(() => this._deliverBatch(snapshot, event, isDlq));
  }

  async flush(): Promise<void> {
    const error = this.waitError();
    if (error) throw error;
    await this._pending;
  }

  async shutdown(): Promise<void> {
    const error = this.waitError();
    if (error) throw error;
    this._shutdown = true;
    await this._pending;
  }

  private async _deliverBatch(
    subscribers: EventSubscriber[],
    event: ApCoreEvent,
    isDlq: boolean,
  ): Promise<void> {
    const tasks = subscribers
      .filter((sub) => matchesEvent(sub, event.eventType, isDlq))
      .map((sub) =>
        isDlq ? this._deliverSingleNoRetry(sub, event) : this._deliverWithRetry(sub, event),
      );
    if (tasks.length > 0) {
      await Promise.allSettled(tasks);
    }
  }

  private async _deliverSingleNoRetry(sub: EventSubscriber, event: ApCoreEvent): Promise<void> {
    try {
      await this._deliver(() => sub.onEvent(event));
    } catch {
      console.error("Subscriber %s failed to handle DLQ event %s; delivery discarded", sub.subscriberId, event.eventType);
    }
  }

  private async _deliverWithRetry(sub: EventSubscriber, event: ApCoreEvent): Promise<void> {
    const retry = resolveRetry(sub);
    let lastError: unknown = null;
    let attempts = 0;

    for (let attempt = 0; attempt < retry.maxAttempts; attempt++) {
      try {
        await this._deliver(() => sub.onEvent(event));
        return;
      } catch (err) {
        lastError = err;
        attempts++;
        if (attempt + 1 < retry.maxAttempts) {
          const delayMs = computeEventRetryDelayMs(retry, attempt);
          if (delayMs > 0) await sleep(delayMs);
        }
      }
    }

    await this._emitDlq(sub, event, lastError, attempts);
    if (typeof sub.onFailure === "function") {
      try {
        await this._deliver(() => sub.onFailure!(event, lastError, attempts));
      } catch {
        // Isolate subscriber onFailure errors.
      }
    }
  }

  private async _emitDlq(
    sub: EventSubscriber,
    original: ApCoreEvent,
    error: unknown,
    attemptCount: number,
  ): Promise<void> {
    const ts = new Date().toISOString();
    const dlqEvent: ApCoreEvent = Object.freeze({
      eventType: DLQ_EVENT_TYPE,
      moduleId: null,
      timestamp: ts,
      severity: "error",
      data: Object.freeze({
        subscriber_type: sub.subscriberType ?? "subscriber",
        subscriber_id: ensureSubscriberId(sub),
        original_event: {
          name: original.eventType,
          payload: original.data,
          metadata: { module_id: original.moduleId, timestamp: original.timestamp },
        },
        error: {
          type: error instanceof Error ? error.name : "Error",
          message: error instanceof Error ? error.message : String(error ?? ""),
        },
        attempt_count: attemptCount,
        timestamp: ts,
      }),
    });

    const dlqSubs = this._subscribers.filter((s) => matchesEvent(s, DLQ_EVENT_TYPE, true));
    if (dlqSubs.length > 0) {
      await Promise.allSettled(dlqSubs.map((s) => this._deliverSingleNoRetry(s, dlqEvent)));
    }
  }
}

export interface ObservableCoreTarget {
  addObserver(observer: Observer): void;
  removeObserver(observer: Observer): boolean;
}

const OBSERVATION_MAP: Readonly<Record<string, readonly [string, string]>> = Object.freeze({
  "registry.register": ["apcore.registry.module_registered", "info"],
  "registry.registered": ["apcore.registry.module_registered", "info"],
  "registry.unregister": ["apcore.registry.module_unregistered", "info"],
  "registry.unregistered": ["apcore.registry.module_unregistered", "info"],
  "registry.module_load_failed": ["apcore.registry.module_load_failed", "error"],
  "registry.module_drain_timed_out": ["apcore.registry.module_drain_timed_out", "warn"],
  "registry.disabled": ["apcore.module.disabled", "warn"],
  "registry.enabled": ["apcore.module.enabled", "info"],
  "executor.call_started": ["apcore.module.call.started", "info"],
  "executor.call_completed": ["apcore.module.call.completed", "info"],
  "executor.call_succeeded": ["apcore.module.call.completed", "info"],
  "executor.call_failed": ["apcore.module.call.failed", "error"],
  "executor.stream_started": ["apcore.module.stream.started", "info"],
  "executor.stream_completed": ["apcore.module.stream.completed", "info"],
  "executor.stream_failed": ["apcore.module.stream.failed", "error"],
  "executor.stream_post_validation_failed": ["apcore.stream.post_validation_failed", "error"],
});

export function attachEventEmitter(
  emitter: EventEmitter,
  targets: { registry?: ObservableCoreTarget | null; executor?: ObservableCoreTarget | null },
): () => void {
  const observer: Observer = (obs: ObservationEvent) => {
    const mapped = OBSERVATION_MAP[obs.eventType];
    const [eventType, severity] = mapped ?? [`apcore.${obs.eventType}`, "info"];
    const payload = { ...obs.payload };
    if (obs.moduleId !== null && payload.module_id === undefined) {
      payload.module_id = obs.moduleId;
    }
    emitter.emit(
      Object.freeze({
        eventType,
        moduleId: obs.moduleId,
        timestamp: new Date().toISOString(),
        severity: obs.severity ?? severity,
        data: Object.freeze(payload),
      }),
    );
  };

  const attached: ObservableCoreTarget[] = [];
  if (targets.registry) {
    targets.registry.addObserver(observer);
    attached.push(targets.registry);
  }
  if (targets.executor) {
    targets.executor.addObserver(observer);
    attached.push(targets.executor);
  }

  return () => {
    for (const target of attached) {
      target.removeObserver(observer);
    }
  };
}
