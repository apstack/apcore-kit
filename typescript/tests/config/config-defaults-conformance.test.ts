/**
 * Kit-home driver for `config_defaults.json`.
 *
 * Every canonical default resolves through the Kit Config bus with no explicit
 * configuration. This is the caller-facing question — `config.get(key)` — not
 * a comparison against an internal table.
 */

import { describe, expect, it } from "vitest";
import { Config } from "apcore-kit/config";
import { loadFixture } from "./fixtures.js";

interface DefaultCase {
  id: string;
  key: string;
  expected: unknown;
}

const fixture = loadFixture<{ test_cases: DefaultCase[] }>("config_defaults.json");

describe("conformance: config_defaults.json", () => {
  for (const tc of fixture.test_cases) {
    it(tc.id, () => {
      const config = new Config({});
      expect(config.get(tc.key)).toEqual(tc.expected);
    });
  }
});
