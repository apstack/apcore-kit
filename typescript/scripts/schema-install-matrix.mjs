// Usage: node typescript/scripts/schema-install-matrix.mjs KIT.tgz CORE.tgz
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const [kit, core] = process.argv.slice(2).map(p => "file:" + resolve(p));
assert(kit && core, "Expected Kit and Core tarballs");
const scripts = fileURLToPath(new URL(".",import.meta.url));
const esbuild = "0.28.2";
const ajv = "8.21.0";
const profiles = [
  ["base", {}, "ajv"],
  ["embedded", {commander:"12.1.0","string-width":"7.2.0","wrap-ansi":"9.0.2"}],
  ["ajv-only", {ajv}, "esbuild"],
  ["esbuild-only", {esbuild}, "ajv"],
  ["minimum", {ajv:"8.17.1",esbuild}],
  ["locked", {ajv:"8.20.0",esbuild}],
  ["current", {ajv,esbuild}],
];
for (const manager of ["npm","pnpm","yarn"]) {
  for (const [profile,peers,missing] of profiles) {
    const app = mkdtempSync(join(tmpdir(),"kit-schema-"));
    const run = (cmd,args) => execFileSync(cmd,args,{cwd:app,stdio:"inherit"});
    try {
      console.log("Installing",manager,profile);
      writeFileSync(join(app,"package.json"),JSON.stringify({
        name:"schema-consumer",private:true,type:"module",
        dependencies:{"apcore-js":core,"apcore-kit":kit,...peers},
      }));
      if (manager === "npm") run("npm",["install","--no-audit","--no-fund","--ignore-scripts"]);
      if (manager === "pnpm") run("pnpm",["install","--ignore-scripts","--no-frozen-lockfile","--reporter=append-only"]);
      if (manager === "yarn") run("npm",["exec","--yes","--package=yarn@1.22.22","--","yarn",
        "install","--non-interactive","--ignore-scripts","--registry","https://registry.npmjs.org"]);
      if (profile === "base") run(process.execPath,[join(scripts,"verify-npm-peers.mjs"),app]);
      if (profile === "embedded") run(process.execPath,[join(scripts,"verify-embedded-install.mjs"),app]);
      else run(process.execPath,[join(scripts,"verify-schema-install.mjs"),app,...(missing ? [missing] : [])]);
      console.log("PASS",manager,profile);
    } finally {
      rmSync(app,{recursive:true,force:true});
    }
  }
}
