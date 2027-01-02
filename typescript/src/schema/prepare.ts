import { containsExactKeyword } from "../internal/exact-schema.js";
import { UnsupportedSchemaError } from "./diagnostics.js";
import { InMemoryRefResolver } from "apcore-js";

export type Schema = Record<string, unknown>;
const DRAFT = "https://json-schema.org/draft/2020-12/schema";
const maps = ["properties", "patternProperties", "dependentSchemas", "$defs", "definitions"];
const arrays = ["prefixItems", "oneOf", "anyOf", "allOf"];
const singles = ["items", "contains", "additionalProperties", "propertyNames", "not", "if", "then", "else",
  "unevaluatedItems", "unevaluatedProperties"];
const assertions = new Set([
  ...maps, ...arrays, ...singles, "$id", "$schema", "$anchor", "$dynamicAnchor", "$ref", "$dynamicRef",
  "type", "enum", "const", "multipleOf", "minimum", "maximum", "exclusiveMinimum", "exclusiveMaximum",
  "minLength", "maxLength", "pattern", "minItems", "maxItems", "uniqueItems", "minContains", "maxContains",
  "minProperties", "maxProperties", "required", "dependentRequired", "format", "contentEncoding",
  "contentMediaType", "contentSchema", "title", "description", "default", "examples", "readOnly", "writeOnly",
  "deprecated", "$comment", "x-sensitive",
]);

type Node = { schema: Schema; path: string; base: string; check: Schema };
const pointer = (key: string) => key.replaceAll("~", "~0").replaceAll("/", "~1");

/** Only visit schema positions. Defaults, enum members and examples are opaque JSON. */
export function prepare(source: Schema, bounds?: number[], link?: (uri:string) => Schema | undefined): Schema {
  const root = structuredClone(source);
  const nodes: Node[] = [];
  const branches = new Set<string>();
  const linkedPaths: string[] = [];
  const positions = new Set<string>();
  const targets = new Map<string, string>();
  const dynamic = new Map<string, Node[]>();

  function index(uri: string, path: string) {
    if (targets.has(uri)) throw new Error("Duplicate schema resource or anchor");
    targets.set(uri, path);
  }

  // Project only references into a single document for Core's hop and cycle checks.
  // Ajv still receives the original resource boundaries and reference siblings.
  function visit(value: unknown, path: string, parent: string, sameInstance = false): Schema | boolean {
    positions.add(path);
    if (typeof value === "boolean") return value;
    if (!value || typeof value !== "object" || Array.isArray(value)) throw new Error(`Invalid schema at #${path}`);
    const schema = value as Schema;
    // contentSchema is an annotation in this compiler profile. Its schema
    // positions must still agree with the artifact verifier.
    if (containsExactKeyword(schema.contentSchema)) {
      throw new UnsupportedSchemaError(path + "/contentSchema", "x-apcore-exact", "Unsupported keyword x-apcore-exact");
    }
    // Ajv can recurse without consuming input when a composition branch
    // jumps back to its enclosing schema. Keep that shape out of this profile.
    if (sameInstance && ("$ref" in schema || "$dynamicRef" in schema)) branches.add(path);
    for (const key of Object.keys(schema)) {
      if (key === "comment" && typeof schema[key] === "string") continue; // Legacy Kit annotation.
      // Core ignores unknown x- annotations, but these extensions impose
      // assertions that cannot be faithfully represented as ordinary JSON Schema.
      if (key.startsWith("x-") && !["x-artifact-ref", "x-media-types", "x-max-bytes", "x-apcore-exact"].includes(key)) continue;
      if (!assertions.has(key)) throw new UnsupportedSchemaError(path, key, `Unsupported keyword ${key}`);
    }
    if (schema.$schema !== undefined && schema.$schema !== DRAFT && schema.$schema !== DRAFT + "#") {
      throw new UnsupportedSchemaError(path, "$schema", "Only Draft 2020-12 is supported");
    }
    if (typeof schema.pattern === "string") {
      try { new RegExp(schema.pattern, "u"); }
      catch { throw new UnsupportedSchemaError(path, "pattern", "Invalid regular expression"); }
    }
    for (const pattern of Object.keys(schema.patternProperties ?? {})) {
      try { new RegExp(pattern, "u"); }
      catch {
        throw new UnsupportedSchemaError(path + "/patternProperties/" + pointer(pattern), "patternProperties", "Invalid regular expression");
      }
    }
    const base = typeof schema.$id === "string" ? new URL(schema.$id, parent).href.replace(/#$/, "") : parent;
    if (path === "" || schema.$id !== undefined) index(base, path);
    const node: Node = { schema, path, base, check: {} };
    nodes.push(node);
    for (const name of ["$anchor", "$dynamicAnchor"]) {
      const anchor = schema[name];
      if (typeof anchor !== "string") continue;
      index(base + "#" + anchor, path);
      if (name === "$dynamicAnchor") dynamic.set(anchor, [...(dynamic.get(anchor) ?? []), node]);
    }
    for (const key of maps) {
      if (schema[key] === undefined) continue;
      if (Object.hasOwn(schema[key] as Schema, "__proto__")) throw new Error("Unsupported __proto__ schema name");
      node.check[key] = Object.fromEntries(Object.entries(schema[key] as Schema).map(([k, v]) =>
        [k, visit(v, path + "/" + key + "/" + pointer(k), base, key === "dependentSchemas")]));
    }
    for (const key of arrays) {
      if (Array.isArray(schema[key])) node.check[key] = schema[key].map((v, i) => visit(v, path + "/" + key + "/" + i, base, key !== "prefixItems"));
    }
    for (const key of singles) {
      if (schema[key] !== undefined) node.check[key] = visit(schema[key], path + "/" + key, base, ["if", "then", "else", "not"].includes(key));
    }
    return node.check;
  }

  const check = visit(root, "", "https://aot.invalid/document") as Schema;
  // Embed explicitly supplied resources at schema positions. Ajv sees
  // their original IDs. Core sees a single projected reference graph.
  function embed(document: Schema) {
    const defs = (root.$defs ??= {}) as Schema;
    const projected = (check.$defs ??= {}) as Schema;
    const key = "__kit_link_" + linkedPaths.length;
    if (Object.hasOwn(defs,key)) throw new Error("Reserved resource name collision");
    const path = "/$defs/" + key;
    linkedPaths.push(path);
    defs[key] = document;
    projected[key] = visit(document,path,"https://aot.invalid/document");
  }
  const branchTargets: [string,string][] = [];
  const references: string[] = [];
  for (const { schema, path, base, check: projected } of nodes) {
    const dyn = schema.$dynamicRef;
    if (typeof dyn === "string") {
      if (schema.$ref !== undefined || !dyn.startsWith("#")) throw new Error("Unsupported dynamic reference scope");
      const anchors = dynamic.get(dyn.slice(1)) ?? [];
      const target = anchors.find(a => a.base === base);
      if (!target) throw new UnsupportedSchemaError(path, "$dynamicRef", "Missing dynamic anchor");
      if (anchors.length === 1) {
        // With no alternative binding, ordinary reference evaluation preserves
        // annotations and avoids Ajv's fallback to the calling function.
        schema.$ref = dyn;
        delete schema.$dynamicRef;
      } else if (root.$dynamicAnchor !== dyn.slice(1) || target.schema.$id === undefined) {
        throw new Error("Unsupported dynamic anchor rebinding");
      }
    }
    const ref = schema.$ref ?? dyn;
    if (typeof ref === "string") {
      const url = new URL(ref, base);
      const fragment = decodeURIComponent(url.hash.slice(1));
      url.hash = "";
      if (!targets.has(url.href) && link) {
        const document = link(url.href);
        if (document) embed(document);
      }
      const resource = targets.get(url.href);
      if (resource === undefined) throw new UnsupportedSchemaError(path, "$ref", "Unresolved resource");
      const target = !fragment || fragment.startsWith("/") ? resource + fragment : targets.get(url.href + "#" + fragment);
      if (target === undefined) throw new UnsupportedSchemaError(path, "$ref", "Unknown anchor");
      if (resource === "" && linkedPaths.some(p => target === p || target.startsWith(p + "/"))) {
        throw new UnsupportedSchemaError(path,"$ref","Cannot address a generated resource by pointer");
      }
      if (!positions.has(target)) {
        throw new UnsupportedSchemaError(path, "$ref", "Pointer does not address a schema in this document");
      }
      if (branches.has(path)) {
        if (dyn !== undefined) throw new UnsupportedSchemaError(path,"$dynamicRef","Dynamic reference on a composition branch");
        branchTargets.push([path,target]);
      }
      references.push(path);
      projected.$ref = "#/root" + encodeURIComponent(target);
    }
  }
  new InMemoryRefResolver().resolve({ root: check });
  // A same-instance branch may jump to a terminal schema only. In
  // particular it cannot re-enter itself or its enclosing composition.
  for (const [path,target] of branchTargets) {
    if (references.some(p => p === target || p.startsWith(target + "/"))) {
      throw new UnsupportedSchemaError(path,"$ref","Nonterminal reference on a composition branch");
    }
  }

  for (const { schema, path } of nodes.reverse()) {
    // Only real schema positions are parameterized. The values of const,
    // enum and other literal data must never become argument slots.
    if (bounds) {
      for (const key of ["minimum", "maximum", "exclusiveMinimum", "exclusiveMaximum"]) {
        const limit = schema[key];
        if (typeof limit === "number") schema[key] = bounds.push(limit) - 1;
      }
    }
    if (schema.unevaluatedItems === undefined || schema.unevaluatedItems === true || schema.items !== undefined) continue;
    if (["$ref", "$dynamicRef", "allOf", "oneOf", "anyOf", "if", "then", "else"].some(k => k in schema)) {
      throw new UnsupportedSchemaError(path, "unevaluatedItems", "Unsupported composed unevaluatedItems");
    }
    if (schema.contains === undefined) continue;
    // Prefix entries are already evaluated. For each remaining index either
    // contains matches or the unevaluated assertion must hold. Keep contains
    // itself to count matches across the entire array, including the prefix.
    const tail = schema.unevaluatedItems;
    schema.items = tail === false ? schema.contains : { anyOf: [schema.contains, tail] };
    // Keep the original location addressable by JSON Pointer. With items
    // present, no indices remain for unevaluatedItems to check here.
  }
  return root;
}
