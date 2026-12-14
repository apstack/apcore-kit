/**
 * Conformance driver for `middleware_config.json` under APCore Kit 0.3 §3.2.
 *
 * Legacy declarative `mcp.middleware` chains are retired: empty input returns `[]`,
 * and any non-empty middleware config entry fails closed with `CONFIG_INVALID`.
 */

import { describe, expect, it } from "vitest";
import { buildMiddlewareFromConfig, type MiddlewareConfigEntry } from "../../src/mcp/middleware-builder.js";
import { loadFixture } from "./conformance-fixtures.js";

interface MiddlewareCase {
  readonly id: string;
  readonly input: unknown;
}

interface Fixture {
  readonly test_cases: readonly MiddlewareCase[];
}

const FIXTURE = loadFixture<Fixture>("middleware_config.json");

describe("conformance: middleware_config.json (Kit 0.3 retirement)", () => {
  it("loads middleware_config.json fixture", () => {
    expect(FIXTURE).toBeDefined();
    expect(FIXTURE!.test_cases.length).toBeGreaterThan(0);
  });

  for (const tc of FIXTURE?.test_cases ?? []) {
    it(tc.id, async () => {
      const entries = tc.input as MiddlewareConfigEntry[] | null | undefined;
      if (!entries || (Array.isArray(entries) && entries.length === 0)) {
        await expect(buildMiddlewareFromConfig(entries ?? undefined)).resolves.toEqual([]);
      } else {
        await expect(buildMiddlewareFromConfig(entries)).rejects.toMatchObject({
          code: "CONFIG_INVALID",
          message: expect.stringContaining("mcp.middleware"),
        });
      }
    });
  }
});
