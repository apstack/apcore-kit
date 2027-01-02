// Exercise the packed public entry and examples with only the CLI peers installed.
import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { copyFileSync } from "node:fs";
import { join } from "node:path";

const cwd = process.argv[2];
execFileSync(process.execPath, ["--input-type=module", "-e", `
  import assert from "node:assert/strict";
  import { Registry } from "apcore-js";
  import * as kit from "apcore-kit/core";
  assert.equal(kit.Registry, Registry);
  for (const name of ["ajv","esbuild","keytar","express","js-yaml","@modelcontextprotocol/sdk","@a2a-js/sdk"]) {
    assert.throws(() => import.meta.resolve(name), {code:"ERR_MODULE_NOT_FOUND"});
  }
`], { cwd, stdio: "inherit" });
for (const file of ["greet.mjs", "analyze.mjs", "status.mjs"]) {
  copyFileSync(new URL("../examples/cli/" + file, import.meta.url), join(cwd, file));
}
function request(file, args, status = 0) {
  const r = spawnSync(process.execPath, [file, ...args, "--json"], { cwd, encoding: "utf8", timeout: 15000 });
  assert.equal(r.status, status, r.stderr || r.stdout);
  return JSON.parse(r.stdout);
}
assert.deepEqual(request("greet.mjs", ["greet", "--name", "Alice"]), { message: "Hello Alice" });
assert.equal(request("greet.mjs", ["greet"], 45).code, "SCHEMA_VALIDATION_ERROR");
assert.equal(request("analyze.mjs", ["file", "analyze", "--help"]).moduleId, "tools.file.analyze");
const result = request("analyze.mjs", ["file", "analyze", "package.json"]);
assert.ok(result.lines > 0);
assert.deepEqual(request("analyze.mjs", ["file:analyze", "package.json", "--no-lines"]), { bytes: result.bytes });
assert.deepEqual(request("status.mjs", ["check", "12", "--fields", "count"], 7), { report: { count: 12 } });
assert.deepEqual(request("status.mjs", ["check", "12", "--max-count", "15", "--fields", "count"]), { report: { count: 12 } });
assert.equal(request("status.mjs", ["help", "check"]).moduleId, "tools.check");
