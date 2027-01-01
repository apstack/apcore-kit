import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { gzipSync } from "node:zlib";
import { build } from "esbuild";
import { compileValidators, type CompileOptions } from "../../src/schema/compiler.js";
import { corpus, type Case } from "./corpus.js";
import { summarize, trials } from "./statistics.js";

const here = fileURLToPath(new URL(".", import.meta.url));
const dir = await mkdtemp(join(tmpdir(), "kit-aot-bench-"));

function synthetic(n: number): Case[] {
  return Array.from({length: n}, (_, i) => ({
    id: "action." + i,
    schema: {
      type: "object", properties: {name: {type: "string", minLength: 1}, count: {type: "integer", minimum: 0, maximum: 100 + i}},
      required: ["name", "count"], additionalProperties: false,
    },
    input: {name: "test", count: 42}, expected_valid: true,
  }));
}

// Embed the schema catalog in each browser bundle. Use a single Ajv instance
// for these independent, distinct synthetic documents, giving JIT its best case.
async function runtime(cases: Case[], engine: "core" | "ajv", eager: boolean) {
  const documents = JSON.stringify(cases.map(c => [c.id, c.schema]));
  const implementation = engine === "ajv" ? `
    import Ajv from "ajv/dist/2020.js";
    const ajv = new Ajv({ strict:false, strictNumbers:true, ownProperties:true, validateFormats:false, messages:false, logger:false });
    const prepare = schema => ajv.compile(schema);
  ` : `
    import { SchemaValidator, jsonSchemaToTypeBox } from "apcore-js";
    const validator = new SchemaValidator(false);
    function prepare(schema) {
      const compiled = jsonSchemaToTypeBox(schema);
      return input => validator.validate(input, compiled).valid;
    }
  `;
  const contents = implementation + `
    const docs = new Map(${documents});
    const cache = new Map();
    ${eager ? "for (const [id, schema] of docs) cache.set(id, prepare(schema));" : ""}
    export function validate(id, input) {
      if (!cache.has(id)) cache.set(id, prepare(docs.get(id)));
      return cache.get(id)(input);
    }
  `;
  const result = await build({
    stdin: { contents, resolveDir: here }, bundle: true, minify: true, target: "es2022",
    platform: "browser", format: "esm", write: false, legalComments: "none",
  });
  return result.outputFiles[0].text;
}

type Build = Awaited<ReturnType<typeof compileValidators>>;

// Distinct property names and nested arrays prevent shape pooling here.
function varied(n: number): Case[] {
  return synthetic(n).map((c, i) => ({
    ...c,
    schema: {
      type: "object", required: ["items", "key" + i],
      properties: {
        ["key" + i]: {type: "integer", maximum: i + 1},
        items: {type: "array", minItems: 1, items: {type: "string", minLength: i % 3 + 1}},
      },
    },
    input: {["key" + i]: i, items: ["abc"]},
  }));
}

function sizes(files: Readonly<Record<string, string>>, names: string[]) {
  return [...new Set(names)].reduce((total, file) => {
    total.bytes += Buffer.byteLength(files[file]);
    total.gzip += gzipSync(files[file]).length;
    return total;
  }, {bytes: 0, gzip: 0});
}

async function measure(cases: Case[], result: Build | string) {
  const path = join(dir, "validators.mjs");
  const files = typeof result === "string" ? {"validators.mjs": result} : result.files;
  if (typeof result === "string") await writeFile(path, result);
  else await result.writeTo(dir);
  const chunks = typeof result === "string" ? [] : result.manifest.chunks;
  const chunk = chunks.find(c => c.ids.includes(cases[0].id));
  const firstFiles = [...new Set(["validators.mjs", ...(chunk ? [chunk.file, ...chunk.imports] : [])])];
  const firstSize = sizes(files, firstFiles);
  const modules = Object.keys(files).filter(name => name.endsWith(".mjs"));
  const payload = join(dir, "cases.json");
  await writeFile(payload, JSON.stringify(cases.map(c => [c.id, c.input, c.expected_valid])));
  const first: number[] = [], all: number[] = [], entry: number[] = [];
  const next: number[] = [], warm: number[] = [], peakRss: number[] = [], heap: number[] = [];
  const nextId = chunks.find(c => c.file !== chunk?.file)?.ids[0];
  const nextIndex = cases.findIndex(c => c.id === nextId);
  const script = `
    import { readFileSync } from "node:fs";
    const cases = JSON.parse(readFileSync(${JSON.stringify(payload)}, "utf8"));
    const next = ${nextIndex};
    const start = performance.now();
    const {validate} = await import(${JSON.stringify(pathToFileURL(path).href)});
    const entry = performance.now() - start;
    const order = [0];
    if (next >= 0) order.push(next);
    let first, second;
    for (let step = 0; step < cases.length; step++) {
      const i = step < order.length ? order[step] : next > step - 1 ? step - 1 : step;
      const [id, value, expected] = cases[i];
      const result = validate(id, value);
      const actual = typeof result === "boolean" ? result : await result;
      if (actual !== expected) throw new Error("Mismatch: " + id);
      if (step === 0) first = performance.now() - start;
      if (step === 1) second = performance.now() - start - first;
    }
    const all = performance.now() - start;
    const hot = performance.now();
    for (let i = 0; i < 1000; i++) {
      const [id, value, expected] = cases[i % cases.length];
      const result = validate(id, value);
      if ((typeof result === "boolean" ? result : await result) !== expected) throw new Error("Mismatch: " + id);
    }
    console.log(JSON.stringify([entry, first, second, all, performance.now() - hot,
      process.resourceUsage().maxRSS * 1024, process.memoryUsage().heapUsed]));
  `;
  for (let run = 0; run < trials; ++run) {
    const out = execFileSync(process.execPath, ["--input-type=module", "-e", script], {
      encoding: "utf8", env: { ...process.env, NODE_DISABLE_COMPILE_CACHE: "1", NODE_OPTIONS: "" },
      stdio: ["ignore", "pipe", "pipe"],
    });
    const [entryMs, firstMs, nextMs, allMs, warmMs, peakBytes, heapBytes] = JSON.parse(out);
    entry.push(entryMs);
    first.push(firstMs);
    if (nextIndex >= 0) next.push(nextMs);
    all.push(allMs);
    warm.push(warmMs);
    peakRss.push(peakBytes);
    heap.push(heapBytes);
  }
  const measurements = {
    entryMs: summarize(entry), firstMs: summarize(first), nextGroupMs: next.length ? summarize(next) : null,
    allMs: summarize(all), warm1000Ms: summarize(warm), peakRssBytes: summarize(peakRss), heapUsedBytes: summarize(heap),
  };
  return {
    ...sizes(files, modules), modules: modules.length,
    metadataBytes: sizes(files, Object.keys(files).filter(k => k.endsWith(".json"))).bytes,
    noticesBytes: Buffer.byteLength(files["THIRD_PARTY_NOTICES.txt"] ?? ""),
    declarationsBytes: Buffer.byteLength(files["validators.d.mts"] ?? ""),
    firstBytes: firstSize.bytes, firstGzip: firstSize.gzip, firstModules: firstFiles.length,
    entryMs: measurements.entryMs.median, firstMs: measurements.firstMs.median,
    nextGroupMs: measurements.nextGroupMs?.median ?? null, allMs: measurements.allMs.median, measurements,
  };
}

try {
  const rows = [];
  const sets: [string, Case[]][] = [1, 10, 100, 500, 1000, 2000].map(n => ["synthetic", synthetic(n)]);
  sets.push(["varied", varied(500)], ["parity", await corpus()]);
  for (const [catalog, cases] of sets) {
    const schemas = Object.fromEntries(cases.map(c => [c.id, c.schema]));
    const row = { catalog, count: cases.length };
    const modes: [string, Partial<CompileOptions>][] = [["single", {}]];
    if (cases.length >= 100) {
      modes.push(["group32", {split: "group", groupSize: 32}]);
      if (cases.length === 500) modes.push(["group8", {split:"group", groupSize:8}],
        ["group64", {split:"group", groupSize:64}], ["module", {split: "module"}]);
      if (catalog === "synthetic" && cases.length <= 500) modes.push(["unpooled", {poolBounds:false}]);
    }
    for (const [mode, options] of modes) {
      const result = await compileValidators({schemas, minify:true, ...options});
      rows.push({...row, mode, templates:result.manifest.templates, ...await measure(cases, result)});
    }
    rows.push({...row, mode: "Core lazy", ...await measure(cases, await runtime(cases, "core", false))});
    if (catalog === "synthetic" && cases.length <= 500) {
      for (const eager of [false, true]) {
        const code = await runtime(cases, "ajv", eager);
        rows.push({...row, mode: eager ? "Ajv eager" : "Ajv lazy", ...await measure(cases, code)});
      }
    }
  }
  assert(rows.every(row => row.firstMs > 0 && row.allMs >= row.firstMs));
  console.log(JSON.stringify({node: process.version, platform: process.platform, arch: process.arch, trials, rows}, null, 2));
} finally {
  await rm(dir, {recursive:true, force:true});
}
