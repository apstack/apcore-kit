/**
 * AP-09 §3.2 retirement coverage: declarative pipeline step definitions
 * (`pipeline-steps.ts`, `step-type-registry.ts`) are retired in Kit 0.3.
 */

import { describe, expect, it } from "vitest";
import { AllowAllAuthorizer, Executor, InMemoryAuditSink, Registry } from "apcore-js";
import * as kitConfig from "../../src/config/index.js";
import { Config } from "../../src/config/index.js";
import { createApp } from "../../src/app/index.js";

describe("Declarative pipeline steps retirement (AP-09 §3.2)", () => {
  it("does not export retired pipeline step builders or step type registries", () => {
    for (const name of [
      "compilePipelineConfig",
      "buildStrategyFromConfig",
      "buildStrategyFromConfigAsync",
      "registerStepType",
      "MiddlewareFactoryRegistry",
    ]) {
      expect(kitConfig).not.toHaveProperty(name);
    }
  });

  it("executes on the fixed governed pipeline without configurable step definitions", () => {
    const executor = new Executor({
      registry: new Registry(),
      authorizer: new AllowAllAuthorizer(),
      auditSink: new InMemoryAuditSink(),
    });
    expect(executor.describePipeline().name).toBe("governed");
  });

  it("fails closed with CONFIG_INVALID when pipeline.steps is configured", async () => {
    await expect(
      createApp({
        config: new Config({ pipeline: { steps: [{ name: "custom", type: "middleware" }] } }),
        localZeroConfig: true,
        auditDisabled: true,
        registerSysModules: false,
      }),
    ).rejects.toMatchObject({ code: "CONFIG_INVALID" });
  });
});
