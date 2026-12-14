/**
 * APCore Kit 0.3 W6 conformance tests: CircuitBreakerGuard & OuterRetryDriver (EX-01..EX-10).
 */

import { describe, expect, it } from "vitest";
import { Type } from "@sinclair/typebox";
import {
  CancelToken,
  Context,
  createIdentity,
  Executor,
  FakeClock,
  InMemoryAuditSink,
  ModuleError,
  ModuleTimeoutError,
  Registry,
  type AuditAck,
  type AuditSink,
  type Authorizer,
  type InvocationOutcome,
} from "apcore-js";
import {
  CircuitBreakerGuard,
  CircuitBreakerOpenError,
  CircuitBreakerState,
  OuterRetryDriver,
  shouldRetryOutcome,
} from "../src/runtime/index.js";

const allowAuthorizer: Authorizer = {
  async authorize() {
    return { verdict: "allow" as const, ruleId: "test-allow" };
  },
  checkVisibility() {
    return { visible: true, accessHint: "allowed" as const };
  },
};

function makeCtx(partitionId = "p1", clock?: FakeClock): Context {
  const id = createIdentity("u1", "user", ["admin"], { partition_id: partitionId });
  const ctx = Context.create(id);
  return clock ? ctx.withClock(clock) : ctx;
}

const inputSchema = Type.Object({ x: Type.Integer() });
const outputSchema = Type.Object({ y: Type.Integer() });

describe("W6 Kit resilience (TS)", () => {
  it("EX-01/EX-02/EX-04/EX-09: CircuitBreakerGuard blocks before Step 9, isolates partitions, and holds half-open probe capacity until producer exits", async () => {
    const clock = new FakeClock(1000);
    let dispatched = 0;
    let mode: "fail" | "hang" | "ok" = "fail";
    let probeEnteredResolve!: () => void;
    const probeEntered = new Promise<void>((r) => { probeEnteredResolve = r; });
    let probeGateResolve!: () => void;
    const probeGate = new Promise<void>((r) => { probeGateResolve = r; });

    const reg = new Registry();
    reg.register("mod.cb", {
      description: "cb test",
      inputSchema,
      outputSchema,
      async execute(inputs: Record<string, unknown>) {
        dispatched += 1;
        if (mode === "fail") {
          throw new ModuleError("MODULE_EXECUTE_ERROR", "boom");
        }
        if (mode === "hang") {
          probeEnteredResolve();
          await probeGate;
          return { y: 1 };
        }
        return { y: Number(inputs["x"]) };
      },
    });

    const guard = new CircuitBreakerGuard({
      openThreshold: 0.5,
      minSamples: 2,
      windowSize: 4,
      recoveryWindowMs: 100,
      clock,
    });
    const ex = new Executor({
      registry: reg,
      authorizer: allowAuthorizer,
      auditSink: new InMemoryAuditSink(),
      admissionGuards: [guard],
      clock,
      settings: { defaultTimeoutMs: 50 },
    });

    // EX-01: Two failures open breaker; 3rd call rejected BEFORE Step 9 (D stays 2)
    await expect(ex.callAsync("mod.cb", { x: 1 }, makeCtx("p1", clock))).rejects.toThrow();
    await expect(ex.callAsync("mod.cb", { x: 1 }, makeCtx("p1", clock))).rejects.toThrow();
    expect(dispatched).toBe(2);
    expect(guard.getState("mod.cb", null, "p1")).toBe(CircuitBreakerState.OPEN);

    await expect(ex.callAsync("mod.cb", { x: 1 }, makeCtx("p1", clock))).rejects.toBeInstanceOf(
      CircuitBreakerOpenError,
    );
    expect(dispatched).toBe(2);

    // EX-02: Partition p2 is isolated
    mode = "ok";
    const outP2 = await ex.callAsync("mod.cb", { x: 7 }, makeCtx("p2", clock));
    expect(outP2).toEqual({ y: 7 });

    // EX-04 + EX-09: Half-open probe times out while running -> capacity held until producer exits
    clock.advance(120);
    expect(guard.getState("mod.cb", null, "p1")).toBe(CircuitBreakerState.HALF_OPEN);
    mode = "hang";
    const probeP = ex.callAsync("mod.cb", { x: 1 }, makeCtx("p1", clock));
    await probeEntered;

    await expect(ex.callAsync("mod.cb", { x: 2 }, makeCtx("p1", clock))).rejects.toBeInstanceOf(
      CircuitBreakerOpenError,
    );

    clock.advance(60);
    await expect(probeP).rejects.toBeInstanceOf(ModuleTimeoutError);
    expect(guard.getState("mod.cb", null, "p1")).toBe(CircuitBreakerState.OPEN);

    // Still held even after another recovery window while producer has not exited
    clock.advance(120);
    expect(guard.getState("mod.cb", null, "p1")).toBe(CircuitBreakerState.HALF_OPEN);
    await expect(ex.callAsync("mod.cb", { x: 3 }, makeCtx("p1", clock))).rejects.toBeInstanceOf(
      CircuitBreakerOpenError,
    );

    probeGateResolve();
    await new Promise((r) => setTimeout(r, 10));

    mode = "ok";
    const outOk = await ex.callAsync("mod.cb", { x: 9 }, makeCtx("p1", clock));
    expect(outOk).toEqual({ y: 9 });
    expect(guard.getState("mod.cb", null, "p1")).toBe(CircuitBreakerState.CLOSED);
  });

  it("EX-03: intent audit failure does not pollute circuit breaker", async () => {
    const failingSink: AuditSink = {
      async record(): Promise<AuditAck> {
        throw new Error("audit offline");
      },
    };
    const reg = new Registry();
    reg.register("mod.ok", {
      description: "ok",
      inputSchema,
      outputSchema,
      async execute(inputs: Record<string, unknown>) {
        return { y: Number(inputs["x"]) };
      },
    });
    const guard = new CircuitBreakerGuard({ openThreshold: 0.5, minSamples: 1, windowSize: 4 });
    const ex = new Executor({
      registry: reg,
      authorizer: allowAuthorizer,
      auditSink: failingSink,
      auditFailurePolicy: "fail_closed",
      admissionGuards: [guard],
    });
    for (let i = 0; i < 3; i += 1) {
      await expect(ex.callAsync("mod.ok", { x: 1 }, makeCtx())).rejects.toMatchObject({
        code: "AUDIT_RESERVATION_FAILED",
      });
    }
    expect(guard.getState("mod.ok", null, "p1")).toBe(CircuitBreakerState.CLOSED);
  });

  it("EX-05/EX-06/EX-07: OuterRetryDriver obeys 5 retry preconditions, single retry owner, and cancellable sleep", async () => {
    const clock = new FakeClock(1000);
    const makeFail = (over: Partial<InvocationOutcome<unknown>> = {}): InvocationOutcome<unknown> => ({
      invocationId: "inv-1",
      attemptId: "att-1",
      traceId: "t1",
      status: "failed",
      auditId: "aud-1",
      auditStatus: "recorded",
      idempotencyKey: null,
      executionState: "not_executed",
      executed: false,
      moduleOutcome: "unknown",
      commitState: "not_applicable",
      moduleErrorCode: null,
      retryable: true,
      error: { code: "CIRCUIT_BREAKER_OPEN", message: "open" },
      recovery: { action: "retry" },
      ...over,
    });

    expect(shouldRetryOutcome(makeFail())).toBe(true);
    expect(shouldRetryOutcome(makeFail({ auditStatus: "disabled", auditId: null }))).toBe(true);
    expect(shouldRetryOutcome(makeFail({ executionState: "executed", executed: true }))).toBe(false);
    expect(shouldRetryOutcome(makeFail({ executionState: "unknown", executed: null }))).toBe(false);
    expect(shouldRetryOutcome(makeFail({ auditStatus: "reservation_failed" }))).toBe(false);
    expect(shouldRetryOutcome(makeFail({ error: { code: "ACL_DENIED", message: "denied" } }))).toBe(false);
    expect(shouldRetryOutcome(makeFail({ retryable: false }))).toBe(false);

    const driver = new OuterRetryDriver({ maxRetries: 2, strategy: "fixed", baseDelayMs: 10 }, clock);
    let attempts = 0;
    const p = driver.run(async (attempt) => {
      attempts += 1;
      if (attempt < 2) {
        queueMicrotask(() => setTimeout(() => clock.advance(15), 0));
        return makeFail();
      }
      return {
        invocationId: "inv-1",
        attemptId: `att-${attempt}`,
        traceId: "t1",
        status: "succeeded",
        auditId: "aud-ok",
        auditStatus: "recorded",
        idempotencyKey: null,
        executionState: "executed",
        executed: true,
        moduleOutcome: "ok",
        commitState: "not_applicable",
        moduleErrorCode: null,
        retryable: false,
        output: { ok: true },
      };
    });
    const res = await p;
    expect(res.status).toBe("succeeded");
    expect(attempts).toBe(3);

    // EX-07: single retry owner
    attempts = 0;
    const resSingle = await driver.run(async () => {
      attempts += 1;
      return makeFail();
    }, { externalRetryOwner: true });
    expect(resSingle.status).toBe("failed");
    expect(attempts).toBe(1);

    // Cancellable backoff
    const tok = new CancelToken();
    attempts = 0;
    const cp = driver.run(async () => {
      attempts += 1;
      setTimeout(() => tok.cancel("caller_cancelled"), 0);
      return makeFail();
    }, { cancelToken: tok });
    const cres = await cp;
    expect(cres.status).toBe("failed");
    expect(attempts).toBe(1);
  });
});
