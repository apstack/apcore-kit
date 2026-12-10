import { describe, expect, it } from "vitest";
import { AutoApproveHandler, Context } from "apcore-js";
import { createApp } from "apcore-kit/app";
import { Config } from "apcore-kit/config";

const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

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
    approvalHandler: new AutoApproveHandler(),
    governed: false,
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
