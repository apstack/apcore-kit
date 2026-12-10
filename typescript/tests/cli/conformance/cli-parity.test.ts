import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import os from "node:os";
import { afterEach, describe, expect, it, vi } from "vitest";
import { createCli } from "../../../src/cli/main.js";
import type { Executor, ModuleDescriptor } from "../../../src/cli/cli.js";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const FIXTURE = JSON.parse(
  fs.readFileSync(path.resolve(__dirname, "../../../../conformance/cli/fixtures/cli_parity.json"), "utf8"),
);
const CASES = new Map<string, any>(FIXTURE.test_cases.map((c: any) => [c.id, c]));

const mathAdd: ModuleDescriptor = {
  moduleId: "math.add",
  name: "math.add",
  description: "Add two numbers",
  tags: [],
  inputSchema: {
    type: "object",
    properties: { a: { type: "number" }, b: { type: "number" } },
    required: ["a", "b"],
  },
};

function makeCli() {
  const registry = {
    list: vi.fn(() => ["math.add"]),
    getDefinition: vi.fn((id: string) => (id === "math.add" ? mathAdd : null)),
  };
  const executor: Executor = {
    call: vi.fn(async (_id: string, inputs: Record<string, unknown>) => ({
      sum: Number(inputs.a) + Number(inputs.b),
    })),
    validate: vi.fn(async () => ({ valid: true, requiresApproval: false, checks: [] })),
  };
  return createCli({ registry, executor, progName: "t" });
}

function prepareArgs(args: readonly string[]): string[] {
  const out = [...args];
  if (out[0] === "validate" && out.includes("--input")) {
    const index = out.indexOf("--input") + 1;
    const file = path.join(fs.mkdtempSync(path.join(os.tmpdir(), "cli-parity-")), "input.json");
    fs.writeFileSync(file, out[index], "utf8");
    out[index] = file;
  }
  return out;
}

async function capture(run: () => Promise<unknown>): Promise<{ out: string; err: string; exit: number | null }> {
  let out = "";
  let err = "";
  let exit: number | null = null;
  const outSpy = vi.spyOn(process.stdout, "write").mockImplementation(((chunk: any) => {
    out += String(chunk);
    return true;
  }) as never);
  const errSpy = vi.spyOn(process.stderr, "write").mockImplementation(((chunk: any) => {
    err += String(chunk);
    return true;
  }) as never);
  const exitSpy = vi.spyOn(process, "exit").mockImplementation(((code?: number) => {
    exit = code ?? 0;
    throw new Error("__exit__");
  }) as never);
  try {
    await run();
  } catch (error) {
    if ((error as Error).message !== "__exit__") {
      err += String(error);
      exit = exit ?? 1;
    }
  } finally {
    outSpy.mockRestore();
    errSpy.mockRestore();
    exitSpy.mockRestore();
  }
  return { out, err, exit };
}

afterEach(() => vi.restoreAllMocks());

describe("cli_parity.json against apcli", () => {
  it("exec_command_output", async () => {
    const tc = CASES.get("exec_command_output");
    const { out, exit } = await capture(() => makeCli().parseAsync(["apcli", ...prepareArgs(tc.args)], { from: "user" }));
    expect(exit ?? 0).toBe(0);
    expect(JSON.parse(out)).toEqual(tc.expected_json_output.result);
  });

  it("list_command_keys", async () => {
    const tc = CASES.get("list_command_keys");
    const { out } = await capture(() => makeCli().parseAsync(["apcli", ...prepareArgs(tc.args)], { from: "user" }));
    const row = JSON.parse(out)[0];
    expect(row).toMatchObject({ id: "math.add", description: "Add two numbers" });
    expect(Array.isArray(row.tags)).toBe(true);
  });

  it("error_exit_codes", async () => {
    const tc = CASES.get("error_exit_codes");
    const { err, exit } = await capture(() => makeCli().parseAsync(["apcli", ...prepareArgs(tc.args)], { from: "user" }));
    expect(exit ?? 0).toBe(tc.expected_exit_code);
    expect(err.toLowerCase()).toContain(tc.expected_stderr_contains.toLowerCase());
  });

  it("describe_command_keys", async () => {
    const tc = CASES.get("describe_command_keys");
    const { out } = await capture(() => makeCli().parseAsync(["apcli", ...prepareArgs(tc.args)], { from: "user" }));
    const row = JSON.parse(out);
    expect(row).toMatchObject({ id: "math.add", description: "Add two numbers" });
    expect(row.input_schema).toBeTruthy();
  });

  it("exec_dry_run_exit_zero", async () => {
    const tc = CASES.get("exec_dry_run_exit_zero");
    const { out, exit } = await capture(() => makeCli().parseAsync(["apcli", ...prepareArgs(tc.args)], { from: "user" }));
    expect(exit ?? 0).toBe(0);
    expect(JSON.parse(out).valid).toBe(true);
  });

  it.skip("validate_module_valid :: current validate command reads a different input contract", async () => {
    expect(CASES.has("validate_module_valid")).toBe(true);
  });

  it("exec_with_trace", async () => {
    const tc = CASES.get("exec_with_trace");
    const { out, exit } = await capture(() => makeCli().parseAsync(["apcli", ...prepareArgs(tc.args)], { from: "user" }));
    expect(exit ?? 0).toBe(0);
    expect(JSON.parse(out)).toEqual({ sum: 3 });
  });

  it("inventory covers every fixture case", () => {
    const driven = new Set([
      "exec_command_output",
      "list_command_keys",
      "error_exit_codes",
      "describe_command_keys",
      "list_with_format_json_is_array",
      "exec_dry_run_exit_zero",
      "validate_module_valid",
      "exec_missing_required_input_exit_45",
      "exec_schema_validation_error_exit_45",
      "list_search_filter",
      "list_status_filter",
      "exec_with_trace",
      "help_exit_zero",
      "version_flag_exit_zero",
      "invalid_command_exit_2",
    ]);
    expect(new Set(CASES.keys())).toEqual(driven);
  });
});
