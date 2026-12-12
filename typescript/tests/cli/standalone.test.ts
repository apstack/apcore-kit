import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { afterEach, expect, it } from "vitest";
import { stdioCoreEnv, stdioNodeArgs } from "../mcp/fixtures/stdio-node-args.js";

const launcher = fileURLToPath(new URL("../../src/cli/bin.ts", import.meta.url));
const tsx = pathToFileURL(createRequire(import.meta.url).resolve("tsx/esm")).href;
const dirs: string[] = [];
afterEach(() => {
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});

function setup() {
  const cwd = mkdtempSync(join(tmpdir(), "apcore-cli-standalone-"));
  dirs.push(cwd);
  const env = {
    ...Object.fromEntries(Object.entries(process.env).filter(([key]) => !key.startsWith("APCORE_"))),
    ...stdioCoreEnv(),
    HOME: cwd,
    USERPROFILE: cwd,
  };
  return {
    cwd,
    run: (...args: string[]) => spawnSync(process.execPath,
      stdioNodeArgs(launcher, ...args).map((arg) => arg === "tsx" ? tsx : arg), {
      cwd, env, encoding: "utf8", timeout: 5_000,
    }),
  };
}

it("discovers extensions at the standalone launcher and awaits governed execution", () => {
  const { cwd, run } = setup();
  const extensions = join(cwd, "modules");
  mkdirSync(extensions);
  writeFileSync(join(extensions, "jobs.echo.mjs"), `
    export default {
      description: "Echo a job",
      inputSchema: { type: "object", properties: { message: { type: "string" } } },
      outputSchema: { type: "object", properties: { message: { type: "string" } } },
      async execute(input) {
        await new Promise(resolve => setTimeout(resolve, 15));
        return { message: input.message };
      },
    };
  `);
  writeFileSync(join(cwd, "rules.yaml"), `
default_effect: deny
rules:
  - callers: ["*"]
    targets: ["jobs.echo"]
    effect: allow
    approval: required
`);
  writeFileSync(join(cwd, "apcore.yaml"), `
extensions:
  root: ./modules
acl:
  root: ./rules.yaml
`);
  const args = ["--extensions-dir", extensions, "--acl", "rules.yaml", "apcli", "exec", "jobs.echo",
    "--input", '{"message":"ready"}', "--format", "json"];
  const denied = run(...args);
  expect(denied.status, denied.stderr).toBe(46);
  expect(denied.stdout).toBe("");
  expect(JSON.parse(denied.stderr)).toMatchObject({ code: "APPROVAL_DENIED" });

  const approved = run(...args, "--yes");
  expect(approved.status, approved.stderr).toBe(0);
  expect(JSON.parse(approved.stdout)).toEqual({ message: "ready" });
  const generated = run("jobs", "echo", "--message", "generated", "--yes", "--format", "json");
  expect(generated.status, generated.stderr).toBe(0);
  expect(JSON.parse(generated.stdout)).toEqual({ message: "generated" });
  const audit = readFileSync(join(cwd, ".apcore-cli", "audit.governed.jsonl"), "utf8")
    .trim().split("\n").map((line) => JSON.parse(line));
  expect(audit.map((record) => record.phase)).toEqual(["outcome", "intent", "outcome", "intent", "outcome"]);
}, 15_000);

it("supports root help and the built-in catalog without a default extensions directory", () => {
  const { run } = setup();
  const help = run("--help");
  expect(help.status, help.stderr).toBe(0);
  expect(help.stdout).toContain("--extensions-dir");
  expect(help.stdout).toContain("apcli");

  const list = run("apcli", "list", "--format", "json");
  expect(list.status, list.stderr).toBe(0);
  expect(JSON.parse(list.stdout)).toEqual([]);
}, 15_000);
