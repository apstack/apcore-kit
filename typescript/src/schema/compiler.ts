/** Node build-time compiler for trusted, self-contained JSON Schema catalogs. */
import { declarations, format, hash, type ArtifactFiles, type ArtifactManifest } from "./artifacts.js";
import { mkdir, mkdtemp, readFile, rename, rm, writeFile } from "node:fs/promises";
import { createRequire } from "node:module";
import { basename, join } from "node:path";
import { fileURLToPath } from "node:url";
import Ajv2020, { _ } from "ajv/dist/2020.js";
import standalone from "ajv/dist/standalone/index.js";
import { VERSION as coreVersion } from "apcore-js";
import { build, version as esbuildVersion } from "esbuild";
import { preserveEvaluations } from "../internal/ajv-evaluation.js";
import { type Diagnostic, SchemaCompilationError, UnsupportedSchemaError } from "./diagnostics.js";
import { prepare, type Schema } from "./prepare.js";
export { SchemaCompilationError, type Diagnostic } from "./diagnostics.js";

const here = fileURLToPath(new URL(".", import.meta.url));
const require = createRequire(import.meta.url);
// Run against either the workspace sources or a tsc-emitted Node package.
const extension = import.meta.url.endsWith(".ts") ? "ts" : "js";

/** Reuse counts for this invocation, independent of the artifact bytes. */
export interface CompileStats {
  reusedDocuments: number;
  compiledTemplates: number;
  reusedTemplates: number;
  reusedBundle: boolean;
}

/** Complete build output. Publish all generated runtime modules together. */
export interface CompileResult {
  files: ArtifactFiles;
  manifest: ArtifactManifest;
  /** SHA-256 of the exact manifest bytes. Store separately to pin a release. */
  manifestDigest: string;
  stats: CompileStats;
  writeTo(directory: string, options?: {runtimeOnly?: boolean}): Promise<{written: string[]; unchanged: string[]}>;
}

export interface CompileOptions {
  /** Complete catalog of trusted object-form JSON Schema documents. */
  schemas: Record<string, Schema>;
  /** Explicitly pin the supported preflight dialect. */
  dialect?: "2020-12";
  /** Enable Ajv's strict schema checks without modifying input data. */
  strict?: boolean;
  target?: "esm";
  standalone?: true;
  minify?: boolean;
  /** Defaults to synchronous single-file output. Both split layouts are async. */
  split?: "single" | "module" | "group";
  /** Maximum IDs per group (default 32). Only valid with split: "group". */
  groupSize?: number;
  groupBy?: (id: string) => string;
  /** Reuse validator templates across numeric bounds. Defaults to true. */
  poolBounds?: boolean;
  /** Resolve absolute resource IDs within the catalog only. Defaults to false. */
  linkResources?: boolean;
}

function json(value: unknown): string {
  return JSON.stringify(value, (_, v) => {
    if (typeof v === "number" && !Number.isFinite(v)) throw new Error("Expected a finite JSON number");
    if (["undefined", "function", "symbol", "bigint"].includes(typeof v)) throw new Error("Expected JSON data");
    return v;
  });
}

function emit(schema: Schema, poolBounds: boolean, strict: boolean): string {
  // Separate Ajv instances allow unrelated modules to reuse resource IDs.
  const ajv = new Ajv2020({
    strict, strictNumbers: true, validateFormats: false, ownProperties: true,
    passContext: poolBounds,
    code: { source: true, esm: true }, validateSchema: false, messages: false, logger: false,
  });
  preserveEvaluations(ajv);
  if (strict) ajv.addKeyword("x-sensitive");
  // Read object literals as JSON once. JavaScript object initializers give
  // __proto__ special semantics, and method-like property names are data.
  const literals: unknown[] = [];
  ajv.removeKeyword("const").addKeyword({
    keyword: "const",
    code(c) {
      if (c.schema === null || typeof c.schema !== "object") c.fail(_`${c.data} !== ${c.schemaCode}`);
      else c.fail(_`!jsonEqual(${c.data}, literals[${literals.push(c.schema) - 1}])`);
    },
  });
  ajv.removeKeyword("enum").addKeyword({
    keyword: "enum", schemaType: "array",
    code(c) {
      const values = c.schema as unknown[];
      if (values.some(value => value !== null && typeof value === "object")) {
        c.fail(_`!literals[${literals.push(values) - 1}].some(value => jsonEqual(value, ${c.data}))`);
      } else {
        c.fail(_`!${c.schemaCode}.includes(${c.data})`);
      }
    },
  });
  ajv.removeKeyword("uniqueItems").addKeyword({
    keyword: "uniqueItems", type: "array", schemaType: "boolean",
    code(c) { if (c.schema) c.fail(_`!jsonUnique(${c.data})`); },
  });
  ajv.removeKeyword("multipleOf").addKeyword({
    keyword: "multipleOf", type: "number", schemaType: "number",
    error: {message: "invalid multiple", params: c => _`{multipleOf:${c.schemaCode}}`},
    code(c) { c.fail(_`!exactMultiple(${c.data},${c.schemaCode})`); },
  });
  if (poolBounds) {
    // The checked source limits are now slot numbers in the template.
    // Ajv propagates the per-call bounds through recursive references.
    for (const keyword of ["minimum", "maximum", "exclusiveMinimum", "exclusiveMaximum"]) {
      ajv.removeKeyword(keyword).addKeyword({
        keyword, type: "number", schemaType: "number",
        error: {message: "out of bounds", params: c => _`{limit:this[${c.schemaCode}]}`},
        code(c) {
          const n = c.data, limit = _`this[${c.schemaCode}]`;
          switch (keyword) {
            case "minimum": return c.fail(_`${n} < ${limit}`);
            case "maximum": return c.fail(_`${n} > ${limit}`);
            case "exclusiveMinimum": return c.fail(_`${n} <= ${limit}`);
            case "exclusiveMaximum": return c.fail(_`${n} >= ${limit}`);
          }
        },
      });
    }
  }
  const compiled = ajv.compile(schema);
  return `import { exactMultiple } from "../internal/decimal.${extension}";\n`
    + `import jsonEqual, { jsonUnique } from "../internal/json-equal.${extension}";\n`
    + (literals.length ? `const literals = JSON.parse(${json(json(literals))});\n` : "")
    + standalone(ajv, compiled);
}

interface Entry {
  id: string;
  digest: string;
  template: string;
  bounds: number[];
  dependencies: string[];
}

function partition(entries: Entry[], options: CompileOptions, errors: Diagnostic[]) {
  const {split = "single", groupSize = 32, groupBy} = options;
  if (!["single", "group", "module"].includes(split)) throw new Error("Invalid split mode");
  if (split !== "group" && (options.groupSize !== undefined || groupBy !== undefined)) {
    throw new Error("groupSize and groupBy require group mode");
  }
  if (groupBy !== undefined && typeof groupBy !== "function") throw new Error("Invalid groupBy");
  if (!Number.isSafeInteger(groupSize) || groupSize < 1) throw new Error("Invalid groupSize");
  const buckets = new Map<string, Entry[]>();
  for (const entry of entries) {
    let name: string;
    try {
      name = split === "module" ? entry.id : groupBy ? groupBy(entry.id) : "default";
    } catch (error) {
      errors.push({id: entry.id, phase: "group", path: "", message: String(error)});
      continue;
    }
    if (typeof name !== "string" || !name) {
      errors.push({id: entry.id, phase: "group", path: "", message: "Expected a nonempty group name"});
      continue;
    }
    if (!buckets.has(name)) buckets.set(name, []);
    buckets.get(name)?.push(entry);
  }
  const size = split === "group" ? groupSize : Math.max(entries.length, 1);
  return Array.from(buckets).flatMap(([name, bucket]) =>
    Array.from({length: Math.ceil(bucket.length / size)}, (_, i) =>
      ({name, entries: bucket.slice(i * size, (i + 1) * size)})));
}

function unit(entries: Entry[], single: boolean) {
  const names = new Map<string, string>();
  for (const {template} of entries) if (!names.has(template)) names.set(template, "v" + names.size);
  return [
    `import {runner, single} from "./runtime.${extension}";`,
    ...Array.from(names, ([digest, name]) => `import ${name} from "${digest}";`),
    `${single ? "" : "export "}const run = runner([`,
    ...entries.map(({template, bounds}) => `[${names.get(template)},${json(bounds)}],`),
    ']);',
    single ? `export const {validate, validateDetailed} = single(${json(entries.map(e => e.id))},run);` : "",
  ].join("\n");
}

// Let esbuild share templates and helpers used by multiple entry points.
async function bundle(units: string[], sources: Map<string, string>, minify: boolean) {
  const result = await build({
    absWorkingDir: here,
    entryPoints: Object.fromEntries(units.map((_, i) => ["unit" + i, "unit:" + i])),
    outdir: join(here, "out"), platform: "browser", format: "esm", target: "es2022",
    bundle: true, write: false, minify, metafile: true, legalComments: "inline",
    splitting: units.length > 1, chunkNames: "shared-[hash]", outExtension: {".js": ".mjs"},
    plugins: [{
      name: "schema-aot",
      setup(context) {
        // Keep package-manager-specific paths out of generated comments and hashes.
        context.onResolve({filter: /^ajv\/dist\/runtime\/ucs2length$/}, args => ({
          path: args.path, namespace: "ajv-runtime",
        }));
        context.onLoad({filter: /.*/, namespace: "ajv-runtime"}, async args => ({
          contents: await readFile(require.resolve(args.path), "utf8"),
        }));
        context.onResolve({filter: /^(sha256|unit):/}, args => ({path: args.path, namespace: "validator"}));
        context.onLoad({filter: /.*/, namespace: "validator"}, args => ({
          contents: args.path.startsWith("unit:") ? units[Number(args.path.slice(5))] : sources.get(args.path),
          resolveDir: here,
        }));
        context.onResolve({filter: /^\.\/chunk-[a-f0-9]+\.mjs$/}, args => ({path: args.path, external: true}));
      },
    }],
  });
  const files = new Map(result.outputFiles.map(f => [basename(f.path), f.text]));
  const imports = new Map<string,string[]>();
  for (const [file, output] of Object.entries(result.metafile.outputs)) {
    const deps = [];
    for (const dep of output.imports) {
      if (dep.kind === "dynamic-import" && /^\.\/chunk-[a-f0-9]+\.mjs$/.test(dep.path)) continue;
      const name = basename(dep.path);
      if (dep.external || !name.startsWith("shared-") || !files.has(name)) throw new Error("Unexpected runtime import");
      deps.push(name);
    }
    imports.set(basename(file), deps);
  }
  const shared = Object.fromEntries([...files].filter(([name]) => name.startsWith("shared-"))
    .sort(([a],[b]) => a < b ? -1 : a > b ? 1 : 0));
  const built = units.map((_, i) => {
    const file = "unit" + i + ".mjs";
    const code = files.get(file);
    if (!code) throw new Error("Missing compiled unit");
    const deps = new Set(imports.get(file));
    for (const dep of deps) for (const child of imports.get(dep) ?? []) deps.add(child);
    return {code, imports: [...deps].sort()};
  });
  return {built, shared};
}

interface Snapshot {
  strict: boolean;
  poolBounds: boolean;
  linkResources: boolean;
  entries: Map<string,Entry>;
  sources: Map<string,string>;
  key: string;
  files: ArtifactFiles;
}

function result(files: ArtifactFiles, stats: CompileStats): CompileResult {
  return {
    files, stats, manifest: JSON.parse(files["manifest.json"]), manifestDigest: hash(files["manifest.json"]),
    async writeTo(directory, {runtimeOnly = false} = {}) {
      await mkdir(directory, {recursive: true});
      const written: string[] = [], unchanged: string[] = [];
      for (const [name, data] of Object.entries(files)) {
        if (runtimeOnly && !name.endsWith(".mjs") && name !== "THIRD_PARTY_NOTICES.txt") continue;
        const path = join(directory, name);
        const old = await readFile(path).catch(error => {
          if (error.code !== "ENOENT") throw error;
          return undefined;
        });
        if (old?.equals(Buffer.from(data))) unchanged.push(name);
        else written.push(name);
      }
      if (written.length) {
        // Complete all reads and staging before switching any file. Chunks
        // precede the entry point and the complete manifest is published last.
        const staging = await mkdtemp(join(directory, ".validators-"));
        try {
          for (const name of written) await writeFile(join(staging, name), files[name]);
          for (const name of written) await rename(join(staging, name), join(directory, name));
        } finally {
          await rm(staging, {recursive: true, force: true});
        }
      }
      return {written,unchanged};
    },
  };
}

/** Build standalone ES2022 validators for JSON preflight checks. */
export async function compileValidators(options: CompileOptions): Promise<CompileResult> {
  return createValidatorCompiler().compileValidators(options);
}

// One successful build per session. A failure leaves the previous snapshot intact.
// Never accept cached executable source from a caller or from disk.
export interface ValidatorCompiler {
  clear(): void;
  compileValidators(options: CompileOptions): Promise<CompileResult>;
}

/** Create an incremental compiler with one private in-memory snapshot. */
export function createValidatorCompiler(): ValidatorCompiler {
  let previous: Snapshot | undefined;
  let generation = 0;
  return {
    clear() { generation++; previous = undefined; },
    async compileValidators(options: CompileOptions): Promise<CompileResult> {
      const ticket = ++generation;
      const {snapshot,stats} = await compile(options, previous);
      if (ticket === generation) previous = snapshot;
      return result(snapshot.files, stats);
    },
  };
}

async function compile(options: CompileOptions, previous?: Snapshot) {
  const { schemas, target = "esm", standalone: selfContained = true, minify = false,
    split = "single", poolBounds = true, linkResources = false, strict = false, dialect = "2020-12" } = options;
  if (dialect !== "2020-12") throw new Error("Unsupported schema dialect. Expected 2020-12");
  if ([strict,minify,poolBounds,linkResources].some(option => typeof option !== "boolean")) throw new Error("Expected boolean compiler flags");
  if (target !== "esm" || selfContained !== true) throw new Error("Only standalone ESM is supported");
  if (!schemas || typeof schemas !== "object" || Array.isArray(schemas) || !Object.keys(schemas).length) {
    throw new Error("Expected a non-empty schema catalog");
  }
  if (previous?.poolBounds !== poolBounds || previous.linkResources !== linkResources || previous.strict !== strict) previous = undefined;
  const stats: CompileStats = {reusedDocuments:0, compiledTemplates:0, reusedTemplates:0, reusedBundle:false};
  let meta: Ajv2020 | undefined;
  const sources = new Map<string, string>();
  const errors: Diagnostic[] = [];
  const entries: Entry[] = [];
  const documents = new Map<string, string>();
  const digests = new Map<string,string>();
  const resources = new Map<string,string>();
  for (const id of Object.keys(schemas).sort()) {
    try {
      const text = json(schemas[id]);
      if (linkResources) {
        const uri = JSON.parse(text)?.$id;
        if (typeof uri === "string" && URL.canParse(uri)) {
          const key = new URL(uri).href.replace(/#$/, "");
          const owner = resources.get(key);
          if (owner === undefined) resources.set(key,id);
          else if (documents.get(owner) !== text) throw new Error("Duplicate absolute resource ID");
        }
      }
      documents.set(id,text);
      digests.set(id,hash(text));
    } catch (error) {
      errors.push({id,phase:"schema",path:"",message:String(error)});
    }
  }
  const owners = new Set(resources.values());
  for (const [id,text] of documents) {
    let phase: Diagnostic["phase"] = "schema";
    try {
      const digest = digests.get(id);
      if (!digest) throw new Error("Missing catalog digest");
      const cached = previous?.entries.get(id);
      const source = cached && previous?.sources.get(cached.template);
      if (source && cached?.digest === digest && cached.dependencies.every(dep =>
        owners.has(dep) && previous?.entries.get(dep)?.digest === digests.get(dep))) {
        entries.push(cached);
        sources.set(cached.template,source);
        stats.reusedDocuments++;
        continue;
      }
      const schema = JSON.parse(text) as Schema;
      if (!id || !schema || typeof schema !== "object" || Array.isArray(schema)) throw new Error("Expected a named schema object");
      meta ??= new Ajv2020({ strict: false, validateFormats: false, logger: false, allErrors: true });
      if (!meta.validateSchema(schema)) {
        if (!meta.errors?.length) throw new Error("Invalid schema");
        for (const e of meta.errors) {
          errors.push({id, phase, path: e.instancePath, keyword: e.keyword, message: e.message ?? "Invalid schema"});
        }
        continue;
      }
      phase = "prepare";
      const bounds: number[] = [];
      const dependencies = new Set<string>();
      const prepared = prepare(schema, poolBounds ? bounds : undefined, linkResources ? uri => {
        const dep = resources.get(uri);
        if (!dep) return undefined;
        const linked = documents.get(dep);
        if (!linked) return undefined;
        dependencies.add(dep);
        return JSON.parse(linked);
      } : undefined);
      const template = hash(json(prepared));
      phase = "compile";
      if (!sources.has(template)) {
        const prior = previous?.sources.get(template);
        sources.set(template, prior ?? emit(prepared, poolBounds, strict));
        if (!prior) stats.compiledTemplates++;
      }
      entries.push({ id, digest, template, bounds, dependencies:[...dependencies].sort() });
    } catch (error) {
      const location = error instanceof UnsupportedSchemaError ? {path: error.path, keyword: error.keyword} : {path: ""};
      errors.push({id, phase, ...location, message: error instanceof Error ? error.message : String(error)});
    }
  }
  const groups = partition(entries, options, errors);
  if (errors.length) throw new SchemaCompilationError(errors);

  stats.reusedTemplates = sources.size - stats.compiledTemplates;
  // Group labels are recomputed on each call, even for a stateful callback.
  const key = hash(json([split,minify,groups.map(g => [g.name,g.entries.map(e => [e.id,e.digest])])]));
  if (previous?.key === key) return {snapshot:previous,stats:{...stats,reusedBundle:true}};
  const single = split === "single";
  const {built, shared} = await bundle(groups.map(g => unit(g.entries, single)), sources, minify);
  const catalog = "{" + Array.from(documents, ([id,text]) => json(id) + ":" + text).join(",") + "}";
  const [kitLicense, ajvLicense] = await Promise.all([
    readFile(join(here,"../../LICENSE"),"utf8"),
    readFile(require.resolve("ajv/LICENSE"),"utf8"),
  ]);
  const output: Record<string, string> = {
    "schemas.json": catalog, "validators.d.mts": declarations(single), ...shared,
    "THIRD_PARTY_NOTICES.txt": `APCore Kit runtime helpers\n${kitLicense}\nAjv generated checks and runtime helpers\n${ajvLicense}`.replace(/\r\n/g, "\n"),
  };
  const chunks = groups.map(({name, entries}, i) => {
    const {code, imports} = built[i];
    const file = single ? "validators.mjs" : "chunk-" + hash(code).slice(7, 31) + ".mjs";
    output[file] = code;
    return {name, file, imports, ids: entries.map(e => e.id)};
  });
  if (!single) {
    // Only compiler-generated filenames enter import expressions. User IDs
    // and group labels are data, never path components or JS identifiers.
    const loader = [
      `import {lazy} from "./runtime.${extension}";`,
      'export const {validate, validateDetailed, preload} = lazy([',
      ...chunks.map(c => `[${json(c.ids)},()=>import("./${c.file}")],`),
      ']);',
    ].join("\n");
    output["validators.mjs"] = (await bundle([loader], sources, minify)).built[0].code;
  }
  const manifest: ArtifactManifest = {
    ...format, minify, strict,
    compiler: {core: coreVersion, ajv: require("ajv/package.json").version as string, esbuild: esbuildVersion},
    split, poolBounds, linkResources, templates: sources.size, async: !single, chunks,
    entries: entries.map(({id, digest, dependencies}) => ({id, digest, dependencies})),
    files: Object.fromEntries(Object.entries(output).map(([name, data]) => [name, hash(data)])),
  };
  output["manifest.json"] = JSON.stringify(manifest, null, 2) + "\n";
  const snapshot: Snapshot = {
    strict, poolBounds, linkResources, key, entries: new Map(entries.map(e => [e.id,e])), sources, files:Object.freeze(output),
  };
  return {snapshot,stats};
}
