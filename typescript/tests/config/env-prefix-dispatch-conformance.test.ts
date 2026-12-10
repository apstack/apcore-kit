/**
 * Kit-home driver for `env_prefix_dispatch.json` — namespace-mode environment
 * dispatch (PROTOCOL_SPEC §9.8.2 rules 3 and 4, decision D-146).
 *
 * Only the `apcore` namespace may use the exact prefix `APCORE`; a variable is
 * dispatched to exactly ONE namespace, the longest matching prefix; and an
 * `APCORE_` variable matching no registered prefix belongs to `apcore`.
 */

import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import yaml from "js-yaml";
import { describe, expect, it, vi } from "vitest";
import { loadFixture } from "./fixtures.js";

interface PrefixCase {
  id: string;
  input: {
    namespaces: Array<{ name: string; env_prefix?: string }>;
    config_file?: Record<string, unknown>;
    env?: Record<string, string>;
  };
  expected: {
    register_error_code?: string;
    values?: Record<string, unknown>;
    absent?: string[];
  };
}

const fixture = loadFixture<{ test_cases: PrefixCase[] }>("env_prefix_dispatch.json");

describe("conformance: env_prefix_dispatch.json", () => {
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
          if (key.startsWith("APCORE")) setEnv(key, undefined);
        }

        const namespaces = tc.input.namespaces;
        for (let index = 0; index < namespaces.length; index++) {
          const ns = namespaces[index]!;
          const last = index === namespaces.length - 1;
          if (tc.expected.register_error_code && last) {
            let thrown: { code?: string } | undefined;
            try {
              Config.registerNamespace({ name: ns.name, envPrefix: ns.env_prefix });
            } catch (error) {
              thrown = error as { code?: string };
            }
            expect(thrown).toBeDefined();
            expect(thrown?.code, `${ns.name} registration`).toBe(
              tc.expected.register_error_code,
            );
            return;
          }
          Config.registerNamespace({ name: ns.name, envPrefix: ns.env_prefix });
        }

        for (const [key, value] of Object.entries(tc.input.env ?? {})) {
          setEnv(key, value);
        }

        const dir = fs.mkdtempSync(path.join(os.tmpdir(), "apcore-env-prefix-"));
        const file = path.join(dir, "apcore.yaml");
        fs.writeFileSync(file, yaml.dump(tc.input.config_file ?? {}), "utf8");

        const config = Config.load(file);

        for (const [key, value] of Object.entries(tc.expected.values ?? {})) {
          expect(config.get(key), key).toEqual(value);
        }
        for (const key of tc.expected.absent ?? []) {
          const actual = config.get(key);
          expect(actual === undefined || actual === null, key).toBe(true);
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
