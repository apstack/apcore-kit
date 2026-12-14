/**
 * Unit tests for Step 8 CircuitBreakerGuard (Kit 0.3 replacement for CircuitBreakerMiddleware).
 */

import { describe, expect, it } from "vitest";
import { FakeClock, type AdmissionView, type PermitOutcomeFacts } from "apcore-js";
import { CircuitBreakerGuard, CircuitBreakerOpenError, CircuitBreakerState } from "apcore-kit/runtime";

function view(moduleId = "m.op", callerId: string | null = "svc-a"): AdmissionView {
  return { partitionId: "default", moduleId, callerId, attemptId: "att-1", generation: 1, remainingMs: null };
}

const OK: PermitOutcomeFacts = {
  dispatched: true,
  executionState: "executed",
  moduleOutcome: "ok",
  commitState: "not_applicable",
  auditStatus: "recorded",
  errorCode: null,
  timedOut: false,
  cancelled: false,
};

const ERR: PermitOutcomeFacts = {
  dispatched: true,
  executionState: "executed",
  moduleOutcome: "error",
  commitState: "not_applicable",
  auditStatus: "recorded",
  errorCode: "MODULE_EXECUTE_ERROR",
  timedOut: false,
  cancelled: false,
};

describe("CircuitBreakerGuard", () => {
  it("validates constructor parameters", () => {
    expect(() => new CircuitBreakerGuard({ openThreshold: -0.1 })).toThrow(/openThreshold/);
    expect(() => new CircuitBreakerGuard({ openThreshold: 1.5 })).toThrow(/openThreshold/);
    expect(() => new CircuitBreakerGuard({ recoveryWindowMs: -1 })).toThrow(/recoveryWindowMs/);
    expect(() => new CircuitBreakerGuard({ windowSize: 0 })).toThrow(/windowSize/);
    expect(() => new CircuitBreakerGuard({ minSamples: 0 })).toThrow(/minSamples/);
  });

  it("opens after reaching minSamples and openThreshold, then rejects calls while OPEN", () => {
    const clock = new FakeClock(0);
    const guard = new CircuitBreakerGuard({ openThreshold: 0.5, windowSize: 4, minSamples: 2, recoveryWindowMs: 1000, clock });

    const p1 = guard.acquire(view());
    p1.recordOutcome(ERR);
    p1.releaseCapacity();
    expect(guard.getState("m.op", "svc-a")).toBe(CircuitBreakerState.CLOSED);

    const p2 = guard.acquire(view());
    p2.recordOutcome(ERR);
    p2.releaseCapacity();
    expect(guard.getState("m.op", "svc-a")).toBe(CircuitBreakerState.OPEN);
    expect(() => guard.acquire(view())).toThrow(CircuitBreakerOpenError);
  });

  it("transitions OPEN -> HALF_OPEN -> CLOSED on probe success and re-opens on probe failure", () => {
    const clock = new FakeClock(0);
    const guard = new CircuitBreakerGuard({ openThreshold: 0.5, windowSize: 2, minSamples: 2, recoveryWindowMs: 500, clock });

    for (let i = 0; i < 2; i += 1) {
      const p = guard.acquire(view());
      p.recordOutcome(ERR);
      p.releaseCapacity();
    }
    expect(guard.getState("m.op", "svc-a")).toBe(CircuitBreakerState.OPEN);

    clock.advance(500);
    expect(guard.getState("m.op", "svc-a")).toBe(CircuitBreakerState.HALF_OPEN);

    const failProbe = guard.acquire(view());
    expect(() => guard.acquire(view())).toThrow(CircuitBreakerOpenError);
    failProbe.recordOutcome(ERR);
    failProbe.releaseCapacity();
    expect(guard.getState("m.op", "svc-a")).toBe(CircuitBreakerState.OPEN);

    clock.advance(500);
    const okProbe = guard.acquire(view());
    okProbe.recordOutcome(OK);
    okProbe.releaseCapacity();
    expect(guard.getState("m.op", "svc-a")).toBe(CircuitBreakerState.CLOSED);
  });

  it("ignores non-dispatched pre-dispatch aborts (EX-03)", () => {
    const guard = new CircuitBreakerGuard({ openThreshold: 0.5, windowSize: 2, minSamples: 2 });
    for (let i = 0; i < 5; i += 1) {
      const p = guard.acquire(view());
      p.recordOutcome({ ...ERR, dispatched: false, executionState: "not_executed" });
      p.releaseCapacity();
    }
    expect(guard.getState("m.op", "svc-a")).toBe(CircuitBreakerState.CLOSED);
  });

  it("isolates buckets per (moduleId, callerId) and supports reset()", () => {
    const guard = new CircuitBreakerGuard({ openThreshold: 0.5, windowSize: 2, minSamples: 2 });
    for (let i = 0; i < 2; i += 1) {
      const p = guard.acquire(view("m.a", "c1"));
      p.recordOutcome(ERR);
      p.releaseCapacity();
    }
    expect(guard.getState("m.a", "c1")).toBe(CircuitBreakerState.OPEN);
    expect(guard.getState("m.a", "c2")).toBe(CircuitBreakerState.CLOSED);

    guard.reset("m.a", "c1");
    expect(guard.getState("m.a", "c1")).toBe(CircuitBreakerState.CLOSED);
  });
});
