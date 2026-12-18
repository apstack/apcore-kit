import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import { PackError, verifyEnvelope } from "../../src/packs/index.js";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const FIXTURE = JSON.parse(
  fs.readFileSync(path.resolve(__dirname, "../../../conformance/packs/fixtures/ed25519_verify.json"), "utf8"),
);
const SOURCE = FIXTURE.source_config;

describe("ed25519_verify.json", () => {
  it.each(FIXTURE.cases.map((c: any) => [c.id, c]))("%s", (_id, tc: any) => {
    const source = { ...(tc.source_config ?? SOURCE), ...(tc.source_overrides ?? {}) };
    if (tc.expected_signing_input_base64) {
      expect(verifyEnvelope(tc.envelope, source, tc.role, tc.source_overrides ?? {})).toBe(
        tc.expected_signing_input_base64,
      );
      return;
    }
    expect(() =>
      verifyEnvelope(tc.envelope, source, tc.role, tc.source_overrides ?? {}),
    ).toThrowError(PackError);
    try {
      verifyEnvelope(tc.envelope, source, tc.role, tc.source_overrides ?? {});
    } catch (error) {
      expect((error as PackError).code).toBe(tc.expected_error);
    }
  });
});
