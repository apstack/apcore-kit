import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import { PackError, extractArtifact } from "../../src/packs/index.js";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const FIXTURE = JSON.parse(
  fs.readFileSync(path.resolve(__dirname, "../../../conformance/packs/fixtures/archive_safety.json"), "utf8"),
);
const SOURCE = FIXTURE.source_config;

describe("archive_safety.json", () => {
  it.each(FIXTURE.cases.map((c: any) => [c.id, c]))("%s", (_id, tc: any) => {
    if (tc.platforms && !tc.platforms.includes(process.platform)) return;
    const limits: Record<string, unknown> = {
      ...(tc.limits ?? {}),
      ...(tc.allowed_extensions ? { allowed_extensions: tc.allowed_extensions } : {}),
    };
    if (tc.windows_package_file_path_units !== undefined) {
      const units = tc.windows_package_file_path_units as number;
      const relative = Object.keys(tc.expected_files_utf8 ?? { "readme.txt": "" })[0]!.replaceAll("/", "\\");
      const rootLen = units - 1 - relative.length;
      limits.package_root = "C:\\" + "a".repeat(Math.max(0, rootLen - 3));
    }
    const calls: Record<string, number> = {};
    const run = () =>
      extractArtifact(tc.catalog_json, Buffer.from(tc.wire_base64, "base64"), tc.source_config ?? SOURCE, {
        limits,
        decryptor: tc.decryptor?.kind,
        validator: tc.validator,
        hookCalls: calls,
      });
    if (tc.expected_error) {
      try {
        run();
        throw new Error(`expected ${tc.expected_error}`);
      } catch (error) {
        expect(error).toBeInstanceOf(PackError);
        expect((error as PackError).code).toBe(tc.expected_error);
      }
      return;
    }
    expect(run()).toEqual(tc.expected_files_utf8);
    for (const [hook, count] of Object.entries(tc.expected_hook_calls ?? {})) {
      expect(calls[hook]).toBe(count);
    }
  });
});
