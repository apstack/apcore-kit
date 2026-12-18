/**
 * Shared resilience types for `apcore-kit/runtime` (0.3 §3.2).
 *
 * Legacy onion middlewares (`CircuitBreakerMiddleware`, `RetryMiddleware`,
 * `LoggingMiddleware`, `builtinMiddlewareFactories`) are retired in APCore 0.35 / Kit 0.3.
 * Use `CircuitBreakerGuard` (Step 8 AdmissionGuard), `OuterRetryDriver`, and
 * `LoggingObserver` (Step 11 OutcomeObserver) instead.
 */

import type { EventEmitter } from "./events.js";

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
  clock?: () => number;
}

export interface RetryConfig {
  maxRetries?: number;
  strategy?: "exponential" | "fixed";
  baseDelayMs?: number;
  maxDelayMs?: number;
  jitter?: boolean;
}
