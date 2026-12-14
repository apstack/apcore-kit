/**
 * Cross-language conformance driver for `gate_step_configure.json` under APCore 0.35 / Kit 0.3 §3.2.
 *
 * Declarative `pipeline.configure` is retired in Kit 0.3: every pipeline
 * configuration carrying `configure` fails closed with `CONFIG_INVALID`.
 */

import { describe, expect, it } from "vitest";
import { Config } from "../../src/config/index.js";
import { createApp } from "../../src/app/index.js";
import { loadFixture } from "./fixtures.js";

interface GateStepCase {
  readonly id: string;
  readonly pipeline_config?: Record<string, unknown>;
  readonly input?: { pipeline_config?: Record<string, unknown> };
}

const fixture = loadFixture<{ test_cases: readonly GateStepCase[] }>("gate_step_configure.json");

describe("conformance: gate_step_configure.json (retired in Kit 0.3 -> CONFIG_INVALID)", () => {
  it("loads all canonical cases from gate_step_configure.json", () => {
    expect(fixture.test_cases.length).toBeGreaterThan(0);
  });

  for (const tc of fixture.test_cases) {
    it(tc.id, async () => {
      const pipelineCfg = tc.pipeline_config ?? tc.input?.pipeline_config ?? { strategy: "standard", configure: {} };
      await expect(
        createApp({
          config: new Config({ pipeline: pipelineCfg }),
          localZeroConfig: true,
          auditDisabled: true,
          registerSysModules: false,
        }),
      ).rejects.toMatchObject({ code: "CONFIG_INVALID" });
    });
  }
});
