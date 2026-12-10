/**
 * Kit-home driver for `config_key_governance.json`.
 *
 * The fixture asks whether the SDK's default table, resolved default view and
 * built-in namespace registrations stay inside the key surface the canonical
 * schemas declare, and whether a framework key outside that surface is retained
 * by default and rejected under `_config.strict`.
 *
 * Driven through Core's `Config` (`apcore-js`), which is the configuration
 * implementation Kit loads. The constraint table has no public accessor in
 * this SDK, so that one case is skipped with its reason rather than faked.
 */

import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import yaml from "js-yaml";
import { describe, expect, it, vi } from "vitest";
import { Config as KitConfig } from "apcore-kit/config";
import { loadFixture } from "./fixtures.js";

interface GovernanceCase {
  id: string;
  expected: Record<string, unknown>;
  config?: Record<string, unknown>;
  builtin_namespace?: string;
  builtin_namespaces_registered?: Record<string, string>;
}

const fixture = loadFixture<{
  allowed_keys: string[];
  canonical_defaults: Record<string, unknown>;
  test_cases: GovernanceCase[];
}>("config_key_governance.json");

const allowed = new Set(fixture.allowed_keys);

function flatten(tree: Record<string, unknown>, prefix = ""): Record<string, unknown> {
  const out: Record<string, unknown> = {};
  for (const [key, value] of Object.entries(tree)) {
    const dotPath = prefix ? `${prefix}.${key}` : key;
    if (
      value !== null &&
      typeof value === "object" &&
      !Array.isArray(value) &&
      Object.keys(value as object).length > 0
    ) {
      Object.assign(out, flatten(value as Record<string, unknown>, dotPath));
    } else {
      out[dotPath] = value;
    }
  }
  return out;
}

function nestDotPaths(flat: Record<string, unknown>): Record<string, unknown> {
  const out: Record<string, unknown> = {};
  for (const [dotPath, value] of Object.entries(flat)) {
    const parts = dotPath.split(".");
    let node = out;
    for (const part of parts.slice(0, -1)) {
      if (!(part in node) || typeof node[part] !== "object" || node[part] === null) {
        node[part] = {};
      }
      node = node[part] as Record<string, unknown>;
    }
    node[parts[parts.length - 1]!] = value;
  }
  return out;
}

const REQUIRED = { version: "1.0.0", project: { name: "fixture" } };

function writeDocument(document: Record<string, unknown>): string {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "apcore-key-governance-"));
  const file = path.join(dir, "apcore.yaml");
  fs.writeFileSync(file, yaml.dump(document, { sortKeys: false }), "utf8");
  return file;
}

function canonicalDefault(key: string): unknown {
  return fixture.canonical_defaults[key];
}

function assertSame(actual: unknown, expected: unknown, label: string): void {
  if (typeof actual === "number" && typeof expected === "number") {
    expect(actual, label).toBe(expected);
    return;
  }
  expect(actual, label).toEqual(expected);
}

describe("conformance: config_key_governance.json", () => {
  // The constraint table is not exposed. §9.14's public surface has no
  // enumeration point for it in this SDK, so the case would assert a private
  // table; skip it and say so.
  it.skip("sdk_constraint_table_declares_no_undeclared_key (no public constraint accessor)", () => {});

  it("sdk_default_table_declares_no_undeclared_key", () => {
    const keys = Object.keys(flatten(new KitConfig({}).toJSON()));
    const violations = keys.filter((key) => !allowed.has(key)).sort();
    expect(violations, `default keys no canonical schema allows: ${violations.join(", ")}`).toEqual(
      [],
    );
  });

  it("sdk_reproduces_every_canonical_default", () => {
    const defaults = flatten(new KitConfig({}).toJSON());
    const missing = Object.keys(fixture.canonical_defaults)
      .filter((key) => !(key in defaults))
      .sort();
    expect(missing, `canonical defaults missing from the default table: ${missing.join(", ")}`).toEqual(
      [],
    );
  });

  it("sdk_default_values_match_canonical_defaults", () => {
    const view = new KitConfig({});
    const mismatched: string[] = [];
    for (const key of Object.keys(fixture.canonical_defaults)) {
      try {
        assertSame(view.get(key), canonicalDefault(key), key);
      } catch {
        mismatched.push(`${key}: ${JSON.stringify(view.get(key))} != ${JSON.stringify(canonicalDefault(key))}`);
      }
    }
    expect(mismatched).toEqual([]);
  });

  it("unknown_framework_key_is_retained_by_default", async () => {
    vi.resetModules();
    const { Config } = await import("apcore-js/full");
    const tc = fixture.test_cases.find((c) => c.id === "unknown_framework_key_is_retained_by_default")!;
    const file = writeDocument({ ...REQUIRED, ...nestDotPaths(tc.config ?? {}) });
    const config = Config.load(file);
    expect(config.get("executor.max_call_depth")).toBe(7);
    expect(config.get("executor.zz_undeclared")).toBe("kept");
  });

  it("unknown_framework_key_is_rejected_under_strict and names every key", async () => {
    vi.resetModules();
    const { Config, ConfigError } = await import("apcore-js/full");
    const tc = fixture.test_cases.find((c) => c.id === "unknown_framework_key_is_rejected_under_strict")!;
    const file = writeDocument({ ...REQUIRED, ...nestDotPaths(tc.config ?? {}) });

    let thrown: { code?: string; message?: string } | undefined;
    try {
      Config.load(file);
    } catch (error) {
      thrown = error as { code?: string; message?: string };
    }
    expect(thrown).toBeInstanceOf(ConfigError);
    expect(thrown?.code).toBe(tc.expected["error_code"]);
    for (const key of tc.expected["error_names_all_offending_keys"] as string[]) {
      expect(thrown?.message).toContain(key);
    }
  });

  it("observability_namespace_declares_what_the_schema_declares", async () => {
    vi.resetModules();
    const { Config } = await import("apcore-js/full");
    const tc = fixture.test_cases.find(
      (c) => c.id === "observability_namespace_declares_what_the_schema_declares",
    )!;
    const namespace = tc.builtin_namespace!;
    const file = writeDocument({ apcore: { ...REQUIRED } });
    const config = Config.load(file);
    const keys = Object.keys(flatten(config.namespace(namespace))).map(
      (key) => `${namespace}.${key}`,
    );

    const violations = keys.filter((key) => !allowed.has(key)).sort();
    expect(violations, `namespace keys no schema allows: ${violations.join(", ")}`).toEqual([]);
    const requiredKeys = tc.expected["required_keys"] as string[];
    expect(keys).toEqual(expect.arrayContaining(requiredKeys));
  });

  it("the_three_builtin_namespaces_are_registered", async () => {
    vi.resetModules();
    const { Config } = await import("apcore-js/full");
    const tc = fixture.test_cases.find(
      (c) => c.id === "the_three_builtin_namespaces_are_registered",
    )!;
    const registered = new Map(
      Config.registeredNamespaces().map((ns) => [ns.name, ns.envPrefix]),
    );
    const missing: string[] = [];
    for (const [name, prefix] of Object.entries(tc.builtin_namespaces_registered ?? {})) {
      if (registered.get(name) !== prefix) {
        missing.push(`${name} (expected prefix ${prefix}, got ${registered.get(name) ?? "unregistered"})`);
      }
    }
    expect(missing).toEqual([]);
  });
});
