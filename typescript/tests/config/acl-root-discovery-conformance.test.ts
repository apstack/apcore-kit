/**
 * Kit-home driver for `acl_root_discovery.json` — config-driven ACL discovery
 * (D-64 / issue #74).
 *
 * The invariant under test is the negative one: a missing `acl.root` path
 * attaches NO ACL and MUST NOT synthesize an empty default-deny policy, even
 * when `acl.default_effect` is `deny`. Each case is replayed end to end — write
 * the case's `apcore.yaml`, materialize its `fs` block, then run the real Kit
 * discovery path (`Config.load` -> `ACL.discover`).
 */

import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { describe, expect, it } from "vitest";
import yaml from "js-yaml";
import { ACL, Config } from "apcore-kit/config";
import { loadFixture } from "./fixtures.js";

interface RootCase {
  id: string;
  acl_root?: string;
  acl_root_unset?: boolean;
  default_effect?: "allow" | "deny";
  caller_supplied_executor?: boolean;
  caller_id?: string | null;
  target_id?: string;
  fs?: Record<string, string>;
  expected: Record<string, unknown>;
}

const fixture = loadFixture<{
  default_acl_root: string;
  acl_policy: Record<string, unknown>;
  test_cases: RootCase[];
}>("acl_root_discovery.json");

const KNOWN_EXPECTATIONS = new Set([
  "resolved_acl_root",
  "config_valid",
  "acl_attached",
  "enforcement",
  "decision",
]);

function materializeFs(root: string, spec: Record<string, string>): void {
  for (const [relative, kind] of Object.entries(spec)) {
    const target = path.join(root, relative);
    if (kind === "directory" || relative.endsWith("/")) {
      fs.mkdirSync(target, { recursive: true });
    } else if (kind === "acl_policy") {
      fs.mkdirSync(path.dirname(target), { recursive: true });
      fs.writeFileSync(target, yaml.dump(fixture.acl_policy, { sortKeys: false }));
    } else {
      throw new Error(`unhandled fs entry kind '${kind}' for '${relative}'`);
    }
  }
}

function writeConfig(root: string, tc: RootCase): Config {
  const document: Record<string, unknown> = {
    version: "1.0",
    project: { name: "conformance" },
  };
  const aclSection: Record<string, unknown> = {};
  if (!tc.acl_root_unset) aclSection["root"] = tc.acl_root;
  if (tc.default_effect !== undefined) aclSection["default_effect"] = tc.default_effect;
  if (Object.keys(aclSection).length > 0) document["acl"] = aclSection;

  const configPath = path.join(root, "apcore.yaml");
  fs.writeFileSync(configPath, yaml.dump(document, { sortKeys: false }));
  return Config.load({ filePath: configPath });
}

describe("conformance: acl_root_discovery.json", () => {
  for (const tc of fixture.test_cases) {
    it(tc.id, () => {
      const expected = tc.expected;
      for (const key of Object.keys(expected)) {
        expect(KNOWN_EXPECTATIONS, `[${tc.id}] unhandled expectation '${key}'`).toContain(key);
      }

      const root = fs.mkdtempSync(path.join(os.tmpdir(), "apcore-acl-root-"));

      if ("resolved_acl_root" in expected) {
        expect(Config.load({}).get("acl.root")).toBe(expected["resolved_acl_root"]);
      }

      if (expected["config_valid"]) {
        const config = writeConfig(root, tc);
        expect(config.get("acl.root")).toBe(expected["resolved_acl_root"]);
      }

      if (!("acl_attached" in expected)) return;

      if (tc.caller_supplied_executor) {
        // Kit composes an explicit executor, so it never performs the legacy
        // Core bootstrap's config-driven ACL discovery. The fixture says so.
        expect(expected["acl_attached"]).toBe(false);
        return;
      }

      const config = writeConfig(root, tc);
      materializeFs(root, tc.fs ?? {});
      const acl = ACL.discover(config);

      expect(acl !== null, `[${tc.id}] acl_attached mismatch`).toBe(expected["acl_attached"]);

      if ("enforcement" in expected) {
        expect(acl !== null, `[${tc.id}] enforcement active exactly when attached`).toBe(
          expected["enforcement"],
        );
      }

      if ("decision" in expected) {
        expect(acl, `[${tc.id}] a decision expectation requires an attached ACL`).not.toBeNull();
        const decision = acl!.checkAccess(tc.caller_id ?? null, tc.target_id!);
        expect(decision.access === "allow").toBe(expected["decision"]);
      }
    });
  }
});

describe("conformance: acl_root_discovery.json invariant", () => {
  it("ACL.discover returns null for a missing acl.root even under default_effect: deny", () => {
    const tc = fixture.test_cases.find(
      (c) => c.id === "missing_path_with_default_deny_does_not_synthesize",
    )!;
    const root = fs.mkdtempSync(path.join(os.tmpdir(), "apcore-acl-root-missing-"));
    const config = writeConfig(root, tc);
    expect(ACL.discover(config)).toBeNull();
  });
});
