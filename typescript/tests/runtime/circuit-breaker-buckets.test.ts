import { FakeClock, type PermitOutcomeFacts } from "apcore-js";
import { describe, expect, it } from "vitest";
import { CircuitBreakerGuard, CircuitBreakerState } from "../../src/runtime/index.js";

describe("CircuitBreakerGuard bucket bounds", () => {
  it("bounds tracked buckets to maxBuckets", () => {
    const guard = new CircuitBreakerGuard({ maxBuckets: 3 });
    for (let i = 0; i < 25; i += 1) {
      expect(guard.getState(`module.${i}`, `caller-${i}`)).toBe(CircuitBreakerState.CLOSED);
    }
    expect(guard.bucketCount).toBeLessThanOrEqual(3);
  });

  it("evicts closed empty buckets before busy ones", () => {
    const guard = new CircuitBreakerGuard({ maxBuckets: 2, minSamples: 1, windowSize: 2, openThreshold: 0.5 });
    const permit = guard.acquire({ moduleId: "busy", callerId: "c", partitionId: "p", context: {} } as never);
    permit.recordOutcome({
      dispatched: true,
      moduleOutcome: "error",
      errorCode: "MODULE_EXECUTE_ERROR",
      commitState: "not_applicable",
    } as never);
    expect(guard.getState("busy", "c", "p")).toBe(CircuitBreakerState.OPEN);
    guard.getState("idle", "c", "p");
    guard.getState("fresh", "c", "p");
    expect(guard.bucketCount).toBeLessThanOrEqual(2);
    expect(guard.getState("busy", "c", "p")).toBe(CircuitBreakerState.OPEN);
  });

  it("keeps an unsettled half-open probe at the capacity limit", () => {
    const clock = new FakeClock(0);
    const guard = new CircuitBreakerGuard({
      clock, maxBuckets: 1, minSamples: 1, openThreshold: 1, recoveryWindowMs: 20,
    });
    const first = { moduleId: "module.test", callerId: null, partitionId: "first", context: {} } as never;
    const second = { ...first as object, partitionId: "second", moduleId: "module.test" } as never;
    const failure: PermitOutcomeFacts = {
      dispatched: true, executionState: "executed", moduleOutcome: "error",
      errorCode: "MODULE_EXECUTE_ERROR", commitState: "not_applicable", auditStatus: "recorded",
      timedOut: false, cancelled: false,
    };
    const initial = guard.acquire(first);
    initial.recordOutcome(failure);
    initial.releaseCapacity();
    clock.advance(20);
    const probe = guard.acquire(first);
    probe.releaseCapacity();
    expect(guard.getState("module.test", null, "second")).toBe(CircuitBreakerState.CLOSED);
    expect(guard.bucketCount).toBe(1);
    expect(() => guard.acquire(second)).toThrow();
    expect(() => guard.acquire(first)).toThrow();
    probe.recordOutcome(failure);
    expect(guard.getState("module.test", null, "first")).toBe(CircuitBreakerState.OPEN);
  });

  it("rejects an invalid maxBuckets", () => {
    expect(() => new CircuitBreakerGuard({ maxBuckets: 0 })).toThrow(RangeError);
  });
});
