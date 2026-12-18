import { describe, expect, it } from "vitest";
import { Type } from "@sinclair/typebox";
import * as core from "apcore-js";
import * as kitCore from "../src/core/index.js";
import * as kitApp from "../src/app/index.js";
import * as kitConfig from "../src/config/index.js";
import * as kitOps from "../src/ops/index.js";
import * as kitRuntime from "../src/runtime/index.js";
import { createApp } from "../src/app/index.js";
import { Config } from "../src/config/index.js";
import {
  ContextLogger,
  LoggingObserver,
  MetricsCollector,
  MetricsObserver,
  UsageCollector,
  UsageObserver,
} from "../src/ops/index.js";

describe("AP-09 & §3.2 retired APIs (TypeScript Kit)", () => {
  it("removes legacy middleware, factory registry, pipeline compiler, and LegacyConfig exports", () => {
    for (const name of ["CircuitBreakerMiddleware", "RetryMiddleware", "LoggingMiddleware", "builtinMiddlewareFactories", "CTX_CIRCUIT_STATE"]) {
      expect(kitRuntime, `Retired runtime.${name} must not exist`).not.toHaveProperty(name);
    }
    for (const name of ["MetricsMiddleware", "ObsLoggingMiddleware", "UsageMiddleware", "PlatformNotifyMiddleware"]) {
      expect(kitOps, `Retired ops.${name} must not exist`).not.toHaveProperty(name);
    }
    for (const name of ["MiddlewareFactoryRegistry", "compilePipelineConfig", "buildStrategyFromConfig", "registerStepType", "LegacyConfig"]) {
      expect(kitConfig, `Retired config.${name} must not exist`).not.toHaveProperty(name);
    }
    expect(kitApp).not.toHaveProperty("registerBuiltinMiddlewareFactories");
  });

  it("shares exact re-export identity between apcore-js and apcore-kit/core", () => {
    expect(kitCore.Registry).toBe(core.Registry);
    expect(kitCore.Executor).toBe(core.Executor);
    expect(kitCore.APCore).toBe(core.APCore);
    expect(kitCore.InMemoryApprovalHandler).toBe(core.InMemoryApprovalHandler);
    expect(kitCore.defineCapability).toBe(core.defineCapability);
  });

  it.each(["mcp.pipeline", "mcp.middleware", "pipeline", "middleware"])(
    "rejects retired config key '%s' with CONFIG_INVALID at createApp startup",
    async (retiredKey) => {
      const cfg = new Config({
        ...(retiredKey === "mcp.pipeline"
          ? { mcp: { pipeline: { strategy: "custom" } } }
          : retiredKey === "mcp.middleware"
            ? { mcp: { middleware: [{ type: "retry" }] } }
            : retiredKey === "pipeline"
              ? { pipeline: { strategy: "custom" } }
              : { middleware: [{ type: "retry" }] }),
      });
      await expect(
        createApp({ config: cfg, localZeroConfig: true, auditDisabled: true, registerSysModules: false }),
      ).rejects.toMatchObject({ code: "CONFIG_INVALID" });
    },
  );

  it.each(["mcp.pipeline", "mcp.middleware", "pipeline", "middleware"])(
    "rejects an explicit empty or null retired key '%s'",
    async (retiredKey) => {
      for (const declared of [[], null]) {
        const cfg = new Config(
          retiredKey === "mcp.pipeline" || retiredKey === "mcp.middleware"
            ? { mcp: { [retiredKey.split(".")[1]!]: declared } }
            : { [retiredKey]: declared },
        );
        await expect(
          createApp({ config: cfg, localZeroConfig: true, auditDisabled: true, registerSysModules: false }),
        ).rejects.toMatchObject({ code: "CONFIG_INVALID" });
      }
    },
  );

  it("starts with undeclared retired keys present only in namespace defaults", async () => {
    const app = await createApp({
      localZeroConfig: true,
      auditDisabled: true,
      registerSysModules: false,
    });
    expect(app).toBeDefined();
  });

  it("wires MetricsObserver, UsageObserver, and LoggingObserver end-to-end via createApp", async () => {
    const logs: unknown[] = [];
    const metrics = new MetricsCollector();
    const usage = new UsageCollector();
    const logger = new ContextLogger({ sink: (record) => { logs.push(record); } });
    const app = await createApp({
      config: new Config({}),
      authorizer: null,
      localZeroConfig: true,
      auditDisabled: true,
      enableEvents: false,
      enableAsyncTasks: false,
      enableMetrics: false,
      enableUsage: false,
      registerSysModules: false,
      outcomeObservers: [
        new MetricsObserver(metrics),
        new UsageObserver(usage),
        new LoggingObserver(logger),
      ],
    });
    app.registry.register("demo.echo", {
      id: "demo.echo",
      description: "echo",
      inputSchema: Type.Object({}),
      outputSchema: Type.Object({ ok: Type.Boolean() }),
      execute: () => ({ ok: true }),
    });
    const out = await app.executor.call("demo.echo", {});
    expect(out).toEqual({ ok: true });
    expect(metrics.exportPrometheus()).toContain('module_id="demo.echo"');
    expect(usage.getModule("demo.echo", "24h").callCount).toBe(1);
    expect(logs.length).toBe(1);
    await app.close();
  });
});
