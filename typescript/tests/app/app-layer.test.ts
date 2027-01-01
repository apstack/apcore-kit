import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, it, vi } from "vitest";
import { AllowAllAuthorizer, Context, FakeClock, InMemoryAuditSink, InMemoryApprovalHandler, Registry, type ApprovalHandler } from "apcore-js";
import { createApp } from "apcore-kit/app";
import { Config } from "apcore-kit/config";
import { createDiscoveryRegistry } from "apcore-kit/toolkit";

const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

function gate(): { promise: Promise<void>; resolve: () => void } {
  let resolve!: () => void;
  const promise = new Promise<void>((done) => { resolve = done; });
  return { promise, resolve };
}

function slowModule() {
  return {
    description: "Sleep past the configured timeout",
    inputSchema: { type: "object", properties: {} },
    outputSchema: { type: "object" },
    execute: async () => {
      await sleep(200);
      return { ok: true };
    },
  };
}

async function buildApp() {
  const config = new Config();
  config.set("executor.default_timeout", 30_000);
  const app = await createApp({
    config,
    authorizer: new AllowAllAuthorizer(),
    auditSink: new InMemoryAuditSink(),
    approvalHandler: new InMemoryApprovalHandler("approved"),
    registerSysModules: true,
    enableAsyncTasks: false,
    enableEvents: false,
    enableMetrics: false,
    enableUsage: false,
    enableContextLogging: false,
    schemasDir: ".",
  });
  app.registry.register("demo.slow", slowModule());
  return app;
}

describe("apcore-kit/app composition", () => {
  it("uses the configured redaction rules for the app context logger", async () => {
    const config = new Config({ obs: { redaction: { sensitive_keys: ["project-id"], regex_patterns: ["secret-[0-9]+"] } } });
    const sink = vi.fn();
    const app = await createApp({ config, registerSysModules: false, enableContextLogging: true, contextLoggerOptions: { sink } });
    try {
      app.contextLogger!.info("example", { project_id: "sample", note: "secret-42", trace_id: "visible" });
      expect(sink).toHaveBeenCalledWith("info", "example", {
        project_id: "***REDACTED***",
        note: "***REDACTED***",
        trace_id: "visible",
      });
    } finally {
      await app.shutdown();
    }
  });

  it("retains async lifecycle callback ownership on a discovered registry", async () => {
    const root = await mkdtemp(join(tmpdir(), "apcore-kit-discovery-lifecycle-"));
    try {
      await writeFile(join(root, "greeting.mjs"), `
        export default {
          description: "Greet the caller",
          inputSchema: { type: "object" },
          outputSchema: { type: "object" },
          execute: () => ({ greeting: "hello" }),
        };
      `);
      const registry = await createDiscoveryRegistry([root]);
      const app = await createApp({ registry, registerSysModules: false });
      expect(app.registry).toBe(registry);
      expect(app.registry.has("greeting")).toBe(true);
      expect(new Registry().has("greeting")).toBe(false);
      let callbackError: unknown;
      await registry.register("cleanup", {
        description: "Check shutdown ownership in a lifecycle callback",
        inputSchema: { type: "object" },
        outputSchema: { type: "object" },
        execute: () => ({}),
        async onUnload() {
          await Promise.resolve();
          callbackError = await app.startShutdown().wait(100).catch((error: unknown) => error);
        },
      });
      await expect(app.shutdown()).resolves.toMatchObject({ status: "completed" });
      expect(callbackError).toMatchObject({ message: "A lifecycle callback cannot wait for its own operation" });
    } finally {
      await rm(root, { recursive: true, force: true });
    }
  });

  it("drains the registry and reports one correlated shutdown event per app", async () => {
    const first = await createApp({
      registerSysModules: false,
      enableEvents: true,
      authorizer: new AllowAllAuthorizer(),
      auditSink: new InMemoryAuditSink(),
    });
    const second = await createApp({ registry: first.registry, registerSysModules: false, enableEvents: true });
    const events: string[][] = [[], []];
    let unloadCount = 0;
    const started = gate();
    const release = gate();
    await first.registry.register("demo.held", {
      ...slowModule(),
      async execute() {
        started.resolve();
        await release.promise;
        return { active: true };
      },
      onUnload() { unloadCount++; },
    });
    const call = first.executor.call("demo.held", {});
    try {
      await started.promise;
      for (const [index, app] of [first, second].entries()) {
        app.eventEmitter!.subscribe({
          eventPattern: "apcore.client.shutdown_resources_completed",
          async onEvent(event) {
            await expect(app.shutdown()).rejects.toMatchObject({ code: "GENERAL_INVALID_INPUT" });
            events[index]!.push(String(event.data.operation_id));
          },
        });
      }
      const operation = first.startShutdown();
      expect((await operation.wait(0)).status).toBe("pending");
      expect(unloadCount).toBe(0);
      const cancelled = new AbortController();
      const waiter = operation.wait(undefined, cancelled.signal);
      cancelled.abort();
      await expect(waiter).rejects.toMatchObject({ name: "AbortError" });

      release.resolve();
      expect(await call).toEqual({ active: true });
      const [firstReport, secondReport] = await Promise.all([operation.wait(), second.shutdown()]);
      expect(firstReport.status).toBe("completed");
      expect(firstReport.eventFlush).toBe("completed");
      expect(secondReport).toEqual(firstReport);
      expect(firstReport.modules).toMatchObject([{ moduleId: "demo.held", outcome: "removed" }]);
      expect(unloadCount).toBe(1);
      expect(events).toEqual([[firstReport.operationId], [firstReport.operationId]]);
    } finally {
      release.resolve();
      await call.catch(() => {});
      await first.close();
      await second.close();
    }
  });

  it("uses one event flush deadline when several deliveries remain open", async () => {
    const app = await createApp({ registerSysModules: false, enableEvents: true });
    const first = gate();
    const second = gate();
    const entered = gate();
    app.eventEmitter!.subscribe({ eventPattern: "fixture.deliver", onEvent: () => first.promise });
    app.eventEmitter!.subscribe({
      eventPattern: "fixture.deliver",
      onEvent: async () => { entered.resolve(); await second.promise; },
    });
    vi.useFakeTimers();
    try {
      app.eventEmitter!.emit({ eventType: "fixture.deliver", moduleId: null, severity: "info", timestamp: "", data: {} });
      await entered.promise;
      const operation = app.startShutdown({ eventFlushTimeoutMs: 20 });
      await vi.advanceTimersByTimeAsync(14);
      first.resolve();
      await vi.advanceTimersByTimeAsync(5);
      expect(operation.snapshot()).toMatchObject({ status: "pending", eventFlush: "pending" });
      await vi.advanceTimersByTimeAsync(1);
      await expect(operation.wait()).resolves.toMatchObject({ status: "completed", eventFlush: "timeout" });
    } finally {
      first.resolve();
      second.resolve();
      vi.useRealTimers();
      await app.close();
    }
  });

  it("requires a three-method approval handler", async () => {
    const legacyTwoMethod = {
      requestApproval: async () => ({ status: "approved", approvedBy: "auto", reason: null, approvalId: null, metadata: null }),
      checkApproval: async () => ({ status: "approved", approvedBy: "auto", reason: null, approvalId: null, metadata: null }),
    } as unknown as ApprovalHandler;
    await expect(createApp({ approvalHandler: legacyTwoMethod })).rejects.toThrow("ApprovalHandler");
  });

  it("redacts config values in Core audit while updating the real setting", async () => {
    const auditSink = new InMemoryAuditSink();
    const config = new Config({ executor: { default_timeout: 1200 } });
    const app = await createApp({
      config,
      authorizer: new AllowAllAuthorizer(),
      auditSink,
      approvalHandler: new InMemoryApprovalHandler("approved"),
      registerSysModules: true,
    });
    try {
      const id = "system.control.update_config";
      await expect(app.executor.call(id, {
        key: "apcore.executor.default_timeout", value: -5,
      })).rejects.toMatchObject({ code: "CONFIG_INVALID" });
      expect(config.get("executor.default_timeout")).toBe(1200);
      await expect(app.executor.call(id, {
        key: "apcore.executor.default_timeout", value: 2400,
      })).resolves.toMatchObject({ old_value: 1200, new_value: 2400 });
      expect(config.get("executor.default_timeout")).toBe(2400);
      expect(auditSink.records).toHaveLength(4);
      expect(auditSink.records.every((record) => record.redactedInputs?.value === "***REDACTED***")).toBe(true);
    } finally {
      await app.close();
    }
  });

  it("rejects the retired pipeline section from the host config", async () => {
    const config = new Config({ pipeline: "invalid" });
    await expect(createApp({ config })).rejects.toMatchObject({ code: "CONFIG_INVALID" });
  });

  it("uses governed assembly for a configured authorizer and audit sink", async () => {
    const auditSink = new InMemoryAuditSink();
    const app = await createApp({
      authorizer: new AllowAllAuthorizer(),
      auditSink,
      registerSysModules: false,
      enableAsyncTasks: false,
      enableEvents: false,
      enableMetrics: false,
      enableUsage: false,
    });
    expect(app.executor.governanceState()).toMatchObject({
      governedAssembly: true,
      aclConfigured: true,
    });
  });

  it("applies update_config to the next call timeout", async () => {
    const app = await buildApp();
    const updated = await app.executor.call(
      "system.control.update_config",
      { key: "executor.default_timeout", value: 50, reason: "test" },
      Context.create(),
    );
    expect(updated).toMatchObject({ success: true, key: "executor.default_timeout" });
    expect(app.config.get("executor.default_timeout")).toBe(50);

    await expect(app.executor.call("demo.slow", {}, Context.create())).rejects.toMatchObject({
      code: "MODULE_TIMEOUT",
    });
  });

  it("leaves an in-flight call on its original timeout", async () => {
    const app = await buildApp();
    const inFlight = app.executor.call("demo.slow", {}, Context.create());
    await sleep(20);
    await app.executor.call(
      "system.control.update_config",
      { key: "executor.default_timeout", value: 20, reason: "test" },
      Context.create(),
    );
    await expect(inFlight).resolves.toEqual({ ok: true });
    await expect(app.executor.call("demo.slow", {}, Context.create())).rejects.toMatchObject({
      code: "MODULE_TIMEOUT",
    });
  });
});


it("records governed execution duration in the Kit App usage and metrics collectors", async () => {
  const clock = new FakeClock();
  const app = await createApp({
    registerSysModules: false,
    enableMetrics: true,
    enableUsage: true,
    authorizer: new AllowAllAuthorizer(),
    auditSink: new InMemoryAuditSink(),
  });
  try {
    await app.registry.register("demo.timed", {
      description: "Advance the injected clock during dispatch",
      inputSchema: { type: "object" },
      outputSchema: { type: "object" },
      execute() {
        clock.advance(12);
        return { ok: true };
      },
    });
    expect(await app.executor.call("demo.timed", {}, Context.create().withClock(clock))).toEqual({ ok: true });
    expect(app.metricsCollector!.getAvgLatencyMs("demo.timed")).toBeCloseTo(12);
    expect(app.usageCollector!.getModule("demo.timed").avgLatencyMs).toBeCloseTo(12);
  } finally {
    await app.shutdown();
  }
});

it("reports the configured health project through the governed executor", async () => {
  const config = new Config();
  config.set("project.name", "store");
  config.set("project.version", "2.1.0");
  const app = await createApp({
    config,
    authorizer: new AllowAllAuthorizer(),
    auditSink: new InMemoryAuditSink(),
    registerSysModules: true,
  });
  try {
    const result = await app.executor.call("system.health.summary", {});
    expect(result.project).toEqual({ name: "store", version: "2.1.0" });
    expect(Object.keys(result).sort()).toEqual(["modules", "project", "summary"]);
  } finally {
    await app.close();
  }
});
