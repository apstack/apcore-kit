/**
 * Kit-home driver for `pipeline_failfast_config.json` under Kit 0.3 §3.2.
 */

import { describe, expect, it } from "vitest";
import { Config } from "../../src/config/index.js";
import { createApp } from "../../src/app/index.js";
import { loadFixture } from "./fixtures.js";

interface FailfastCase {
  readonly id: string;
  readonly pipeline_config?: Record<string, unknown>;
  readonly input?: { pipeline_config?: Record<string, unknown> };
}

const fixture = loadFixture<{ test_cases: readonly FailfastCase[] }>("pipeline_failfast_config.json");

describe("conformance: pipeline_failfast_config.json (Kit 0.3 retirement)", () => {
  for (const tc of fixture.test_cases) {
    it(tc.id, async () => {
      const pipelineCfg = tc.pipeline_config ?? tc.input?.pipeline_config ?? { strategy: "standard" };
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
