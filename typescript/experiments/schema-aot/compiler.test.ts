import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { test } from "node:test";
import { compileValidators } from "../../src/schema/compiler.js";

const draft = "https://json-schema.org/draft/2020-12/schema";
const schemas = {
  price: { multipleOf: 0.01 },
  scale: { multipleOf: 1e-7 },
  declared: { properties: { n: { $schema: draft, type: "number", multipleOf: 0.01 } } },
  referenced: {
    $schema: draft,
    $defs: { n: { $schema: draft, $id: "urn:example:unit", type: "number", multipleOf: 0.01 } },
    properties: { n: { $ref: "#/$defs/n" } },
  },
  bag: { type: "array", contains: { type: "integer" }, unevaluatedItems: false },
  tuple: {
    prefixItems: [{ type: "string" }], contains: { type: "integer" }, minContains: 0, maxContains: 1,
    unevaluatedItems: { type: "boolean" },
  },
  label: {
    $defs: { text: { $dynamicAnchor: "text", type: "string" } },
    properties: { value: { $dynamicRef: "#text" } },
  },
  record: {
    $defs: { record: { $dynamicAnchor: "record", properties: { name: { type: "string" } } } },
    $dynamicRef: "#record", unevaluatedProperties: false,
  },
  tree: {
    $id: "https://example.org/strict", $dynamicAnchor: "node", $ref: "tree", required: ["id"],
    $defs: { tree: { $id: "tree", $dynamicAnchor: "node", properties: { child: { $dynamicRef: "#node" } } } },
  },
  literal: { const: { $dynamicRef: "#literal", $ref: "https://invalid.example", multipleOf: 0, contains: {} } },
  unicode: { type: "string", minLength: 2 },
  defaults: { properties: { n: { type: "integer", default: 1 } }, additionalProperties: false },
  ["__proto__"]: { type: "integer" },
  ['space "slash/\n']: { type: "string" },
  other: { $id: "https://example.org/strict", type: "boolean" },
};

for (const minify of [true, false]) {
  test(`standalone ESM including local and rebound anchors, minify=${minify}`, async t => {
    const dir = await mkdtemp(join(tmpdir(), "kit-aot-"));
    t.after(() => rm(dir, { recursive: true, force: true }));
    const before = structuredClone(schemas);
    const result = await compileValidators({ schemas, minify });
    await result.writeTo(dir);
    assert.deepEqual(schemas, before);
    assert.deepEqual(JSON.parse(result.files["schemas.json"]), before);
    for (const [file, digest] of Object.entries(result.manifest.files)) {
      assert.equal(digest, "sha256:" + createHash("sha256").update(await readFile(join(dir, file))).digest("hex"));
    }
    const { validate } = await import(pathToFileURL(join(dir, "validators.mjs")).href);
    const cases: [string, unknown, boolean][] = [
      ["price", 0.07, true], ["price", -0.07, true], ["price", 0.07000000000001, false],
      ["scale", -3e-7, true], ["scale", 3.1e-7, false], ["price", 1e25, true],
      ["declared", {n: 0.07}, true], ["referenced", {n: 0.07}, true], ["referenced", {n: 0.071}, false],
      ["bag", [1, 2], true], ["bag", [1, "a"], false], ["bag", [], false],
      ["tuple", ["p", true, 3], true], ["tuple", ["p", "x"], false], ["tuple", ["p", 1, 2], false],
      ["label", {value: 1}, false], ["label", {value: "text"}, true],
      ["record", {name: "a"}, true], ["record", {name: "a", extra: 1}, false],
      ["tree", {id: 1, child: {id: 2}}, true], ["tree", {id: 1, child: {}}, false],
      ["literal", schemas.literal.const, true], ["unicode", "\u{1f600}", false], ["unicode", "\u{1f600}a", true],
      ["defaults", {n: "2"}, false], ["defaults", {}, true], ["defaults", {other: 1}, false],
      ["__proto__", 3, true], ['space "slash/\n', "ok", true], ["other", false, true],
    ];
    for (const [id, input, expected] of cases) {
      const original = structuredClone(input);
      assert.equal(validate(id, input), expected, id);
      assert.deepEqual(input, original);
    }
    assert.throws(() => validate("constructor", {}), /Unknown schema/);
  });
}

test("rejects invalid or unsupported schemas during compilation with the failing ID", async () => {
  const chain = Object.fromEntries(Array.from({length: 35}, (_, i) => [i, i === 34 ? {} : { $ref: "#/$defs/" + (i+1) }]));
  for (const schema of [
    { multipleOf: 0 }, { $schema: "http://json-schema.org/draft-07/schema#" }, { $ref: "#" },
    { $ref: "#/$defs/0", $defs: chain }, { $dynamicRef: "#missing" }, { $ref: "#/unknown" },
    { $defs: { unused: { $ref: "https://invalid.example/schema" } } },
    { allOf: [{ $ref: "#" }] }, { anyOf: [{}], unevaluatedItems: false },
    { properties: { ["__proto__"]: { type: "integer" } } },
    { "x-artifact-ref": true }, { $async: true }, { $schema: draft, invalidKeyword: true },
  ]) {
    await assert.rejects(compileValidators({ schemas: { invalid: schema } }), /Schema "invalid"/);
  }
});

test("deduplicates identical documents and produces reproducible files", async () => {
  const first = await compileValidators({ schemas: { a: schemas.price, b: schemas.price } });
  const second = await compileValidators({ schemas: { b: schemas.price, a: schemas.price } });
  assert.deepEqual(first.files, second.files);
  assert.equal(first.manifest.entries[0].digest, first.manifest.entries[1].digest);
});

test("groups by label, caps chunk size and never turns labels or IDs into paths", async t => {
  const dir = await mkdtemp(join(tmpdir(), "kit-groups-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const entries = {
    "a.z": {type: "integer", minimum: 8}, "a.x": {type: "integer", minimum: 2},
    "a.y": {type: "integer", minimum: 5}, "../evil": {type: "integer", minimum: 4},
  };
  const options = {split: "group" as const, minify: true, groupSize: 2,
    groupBy: (id: string) => id.startsWith("a.") ? "accounts" : "../elsewhere"};
  const result = await compileValidators({...options, schemas: entries});
  const reordered = await compileValidators({...options, schemas: Object.fromEntries(Object.entries(entries).reverse())});
  assert.deepEqual(result.files, reordered.files);
  assert.equal(result.manifest.templates, 1);
  assert.deepEqual(result.manifest.chunks.map(c => c.ids), [["../evil"], ["a.x", "a.y"], ["a.z"]]);
  assert(Object.keys(result.files).every(name => !name.includes("/")));
  await result.writeTo(dir);
  for (const [file, digest] of Object.entries(result.manifest.files)) {
    assert.equal(digest, "sha256:" + createHash("sha256").update(await readFile(join(dir, file))).digest("hex"));
  }
  const { validate, validateDetailed, preload } = await import(pathToFileURL(join(dir, "validators.mjs")).href);
  await preload(["a.z", "a.x", "a.x"]);
  assert.deepEqual(await Promise.all(["a.x","a.y","a.z","../evil"].map(id => validate(id, 4))), [true,false,false,true]);
  assert.equal((await validateDetailed("a.z", 7)).errors[0].keyword, "minimum");
  await assert.rejects(validate("not-an-id", 0), {code:"UNKNOWN_SCHEMA"});
  await assert.rejects(preload(["a.z", "unknown"]), {code:"UNKNOWN_SCHEMA"});
});

test("isolates missing modules, reports loading failures and does not need metadata at runtime", async t => {
  const dir = await mkdtemp(join(tmpdir(), "kit-module-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const result = await compileValidators({split:"module", schemas:{a:schemas.price, b:schemas.unicode}});
  await result.writeTo(dir);
  for (const file of ["manifest.json", "schemas.json", result.manifest.chunks[1].file]) await rm(join(dir, file));
  const {validate, preload} = await import(pathToFileURL(join(dir, "validators.mjs")).href);
  assert.equal(await validate("a", 0.07), true);
  await assert.rejects(preload(["b"]), {code:"CHUNK_LOAD_FAILED"});
  await assert.rejects(validate("b", "abc"), {code:"CHUNK_LOAD_FAILED"});
  assert.equal(await validate("a", 0.071), false);
});

test("collects all invalid entries with source paths and stages", async () => {
  const { SchemaCompilationError } = await import("../../src/schema/compiler.js");
  await assert.rejects(compileValidators({split:"group", groupBy: () => "", schemas:{
    a:{properties:{n:{multipleOf:0}}}, b:{properties:{"a/b~":{$ref:"#/absent"}}},
    c:{items:{pattern:"["}}, d:{type:"string"},
  }}), error => {
    assert(error instanceof SchemaCompilationError);
    assert.deepEqual(error.diagnostics.map(d => [d.id,d.phase,d.path,d.keyword]), [
      ["a","schema","/properties/n/multipleOf","exclusiveMinimum"],
      ["b","prepare","/properties/a~1b~0","$ref"],
      ["c","prepare","/items","pattern"],
      ["d","group","",undefined],
    ]);
    return true;
  });
  await assert.rejects(compileValidators({schemas,split:"group",groupSize:0}), /groupSize/);
  await assert.rejects(compileValidators({schemas,groupSize:1}), /group mode/);
});

test("detailed diagnostics are detached, escaped and omit input values", async t => {
  const dir = await mkdtemp(join(tmpdir(), "kit-issues-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const result = await compileValidators({schemas:{secret:{
    type:"object", required:["a/b~"], properties:{"a/b~":{type:"integer","x-sensitive":true}},
  }}});
  await result.writeTo(dir);
  const {validateDetailed} = await import(pathToFileURL(join(dir,"validators.mjs")).href);
  const bad = validateDetailed("secret", {"a/b~":"private"});
  assert.equal(validateDetailed("secret", {}).errors[0].missingProperty, "a/b~");
  assert.deepEqual(validateDetailed("secret", {"a/b~":1}), {valid:true, errors:[]});
  assert.equal(bad.errors[0].instancePath, "/a~1b~0");
  assert.equal(bad.errors[0].keyword, "type");
  assert(!JSON.stringify(bad).includes("private"));
});

test("bound parameters stay local across recursion and literals", async t => {
  const dir = await mkdtemp(join(tmpdir(), "kit-bounds-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const tree = (maximum: number) => ({type:"object",properties:{
    value:{type:"number",maximum}, child:{$ref:"#"}, literal:{const:{maximum:1}},
  }});
  const result = await compileValidators({schemas:{a:tree(1),b:tree(2)}});
  assert.equal(result.manifest.templates, 1);
  await result.writeTo(dir);
  const {validate} = await import(pathToFileURL(join(dir,"validators.mjs")).href);
  assert(!validate("a", {child:{value:2}}));
  assert(validate("b", {child:{value:2},literal:{maximum:1}}));
  assert(!validate("b", {literal:{maximum:2}}));
});

test("incremental and clean builds agree after edits, deletions, failures and layout changes", async () => {
  const {createValidatorCompiler,verifyArtifacts} = await import("../../src/schema/index.js");
  const compiler = createValidatorCompiler();
  let label = "orders";
  const options = {
    schemas:{a:{minimum:1},b:{minimum:5},c:{type:"string"}},
    split:"group" as const,groupSize:2,minify:true,groupBy: (id:string) => id === "c" ? "other" : label,
  };
  const first = await compiler.compileValidators(options);
  assert.deepEqual(first.stats,{reusedDocuments:0,compiledTemplates:2,reusedTemplates:0,reusedBundle:false});
  first.manifest.chunks.length = 0;
  const warm = await compiler.compileValidators(options);
  assert.equal(warm.manifest.chunks.length,2);
  assert.deepEqual(warm.stats,{reusedDocuments:3,compiledTemplates:0,reusedTemplates:2,reusedBundle:true});
  await assert.rejects(compiler.compileValidators({...options,schemas:{a:{multipleOf:0}}}));
  assert((await compiler.compileValidators(options)).stats.reusedBundle);
  options.schemas.a.minimum = 9;
  const change = await compiler.compileValidators(options);
  assert.deepEqual(change.stats,{reusedDocuments:2,compiledTemplates:0,reusedTemplates:2,reusedBundle:false});
  assert.equal(change.manifest.chunks[1].file,warm.manifest.chunks[1].file);
  assert.notEqual(change.manifest.chunks[0].file,warm.manifest.chunks[0].file);
  assert.deepEqual(change.files,(await compileValidators(options)).files);
  label = "other";
  const moved = await compiler.compileValidators(options);
  assert.equal(moved.manifest.chunks[0].name,"other");
  assert(!moved.stats.reusedBundle);
  const reduced = {...options,schemas:{b:options.schemas.b,d:{multipleOf:2}}};
  const replacement = await compiler.compileValidators(reduced);
  assert.equal(replacement.stats.compiledTemplates,1);
  assert.equal(replacement.stats.reusedDocuments,1);
  assert.deepEqual(verifyArtifacts(replacement.files).entries.map(e => e.id),["b","d"]);
  for (const next of [reduced,{...reduced,minify:false},{...reduced,poolBounds:false},
    {schemas:reduced.schemas,split:"module" as const},{schemas:reduced.schemas}]) {
    const build = await compiler.compileValidators(next);
    assert.deepEqual(build.files,(await compileValidators(next)).files);
    verifyArtifacts(build.files);
  }
  compiler.clear();
  assert.equal((await compiler.compileValidators(options)).stats.reusedDocuments,0);
});

test("the newest build owns the session and clear invalidates pending work",async () => {
  const {createValidatorCompiler} = await import("../../src/schema/index.js");
  const compiler = createValidatorCompiler();
  const options = {schemas:{newer:{type:"integer"}}};
  await Promise.all([compiler.compileValidators({schemas}),compiler.compileValidators(options)]);
  assert((await compiler.compileValidators(options)).stats.reusedBundle);
  const pending = compiler.compileValidators({schemas});
  compiler.clear();
  await pending;
  assert(!(await compiler.compileValidators({schemas})).stats.reusedBundle);
});

test("writing a warm build skips matching files and repairs changed or missing files",async t => {
  const {writeFile} = await import("node:fs/promises");
  const dir = await mkdtemp(join(tmpdir(),"kit-write-"));
  t.after(() => rm(dir,{recursive:true,force:true}));
  const build = await compileValidators({schemas:{price:schemas.price},split:"module"});
  assert.equal((await build.writeTo(dir)).written.length,Object.keys(build.files).length);
  assert.deepEqual((await build.writeTo(dir)).written,[]);
  await writeFile(join(dir,"validators.mjs"),"broken");
  await rm(join(dir,"schemas.json"));
  assert.deepEqual((await build.writeTo(dir)).written.sort(),["schemas.json","validators.mjs"]);
  assert.equal(await readFile(join(dir,"validators.mjs"),"utf8"),build.files["validators.mjs"]);
});

test("artifact verifier checks compatibility, integrity and complete membership before use",async () => {
  const {verifyArtifacts} = await import("../../src/schema/index.js");
  const build = await compileValidators({schemas:{a:schemas.price,b:schemas.price},split:"module"});
  const files = build.files;
  const manifest = verifyArtifacts(files,build.manifestDigest);
  assert.throws(() => verifyArtifacts(files,"sha256:other"),{code:"INVALID_ARTIFACT"});
  const patched = (changes:object) => ({...files,"manifest.json":JSON.stringify({...manifest,...changes})});
  for (const change of [{manifestVersion:"experimental-2"},{manifestVersion:"1.1"},{runtimeAbi:2},
    {profile:"other"},{target:"cjs"},{schemaDialect:"draft-07"}]) {
    assert.throws(() => verifyArtifacts(patched(change)),{code:"INCOMPATIBLE_ARTIFACT"});
  }
  assert.throws(() => verifyArtifacts(patched({minify:!manifest.minify}),build.manifestDigest),/digest mismatch/);
  assert.equal(verifyArtifacts(patched({compiler:{...manifest.compiler,ajv:"8.99.0"}})).runtimeAbi,1);
  for (const file of Object.keys(files)) {
    const copy = {...files};
    delete copy[file];
    assert.throws(() => verifyArtifacts(copy),{code:"INVALID_ARTIFACT"});
    assert.throws(() => verifyArtifacts({...files,[file]:"changed"}),{code:"INVALID_ARTIFACT"});
  }
  for (const change of [{async:false},{chunks:[]},{entries:[null]}, {chunks:[manifest.chunks[0],manifest.chunks[0]]},
    {chunks:[{...manifest.chunks[0],file:"../validators.mjs"}]}]) {
    assert.throws(() => verifyArtifacts(patched(change)),{code:"INVALID_ARTIFACT"});
  }
});

test("optional catalog linking invalidates transitive users and never loads missing URLs",async t => {
  const {createValidatorCompiler,verifyArtifacts} = await import("../../src/schema/index.js");
  const compiler = createValidatorCompiler();
  const dir = await mkdtemp(join(tmpdir(),"kit-linked-"));
  t.after(() => rm(dir,{recursive:true,force:true}));
  const catalog = {
    root: {$id:"https://example.org/a",type:"object",properties:{n:{$ref:"b"}}},
    middle: {$id:"https://example.org/b",$ref:"c#/$defs/amount"},
    leaf: {$id:"https://example.org/c",$defs:{amount:{type:"number",maximum:1}}},
    unrelated:{type:"string"},
  };
  await assert.rejects(compileValidators({schemas:catalog}),/Unresolved resource/);
  const options = {schemas:catalog,linkResources:true,split:"module" as const,minify:true};
  for (const limit of [1,3]) {
    catalog.leaf.$defs.amount.maximum = limit;
    const built = await compiler.compileValidators(options);
    assert.equal(built.stats.reusedDocuments,limit === 1 ? 0 : 1);
    assert.deepEqual(verifyArtifacts(built.files).entries.find(e => e.id === "root")?.dependencies,["leaf","middle"]);
    assert.deepEqual(built.files,(await compileValidators(options)).files);
    const output = join(dir,String(limit));
    await built.writeTo(output);
    const {validate} = await import(pathToFileURL(join(output,"validators.mjs")).href);
    assert.equal(await validate("root",{n:2}),limit === 3);
  }
  const {leaf,...rest} = catalog;
  await assert.rejects(compiler.compileValidators({...options,schemas:rest}),/Unresolved resource/);
  await assert.rejects(compiler.compileValidators({...options,schemas:{...rest,leaf,duplicate:{...leaf,title:"Conflicting definition"}}}),/Duplicate absolute/);
  assert((await compiler.compileValidators(options)).stats.reusedBundle);
  const aliases = {...options,schemas:{...catalog,alias:leaf}};
  const aliased = await compiler.compileValidators(aliases);
  assert.deepEqual(aliased.files,(await compileValidators(aliases)).files);
  assert.deepEqual(aliased.manifest.entries.find(e => e.id === "root")?.dependencies,["alias","middle"]);
  await assert.rejects(compiler.compileValidators({...options,linkResources:false}),/Unresolved resource/);
});

test("composition branches accept terminal references and reject re-entry",async () => {
  await compileValidators({schemas:{ok:{$defs:{s:{type:"string"}},allOf:[{$ref:"#/$defs/s"}]}}});
  await assert.rejects(compileValidators({schemas:{bad:{
    $defs:{s:{allOf:[{$ref:"#/$defs/s"}]}},$ref:"#/$defs/s",
  }}}),/Schema "bad"/);
});

test("JSON equality compares own data even when keys shadow Object methods", async t => {
  const directory = await mkdtemp(join(tmpdir(),"kit-equality-"));
  t.after(() => rm(directory,{recursive:true,force:true}));
  const catalog = {
    unique: {type:"array",uniqueItems:true},
    strings: {type:"array",items:{type:"string"},uniqueItems:true},
    empty: {const:{}},
    choices: {enum:[{constructor:0},{toString:0}] as unknown[]},
  };
  const built = await compileValidators({schemas:catalog,split:"module",minify:true});
  await built.writeTo(directory);
  const {validate} = await import(pathToFileURL(join(directory,"validators.mjs")).href);
  for (const value of [{constructor:{}},{toString:0},{valueOf:0},JSON.parse('{"__proto__":1}')]) {
    assert.equal(await validate("unique",[value,structuredClone(value)]),false);
    assert.equal(await validate("empty",value),false);
  }
  assert.equal(await validate("unique",[{x:1,y:[2]},{y:[2],x:1}]),false);
  assert.equal(await validate("unique",[{x:1},[1]]),true);
  assert.equal(await validate("choices",{toString:0}),true);
  assert.equal(await validate("strings",["__proto__","__proto__"]),false);
});

test("absent dependencies preserve annotations from unconditional branches", async t => {
  const directory = await mkdtemp(join(tmpdir(),"kit-dependencies-"));
  t.after(() => rm(directory,{recursive:true,force:true}));
  const dependentSchemas = {flag:{properties:{x:{type:"number"}}}};
  const properties = {name:{type:"string"},flag:{type:"boolean"}};
  const built = await compileValidators({schemas:{
    direct:{type:"object",properties,dependentSchemas,unevaluatedProperties:false},
    composed:{allOf:[{properties}],dependentSchemas,unevaluatedProperties:false},
  }});
  await built.writeTo(directory);
  const {validate} = await import(pathToFileURL(join(directory,"validators.mjs")).href);
  for (const id of ["direct","composed"]) {
    assert.equal(validate(id,{name:"A"}),true);
    assert.equal(validate(id,{name:"A",x:1}),false);
    assert.equal(validate(id,{name:"A",flag:false,x:1}),true);
    assert.equal(validate(id,{name:"A",flag:true,x:"1"}),false);
    assert.equal(validate(id,{other:1}),false);
  }
});

test("reports invalid keys of patternProperties in unused definitions", async () => {
  const {SchemaCompilationError} = await import("../../src/schema/index.js");
  await assert.rejects(compileValidators({schemas:{nested:{$defs:{unused:{patternProperties:{"[/~":{}}}}}}}), err => {
    assert(err instanceof SchemaCompilationError);
    assert.equal(err.diagnostics[0].path,"/$defs/unused/patternProperties/[~1~0");
    assert.equal(err.diagnostics[0].keyword,"patternProperties");
    return true;
  });
});

test("working directory does not change file contents or split chunk hashes", async t => {
  const {execFileSync} = await import("node:child_process");
  const directory = await mkdtemp(join(tmpdir(),"kit-repro-"));
  t.after(() => rm(directory,{recursive:true,force:true}));
  const compiler = new URL("../../src/schema/compiler.ts",import.meta.url).href;
  const source = `
    import {compileValidators} from ${JSON.stringify(compiler)};
    const schemas = {a:{minLength:1},b:{minLength:2}};
    for (const options of [{},{split:"module",minify:true}]) {
      console.log((await compileValidators({schemas,...options})).manifestDigest);
    }
  `;
  const run = (cwd:string) => execFileSync(process.execPath,
    ["--import",import.meta.resolve("tsx"),"--input-type=module","-e",source],{cwd,encoding:"utf8"});
  assert.equal(run(process.cwd()),run(directory));
});

test("standalone deployments retain bundled helper licenses and can omit metadata", async t => {
  const directory = await mkdtemp(join(tmpdir(),"kit-distribute-"));
  t.after(() => rm(directory,{recursive:true,force:true}));
  const built = await compileValidators({schemas:{v:schemas.unicode},minify:true});
  const notice = "THIRD_PARTY_NOTICES.txt";
  assert.match(built.files[notice], /Evgeny Poberezkin/);
  assert.match(built.files[notice], /Apache License/);
  assert.ok(built.manifest.files[notice]);
  const {written} = await built.writeTo(directory,{runtimeOnly:true});
  assert.deepEqual(written.sort(),[notice,"validators.mjs"]);
  const {validate} = await import(pathToFileURL(join(directory,"validators.mjs")).href);
  assert(!validate("v","x"));
});

test("strict checks are opt-in, dialect is explicit and diagnostics are machine readable", async t => {
  const {createValidatorCompiler} = await import("../../src/schema/index.js");
  const directory = await mkdtemp(join(tmpdir(),"kit-errors-"));
  t.after(() => rm(directory,{recursive:true,force:true}));
  const compiler = createValidatorCompiler();
  const ambiguous = {schemas:{bad:{minLength:1}}};
  await compiler.compileValidators(ambiguous);
  await assert.rejects(compiler.compileValidators({...ambiguous,strict:true}),/strict/i);
  await assert.rejects(compileValidators({...ambiguous,dialect:"2019-09" as "2020-12"}),/dialect/);
  const built = await compileValidators({dialect:"2020-12",strict:true,schemas:{
    value:{type:"number",minimum:7}, flag:{type:"boolean","x-sensitive":true},
  }});
  await built.writeTo(directory);
  const {validateDetailed} = await import(pathToFileURL(join(directory,"validators.mjs")).href);
  const [issue] = validateDetailed("value",4).errors;
  assert.equal(issue.code,"SCHEMA_VALIDATION_ERROR");
  assert.equal(issue.keyword,"minimum");
  assert.deepEqual(issue.params,{limit:7});
});

test("computed evaluation sets never accept inherited properties", async t => {
  const directory = await mkdtemp(join(tmpdir(),"kit-dynamic-properties-"));
  t.after(() => rm(directory,{recursive:true,force:true}));
  const built = await compileValidators({schemas:{
    restricted:{type:"object",properties:{name:{type:"string"}},dependentSchemas:{name:{properties:{detail:true}}},unevaluatedProperties:false},
    declared:{type:"object",properties:{constructor:{type:"string"}},dependentSchemas:{constructor:{properties:{detail:true}}},unevaluatedProperties:false},
  }});
  await built.writeTo(directory);
  const {validate} = await import(pathToFileURL(join(directory,"validators.mjs")).href);
  for (const key of ["constructor","toString","valueOf","__proto__"]) {
    assert.equal(validate("restricted",{name:"visible",[key]:"no"}),false,key);
  }
  assert.equal(validate("declared",{constructor:"kept",detail:"yes"}),true);
});

test("const and enum retain literal __proto__ keys without changing object prototypes", async t => {
  const directory = await mkdtemp(join(tmpdir(),"kit-literal-"));
  t.after(() => rm(directory,{recursive:true,force:true}));
  const literal = JSON.parse('{"__proto__":{"value":1}}');
  for (const minify of [false,true]) {
    const built = await compileValidators({schemas:{
      exact:{const:literal}, choices:{enum:[false,{nested:[literal]}]},
    },minify});
    await built.writeTo(directory);
    const {validate} = await import(pathToFileURL(join(directory,"validators.mjs")).href + "?minify=" + minify);
    assert.equal(validate("exact",literal),true);
    assert.equal(validate("exact",{}),false);
    assert.equal(validate("choices",{nested:[literal]}),true);
    assert.equal(validate("choices",{nested:[{}]}),false);
    assert.equal(validate("choices",false),true);
  }
});

test("failed writes and compilations preserve the previous executable files", async t => {
  const {mkdir} = await import("node:fs/promises");
  const directory = await mkdtemp(join(tmpdir(),"kit-staged-"));
  t.after(() => rm(directory,{recursive:true,force:true}));
  const first = await compileValidators({schemas:{v:{type:"number"}}});
  await first.writeTo(directory);
  await assert.rejects(compileValidators({schemas:{v:{pattern:"["}}}));
  const manifest = join(directory,"manifest.json");
  await rm(manifest);
  await mkdir(manifest);
  const second = await compileValidators({schemas:{v:{type:"string"}}});
  await assert.rejects(second.writeTo(directory));
  assert.equal(await readFile(join(directory,"schemas.json"),"utf8"), first.files["schemas.json"]);
  const {validate} = await import(pathToFileURL(join(directory,"validators.mjs")).href);
  assert(validate("v",42));
  assert(!validate("v","text"));
});

test("artifact verifier rejects extra unlisted files", async () => {
  const {verifyArtifacts} = await import("../../src/schema/index.js");
  const build = await compileValidators({schemas:{a:schemas.price}});
  assert.throws(() => verifyArtifacts({...build.files,"extra.mjs":"unexpected"},build.manifestDigest),
    {code:"INVALID_ARTIFACT"});
});

test("benchmark summaries report the median, nearest-rank P95 and maximum without sorting raw observations", async () => {
  const {summarize} = await import("./statistics.js");
  const readings = [70,...Array.from({length:19},(_,i) => i+1)];
  const {median,p95,max,samples} = summarize(readings);
  assert.deepEqual([median,p95,max],[10.5,19,70]);
  assert.equal(readings[0],70);
  assert.equal(samples[0],70);
});

test("pattern annotations include JSON keys named __proto__ and preserve sibling properties", async t => {
  const directory = await mkdtemp(join(tmpdir(),"kit-pattern-"));
  t.after(() => rm(directory,{recursive:true,force:true}));
  const built = await compileValidators({schemas:{
    restricted:{type:"object",properties:{name:{type:"string"}},patternProperties:{"^_":{type:"number"}},unevaluatedProperties:false},
    dynamic:{type:"object",anyOf:[{additionalProperties:true}],patternProperties:{"^_":{type:"number"}},unevaluatedProperties:false},
  }});
  await built.writeTo(directory);
  const {validate} = await import(pathToFileURL(join(directory,"validators.mjs")).href);
  for (const id of ["restricted","dynamic"]) {
    assert.equal(validate(id,{name:"A",["__proto__"]:1}),true,id);
    assert.equal(validate(id,{name:"A",["__proto__"]:"bad"}),false,id);
  }
  assert.equal(validate("restricted",{valueOf:"extra"}),false);
});
