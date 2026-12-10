/**
 * Kit-home driver for `config_env.json` — environment-variable to Config path
 * mapping (Algorithm A12-NS, PROTOCOL_SPEC §9.8).
 *
 * The mapping belongs to Core's Config, which `apcore-kit` re-exports and loads
 * through. Each case starts from a fresh module instance so the process-wide
 * namespace registry holds only the framework's own registrations, then
 * registers the fixture's namespaces and applies exactly the case's variable.
 *
 * Two path adaptations are spelled out rather than hidden:
 *  - `sys.*` is the built-in `sys_modules` namespace in Core (`APCORE_SYS`).
 *  - an unmatched `APCORE_` variable belongs to the `apcore` namespace
 *    (§9.8.2 rule 4), so a fixture path that names a framework key without a
 *    namespace prefix is read back as `apcore.<path>`.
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
      const saved = new Map<string, string | undefined>();
      const setEnv = (key: string, value: string | undefined): void => {
        if (!saved.has(key)) saved.set(key, process.env[key]);
        if (value === undefined) delete process.env[key];
        else process.env[key] = value;
      };

      vi.resetModules();
      const { Config } = await import("apcore-js/full");

      try {
        for (const key of Object.keys(process.env)) {
          if (key.startsWith("APCORE_")) setEnv(key, undefined);
        }
        for (const key of ["PORT", "DEBUG", "DATABASE_URL"]) setEnv(key, undefined);

        for (const ns of fixture.namespaces) {
          if (ns.name === "global") {
            Config.envMap(ns.env_map ?? {});
            continue;
          }
          // `observability` and `sys_modules` are pre-registered by Core; the
          // fixture's `sys` is that same built-in namespace under its wire
          // prefix. Only `mcp` needs registering, with this case's env style.
          if (ns.name === "observability" || ns.name === "sys") continue;
          Config.registerNamespace({
            name: ns.name,
            envPrefix: ns.env_prefix,
            maxDepth: ns.max_depth,
            envStyle: tc.env_style ?? "auto",
          });
        }

        setEnv(tc.env_var, tc.env_value);
        const config = Config.load(writeNamespaceDocument());

        if (tc.expected_path === null) {
          expect(
            config.get(tc.env_var) === undefined || config.get(tc.env_var) === null,
          ).toBe(true);
          return;
        }

        const actual = config.get(expectedPath(tc.expected_path));
        expect(actual, `${tc.expected_path} -> ${expectedPath(tc.expected_path)}`).not.toBeUndefined();
        expect(actual).not.toBeNull();
        if (tc.expected_value !== null) {
          expect(String(actual).toLowerCase()).toBe(String(tc.expected_value).toLowerCase());
        }
      } finally {
        for (const [key, value] of saved) {
          if (value === undefined) delete process.env[key];
          else process.env[key] = value;
        }
      }
    });
  }
});
