import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { Readable } from "node:stream";
import { AllowAllAuthorizer, InMemoryAuditSink, Executor, Registry } from "apcore-js";
import { Command } from "commander";
import { describe, expect, it, vi } from "vitest";
import { registerExecCommand } from "../../src/cli/discovery.js";
import { buildModuleCommand } from "../../src/cli/main.js";

interface FixtureCase {
  id: string;
  args: string[];
  schema?: typeof fixture.schema;
  document?: Record<string, unknown>;
  expected: { exit_code: number; calls: number; input?: Record<string, unknown> };
}

const fixture = JSON.parse(readFileSync(
  new URL("../../../conformance/cli/fixtures/structured_flags.json", import.meta.url), "utf8",
)) as {
  schema: { type: string; properties: Record<string, Record<string, unknown>>; required: string[] };
  test_cases: FixtureCase[];
};

async function invoke(args: string[], inputSchema = fixture.schema, generic = false) {
  const moduleId = "test.structured";
  const inputs: Record<string, unknown>[] = [];
  const registry = new Registry();
  await registry.register(moduleId, {
    description: "Accept JSON data from generated command options",
    inputSchema,
    outputSchema: { type: "object" },
    execute(input: Record<string, unknown>) {
      inputs.push(input);
      return {};
    },
  } as never);
  const descriptor = registry.getDefinition(moduleId);
  if (!descriptor) throw new Error("The structured test module is not registered");
  const executor = Executor.fromRegistry(registry, { authorizer: new AllowAllAuthorizer(), auditSink: new InMemoryAuditSink() });
  const validate = vi.spyOn(executor, "validate");
  const exit = vi.fn();
  const options = { exit, printResult: false };
  const cmd = generic
    ? new Command().exitOverride()
    : buildModuleCommand(descriptor, executor, 1000, undefined, undefined, options);
  if (generic) registerExecCommand(cmd, registry, executor, options);
  const stdout = vi.spyOn(process.stdout, "write").mockImplementation(() => true);
  const stderr = vi.spyOn(process.stderr, "write").mockImplementation(() => true);
  try {
    await cmd.parseAsync(generic ? ["exec", moduleId, ...args] : args, { from: "user" });
    return {
      inputs,
      preflightInputs: validate.mock.calls.map(([, input]) => input),
      exitCode: exit.mock.lastCall?.[0] ?? 0,
      diagnostics: stderr.mock.calls.map(([chunk]) => String(chunk)).join(""),
    };
  } finally {
    validate.mockRestore();
    stdout.mockRestore();
    stderr.mockRestore();
  }
}

describe("structured generated flags", () => {
  it("keeps a schema maxInputBytes flag independent from the built-in limit", async () => {
    const schema = {
      type: "object",
      properties: { maxInputBytes: { type: "string" } },
      required: ["maxInputBytes"],
    };
    const named = await invoke(["--maxInputBytes", "normal-text", "--max-input-bytes", "99"], schema);
    expect(named.inputs).toEqual([{ maxInputBytes: "normal-text" }]);
    expect((await invoke(["--max-input-bytes", "99"], schema)).inputs).toEqual([]);
  });

  it.each([
    ["integer", "10.5"],
    ["integer", "19x"],
    ["number", "19x"],
    ["number", "1e1000"],
  ])("rejects a positional %s that cannot be parsed in full (%s)", async (type, value) => {
    const schema = {
      type: "object",
      properties: { count: { type, "x-cli-positional": 1 } },
      required: ["count"],
    };
    await expect(invoke([value], schema)).rejects.toMatchObject({ code: "commander.invalidArgument" });
  });

  it.each(fixture.test_cases)("$id", async ({ args, expected, schema, document }) => {
    const directory = document && mkdtempSync(join(tmpdir(), "apcore-cli-input-"));
    let result;
    try {
      if (directory) {
        const file = join(directory, "input.json");
        writeFileSync(file, JSON.stringify(document));
        args = ["--input", file, ...args];
      }
      result = await invoke(args, schema);
    } finally {
      if (directory) rmSync(directory, { recursive: true, force: true });
    }
    expect(result.exitCode).toBe(expected.exit_code);
    expect(result.inputs).toHaveLength(expected.calls);
    if (expected.input) expect(result.inputs[0]).toEqual(expected.input);
  });

  it("reads an object option file within the UTF-8 byte limit", async () => {
    const directory = mkdtempSync(join(tmpdir(), "apcore-cli-object-"));
    const file = join(directory, "object.json");
    const payload = '{"label":"é"}';
    try {
      writeFileSync(file, payload);
      const args = ["--filters", `@${file}`, "--labels", "one", "--max-input-bytes"];
      const limit = Buffer.byteLength(payload);
      const accepted = await invoke([...args, String(limit)]);
      const rejected = await invoke([...args, String(limit - 1)]);
      expect(accepted.inputs).toEqual([{ filters: { label: "é" }, labels: ["one"] }]);
      expect(rejected.exitCode).toBe(45);
      expect(rejected.inputs).toEqual([]);
    } finally {
      rmSync(directory, { recursive: true, force: true });
    }
  });

  it.each([false, true])("applies invocation and env limits to stdin (generic=%s)", async generic => {
    const payload = '{"filters":{},"labels":["é"]}';
    const bytes = Buffer.from(payload, "utf8");
    const stdin = vi.spyOn(process.stdin, "iterator")
      .mockImplementation(() => Readable.from([bytes]).iterator());
    vi.stubEnv("APCORE_CLI_STDIN_BUFFER_LIMIT", "1");
    try {
      const args = ["--input", "-"];
      const rejected = await invoke(args, fixture.schema, generic);
      expect(rejected.exitCode).toBe(2);
      expect(rejected.inputs).toEqual([]);
      const explicit = await invoke([...args, "--max-input-bytes", String(bytes.length)], fixture.schema, generic);
      const bypassed = await invoke([...args, "--large-input"], fixture.schema, generic);
      expect(explicit.inputs).toEqual([{ filters: {}, labels: ["é"] }]);
      expect(bypassed.inputs).toEqual(explicit.inputs);
    } finally {
      stdin.mockRestore();
      vi.unstubAllEnvs();
    }
  });

  it("passes the decoded values into preflight without running the module", async () => {
    const sample = fixture.test_cases.find(test => test.id === "objects_and_arrays");
    if (!sample?.expected.input) throw new Error("Expected input case missing");
    const result = await invoke(["--dry-run", ...sample.args]);
    expect(result.exitCode).toBe(0);
    expect(result.preflightInputs).toEqual([sample.expected.input]);
    expect(result.inputs).toEqual([]);
  });

  it("rejects malformed structured arguments before preflight is called", async () => {
    const result = await invoke(["--dry-run", "--filters", "{", "--labels", "[]"]);
    expect(result.exitCode).toBe(45);
    expect(result.preflightInputs).toEqual([]);
    expect(result.inputs).toEqual([]);
    expect(result.diagnostics).toContain("--filters");
  });

  it("passes an explicit null for a required nullable field to preflight and execution", async () => {
    const schema = {
      ...fixture.schema,
      required: ["maybe_filters"],
    };
    const args = ["--maybe-filters", "null"];

    const preflight = await invoke(["--dry-run", ...args], schema);
    expect(preflight.exitCode).toBe(0);
    expect(preflight.preflightInputs).toEqual([{ maybe_filters: null }]);
    expect(preflight.inputs).toEqual([]);

    const dispatched = await invoke(args, schema);
    expect(dispatched.exitCode).toBe(0);
    expect(dispatched.inputs).toEqual([{ maybe_filters: null }]);
  });

  it("still requires the nullable field when its value is omitted", async () => {
    const result = await invoke([], { ...fixture.schema, required: ["maybe_filters"] });
    expect(result.exitCode).toBe(45);
    expect(result.inputs).toEqual([]);
    expect(JSON.parse(result.diagnostics)).toMatchObject({
      code: "SCHEMA_VALIDATION_ERROR",
      details: { errors: [expect.objectContaining({ keyword: "required" })] },
    });
  });

  it("rejects null for a required nonnullable field supplied in a JSON file", async () => {
    const directory = mkdtempSync(join(tmpdir(), "apcore-cli-nonnullable-"));
    const file = join(directory, "input.json");
    try {
      writeFileSync(file, JSON.stringify({ filters: null, labels: [] }));
      const result = await invoke(["--input", file]);
      expect(result.exitCode).toBe(45);
      expect(result.inputs).toEqual([]);
      expect(JSON.parse(result.diagnostics)).toMatchObject({
        code: "SCHEMA_VALIDATION_ERROR",
        details: { errors: [expect.objectContaining({ path: "/filters", keyword: "type" })] },
      });
    } finally {
      rmSync(directory, { recursive: true, force: true });
    }
  });

  it("uses schema defaults as typed values", async () => {
    const schemaWithDefaults = {
      ...fixture.schema,
      properties: {
        ...fixture.schema.properties,
        filters: { ...fixture.schema.properties.filters, default: { active: true } },
        labels: { ...fixture.schema.properties.labels, default: ["default"] },
      },
    };
    const result = await invoke([], schemaWithDefaults);
    expect(result.exitCode).toBe(0);
    expect(result.inputs).toEqual([{ filters: { active: true }, labels: ["default"] }]);
  });
});
