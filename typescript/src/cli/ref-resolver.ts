/**
 * JSON Schema $ref resolver.
 *
 * Protocol spec: Schema resolution & $ref handling
 */

import { CircularRefError, MaxDepthExceededError, UnresolvableRefError } from "./errors.js";

type StructuredOptionType = "object" | "array" | "null";

export function isNullableBoolean(type: unknown): boolean {
  return Array.isArray(type) && type.includes("boolean") && type.includes("null") &&
    type.every(kind => kind === "boolean" || kind === "null");
}

export function structuredOptionTypes(schemaType: unknown): StructuredOptionType[] | undefined {
  const types: unknown[] = Array.isArray(schemaType) ? schemaType : [schemaType];
  if (!types.every((type): type is StructuredOptionType =>
    type === "object" || type === "array" || type === "null") || !types.some(type => type !== "null")) {
    return undefined;
  }
  return types;
}

// ---------------------------------------------------------------------------
// resolveRefs
// ---------------------------------------------------------------------------

/**
 * Resolve all $ref references in a JSON Schema.
 * Returns a fully inlined schema with $defs/definitions removed.
 */
export function resolveRefs(
  schema: Record<string, unknown>,
  maxDepth = 32,
  moduleId = "",
): Record<string, unknown> {
  const cloned = structuredClone(schema);
  const defs = (schema.$defs ?? schema.definitions ?? {}) as Record<
    string,
    unknown
  >;
  const result = resolveNode(
    cloned,
    defs,
    new Set<string>(),
    0,
    maxDepth,
    moduleId,
    schema,
  ) as Record<string, unknown>;

  // Remove definition keys
  delete result.$defs;
  delete result.definitions;
  preserveSensitivity(schema, result, (schema.$defs ?? schema.definitions ?? {}) as Record<string, unknown>, schema);
  return result;
}

function lookupRefTarget(
  root: Record<string, unknown>,
  defs: Record<string, unknown>,
  refPath: string,
): unknown {
  if (refPath === "#") return root;
  if (refPath.startsWith("#/")) {
    let current: unknown = root;
    for (const rawSegment of refPath.slice(2).split("/")) {
      const segment = rawSegment.replace(/~1/g, "/").replace(/~0/g, "~");
      if (current && typeof current === "object" && !Array.isArray(current) && Object.hasOwn(current, segment)) {
        current = (current as Record<string, unknown>)[segment];
      } else if (Array.isArray(current) && /^(?:0|[1-9][0-9]*)$/.test(segment) && Number(segment) < current.length) {
        current = current[Number(segment)];
      } else {
        return undefined;
      }
    }
    return current;
  }
  const key = refPath.replace(/~1/g, "/").replace(/~0/g, "~");
  return Object.hasOwn(defs, key) ? defs[key] : undefined;
}

// Flag shape follows the CLI projection. A sensitivity marker on any
// constraint for that flag survives even when another branch wins its type.
// Walk only the root and its flag schemas, never unrelated definitions.
function preserveSensitivity(
  source: unknown, target: Record<string, unknown>, defs: Record<string, unknown>,
  rootDoc: Record<string, unknown>,
  seen = new Set<object>(), root = true,
): void {
  if (!source || typeof source !== "object" || seen.has(source)) return;
  seen.add(source);
  const node = source as Record<string, unknown>;
  if (node["x-sensitive"] === true) target["x-sensitive"] = true;
  if (typeof node.$ref === "string") {
    const resolvedTarget = lookupRefTarget(rootDoc, defs, node.$ref);
    if (resolvedTarget !== undefined) preserveSensitivity(resolvedTarget, target, defs, rootDoc, seen, root);
  }
  for (const keyword of ["allOf", "anyOf", "oneOf"]) {
    const branches = node[keyword];
    if (Array.isArray(branches)) {
      for (const branch of branches) preserveSensitivity(branch, target, defs, rootDoc, seen, root);
    }
  }
  if (!root || !target.properties) return;
  const properties = target.properties as Record<string, Record<string, unknown>>;
  for (const [name, prop] of Object.entries(node.properties ?? {})) {
    if (Object.hasOwn(properties, name) && properties[name] && typeof properties[name] === "object") {
      preserveSensitivity(prop, properties[name], defs, rootDoc, new Set(), false);
    }
  }
}

function resolveNode(
  node: unknown,
  defs: Record<string, unknown>,
  visited: Set<string>,
  depth: number,
  maxDepth: number,
  moduleId: string,
  rootDoc: Record<string, unknown>,
): unknown {
  if (typeof node !== "object" || node === null || Array.isArray(node)) {
    return node;
  }

  const obj = node as Record<string, unknown>;

  // Handle $ref
  if ("$ref" in obj) {
    const refPath = obj.$ref as string;

    if (depth >= maxDepth) {
      throw new MaxDepthExceededError(
        `$ref resolution depth exceeded maximum of ${maxDepth} for module '${moduleId}'.`,
      );
    }

    if (visited.has(refPath)) {
      throw new CircularRefError(
        `Circular $ref detected in schema for module '${moduleId}' at path '${refPath}'.`,
      );
    }

    const target = lookupRefTarget(rootDoc, defs, refPath);
    if (target === undefined) {
      throw new UnresolvableRefError(
        `Unresolvable $ref '${refPath}' in schema for module '${moduleId}'.`,
      );
    }

    const newVisited = new Set(visited);
    newVisited.add(refPath);
    const resolved = resolveNode(structuredClone(target), defs, newVisited, depth + 1, maxDepth, moduleId, rootDoc);
    if (!resolved || typeof resolved !== "object") return resolved;
    // Do not mutate the shared target or let a reference clear its sensitivity.
    const property = { ...(resolved as Record<string, unknown>) };
    for (const key of ["default", "x-cli-positional"]) {
      if (Object.hasOwn(obj, key)) property[key] = obj[key];
    }
    if (obj["x-sensitive"] === true) property["x-sensitive"] = true;
    return property;
  }

  // Project the first composition as before. Sensitivity is cumulative
  // across all keywords, including sibling constraints on a reference.
  for (const keyword of ["allOf", "anyOf", "oneOf"]) {
    const entries = obj[keyword];
    if (!Array.isArray(entries)) continue;
    const branches = entries
      .filter(entry => entry && typeof entry === "object")
      .map(entry => resolveNode(entry, defs, visited, depth + 1, maxDepth, moduleId, rootDoc) as Record<string, unknown>);
    const merged = { ...obj };
    delete merged[keyword];
    const properties: Record<string, unknown> = Object.create(null);
    for (const [name, prop] of Object.entries(obj.properties ?? {})) {
      properties[name] = resolveNode(prop, defs, visited, depth, maxDepth, moduleId, rootDoc);
    }
    // A union's last enum is not its complete set of flag choices. Keep
    // alternatives for local parsing. Core still validates the original.
    const alternatives = new Map<string, Set<unknown>>();
    for (const branch of branches) {
      for (const [name, field] of Object.entries(branch.properties ?? {})) {
        properties[name] = field;
        if (keyword === "allOf" || !field || typeof field !== "object" ||
            !("enum" in field) || !Array.isArray(field.enum)) continue;
        const choices = alternatives.get(name) ?? new Set<unknown>();
        for (const choice of field.enum) choices.add(choice);
        alternatives.set(name, choices);
        properties[name] = { ...field, enum: [...choices] };
      }
    }
    merged.properties = properties;
    const required = new Set(Array.isArray(obj.required) ? obj.required : []);
    const sets = branches.flatMap(branch => Array.isArray(branch.required) ? [new Set(branch.required)] : []);
    if (keyword === "allOf") {
      for (const set of sets) for (const name of set) required.add(name);
    } else {
      for (const name of sets[0] ?? []) if (sets.every(set => set.has(name))) required.add(name);
      const types = branches.flatMap(({ type }) => Array.isArray(type) && type.length ? type : [type]);
      if (merged.type === undefined && (structuredOptionTypes(types) || isNullableBoolean(types))) {
        merged.type = [...new Set(types)];
      }
    }
    merged.required = [...required];
    return merged;
  }

  // Recursively process all keyword sub-schemas.
  // Walk every key whose value is an object (or array of objects) that may contain
  // $ref — this includes `properties`, `items`, `additionalProperties`,
  // `patternProperties`, `prefixItems`, `not`, `if`/`then`/`else`, etc.
  // max_depth counts $ref hops only — plain recursion does NOT increment `depth`.
  // Aligned with Rust ref_resolver.rs which iterates all keys (more correct for
  // arbitrary JSON Schema than properties-only walking).
  for (const [k, v] of Object.entries(obj)) {
    if (k === "allOf" || k === "anyOf" || k === "oneOf" || k === "$ref") {
      continue; // already handled above
    }
    if (typeof v === "object" && v !== null && !Array.isArray(v)) {
      obj[k] = resolveNode(v, defs, visited, depth, maxDepth, moduleId, rootDoc);
    }
  }

  return obj;
}
