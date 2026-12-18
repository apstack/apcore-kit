/**
 * Conformance driver for `pipeline_section_wiring.json` under Kit 0.3 §3.2.
 *
 * Declarative `pipeline:` config sections are retired in Kit 0.3 and fail closed
 * with `CONFIG_INVALID` at `createApp` startup, while configs without a `pipeline`
 * section assemble cleanly on the fixed governed pipeline.
 */

import fs from "node:fs";
import { describe, expect, it } from "vitest";
import { Config } from "../../src/config/index.js";
import { createApp } from "../../src/app/index.js";
import { fixturePath } from "./fixtures.js";

interface WiringCase {
  readonly id: string;
  readonly config?: Record<string, unknown>;
  readonly input?: { config?: Record<string, unknown>; yaml?: Record<string, unknown> };
}

const fixture = JSON.parse(
  fs.readFileSync(fixturePath("pipeline_section_wiring.json"), "utf-8"),
) as { test_cases: readonly WiringCase[] };

describe("pipeline_section_wiring.json (Kit 0.3 retirement)", () => {
  it("loads all canonical cases from pipeline_section_wiring.json", () => {
    expect(fixture.test_cases.length).toBeGreaterThan(0);
  });

  for (const tc of fixture.test_cases) {
    it(tc.id, async () => {
      const raw = tc.config ?? tc.input?.config ?? tc.input?.yaml ?? {};
      const hasPipeline =
        Object.prototype.hasOwnProperty.call(raw, "pipeline") ||
        (typeof raw["apcore"] === "object" &&
          raw["apcore"] !== null &&
          Object.prototype.hasOwnProperty.call(raw["apcore"] as Record<string, unknown>, "pipeline"));
      if (hasPipeline) {
        await expect(
          createApp({
            config: new Config(raw),
            localZeroConfig: true,
            auditDisabled: true,
            registerSysModules: false,
          }),
        ).rejects.toMatchObject({ code: "CONFIG_INVALID" });
      } else {
        const app = await createApp({
          config: new Config(raw),
          localZeroConfig: true,
          auditDisabled: true,
          registerSysModules: false,
        });
        expect(app.executor.describePipeline().name).toBe("governed");
        await app.close();
      }
    });
  }
});
