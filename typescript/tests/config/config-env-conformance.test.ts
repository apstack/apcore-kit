/**
 * Kit-home driver for `config_env.json` — environment-variable to Config path
 * mapping (Algorithm A12-NS, PROTOCOL_SPEC §9.8).
 *
 * The Kit Config loader dispatches each supplied variable in namespace mode.
 * The fixture uses the wire namespace name `sys` for Kit's `sys_modules`.
 */

import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { describe, expect, it, vi } from "vitest";
import { loadFixture } from "./fixtures.js";

interface EnvCase {
  id: string;
  env_style?: "nested" | "flat" | "auto";
  env_var: string;
  env_value: string;
  expected_path: string | null;
  expected_value: string | null;
}

const fixture = loadFixture<{
  namespaces: Array<{
    name: string;
    env_prefix?: string;
    max_depth?: number;
    env_map?: Record<string, string>;
  }>;
  test_cases: EnvCase[];
}>("config_env.json");

const ROOT_PATHS = new Set(["server.port", "storage.database_url", "logging.level"]);
const NAMESPACES = ["apcore", "observability", "mcp", "sys_modules", "obs"];

function expectedPath(raw: string): string {
  if (raw.startsWith("sys.")) return `sys_modules.${raw.slice("sys.".length)}`;
  if (ROOT_PATHS.has(raw)) return raw;
  if (NAMESPACES.some((ns) => raw === ns || raw.startsWith(`${ns}.`))) return raw;
  return `apcore.${raw}`;
}

function writeNamespaceDocument(): string {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "apcore-config-env-"));
  const file = path.join(dir, "apcore.yaml");
  fs.writeFileSync(file, "apcore:\n  version: '1.0.0'\n  project: {name: envtest}\n", "utf8");
  return file;
}

describe("conformance: config_env.json", () => {
  for (const tc of fixture.test_cases) {
    it(tc.id, async () => {
      vi.resetModules();
      const { Config } = await import("apcore-kit/config");
      for (const ns of fixture.namespaces) {
        if (ns.name === "global") {
          Config.envMap(ns.env_map ?? {});
        } else if (ns.name !== "observability" && ns.name !== "sys") {
          Config.registerNamespace({
            name: ns.name,
            envPrefix: ns.env_prefix,
            maxDepth: ns.max_depth,
            envStyle: tc.env_style ?? "auto",
          });
        }
      }

      const file = writeNamespaceDocument();
      try {
        const config = Config.load({ filePath: file, env: { [tc.env_var]: tc.env_value } });
        if (tc.expected_path === null) {
          expect(config.get(tc.env_var)).toBeUndefined();
          return;
        }
        const actual = config.get(expectedPath(tc.expected_path));
        expect(actual, tc.expected_path).toBeDefined();
        expect(actual).not.toBeNull();
        if (tc.expected_value !== null) {
          expect(String(actual).toLowerCase()).toBe(String(tc.expected_value).toLowerCase());
        }
      } finally {
        fs.rmSync(path.dirname(file), { recursive: true, force: true });
      }
    });
  }
});
