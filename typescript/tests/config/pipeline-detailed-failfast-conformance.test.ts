/**
 * Cross-language conformance driver for `pipeline_failfast_config.json` under Kit 0.3 §3.2.
 *
 * Declarative `pipeline` configuration is retired in Kit 0.3 and fails closed
 * with `CONFIG_INVALID` at `createApp` startup.
 */

import { describe, expect, it } from "vitest";
import { Config } from "../../src/config/index.js";
import { createApp } from "../../src/app/index.js";
import { loadFixture } from "./fixtures.js";

interface FailfastCase {
  readonly id: string;
  readonly input: { readonly yaml: Record<string, unknown> } | { readonly strategy: Record<string, unknown> };
  readonly expected: { readonly error_code: string };
}

const fixture = loadFixture<{ test_cases: readonly FailfastCase[] }>("pipeline_failfast_config.json");

describe("Conformance: pipeline configuration fail-fast (pipeline_failfast_config.json)", () => {
  it("loads all canonical cases from pipeline_failfast_config.json", () => {
    expect(fixture.test_cases.length).toBeGreaterThan(0);
  });

  for (const tc of fixture.test_cases) {
    it(tc.id, async () => {
      const config = "yaml" in tc.input ? tc.input.yaml : { pipeline: tc.input.strategy };
      await expect(
        createApp({
          config: new Config(config),
          localZeroConfig: true,
          auditDisabled: true,
          registerSysModules: false,
        }),
      ).rejects.toMatchObject({ code: tc.expected.error_code, message: expect.stringContaining("pipeline") });
    });
  }
});
