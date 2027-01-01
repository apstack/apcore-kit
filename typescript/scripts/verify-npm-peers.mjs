import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, symlinkSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";

const consumer = resolve(process.argv[2]);
const require = createRequire(join(consumer, "package.json"));
const kitRoot = resolve(dirname(require.resolve("apcore-kit/core")), "../..");
const coreRoot = resolve(dirname(require.resolve("apcore-js")), "..");
const fromCore = createRequire(join(coreRoot, "package.json"));
const kit = JSON.parse(readFileSync(join(kitRoot, "package.json"), "utf8"));

function check(source) {
  execFileSync(process.execPath, ["--input-type=module", "-e", source], {
    cwd: consumer, stdio: "inherit",
  });
}

if (process.argv[3] === "--full") {
  for (const profile of ["mcp", "a2a", "cli", "schema"]) {
    check(`
      import assert from 'node:assert/strict';
      const url = import.meta.resolve('apcore-kit/${profile}');
      const guarded = await import(url);
      const implementation = await import(new URL('./index.js', url).href);
      assert.deepEqual(Object.keys(guarded), Object.keys(implementation));
      for (const name of Object.keys(guarded)) assert.equal(guarded[name], implementation[name]);
    `);
  }
  console.log("apcore-kit exposes the same bindings through all guarded surfaces");
} else {
  check(`
    import assert from 'node:assert/strict';
    import * as host from 'apcore-js';
    import * as kit from 'apcore-kit/core';
    for (const name of ['Registry', 'Executor', 'ModuleError']) assert.equal(kit[name], host[name]);
    await import('apcore-kit/mcp/openai');
    for (const entry of ['mcp', 'a2a', 'cli', 'cli/embedded', 'schema']) {
      await assert.rejects(import('apcore-kit/' + entry), (error) => {
        const peer = /requires '([^']+)'/.exec(error.message)?.[1];
        return !!peer && error.message.includes('apcore-kit/' + entry) &&
          error.message.includes('npm install ' + peer);
      });
    }
  `);

  const extensions = mkdtempSync(join(tmpdir(), "kit-absent-peer-"));
  try {
    for (const [command, args] of [
      ["apcore-mcp", ["--extensions-dir", extensions]],
      ["apcore-a2a", ["serve", "--extensions-dir", extensions]],
      ["apcore-cli", ["--help"]],
    ]) {
      const result = spawnSync(process.execPath, [join(kitRoot, kit.bin[command]), ...args], {
        cwd: consumer, encoding: "utf8", timeout: 10_000,
      });
      assert.ifError(result.error);
      assert.notEqual(result.status, 0, result.stderr);
      assert.match(result.stderr, new RegExp(command + " requires '([^']+)'.*npm install \\1"));
      assert.doesNotMatch(result.stderr, /ERR_MODULE_NOT_FOUND|\n\s+at /);
    }
  } finally {
    rmSync(extensions, { recursive: true, force: true });
  }

  const nestedModules = join(kitRoot, "node_modules");
  const shadow = join(nestedModules, "apcore-js");
  assert.equal(existsSync(shadow), false, "Expected an isolated consumer with a shared Core peer");
  function dependencyRoot(name) {
    let root = dirname(realpathSync(fromCore.resolve(name)));
    while (dirname(root) !== root) {
      const candidate = join(root, "package.json");
      if (existsSync(candidate) && JSON.parse(readFileSync(candidate, "utf8")).name === name) return root;
      root = dirname(root);
    }
    throw new Error(`Cannot locate Core dependency ${name}`);
  }

  try {
    mkdirSync(nestedModules, { recursive: true });
    cpSync(coreRoot, shadow, { recursive: true, filter: (source) => source !== join(coreRoot, "node_modules") });
    const core = JSON.parse(readFileSync(join(coreRoot, "package.json"), "utf8"));
    for (const dependency of Object.keys(core.dependencies)) {
      const link = join(shadow, "node_modules", dependency);
      mkdirSync(dirname(link), { recursive: true });
      symlinkSync(dependencyRoot(dependency), link, "junction");
    }
    check(`
      import assert from 'node:assert/strict';
      import 'apcore-js';
      for (const entry of ['core', 'core/perception', 'toolkit/browser', 'app', 'mcp', 'a2a', 'cli', 'schema']) {
        await assert.rejects(import('apcore-kit/' + entry), /resolve different copies of apcore-js/);
      }
    `);
  } finally {
    rmSync(shadow, { recursive: true, force: true });
  }
  console.log("apcore-kit peer hints and duplicate Core rejection passed");
}
