// Execute from the repository against the installed tarball in a fresh consumer.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { writeFile } from "node:fs/promises";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { build } from "esbuild";

const app = resolve(process.argv[2]);
const missing = process.argv[3];
const tsc = fileURLToPath(new URL("../node_modules/typescript/bin/tsc",import.meta.url));
const node = args => execFileSync(process.execPath,args,{cwd:app,stdio:"inherit"});
node(["--input-type=module","-e",`
  import assert from "node:assert/strict";
  import * as core from "apcore-js";
  import * as kit from "apcore-kit/core";
  for (const key of ["Registry","Executor","ModuleError"]) assert.equal(kit[key],core[key]);
  await import("apcore-kit/toolkit/browser");
  await import("apcore-kit/ops");
  for (const name of ["express","js-yaml","@modelcontextprotocol/sdk","@a2a-js/sdk","commander"]) {
    assert.throws(() => import.meta.resolve(name), {code:"ERR_MODULE_NOT_FOUND"});
  }
`]);

if (missing) {
  node(["--input-type=module","-e",`
    import assert from "node:assert/strict";
    const peer = ${JSON.stringify(missing)};
    assert.throws(() => import.meta.resolve(peer), {code:"ERR_MODULE_NOT_FOUND"});
    await assert.rejects(import("apcore-kit/schema"), e =>
      e.message.includes("apcore-kit/schema requires '"+peer+"'") && e.message.includes("npm install "+peer));
  `]);
} else {
  await assert.rejects(build({stdin:{contents:'import "apcore-kit/schema"',resolveDir:app},
    platform:"browser",write:false,bundle:true,logLevel:"silent"}),/Could not resolve/);
  await build({stdin:{contents:'import "apcore-kit/core";import "apcore-kit/toolkit/browser"',resolveDir:app},
    platform:"browser",write:false,bundle:true,logLevel:"silent"});
  await writeFile(join(app,"build.mjs"),`
    import {compileValidators, createValidatorCompiler, verifyArtifacts} from "apcore-kit/schema";
    import assert from "node:assert/strict";
    const schemas = {price:{multipleOf:0.01}, name:{type:"string",minLength:2}};
    const sync = await compileValidators({schemas});
    const compiler = createValidatorCompiler();
    const options = {schemas,split:"group",groupSize:1,minify:true};
    const lazy = await compiler.compileValidators(options);
    assert((await compiler.compileValidators(options)).stats.reusedBundle);
    for (const [dir,build] of [["sync",sync],["lazy",lazy]]) {
      verifyArtifacts(build.files,build.manifestDigest);
      await build.writeTo(dir);
    }
  `);
  node(["build.mjs"]);
  await writeFile(join(app,"consumer.mts"),`
    import type {CompileOptions, CompileResult} from "apcore-kit/schema";
    import {compileValidators} from "apcore-kit/schema";
    import * as sync from "./sync/validators.mjs";
    import * as lazy from "./lazy/validators.mjs";
    const options: CompileOptions = {schemas:{ok:{}}};
    const result: Promise<CompileResult> = compileValidators(options);
    const yes: boolean = sync.validate("price",0.07);
    const pending: Promise<boolean> = lazy.validate("price",0.07);
    const preload: Promise<void> = lazy.preload(["name"]);
    // @ts-expect-error A promise is not a synchronous validation decision.
    const bad: boolean = lazy.validate("price",0.07);
    // @ts-expect-error Single mode has no preloading API.
    sync.preload(["price"]);
  `);
  node([tsc,"--strict","--noEmit","--target","es2022","--module","NodeNext","consumer.mts"]);
  node(["--disallow-code-generation-from-strings","--input-type=module","-e",`
    import assert from "node:assert/strict";
    for (const dir of ["sync","lazy"]) {
      const api = await import("./"+dir+"/validators.mjs");
      assert.equal(await api.validate("price",0.07), true);
      assert.equal(await api.validate("name","x"), false);
    }
  `]);
}
