import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it, vi } from "vitest";
import {
  CancelToken,
  Context,
  ErrorCodeRegistry,
  FakeClock,
  Registry,
  resolveInvocationOutcome,
} from 'apcore-js';
import { CircuitBreakerOpenError } from '../../src/runtime/errors.js';
import * as kitRuntime from "apcore-kit/runtime";
import {
  AsyncTaskManager,
  CircuitBreakerGuard,
  CircuitBreakerState,
  EventEmitter,
  ManagedReloader,
  OuterRetryDriver,
  RUNTIME_ERROR_CODES,
  TaskStatus,
  attachEventEmitter,
  registerRuntimeErrorCodes,
  shouldRetryOutcome,
  type ApCoreEvent,
} from "apcore-kit/runtime";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const CONFORMANCE_CONFIG = path.resolve(__dirname, "../../../conformance/config");
const CONFORMANCE_RUNTIME = path.resolve(__dirname, "../../../conformance/runtime");

function makeSimpleModule(value: string, inputSchema: Record<string, unknown> = { type: "object", properties: {} }) {
  return {
    value,
    description: `module-${value}`,
    inputSchema,
    outputSchema: { type: "object", properties: { v: { type: "string" } } },
    execute() {
      return { v: value };
    },
  };
}

describe("apcore-kit/runtime host layer", () => {
  it("registers official runtime error codes via Core host-authorized ErrorCodeRegistry", () => {
    const fixture = JSON.parse(
      fs.readFileSync(path.join(CONFORMANCE_CONFIG, "official_layer_error_codes.json"), "utf8"),
    );
    const runtimeCase = fixture.cases.find((c: { layer_id: string }) => c.layer_id === "runtime");

    const { registry, authority } = ErrorCodeRegistry.withAuthority();
    const token = authority.issue("runtime");
    registerRuntimeErrorCodes(registry, token);

    const registered = registry.allCodes;
    for (const code of runtimeCase.expected_codes as string[]) {
      expect(RUNTIME_ERROR_CODES).toContain(code);
      expect(registered.has(code)).toBe(true);
    }
  });

  it("satisfies managed_reloader.json conformance fixture", async () => {
    const fixture = JSON.parse(
      fs.readFileSync(path.join(CONFORMANCE_RUNTIME, "managed_reloader.json"), "utf8"),
    );

    for (const tc of fixture.cases) {
      const registry = new Registry();
      registry.register("demo.mod", makeSimpleModule("v1"));
      const initialHandle = registry.currentGenerationHandle("demo.mod");

      if (tc.scenario === "core_lifecycle_report") {
        const reloader = new ManagedReloader(registry, () => makeSimpleModule("v2"));
        const report = await reloader.asModuleReloader().reload("demo.mod");
        expect(report.kind).toBe(tc.expected.kind);
        expect(report.status).toBe(tc.expected.status);
        expect(report.modules[0].outcome).toBe(tc.expected.outcome);
        expect((registry.get("demo.mod") as { value: string }).value === "v2").toBe(tc.expected.new_impl_active);
      } else if (tc.scenario === "idle_replace") {
        const reloader = new ManagedReloader(registry, () => makeSimpleModule("v2"));
        const res = await reloader.reload("demo.mod");
        expect(res.outcome).toBe(tc.expected.outcome);
        expect(res.newGeneration).toBe(initialHandle.generation + 1);
        expect((registry.get("demo.mod") as { value: string }).value).toBe("v2");
      } else if (tc.scenario === "candidate_load_error") {
        const reloader = new ManagedReloader(registry, () => {
          throw new Error("boom");
        });
        const res = await reloader.reload("demo.mod");
        expect(res.outcome).toBe(tc.expected.outcome);
        expect(registry.currentGenerationHandle("demo.mod").generation).toBe(initialHandle.generation);
        expect(registry.admissionsOpen(initialHandle)).toBe(true);
        expect((registry.get("demo.mod") as { value: string }).value).toBe("v1");
      } else if (tc.scenario === "candidate_invalid_schema") {
        const reloader = new ManagedReloader(registry, () =>
          makeSimpleModule("v2-bad", { type: "not_a_json_type" }),
        );
        const res = await reloader.reload("demo.mod");
        expect(res.outcome).toBe(tc.expected.outcome);
        expect(registry.currentGenerationHandle("demo.mod").generation).toBe(initialHandle.generation);
        expect(registry.admissionsOpen(initialHandle)).toBe(true);
        expect((registry.get("demo.mod") as { value: string }).value).toBe("v1");
      } else if (tc.scenario === "timeout_abort") {
        const clock = new FakeClock(0);
        const aborted: number[] = [];
        const token = new CancelToken();
        const reloader = new ManagedReloader(registry, () => makeSimpleModule("v2"), {
          drainTimeoutMs: 100,
          timeoutPolicy: "abort",
          onDrainAborted: (_h, n) => aborted.push(n),
          clock,
        });
        const lease = registry.acquireGenerationLease(initialHandle, token);
        try {
          const promise = reloader.reload("demo.mod");
          await new Promise((r) => setTimeout(r, 10));
          clock.advance(150);
          const res = await promise;
          expect(res.outcome).toBe(tc.expected.outcome);
          expect(aborted).toEqual([1]);
          expect(token.isCancelled).toBe(false);
          expect(registry.currentGenerationHandle("demo.mod").generation).toBe(initialHandle.generation);
          expect(registry.admissionsOpen(initialHandle)).toBe(true);
        } finally {
          lease.release();
        }
      } else if (tc.scenario === "timeout_cancel_and_drain") {
        const clock = new FakeClock(0);
        const token = new CancelToken();
        const reloader = new ManagedReloader(registry, () => makeSimpleModule("v2"), {
          drainTimeoutMs: 50,
          timeoutPolicy: "cancel_and_drain",
          cancelReason: "host_shutdown",
          postCancelTimeoutMs: 500,
          clock,
        });
        const lease = registry.acquireGenerationLease(initialHandle, token);
        const inFlight = (async () => {
          try {
            while (!token.isCancelled) {
              await new Promise((r) => setTimeout(r, 5));
            }
          } finally {
            lease.release();
          }
        })();
        const reloadPromise = reloader.reload("demo.mod");
        await new Promise((r) => setTimeout(r, 10));
        clock.advance(100);
        const res = await reloadPromise;
        await inFlight;
        expect(res.outcome).toBe(tc.expected.outcome);
        expect(token.isCancelled).toBe(true);
        expect(token.reason).toBe(tc.expected.cancel_reason);
        expect(res.newGeneration).toBe(initialHandle.generation + 1);
        expect((registry.get("demo.mod") as { value: string }).value).toBe("v2");
      }
    }
  });

  it("loads and resumes the exact replacement slot before publishing it", async () => {
    const registry = new Registry();
    const state = { progress: 42 };
    const trace: string[] = [];
    const retiring = {
      ...makeSimpleModule("v1"),
      onDrain: (context: { reasonKind: string }) => { trace.push(context.reasonKind); },
      onDrainAborted: () => {},
      onSuspend: () => { trace.push("suspend"); return state; },
      onUnload: () => { trace.push("old-unload"); },
    };
    await registry.registerVersionSlot("demo.mod", retiring, "1.0.0");
    await registry.registerVersionSlot("demo.mod", makeSimpleModule("unrelated"), "2.0.0");
    const handle = registry.currentGenerationHandle("demo.mod", "1.0.0");
    const candidate = {
      ...makeSimpleModule("replacement"),
      onLoad: () => { trace.push("load"); },
      onResume: async (snapshot: typeof state) => {
        await Promise.resolve();
        expect(snapshot).toEqual(state);
        snapshot.progress++;
        expect(registry.resolveSlotSnapshot("demo.mod", "1.0.0").module).toBe(retiring);
        expect(registry.admissionsOpen(handle)).toBe(false);
        trace.push("resume");
      },
    };
    const reloader = new ManagedReloader(registry, (_moduleId, slot) => {
      expect(slot).toBe("1.0.0");
      return candidate;
    });

    await expect(reloader.reload("demo.mod", { versionSlot: "1.0.0" })).resolves.toMatchObject({ outcome: "reloaded" });
    expect(trace).toEqual(["reload", "suspend", "load", "resume", "old-unload"]);
    expect(state.progress).toBe(42);
    expect(registry.resolveSlotSnapshot("demo.mod", "1.0.0").module).toBe(candidate);
    expect(registry.resolveSlotSnapshot("demo.mod", "2.0.0").module).toMatchObject({ value: "unrelated" });
  });

  it.each([false, true])("compensates a failed resume before returning, with recovery failure %s", async (recoveryFails) => {
    const registry = new Registry();
    const trace: string[] = [];
    const old = {
      ...makeSimpleModule("v1"),
      onSuspend: () => ({ state: 1 }),
      onDrainAborted: (context: { abortReason: string }) => {
        trace.push(context.abortReason);
        if (recoveryFails) throw new Error("readiness recovery failed");
      },
      onUnload: () => { trace.push("old-unload"); },
    };
    await registry.register("demo.mod", old);
    const initial = registry.currentGenerationHandle("demo.mod");
    const reloader = new ManagedReloader(registry, () => ({
      ...makeSimpleModule("v2"),
      onResume: () => { throw new Error("candidate resume failed"); },
      onUnload: () => { trace.push("candidate-unload"); },
    }));
    await expect(reloader.reload("demo.mod")).resolves.toMatchObject({ outcome: "aborted", newGeneration: initial.generation });
    expect(trace).toEqual(["candidate-unload", "drain_error"]);
    expect(registry.get("demo.mod")).toBe(old);
    expect(registry.admissionsOpen(initial)).toBe(!recoveryFails);
    if (recoveryFails) {
      const retry = new ManagedReloader(registry, () => { throw new Error("no candidate"); });
      await expect(retry.reload("demo.mod")).resolves.toMatchObject({ outcome: "aborted" });
      expect(registry.admissionsOpen(initial)).toBe(false);
    }
  });

  it("signals the drain deadline and awaits the hook before recovering", async () => {
    const registry = new Registry();
    const clock = new FakeClock(0);
    const trace: string[] = [];
    const old = {
      ...makeSimpleModule("v1"),
      onDrain: async ({ signal }: { signal: AbortSignal }) => {
        trace.push("draining");
        await new Promise<void>((resolve) => signal.addEventListener("abort", () => resolve(), { once: true }));
        trace.push("drain-cancelled");
      },
      onDrainAborted: () => { trace.push("recovered"); },
    };
    registry.register("demo.mod", old);
    const reloader = new ManagedReloader(registry, () => makeSimpleModule("v2"), { clock, drainTimeoutMs: 10 });
    const reloading = reloader.reload("demo.mod");
    await vi.waitFor(() => expect(trace).toEqual(["draining"]));
    clock.advance(10);
    await expect(reloading).resolves.toMatchObject({
      outcome: "aborted", abortReason: "drain_timeout", drainTimedOut: true, previousReady: true,
    });
    expect(trace).toEqual(["draining", "drain-cancelled", "recovered"]);
    expect(registry.get("demo.mod")).toBe(old);
  }, 500);

  it("enforces CircuitBreakerGuard state transitions, OuterRetryDriver execution_state guard, and retires legacy factories", async () => {
    const clock = new FakeClock(1_000);
    const cb = new CircuitBreakerGuard({
      openThreshold: 0.5,
      recoveryWindowMs: 500,
      windowSize: 4,
      minSamples: 2,
      clock,
    });
    const view = { partitionId: "default", moduleId: "m.op", callerId: "svc-a", attemptId: "att-1", generation: 1, remainingMs: null };
    const errFacts = {
      dispatched: true,
      executionState: "executed" as const,
      moduleOutcome: "error" as const,
      commitState: "not_applicable" as const,
      auditStatus: "recorded" as const,
      errorCode: "MODULE_EXECUTE_ERROR",
      timedOut: false,
      cancelled: false,
    };
    const p1 = cb.acquire(view);
    p1.recordOutcome(errFacts);
    p1.releaseCapacity();
    const p2 = cb.acquire(view);
    p2.recordOutcome(errFacts);
    p2.releaseCapacity();

    expect(cb.getState("m.op", "svc-a")).toBe(CircuitBreakerState.OPEN);
    expect(() => cb.acquire(view)).toThrow(CircuitBreakerOpenError);

    clock.advance(600);
    expect(cb.getState("m.op", "svc-a")).toBe(CircuitBreakerState.HALF_OPEN);

    // OuterRetryDriver NEVER retries executed or unknown states even if transientRetryable=true
    const execOutcome = resolveInvocationOutcome({
      invocationId: "inv-1",
      attemptId: "att-1",
      traceId: "t-1",
      executionState: "executed",
      moduleOutcome: "error",
      commitState: "not_applicable",
      auditStatus: "post_commit_failed",
      errorCode: "AUDIT_POST_COMMIT_FAILED",
      transientRetryable: true,
    });
    expect(shouldRetryOutcome(execOutcome)).toBe(false);

    const unkOutcome = resolveInvocationOutcome({
      invocationId: "inv-2",
      attemptId: "att-2",
      traceId: "t-2",
      executionState: "unknown",
      moduleOutcome: "unknown",
      commitState: "not_applicable",
      auditStatus: "recorded",
      errorCode: "MODULE_TIMEOUT",
      transientRetryable: true,
    });
    expect(shouldRetryOutcome(unkOutcome)).toBe(false);

    const retryableOutcome = resolveInvocationOutcome({
      invocationId: "inv-3",
      attemptId: "att-3",
      traceId: "t-3",
      executionState: "not_executed",
      moduleOutcome: "unknown",
      commitState: "not_applicable",
      auditStatus: "recorded",
      errorCode: "CIRCUIT_BREAKER_OPEN",
      transientRetryable: true,
    });
    expect(shouldRetryOutcome(retryableOutcome)).toBe(true);

    const driver = new OuterRetryDriver({ maxRetries: 1, baseDelayMs: 0 });
    let attempts = 0;
    await driver.run(async () => {
      attempts += 1;
      return retryableOutcome;
    });
    expect(attempts).toBe(2);

    expect(kitRuntime).not.toHaveProperty("builtinMiddlewareFactories");
    expect(kitRuntime).not.toHaveProperty("CircuitBreakerMiddleware");
    expect(kitRuntime).not.toHaveProperty("RetryMiddleware");
  });

  it("delivers events, routes DLQ, bridges Core Observers, and runs AsyncTaskManager", async () => {
    const emitter = new EventEmitter();
    const received: ApCoreEvent[] = [];
    const dlq: ApCoreEvent[] = [];

    emitter.subscribe({
      eventPattern: "apcore.registry.*",
      onEvent: (evt) => {
        received.push(evt);
      },
    });
    emitter.subscribe({
      eventPattern: "apcore.registry.*",
      retry: { maxAttempts: 2, initialBackoffMs: 1, maxBackoffMs: 2 },
      onEvent: () => {
        throw new Error("boom");
      },
    });
    emitter.subscribe({
      eventPattern: "apcore.event.delivery_failed",
      onEvent: (evt) => {
        dlq.push(evt);
      },
    });

    const registry = new Registry();
    const detach = attachEventEmitter(emitter, { registry });
    registry.register("demo.evt", makeSimpleModule("v1"));
    await emitter.flush();
    detach();
    await emitter.shutdown();

    expect(received.some((e) => e.eventType === "apcore.registry.module_registered" && e.moduleId === "demo.evt")).toBe(true);
    expect(dlq.length).toBeGreaterThanOrEqual(1);
    expect(dlq[0]!.data.attempt_count).toBe(2);

    const mgr = new AsyncTaskManager({
      async callAsync(moduleId, inputs) {
        return { moduleId, echo: inputs ?? {} };
      },
    });
    const id = await mgr.submit("demo.echo", { k: "v" });
    for (let i = 0; i < 30; i++) {
      if ((await mgr.getStatus(id))?.status === TaskStatus.COMPLETED) break;
      await new Promise((r) => setTimeout(r, 5));
    }
    expect((await mgr.getStatus(id))?.status).toBe(TaskStatus.COMPLETED);
    expect((await mgr.getStatus(id))?.result).toEqual({ moduleId: "demo.echo", echo: { k: "v" } });
  });

  it("propagates AsyncTaskManager cancelToken to executor, enforces caller ownership, and maps executor.call_completed", async () => {
    let sawCancelled = false;
    let startedResolve!: () => void;
    const started = new Promise<void>((r) => {
      startedResolve = r;
    });

    const mgr = new AsyncTaskManager({
      async callAsync(_moduleId, _inputs, ctx) {
        startedResolve();
        for (let i = 0; i < 40; i++) {
          if (ctx?.cancelToken?.isCancelled) {
            sawCancelled = true;
            return { cancelled: true };
          }
          await new Promise((r) => setTimeout(r, 5));
        }
        return { cancelled: false };
      },
    });

    const ownerCtx = new Context("0123456789abcdef0123456789abcdef", "alice");
    const tid = await mgr.submit("demo.slow", {}, ownerCtx);
    await started;

    // Non-owner cannot inspect or cancel
    await expect(mgr.getStatus(tid, "mallory")).rejects.toThrow();
    await expect(mgr.cancel(tid, "mallory")).rejects.toThrow();

    // Owner cancels -> token propagates to running callAsync
    expect(await mgr.cancel(tid, "alice")).toBe(true);
    await vi.waitFor(() => expect(sawCancelled).toBe(true));
    expect((await mgr.getStatus(tid, "alice"))?.status).toBe(TaskStatus.CANCELLED);

    // Observer bridge maps executor.call_completed -> apcore.module.call.completed
    const emitter = new EventEmitter();
    const mapped: ApCoreEvent[] = [];
    emitter.subscribe({
      eventPattern: "apcore.module.*",
      onEvent: (e) => {
        mapped.push(e);
      },
    });
    const observers: Array<(obs: { eventType: string; moduleId: string | null; payload: Record<string, unknown> }) => void> = [];
    const detach = attachEventEmitter(emitter, {
      executor: {
        addObserver: (fn) => observers.push(fn as never),
        removeObserver: () => true,
      },
    });
    observers[0]!({ eventType: "executor.call_completed", moduleId: "math.add", payload: { duration_ms: 4 } });
    await emitter.flush();
    detach();
    await emitter.shutdown();
    expect(mapped.some((e) => e.eventType === "apcore.module.call.completed" && e.moduleId === "math.add")).toBe(true);
  });
});
