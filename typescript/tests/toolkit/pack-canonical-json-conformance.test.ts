import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import { PackError, canonicalizeJson } from "../../src/packs/index.js";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const FIXTURE = JSON.parse(
  fs.readFileSync(path.resolve(__dirname, "../../../conformance/packs/fixtures/canonical_json.json"), "utf8"),
);

describe("canonical_json.json", () => {
  it.each(FIXTURE.cases.map((c: any) => [c.id, c]))("%s", (_id, tc: any) => {
    if (tc.expected_error) {
      expect(() => canonicalizeJson(tc.raw_json)).toThrowError(PackError);
      try {
        canonicalizeJson(tc.raw_json);
      } catch (error) {
        expect((error as PackError).code).toBe(tc.expected_error);
      }
      return;
    }
    expect(canonicalizeJson(tc.raw_json)).toBe(tc.expected_canonical);
  });
});
