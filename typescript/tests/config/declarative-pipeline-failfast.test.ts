/**
 * AP-09 §3.2 retirement coverage: declarative `pipeline` configuration is retired
 * and fails closed with CONFIG_INVALID at createApp startup.
 */

import { describe, expect, it } from "vitest";
import * as kitConfig from "../../src/config/index.js";
import { Config } from "../../src/config/index.js";
import { createApp } from "../../src/app/index.js";

describe("Declarative pipeline retirement (AP-09 §3.2)", () => {
  it("removes compilePipelineConfig and buildStrategyFromConfig from apcore-kit/config", () => {
    expect(kitConfig).not.toHaveProperty("compilePipelineConfig");
    expect(kitConfig).not.toHaveProperty("buildStrategyFromConfig");
    expect(kitConfig).not.toHaveProperty("registerStepType");
  });

  it.each([
    ["custom strategy", { strategy: "custom" }],
    ["remove mandatory step", { strategy: "standard", remove: ["acl_check"] }],
    ["configure step", { strategy: "standard", configure: { input_validation: { timeout_ms: 500 } } }],
    ["custom steps", { strategy: "standard", steps: [{ name: "x", type: "custom" }] }],
    ["invalid shape", "standard"],
  ])("rejects retired pipeline config (%s) with CONFIG_INVALID", async (_label, pipeline) => {
    await expect(
      createApp({
        config: new Config({ pipeline }),
        localZeroConfig: true,
        auditDisabled: true,
        registerSysModules: false,
      }),
    ).rejects.toMatchObject({ code: "CONFIG_INVALID" });
  });
});
