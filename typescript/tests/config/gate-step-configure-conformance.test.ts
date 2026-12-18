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
  readonly input: { readonly yaml: Record<string, unknown> };
  readonly expected: { readonly error_code: string };
}

const fixture = loadFixture<{ test_cases: readonly GateStepCase[] }>("gate_step_configure.json");

describe("conformance: gate_step_configure.json (retired in Kit 0.3 -> CONFIG_INVALID)", () => {
  it("loads all canonical cases from gate_step_configure.json", () => {
    expect(fixture.test_cases.length).toBeGreaterThan(0);
  });

  for (const tc of fixture.test_cases) {
    it(tc.id, async () => {
      await expect(
        createApp({
          config: new Config(tc.input.yaml),
          localZeroConfig: true,
          auditDisabled: true,
          registerSysModules: false,
        }),
      ).rejects.toMatchObject({ code: tc.expected.error_code, message: expect.stringContaining("pipeline") });
    });
  }
});
