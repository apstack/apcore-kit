import assert from "node:assert/strict";
import { readFile, readdir } from "node:fs/promises";
import Ajv2020 from "ajv/dist/2020.js";
import { InMemoryRefResolver, Registry } from "apcore-js";
import {
  HealthModule, HealthSummaryModule, ManifestFullModule, ManifestModule, ManifestSearchModule,
  UsageCollector, UsageModule, UsageSummaryModule,
} from "../../src/ops/index.js";
import type { Schema } from "../../src/schema/prepare.js";

export interface Workload {
  id: string;
  schema: Schema;
  coreSchema?: Schema;
  valid: unknown[];
  invalid: unknown[];
}

export async function business() {
  const dir = new URL("../../../schemas/", import.meta.url);
  const docs: Record<string, Schema> = {};
  for (const file of (await readdir(dir)).sort()) {
    if (file.endsWith(".schema.json")) docs[file] = JSON.parse(await readFile(new URL(file, dir), "utf8"));
  }
  // The two referenced leaves have no references of their own. Omit their
  // resource IDs when inlining to avoid duplicate IDs in expanded definitions.
  const leaves: Record<string, Schema> = {};
  for (const name of ["sys-modules.schema.json", "sys-manifest-module.schema.json"]) {
    assert(!JSON.stringify(docs[name]).includes('"$ref"'));
    leaves[name] = {...docs[name]};
    delete leaves[name].$id;
  }
  const resolver = new InMemoryRefResolver(leaves);
  const registry = new Registry();
  const module_id = "notes.read";
  await registry.register(module_id, {
    description: "Read one note", inputSchema: {type:"object"}, outputSchema: {type:"object"},
    execute: () => ({}),
  });
  const usage = new UsageCollector();
  usage.record(module_id, "notes.client", 12, true);
  usage.record(module_id, "notes.client", 34, false);
  const health = new HealthModule(registry);
  const summary = new HealthSummaryModule(health,registry);
  const entry = {module_id, target:"notes:read"};
  const rule = {callers:["@external"],targets:[module_id],effect:"deny"};
  const samples: Record<string, [unknown, unknown]> = {
    "acl-config": [{rules:[rule]}, {rules:[{...rule, effect:"unknown"}]}],
    "apcore-config": [{version:"1.0.0",project:{name:"notes"},sys_modules:{enabled:true}},
      {version:"1.0.0",project:{name:"notes"},sys_modules:{usage:{retention_hours:0}}}],
    binding: [{bindings:[entry]}, {bindings:[{...entry,auto_schema:true,input_schema:{},output_schema:{}}]}],
    defaults: [{extensions:{root:"./extensions"}}, {extensions:{root:42}}],
    "module-meta": [{description:"Read one note"}, {description:"x"}],
    "sys-modules": [{usage:{retention_hours:48}}, {usage:{retention_hours:0}}],
    "sys-control-reload-module": [{success:true,module_id}, {success:true,module_id,reloaded_modules:[]}],
    "sys-control-toggle-feature": [{success:true,module_id,enabled:false},{success:true,module_id,enabled:1}],
    "sys-control-update-config": [{success:true,key:"limit",old_value:null,new_value:3}, {success:true,key:"limit"}],
    "sys-health-module": [{module_id,status:"unknown",total_calls:0,error_count:0,error_rate:0}, {status:"bad"}],
    "sys-health-summary": [{project:{name:"notes"},summary:{total_modules:0},modules:[]}, {modules:[]}],
    "sys-manifest-full": [new ManifestFullModule(registry).execute(), {project_name:"notes",module_count:1,modules:[{}]}],
    "sys-manifest-module": [new ManifestModule(registry).execute({module_id}), {module_id}],
    "sys-manifest-search": [new ManifestSearchModule(registry).execute({}), {items:[{}],next_cursor:null}],
    "sys-usage-module": [new UsageModule(registry,usage).execute({module_id},null), {module_id,period:"0h"}],
    "sys-usage-summary": [new UsageSummaryModule(usage).execute({},null), {total_calls:"2"}],
  };
  assert.deepEqual(Object.keys(docs), Object.keys(samples).map(id => id + ".schema.json").sort());
  const workloads: Workload[] = Object.entries(samples).map(([id,[good,bad]]) => {
    const raw = docs[id + ".schema.json"];
    const schema = ["apcore-config","sys-manifest-full"].includes(id) ? resolver.resolve(raw) : raw;
    assert(typeof schema === "object");
    return {id:"kit." + id, schema:raw, coreSchema:schema, valid:[JSON.parse(JSON.stringify(good))], invalid:[bad,null]};
  });
  // Keep live output and the canonical examples separate. A difference
  // between the producer and the checked-in schema is a release finding.
  const original = new Ajv2020({strict:false,validateFormats:false,ownProperties:true});
  for (const [name,doc] of Object.entries(docs)) original.addSchema(doc,name);
  const drift: string[] = [];
  for (const module of [health, summary]) {
    const id = module.moduleId.replace("system.", "sys-").replace(".", "-");
    const actual = module.execute({module_id});
    workloads.push({id:"live." + id, schema:module.outputSchema, valid:[actual], invalid:[{}]});
    const canonical = workloads.find(w => w.id === "kit." + id)!;
    const conforms = original.validate(id + ".schema.json",actual);
    if (!conforms) drift.push(id);
    (conforms ? canonical.valid : canonical.invalid).push(actual);
  }
  // Cross-check the original unexpanded resources separately from Core and AOT.
  for (const w of workloads) {
    if (!w.id.startsWith("kit.")) continue;
    const name = w.id.slice(4) + ".schema.json";
    for (const data of w.valid) assert.equal(original.validate(name,data),true,w.id);
    for (const data of w.invalid) assert.equal(original.validate(name,data),false,w.id);
  }
  console.error("Live output vs canonical schema mismatches:", drift);
  const path = process.env.AOT_BUSINESS_CATALOG;
  if (path) {
    const external: Workload[] = JSON.parse(await readFile(path,"utf8"));
    assert(Array.isArray(external) && external.length);
    for (const item of external) {
      assert(typeof item.id === "string" && item.id && Array.isArray(item.valid) && item.valid.length
        && Array.isArray(item.invalid) && item.invalid.length);
      workloads.push({id:"external." + item.id,schema:item.schema,valid:item.valid,invalid:item.invalid});
    }
  }
  assert.equal(new Set(workloads.map(w => w.id)).size,workloads.length,"Duplicate workload ID");
  return {workloads,docs,drift};
}
