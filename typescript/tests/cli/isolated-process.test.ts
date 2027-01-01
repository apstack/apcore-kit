import { fork, spawnSync } from "node:child_process";
import { once } from "node:events";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { afterAll, expect, it } from "vitest";

const dir = mkdtempSync(join(tmpdir(), "isolated-cli-"));
afterAll(() => rmSync(dir, { recursive: true, force: true }));
const example = new URL("../../examples/cli/isolated/", import.meta.url);
const launcher = fileURLToPath(new URL("run.mjs", example));
const tsx = pathToFileURL(createRequire(import.meta.url).resolve("tsx/esm")).href;
const coreLoader = new URL("../mcp/fixtures/local-core-loader.mjs", import.meta.url).href;
// fork inherits --import, so this exercises source even in a checkout without dist.
const nodeArgs = ["--import", coreLoader, "--import", tsx];
const env = { ...process.env, TSX_TSCONFIG_PATH: join(dir, "tsconfig.json") };
writeFileSync(env.TSX_TSCONFIG_PATH, JSON.stringify({ compilerOptions: { paths: {
  "apcore-kit/core": [fileURLToPath(new URL("../../src/core/index.ts", import.meta.url))],
  "apcore-kit/cli/embedded": [fileURLToPath(new URL("../../src/cli/embedded.ts", import.meta.url))],
} } }));

function verifyReaped(stderr: string) {
  const match = stderr.match(/worker (\d+) started/);
  expect(match, stderr).toBeTruthy();
  expect(() => process.kill(Number(match?.[1]), 0)).toThrow(expect.objectContaining({ code: "ESRCH" }));
}

it("runs twice in one parent without reusing ESM state or mixing console output into results", () => {
  const script = join(dir, "repeat.mjs");
  writeFileSync(script, `
    import { runIsolated } from "${new URL("host.mjs", example).href}";
    for (let i = 0; i < 2; i++) console.log(JSON.stringify(await runIsolated(["greet", "--name", "Ada"])));
  `);
  const run = spawnSync(process.execPath, [...nodeArgs, script], { env, encoding: "utf8", timeout: 10_000 });
  expect(run.status, run.stderr).toBe(0);
  const lines = run.stdout.trim().split("\n");
  expect(lines).toHaveLength(2);
  for (const line of lines) {
    expect(JSON.parse(line)).toMatchObject({ ok: true, exitCode: 0, result: { greeting: "Hello, Ada", calls: 1 } });
  }
  expect(run.stderr.match(/loading settings/g)).toHaveLength(2);
  expect(run.stderr.match(/worker \d+ started/g)).toHaveLength(2);
}, 12_000);

it.each([
  ["invalid", 45, "SCHEMA_VALIDATION_ERROR"],
  ["crash", 1, "WORKER_EXIT"],
  ["stall", 124, "WORKER_TIMEOUT"],
] as const)("preserves one JSON outcome for %s", (mode, exitCode, code) => {
  const args = mode === "invalid" ? [] : ["--name", "Ada", "--mode", mode];
  const run = spawnSync(process.execPath, [...nodeArgs, launcher, "greet", ...args, "--json"], {
    env: { ...env, EXAMPLE_TIMEOUT_MS: "3000" }, encoding: "utf8", timeout: 8_000,
  });
  expect(run.status, run.stderr).toBe(exitCode);
  expect(JSON.parse(run.stdout)).toMatchObject({ ok: false, exitCode, result: { code } });
  if (mode !== "invalid") verifyReaped(run.stderr);
}, 10_000);

it.each(["ipc", ...(process.platform === "win32" ? [] : ["SIGINT"])])("forwards %s cancellation and waits for cleanup before returning", async (method) => {
  const proc = fork(launcher, ["greet", "--name", "Ada", "--mode", "wait"], {
    execArgv: nodeArgs, stdio: ["ignore", "pipe", "pipe", "ipc"], env, timeout: 8_000,
  });
  let cancelled = false;
  let stdout = "";
  let stderr = "";
  proc.stdout!.on("data", chunk => { stdout += chunk; });
  proc.stderr!.on("data", chunk => {
    stderr += chunk;
    if (cancelled || !/worker \d+ started/.test(stderr)) return;
    cancelled = true;
    if (method === "ipc") proc.send("cancel");
    else proc.kill("SIGINT");
  });
  const [status] = await once(proc, "close");
  expect(status, stderr).toBe(130);
  expect(JSON.parse(stdout)).toMatchObject({ ok: false, exitCode: 130, result: { code: "WORKER_CANCELLED" } });
  expect(stderr).toContain("cleanup");
  verifyReaped(stderr);
}, 10_000);
