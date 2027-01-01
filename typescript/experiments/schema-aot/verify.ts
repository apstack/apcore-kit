import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { jsonSchemaToTypeBox, SchemaValidator } from "apcore-js";
import { compileValidators, verifyArtifacts } from "../../src/schema/index.js";
import { business } from "./business.js";
import { corpus } from "./corpus.js";

const cases = await corpus();
const schemas = Object.fromEntries(cases.map(c => [c.id, c.schema]));
const core = new SchemaValidator(false);
for (const c of cases) {
  const input = c.input as Record<string, unknown>;
  assert.equal(core.validate(input, jsonSchemaToTypeBox(structuredClone(c.schema))).valid, c.expected_valid, c.id);
}
console.log("Shared cases:", cases.length);

// Exercise different bounds in one compiled template, including across
// group boundaries and repeated calls after a failing sample.
const samples: [string, unknown, boolean][] = cases.map(c => [c.id, c.input, c.expected_valid]);
for (let i = 0; i < 128; ++i) {
  const id = "limits." + i;
  const start = i - 64;
  const end = start + 4;
  const schema = {
    type: "object", required: ["value"],
    $defs: { amount: {type: "number", multipleOf: 0.25,
      [i % 2 ? "minimum" : "exclusiveMinimum"]: start,
      [i % 3 ? "maximum" : "exclusiveMaximum"]: end} },
    properties: {value: {$ref: "#/$defs/amount"}},
  };
  schemas[id] = schema;
  const compiled = jsonSchemaToTypeBox(schema);
  for (const value of [start-1, start, start+0.01, start+0.25, start+1, end-0.25, end, end+1, null, "2", true, []]) {
    const valid = typeof value === "number" && Number.isInteger(value * 4)
      && (i % 2 ? value >= start : value > start) && (i % 3 ? value <= end : value < end);
    assert.equal(core.validate({value}, compiled).valid, valid, id);
    samples.push([id, {value}, valid]);
  }
}
console.log("Generated boundary cases:", samples.length - cases.length);

const {workloads,docs,drift} = await business();
const catalog = await compileValidators({schemas:docs,linkResources:true,minify:true});
console.log("Raw Kit documents compiled with catalog links:",verifyArtifacts(catalog.files).entries.length);
const beforeBusiness = samples.length;
for (const {id,schema,coreSchema,valid,invalid} of workloads) {
  assert(!Object.hasOwn(schemas,id), "Duplicate workload ID");
  schemas[id] = schema;
  const compiled = jsonSchemaToTypeBox(structuredClone(coreSchema ?? schema));
  for (const [expected,inputs] of [[true,valid],[false,invalid]] as const) {
    for (const input of inputs) {
      assert.equal(core.validate(structuredClone(input) as Record<string,unknown>, compiled).valid,expected,id);
      samples.push([id,input,expected]);
    }
  }
}
console.log("Business schemas and samples:",workloads.length,samples.length-beforeBusiness);

const runner = `
import * as api from "./validators.mjs";
const cases = JSON.parse(${JSON.stringify(JSON.stringify(samples))});
export async function run(probe = false) {
  let blocked = false;
  try { new Function("return 1")(); } catch (e) { blocked = e.name === "EvalError"; }
  if (!blocked) throw new Error("String code generation is enabled");
  if (probe && api.preload) {
    await fetch("/before");
    const id = cases[0][0];
    await Promise.all([api.preload([id, id]), api.preload([id]), api.validate(id, cases[0][1])]);
    await fetch("/after");
  }
  for (const [id, input, expected] of cases) {
    const before = JSON.stringify(input);
    const valid = await api.validate(id, input);
    const detail = await api.validateDetailed(id, input);
    if (valid !== expected || detail.valid !== valid || Boolean(detail.errors.length) === valid
      || before !== JSON.stringify(input)) throw new Error(id);
  }
  return cases.length;
}`;

async function browser(build: Awaited<ReturnType<typeof compileValidators>>, profile: string) {
  const requested: string[] = [];
  const probes = new Map<string, string[]>();
  const policy = "default-src 'none'; script-src 'self'; worker-src 'self'; connect-src 'self'; base-uri 'none'";
  const routes = new Map([
    ["/", '<!doctype html><script type="module" src="/main.mjs"></script>'],
    ["/run.mjs", runner],
    ["/worker.mjs", 'import {run} from "./run.mjs"; self.postMessage(await run());'],
    ["/main.mjs", `
      const report = message => fetch("/result", {method:"POST", body: JSON.stringify(message)});
      try {
        const {run} = await import("./run.mjs");
        const page = await run(true);
        const worker = new Worker("/worker.mjs", {type:"module"});
        worker.onmessage = event => report({page, worker:event.data});
        worker.onerror = event => report({error:event.message});
      } catch (error) { report({error:String(error)}); }
    `],
  ]);
  for (const [file, source] of Object.entries(build.files)) {
    if (file.endsWith(".mjs")) routes.set("/" + file, source);
  }
  let resolve!: (value: string) => void;
  let reject!: (error: Error) => void;
  const promise = new Promise<string>((ok, fail) => { resolve = ok; reject = fail; });
  const server = createServer((req, res) => {
    if (req.url === "/result" && req.method === "POST") {
      let data = "";
      req.on("data", chunk => { data += chunk; });
      req.on("end", () => { res.end(); resolve(data); });
      return;
    }
    if (req.url === "/before" || req.url === "/after") {
      probes.set(req.url, [...requested].sort());
      res.end();
      return;
    }
    if (req.url?.startsWith("/chunk-") || req.url?.startsWith("/shared-")) requested.push(req.url.slice(1));
    const body = routes.get(req.url ?? "");
    if (!body) { res.writeHead(404).end(); return; }
    res.writeHead(200, {
      "Content-Security-Policy": policy, "Cache-Control": "no-store",
      "Content-Type": req.url === "/" ? "text/html" : "text/javascript",
    }).end(body);
  });
  await new Promise<void>((ready, fail) => {
    server.once("error", fail);
    server.listen(0, "127.0.0.1", ready);
  });
  const address = server.address();
  assert(address && typeof address === "object");
  const chrome = process.env.CHROME_BIN ?? (process.platform === "darwin"
    ? "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome" : "chromium");
  const child = spawn(chrome, [
    "--headless", "--disable-gpu", "--no-first-run", "--disable-background-networking",
    "--user-data-dir=" + profile, "http://127.0.0.1:" + address.port + "/",
  ], { stdio: "ignore" });
  child.once("error", reject);
  const closed = new Promise<void>(done => child.once("close", code => {
    reject(new Error("Chromium closed before reporting results, exit " + code));
    done();
  }));
  const timeout = setTimeout(() => reject(new Error("CSP probe timed out")), 25000);
  try {
    const result = JSON.parse(await promise);
    assert.deepEqual(result, { page: samples.length, worker: samples.length });
    if (build.manifest.async) {
      const chunk = build.manifest.chunks.find(c => c.ids.includes(samples[0][0]));
      assert(chunk);
      assert.deepEqual(probes.get("/before"), []);
      assert.deepEqual(probes.get("/after"), [chunk.file, ...chunk.imports].sort());
      console.log("First group requests:", probes.get("/after")?.length);
    }
    console.log("Chromium with string code generation blocked:", result);
  } finally {
    clearTimeout(timeout);
    server.close();
    child.kill();
    await closed;
  }
}

const dir = await mkdtemp(join(tmpdir(), "kit-schema-aot-"));
try {
  for (const split of ["single", "group", "module"] as const) {
    for (const minify of [false, true]) {
      const result = await compileValidators({ schemas, split, minify, linkResources:true });
      verifyArtifacts(result.files,result.manifestDigest);
      await result.writeTo(dir);
      await writeFile(join(dir, "run.mjs"), runner + "\nconsole.log(await run());");
      const output = execFileSync(process.execPath, ["--disallow-code-generation-from-strings", join(dir, "run.mjs")]);
      assert.equal(Number(output.toString()), samples.length);
      console.log("Node, no string code generation:", { split, minify, cases: samples.length });
      if (minify) await browser(result, join(dir, "profile-" + split));
    }
  }
} finally {
  await rm(dir, { recursive: true, force: true, maxRetries: 3 });
}

if (process.env.AOT_RELEASE_CHECK === "1") {
  assert.deepEqual(drift,[],"Live outputs disagree with canonical schemas");
}
