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

  it("rejects an invalid maxBuckets", () => {
    expect(() => new CircuitBreakerGuard({ maxBuckets: 0 })).toThrow(RangeError);
  });
});
