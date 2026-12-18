/**
 * Unit tests for OuterRetryDriver and shouldRetryOutcome (Kit 0.3 replacement for RetryMiddleware).
 */

import { describe, expect, it } from "vitest";
import {
  CancelToken,
  ExecutionCancelledError,
  FakeClock,
  resolveInvocationOutcome,
  type InvocationOutcome,
} from "apcore-js";
import { OuterRetryDriver, shouldRetryOutcome } from "apcore-kit/runtime";

function outcome(overrides: Partial<Parameters<typeof resolveInvocationOutcome>[0]> = {}): InvocationOutcome {
  return resolveInvocationOutcome({
    invocationId: "inv-1",
    attemptId: "att-1",
    traceId: "trace-1",
    executionState: "not_executed",
    moduleOutcome: "unknown",
    commitState: "not_applicable",
    auditStatus: "recorded",
    errorCode: "CIRCUIT_BREAKER_OPEN",
    errorMessage: "open",
    transientRetryable: true,
    ...overrides,
  });
}

describe("shouldRetryOutcome (EX-05..EX-07)", () => {
  it("retries pre-dispatch retryable candidate codes with recorded/disabled audit", () => {
    expect(shouldRetryOutcome(outcome())).toBe(true);
    expect(shouldRetryOutcome(outcome({ auditStatus: "disabled" }))).toBe(true);
    expect(shouldRetryOutcome(outcome({ errorCode: "MODULE_TIMEOUT" }))).toBe(true);
  });

  it("never retries executed, unknown, committed, or post_commit_failed outcomes", () => {
    expect(shouldRetryOutcome(outcome({ executionState: "executed", moduleOutcome: "error" }))).toBe(false);
    expect(shouldRetryOutcome(outcome({ executionState: "unknown", moduleOutcome: "unknown" }))).toBe(false);
    expect(shouldRetryOutcome(outcome({ commitState: "unknown" }))).toBe(false);
    expect(shouldRetryOutcome(outcome({ auditStatus: "post_commit_failed" }))).toBe(false);
    expect(shouldRetryOutcome(outcome({ transientRetryable: false }))).toBe(false);
    expect(shouldRetryOutcome(outcome({ errorCode: "ACL_DENIED" }))).toBe(false);
  });
});

describe("OuterRetryDriver", () => {
  it("validates config bounds", () => {
    expect(() => new OuterRetryDriver({ maxRetries: -1 })).toThrow(RangeError);
    expect(() => new OuterRetryDriver({ baseDelayMs: -1 })).toThrow(RangeError);
    expect(() => new OuterRetryDriver({ maxDelayMs: -1 })).toThrow(RangeError);
  });

  it("retries up to maxRetries until succeeded", async () => {
    const driver = new OuterRetryDriver({ maxRetries: 3, baseDelayMs: 0, jitter: false });
    let calls = 0;
    const res = await driver.run(async () => {
      calls += 1;
      if (calls < 3) return outcome();
      return resolveInvocationOutcome({
        invocationId: "inv-1",
        attemptId: `att-${calls}`,
        traceId: "trace-1",
        executionState: "executed",
        moduleOutcome: "ok",
        commitState: "not_applicable",
        auditStatus: "recorded",
        output: { ok: true },
      });
    });
    expect(calls).toBe(3);
    expect(res.status).toBe("succeeded");
    expect(res.output).toEqual({ ok: true });
  });

  it("stops immediately when externalRetryOwner is true", async () => {
    const driver = new OuterRetryDriver({ maxRetries: 3, baseDelayMs: 0 });
    let calls = 0;
    const res = await driver.run(
      async () => {
        calls += 1;
        return outcome();
      },
      { externalRetryOwner: true },
    );
    expect(calls).toBe(1);
    expect(res.status).toBe("failed");
  });

  it("stops immediately on non-retryable or executed failure", async () => {
    const driver = new OuterRetryDriver({ maxRetries: 3, baseDelayMs: 0 });
    let calls = 0;
    const res = await driver.run(async () => {
      calls += 1;
      return outcome({ executionState: "executed", moduleOutcome: "error" });
    });
    expect(calls).toBe(1);
    expect(res.executionState).toBe("executed");
  });

  it("throws ExecutionCancelledError when cancelToken is already cancelled", async () => {
    const driver = new OuterRetryDriver({ maxRetries: 2, baseDelayMs: 10 }, new FakeClock(0));
    const token = new CancelToken();
    token.cancel();
    await expect(driver.run(async () => outcome(), { cancelToken: token })).rejects.toBeInstanceOf(
      ExecutionCancelledError,
    );
  });
});
