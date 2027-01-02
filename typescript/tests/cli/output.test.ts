/**
 * Tests for TTY-adaptive output formatting.
 */

import { describe, it, expect, vi, afterEach, beforeEach } from "vitest";
import {
  formatExecResult,
  resolveFormat,
  truncate,
  formatModuleList,
  formatModuleDetail,
} from "../../src/cli/output.js";
import type { ModuleDescriptor } from "../../src/cli/cli.js";

describe("resolveFormat()", () => {
  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("returns explicit format when provided", () => {
    expect(resolveFormat("json")).toBe("json");
    expect(resolveFormat("table")).toBe("table");
  });

  it("returns 'table' when stdout is TTY and no explicit format", () => {
    const original = process.stdout.isTTY;
    Object.defineProperty(process.stdout, "isTTY", { value: true, configurable: true });
    expect(resolveFormat()).toBe("table");
    Object.defineProperty(process.stdout, "isTTY", { value: original, configurable: true });
  });

  it("returns 'json' when stdout is not TTY", () => {
    const original = process.stdout.isTTY;
    Object.defineProperty(process.stdout, "isTTY", { value: false, configurable: true });
    expect(resolveFormat()).toBe("json");
    Object.defineProperty(process.stdout, "isTTY", { value: original, configurable: true });
  });
});

describe("truncate()", () => {
  it("returns text unchanged when under max length", () => {
    expect(truncate("hello", 80)).toBe("hello");
  });

  it("truncates and adds '...' when over max length", () => {
    const result = truncate("a".repeat(100), 80);
    expect(result.length).toBe(80);
    expect(result.endsWith("...")).toBe(true);
  });

  it("handles exact max length without truncation", () => {
    const text = "a".repeat(80);
    expect(truncate(text, 80)).toBe(text);
  });
});

describe("formatModuleList()", () => {
  let output: string;

  beforeEach(() => {
    output = "";
    vi.spyOn(process.stdout, "write").mockImplementation((chunk: string | Uint8Array) => {
      output += typeof chunk === "string" ? chunk : chunk.toString();
      return true;
    });
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  const makeMod = (id: string, desc: string, tags: string[] = []): ModuleDescriptor => ({
    moduleId: id,
    name: id,
    description: desc,
    tags,
  });

  it("outputs JSON array for json format", () => {
    formatModuleList([makeMod("math.add", "Add numbers", ["math"])], "json");
    const parsed = JSON.parse(output);
    expect(parsed).toEqual([
      { id: "math.add", description: "Add numbers", tags: ["math"] },
    ]);
  });

  it("outputs plain-text table for table format", () => {
    formatModuleList([makeMod("math.add", "Add two numbers")], "table");
    expect(output).toContain("ID");
    expect(output).toContain("Description");
    expect(output).toContain("math.add");
    expect(output).toContain("Add two numbers");
  });

  it("shows 'No modules found.' for empty list", () => {
    formatModuleList([], "table");
    expect(output).toContain("No modules found.");
  });

  it("shows 'No modules found matching tags:' when filter active", () => {
    formatModuleList([], "table", ["math"]);
    expect(output).toContain("No modules found matching tags: math");
  });

  it("wraps a long first sentence without ellipses or losing text", () => {
    const longDesc = "An extended description " + "with many words ".repeat(7) + "and a distinctive ending";
    formatModuleList([makeMod("m", longDesc)], "table");
    expect(output).toContain("and a distinctive ending");
    expect(output).not.toContain("...");
    expect(output.split("\n").every((line) => line.length <= (process.stdout.columns ?? 80))).toBe(true);
  });

  it("uses the CLI summary or first sentence in the table and leaves JSON unchanged", async () => {
    const modules = [
      { ...makeMod("m.first", "Base description."), metadata: { display: { cli: {
        summary: "Short label.", description: "Long help description. More details.",
      } } } },
      makeMod("m.second", "First sentence. Additional details.")
    ];
    await formatModuleList(modules, "table");
    expect(output).toContain("Short label.");
    expect(output).toContain("First sentence.");
    expect(output).not.toMatch(/More details|Additional details/);
    output = "";
    await formatModuleList(modules, "json");
    expect(JSON.parse(output).map((m: ModuleDescriptor) => m.description)).toEqual(modules.map((m) => m.description));
  });

  it("outputs [] for empty list (json)", () => {
    formatModuleList([], "json");
    expect(JSON.parse(output)).toEqual([]);
  });

  // --- Regression: csv/yaml/jsonl silently produced no output (spec-declared
  // --format choices for `list`, but formatModuleList's if/else-if chain had
  // no branch for them) ---
  it("outputs actual CSV rows for csv format, not empty output", () => {
    formatModuleList([makeMod("math.add", "Add numbers", ["math"])], "csv");
    expect(output.length).toBeGreaterThan(0);
    expect(output).toContain("id,description,tags");
    expect(output).toContain("math.add");
  });

  it("outputs actual JSONL rows for jsonl format, not empty output", () => {
    formatModuleList([makeMod("math.add", "Add numbers", ["math"])], "jsonl");
    expect(output.length).toBeGreaterThan(0);
    const rows = output.trim().split("\n").map((l) => JSON.parse(l));
    expect(rows).toEqual([{ id: "math.add", description: "Add numbers", tags: ["math"] }]);
  });

  it("outputs actual YAML for yaml format, not empty output", async () => {
    const yamlLib = (await import("js-yaml")).default;
    formatModuleList([makeMod("math.add", "Add numbers", ["math"])], "yaml");
    expect(output.length).toBeGreaterThan(0);
    const parsed = yamlLib.load(output);
    expect(parsed).toEqual([{ id: "math.add", description: "Add numbers", tags: ["math"] }]);
  });
});

describe("formatModuleDetail()", () => {
  let output: string;

  beforeEach(() => {
    output = "";
    vi.spyOn(process.stdout, "write").mockImplementation((chunk: string | Uint8Array) => {
      output += typeof chunk === "string" ? chunk : chunk.toString();
      return true;
    });
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  const baseMod: ModuleDescriptor = {
    moduleId: "test.mod",
    name: "test.mod",
    description: "A test module",
    tags: ["test"],
    inputSchema: { type: "object", properties: { x: { type: "string" } } },
    outputSchema: { type: "object", properties: { y: { type: "string" } } },
  };

  it("outputs full JSON object for json format", () => {
    formatModuleDetail(baseMod, "json");
    const parsed = JSON.parse(output);
    expect(parsed.id).toBe("test.mod");
    expect(parsed.description).toBe("A test module");
    expect(parsed.input_schema).toBeDefined();
    expect(parsed.tags).toEqual(["test"]);
  });

  it("outputs structured text for table format", () => {
    formatModuleDetail(baseMod, "table");
    expect(output).toContain("Module: test.mod");
    expect(output).toContain("A test module");
    expect(output).toContain("Input Schema:");
    expect(output).toContain("Output Schema:");
    expect(output).toContain("Tags: test");
  });

  it("includes annotations (non-default values only)", () => {
    const mod = {
      ...baseMod,
      annotations: { readonly: true, destructive: false, idempotent: true },
    } as ModuleDescriptor;
    formatModuleDetail(mod, "table");
    expect(output).toContain("Annotations:");
    expect(output).toContain("readonly: true");
    expect(output).toContain("idempotent: true");
    expect(output).not.toContain("destructive");
  });

  it("includes extension metadata (x- prefixed)", () => {
    const mod = {
      ...baseMod,
      metadata: { "x-owner": "team-a", "x-cost": 0.5, normal: "skip" },
    } as ModuleDescriptor;
    formatModuleDetail(mod, "json");
    const parsed = JSON.parse(output);
    expect(parsed["x-owner"]).toBe("team-a");
    expect(parsed["x-cost"]).toBe(0.5);
    expect(parsed.normal).toBeUndefined();
  });

  it("omits empty sections", () => {
    const mod: ModuleDescriptor = {
      moduleId: "minimal",
      name: "minimal",
      description: "Minimal",
    };
    formatModuleDetail(mod, "table");
    expect(output).not.toContain("Input Schema:");
    expect(output).not.toContain("Annotations:");
    expect(output).not.toContain("Tags:");
  });

  // --- Regression: same missing-branch gap as formatModuleList — `describe`
  // declares csv/yaml/jsonl as valid --format choices but formatModuleDetail's
  // if/else-if chain had no branch for them, silently producing no output ---
  it("outputs an actual CSV row for csv format, not empty output", () => {
    formatModuleDetail(baseMod, "csv");
    expect(output.length).toBeGreaterThan(0);
    expect(output).toContain("id");
    expect(output).toContain("test.mod");
  });

  it("outputs an actual JSONL line for jsonl format, not empty output", () => {
    formatModuleDetail(baseMod, "jsonl");
    expect(output.length).toBeGreaterThan(0);
    const rows = output.trim().split("\n").map((l) => JSON.parse(l));
    expect(rows).toHaveLength(1);
    expect(rows[0].id).toBe("test.mod");
  });

  it("outputs actual YAML for yaml format, not empty output", async () => {
    const yamlLib = (await import("js-yaml")).default;
    formatModuleDetail(baseMod, "yaml");
    expect(output.length).toBeGreaterThan(0);
    const parsed = yamlLib.load(output) as Record<string, unknown>;
    expect(parsed.id).toBe("test.mod");
    expect(parsed.description).toBe("A test module");
  });
});

describe("formatExecResult()", () => {
  let output: string;

  beforeEach(() => {
    output = "";
    vi.spyOn(process.stdout, "write").mockImplementation((chunk: string | Uint8Array) => {
      output += typeof chunk === "string" ? chunk : chunk.toString();
      return true;
    });
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("outputs nothing for null result", () => {
    formatExecResult(null, "json");
    expect(output).toBe("");
  });

  it("outputs nothing for undefined result", () => {
    formatExecResult(undefined, "json");
    expect(output).toBe("");
  });

  it("outputs JSON for dict result when format is json", () => {
    formatExecResult({ a: 1, b: 2 }, "json");
    const parsed = JSON.parse(output);
    expect(parsed).toEqual({ a: 1, b: 2 });
  });

  it("outputs key/value table for dict result when format is table", () => {
    formatExecResult({ name: "Alice", age: 30 }, "table");
    expect(output).toContain("Key");
    expect(output).toContain("Value");
    expect(output).toContain("name");
    expect(output).toContain("Alice");
  });

  it("outputs JSON for array result regardless of format", () => {
    formatExecResult([1, 2, 3], "table");
    const parsed = JSON.parse(output);
    expect(parsed).toEqual([1, 2, 3]);
  });

  it("outputs plain text for string result", () => {
    formatExecResult("hello world", "json");
    expect(output).toBe("hello world\n");
  });

  it("outputs string representation for number", () => {
    formatExecResult(42, "json");
    expect(output).toBe("42\n");
  });

  // --- W-17 YAML spec-conformance regression ---
  it("YAML output quotes values containing ': ' (js-yaml roundtrip)", async () => {
    const yaml = (await import("js-yaml")).default;
    formatExecResult({ msg: "key: value" }, "yaml");
    const parsed = yaml.load(output);
    expect(parsed).toEqual({ msg: "key: value" });
  });

  it("YAML output handles leading '-' / '@' / '#' without producing ambiguous YAML", async () => {
    const yaml = (await import("js-yaml")).default;
    formatExecResult({ a: "- item", b: "@handle", c: "#tag" }, "yaml");
    const parsed = yaml.load(output);
    expect(parsed).toEqual({ a: "- item", b: "@handle", c: "#tag" });
  });

  it("YAML output preserves nested structure (regression: previously JSON-stringified)", async () => {
    const yaml = (await import("js-yaml")).default;
    formatExecResult({ a: { b: { c: 1 } } }, "yaml");
    const parsed = yaml.load(output);
    expect(parsed).toEqual({ a: { b: { c: 1 } } });
  });

  // --- W-18 CSV nested-object regression ---
  it("CSV output JSON-serializes nested objects (no more [object Object])", () => {
    formatExecResult({ user: { name: "Alice" }, count: 3 }, "csv");
    expect(output).not.toContain("[object Object]");
    // The nested object value must be JSON-encoded (quoted because of commas).
    expect(output).toMatch(/"\{""name"":""Alice""\}"/);
  });

  it("CSV output renders scalars as plain strings (RFC 4180 CRLF)", () => {
    formatExecResult({ a: 1, b: "hi" }, "csv");
    expect(output).toBe("a,b\r\n1,hi\r\n");
  });

  // --- Regression: heterogeneous-keys data loss (surfaced via aisee-cli) ---
  //
  // Before the toolkit-delegate refactor, the CSV branch derived headers from
  // Object.keys(rows[0]) only, silently dropping fields that first appeared in
  // later rows. aisee-cli's summarizeAction() emits optional `description` /
  // `solution` fields, triggering exactly this bug.
  it("CSV output includes union of keys across all rows (heterogeneous regression)", () => {
    formatExecResult(
      [
        { sn: 1, title: "A" },
        { sn: 2, title: "B", description: "later-row-only field" },
      ],
      "csv",
    );
    const [header, ...rows] = output.trimEnd().split("\r\n");
    expect(header).toBe("sn,title,description");
    expect(rows).toEqual(["1,A,", "2,B,later-row-only field"]);
  });

  it("CSV output emits empty cells for missing keys", () => {
    formatExecResult([{ a: 1 }, { b: 2 }, { c: 3 }], "csv");
    expect(output).toBe("a,b,c\r\n1,,\r\n,2,\r\n,,3\r\n");
  });

  it("JSONL output delegates to toolkit (LF terminator, canonical)", () => {
    formatExecResult([{ a: 1 }, { b: 2 }], "jsonl");
    expect(output).toBe('{"a":1}\n{"b":2}\n');
  });

  // --- Regression: --fields projection dropping missing keys (spec §4.6) ---
  //
  // `selectFields` previously used `undefined` as its not-found sentinel.
  // Both JSON.stringify and js-yaml's dump() OMIT object keys whose value is
  // `undefined`, so a --fields path naming a missing intermediate key
  // vanished from the output entirely instead of surfacing as an explicit
  // `null`, as Python/Rust both do.
  it("--fields projection emits an explicit null for a missing path, not an absent key", () => {
    formatExecResult({ metadata: { present: 1 } }, "json", "metadata.missing");
    const parsed = JSON.parse(output);
    expect(Object.prototype.hasOwnProperty.call(parsed, "metadata.missing")).toBe(true);
    expect(parsed["metadata.missing"]).toBeNull();
  });

  it("--fields projection emits an explicit null when a whole top-level path is absent", () => {
    formatExecResult({ a: 1 }, "json", "b.c");
    const parsed = JSON.parse(output);
    expect(Object.prototype.hasOwnProperty.call(parsed, "b.c")).toBe(true);
    expect(parsed["b.c"]).toBeNull();
  });

  it("--fields projection still selects a present path normally", () => {
    formatExecResult({ metadata: { present: 1 } }, "json", "metadata.present");
    const parsed = JSON.parse(output);
    expect(parsed["metadata.present"]).toBe(1);
  });

  it("treats explicit empty --fields as an empty selection", () => {
    formatExecResult({ data: 42 }, "json", "");
    expect(JSON.parse(output)).toEqual({});
  });

  it("--fields ignores prototype keys and trailing empty segments", () => {
    formatExecResult({ a: 1 }, "json", "a, constructor, toString, __proto__, ");
    const parsed = JSON.parse(output);
    expect(parsed.a).toBe(1);
    expect(parsed.constructor).toBeNull();
    expect(parsed.toString).toBeNull();
    expect(Object.prototype.hasOwnProperty.call(parsed, "")).toBe(false);
    expect(Object.prototype.hasOwnProperty.call(parsed, "__proto__")).toBe(true);
    expect(parsed["__proto__"]).toBeNull();
    expect(Object.getPrototypeOf(parsed)).toBe(Object.prototype);
  });
});
