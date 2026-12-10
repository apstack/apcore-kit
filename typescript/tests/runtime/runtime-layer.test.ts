import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import {
  CancelToken,
  CircuitBreakerOpenError,
  Context,
  ErrorCodeRegistry,
  FakeClock,
  ModuleError,
  Registry,
} from "apcore-js";
import {
  AsyncTaskManager,
  CTX_CIRCUIT_STATE,
  CircuitBreakerMiddleware,
  CircuitBreakerState,
  EventEmitter,
  ManagedReloader,
  RUNTIME_ERROR_CODES,
  RetryMiddleware,
  TaskStatus,
  attachEventEmitter,
  builtinMiddlewareFactories,
  registerRuntimeErrorCodes,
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

      if (tc.scenario === "idle_replace") {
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

  it("enforces CircuitBreaker state transitions, RetryMiddleware execution_state guard, and factories", async () => {
    let now = 1_000;
    const cb = new CircuitBreakerMiddleware({
      openThreshold: 0.5,
      recoveryWindowMs: 500,
      windowSize: 4,
      minSamples: 2,
      clock: () => now,
    });
    const ctx = new Context("0123456789abcdef0123456789abcdef", "svc-a");
    cb.before("m.op", {}, ctx);
    cb.onError("m.op", {}, new Error("fail1"), ctx);
    cb.before("m.op", {}, ctx);
    cb.onError("m.op", {}, new Error("fail2"), ctx);

    expect(cb.getState("m.op", "svc-a")).toBe(CircuitBreakerState.OPEN);
    expect(() => cb.before("m.op", {}, ctx)).toThrow(CircuitBreakerOpenError);
    expect(ctx.data[CTX_CIRCUIT_STATE]).toBe(CircuitBreakerState.OPEN);

    now += 600;
    expect(cb.getState("m.op", "svc-a")).toBe(CircuitBreakerState.HALF_OPEN);

    // RetryMiddleware NEVER retries executed or unknown states even if retryable=true
    const retry = new RetryMiddleware({ maxRetries: 2, baseDelayMs: 0, jitter: false });
    const execErr = new ModuleError(
      "AUDIT_POST_COMMIT_FAILED",
      "post commit",
      { execution_state: "executed" },
      undefined,
      undefined,
      true,
    );
    expect(await retry.onError("m.op", { a: 1 }, execErr, Context.create())).toBeNull();

    const unkErr = new ModuleError(
      "MODULE_TIMEOUT",
      "timeout",
      { execution_state: "unknown" },
      undefined,
      undefined,
      true,
    );
    expect(await retry.onError("m.op", { a: 1 }, unkErr, Context.create())).toBeNull();

    const okErr = new ModuleError(
      "MODULE_UNAVAILABLE",
      "transient",
      { execution_state: "not_executed" },
      undefined,
      undefined,
      true,
    );
    expect(await retry.onError("m.op", { a: 1 }, okErr, Context.create())).not.toBeNull();

    const factories = builtinMiddlewareFactories();
    expect(Object.keys(factories).sort()).toEqual(["circuit_breaker", "logging", "retry"]);
    expect(factories.circuit_breaker!({ min_samples: 3 })).toBeInstanceOf(CircuitBreakerMiddleware);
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
      if (mgr.getStatus(id)?.status === TaskStatus.COMPLETED) break;
      await new Promise((r) => setTimeout(r, 5));
    }
    expect(mgr.getStatus(id)?.status).toBe(TaskStatus.COMPLETED);
    expect(mgr.getStatus(id)?.result).toEqual({ moduleId: "demo.echo", echo: { k: "v" } });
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
    expect(() => mgr.getStatus(tid, "mallory")).toThrow();
    expect(() => mgr.cancel(tid, "mallory")).toThrow();

    // Owner cancels -> token propagates to running callAsync
    expect(mgr.cancel(tid, "alice")).toBe(true);
    for (let i = 0; i < 40; i++) {
      if (mgr.getStatus(tid, "alice")?.status === TaskStatus.CANCELLED) break;
      await new Promise((r) => setTimeout(r, 5));
    }
    expect(sawCancelled).toBe(true);
    expect(mgr.getStatus(tid, "alice")?.status).toBe(TaskStatus.CANCELLED);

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
