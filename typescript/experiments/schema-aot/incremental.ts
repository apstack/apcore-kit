import assert from "node:assert/strict";
import { business } from "./business.js";
import { compileValidators, createValidatorCompiler, verifyArtifacts, type CompileOptions } from "../../src/schema/index.js";

import { summarize, trials } from "./statistics.js";

async function measure(name:string, schemas:CompileOptions["schemas"], edit:CompileOptions["schemas"]) {
  const base = {schemas,split:"group" as const,groupSize:32,minify:true,linkResources:name === "business"};
  const changed = {...base,schemas:{...schemas,...edit}};
  const reference = await compileValidators(changed);
  verifyArtifacts(reference.files);
  const cold:number[] = [], warm:number[] = [], edits:number[] = [];
  let stats, changedFiles = 0;
  for (let i=0; i<trials; i++) {
    const session = createValidatorCompiler();
    const start = performance.now();
    const first = await session.compileValidators(base);
    const full = performance.now();
    const same = await session.compileValidators(base);
    const repeat = performance.now();
    const next = await session.compileValidators(changed);
    const done = performance.now();
    cold.push(full-start);
    warm.push(repeat-full);
    edits.push(done-repeat);
    assert(same.stats.reusedBundle);
    assert.equal(next.stats.reusedDocuments,Object.keys(schemas).length - 1);
    assert.equal(next.files["manifest.json"],reference.files["manifest.json"]);
    verifyArtifacts(next.files);
    stats = next.stats;
    changedFiles = Object.keys(next.files).filter(k => k.endsWith(".mjs") && next.files[k] !== first.files[k]).length;
  }
  const measurements = {fullMs:summarize(cold), unchangedMs:summarize(warm), oneEditMs:summarize(edits)};
  return {name,count:Object.keys(schemas).length,fullMs:measurements.fullMs.median,unchangedMs:measurements.unchangedMs.median,
    oneEditMs:measurements.oneEditMs.median,changedModules:changedFiles,stats,measurements};
}

const {workloads} = await business();
const docs = Object.fromEntries(workloads.map(w => [w.id,w.schema]));
const rows = [await measure("business",docs,{"kit.module-meta":{...docs["kit.module-meta"],title:"Updated metadata"}})];
for (const varied of [false,true]) {
  const field = (i:number, max:number) => ({type:"object",properties:{
    [varied ? "key" + i : "value"]:{type:"integer",minimum:0,maximum:max},
  }});
  const count = varied ? 500 : 2000;
  const schemas = Object.fromEntries(Array.from({length:count},(_,i) => ["action."+i,field(i,i+1)]));
  rows.push(await measure(varied ? "varied" : "similar",schemas,{"action.0":field(0,10000)}));
}
console.log(JSON.stringify({node:process.version,platform:process.platform,arch:process.arch,trials,rows},null,2));
