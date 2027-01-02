/** Synchronous, offline JSON Schema policy shared by Node output boundaries.
 * The caller supplies Ajv so a Toolkit import never loads its optional peer.
 */
import { exactCompiler } from "./exact-numbers.js";
import { containsExactKeyword } from "./exact-schema.js";
import type { default as Ajv, Options, ValidateFunction } from "ajv";
import { preserveEvaluations } from "./ajv-evaluation.js";
import { exactMultiple } from "./decimal.js";
import jsonEqual, { jsonUnique } from "./json-equal.js";

const SCHEMA_MAP_KEYS = ["$defs", "definitions", "properties", "patternProperties", "dependentSchemas", "dependencies"];
const SCHEMA_ARRAY_KEYS = ["anyOf", "oneOf", "allOf", "prefixItems", "items"];
const SCHEMA_SINGLE_KEYS = ["items", "additionalItems", "additionalProperties", "contains", "not", "if", "then", "else", "propertyNames", "unevaluatedProperties", "unevaluatedItems"];

function isSchemaObject(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === "object" && !Array.isArray(value);
}

type OutputSchemaDialect = "draft7" | "draft2019" | "draft2020";

/** JSON.parse can turn a syntactically valid exponent into Infinity. */
export function hasFiniteJsonNumbers(value: unknown): boolean {
  const pending: unknown[] = [value];
  while (pending.length > 0) {
    const current = pending.pop();
    if (typeof current === "number" && !Number.isFinite(current)) return false;
    if (Array.isArray(current)) {
      for (const item of current) pending.push(item);
    } else if (current !== null && typeof current === "object") {
      for (const item of Object.values(current)) pending.push(item);
    }
  }
  return true;
}

export function outputSchemaDialect(declaration: unknown): OutputSchemaDialect {
  if (declaration === undefined) return "draft2020";
  const identifier = typeof declaration === "string" ? declaration.replace(/#$/, "") : declaration;
  if (identifier === "http://json-schema.org/draft-07/schema") return "draft7";
  if (identifier === "https://json-schema.org/draft/2019-09/schema") return "draft2019";
  if (identifier === "https://json-schema.org/draft/2020-12/schema") return "draft2020";
  throw new Error("Unsupported output schema dialect.");
}

/** Ajv skips __proto__ in these maps. Keep each original pointer usable and
 * apply the same constraint under an equivalent pattern or conditional. */
function preserveProtoConstraints(schema: Record<string, unknown>, path: string, draft7: boolean): void {
  for (const key of ["properties", "patternProperties"]) {
    const map = schema[key];
    if (!isSchemaObject(map) || !Object.hasOwn(map, "__proto__")) continue;
    if (schema.patternProperties === undefined) schema.patternProperties = {};
    const patterns = schema.patternProperties;
    if (!isSchemaObject(patterns)) throw new Error("Invalid patternProperties");
    let pattern = key === "properties" ? "^__proto__$" : "(?:__proto__)";
    while (Object.hasOwn(patterns, pattern)) pattern = `(?:${pattern})`;
    patterns[pattern] = { $ref: `#${path}/${key}/__proto__` };
  }
  const deps = schema.dependencies;
  if (draft7 && isSchemaObject(deps) && Object.hasOwn(deps, "__proto__")) {
    const allOf = schema.allOf;
    if (allOf !== undefined && (!Array.isArray(allOf) || !allOf.length)) throw new Error("Invalid allOf");
    const dep = deps["__proto__"];
    schema.allOf = [...(allOf ?? []), {
      if: { type: "object", required: ["__proto__"] },
      then: Array.isArray(dep) ? { required: dep } : { $ref: `#${path}/dependencies/__proto__` },
    }];
  }
}

/** Visit actual schema positions, never opaque defaults, constants or examples. */
function prepareSchemaPositions(root: Record<string, unknown>): string[] {
  const paths: string[] = [];
  const dialect = outputSchemaDialect(root.$schema);
  const document = { schema: root, path: "" };
  const pending = [{ ...document, resource: document }];
  const seen = new WeakSet();
  const token = (value: string): string => encodeURIComponent(value.replace(/~/g, "~0").replace(/\//g, "~1"));
  const draft7 = dialect === "draft7";
  const draft2019 = dialect === "draft2019";
  const referenceKeys = draft7 ? ["$ref"] : ["$ref", draft2019 ? "$recursiveRef" : "$dynamicRef"];
  const mapKeys = draft7 ? ["definitions", "properties", "patternProperties", "dependencies"] : SCHEMA_MAP_KEYS.filter(key => key !== "definitions" && key !== "dependencies");
  const arrayKeys = draft7 || draft2019 ? SCHEMA_ARRAY_KEYS.filter(key => key !== "prefixItems") : SCHEMA_ARRAY_KEYS.filter(key => key !== "items");
  const singleKeys = SCHEMA_SINGLE_KEYS.filter(key => (draft7 || draft2019 || key !== "additionalItems") && (!draft7 || !key.startsWith("unevaluated")));
  while (pending.length > 0) {
    const current = pending.pop();
    if (!current) continue;
    const { schema, path } = current;
    if (seen.has(schema)) continue;
    seen.add(schema);
    const resource = typeof schema.$id === "string" ? { schema, path } : current.resource;
    preserveProtoConstraints(schema, path.slice(resource.path.length), draft7);
    // Ajv interprets OpenAPI nullable even in JSON Schema mode. JSON Schema
    // requires null in the type union. Leave literal and annotation data alone.
    delete schema.nullable;
    if (schema.$schema !== undefined && outputSchemaDialect(schema.$schema) !== dialect) {
      throw new Error("Mixed output schema dialects are unsupported.");
    }
    if (referenceKeys.some(key => typeof schema[key] === "string")) paths.push(path);
    // An out-of-dialect definitions map is opaque until a local pointer
    // actually names a schema there. Ajv resolves the reference itself.
    for (const key of referenceKeys) {
      const ref = schema[key];
      if (typeof ref !== "string") continue;
      const [base, fragment] = ref.split("#");
      if (!fragment || (base && base !== resource.schema.$id)) continue;
      const pointer = decodeURIComponent(fragment);
      if (!pointer.startsWith(draft7 ? "/$defs/" : "/definitions/")) continue;
      let target: unknown = resource.schema;
      for (const part of pointer.slice(1).split("/")) {
        const name = part.replace(/~1/g, "/").replace(/~0/g, "~");
        if (isSchemaObject(target) && Object.hasOwn(target, name)) target = target[name];
        else if (Array.isArray(target) && /^\d+$/.test(name)) target = target[Number(name)];
        else throw new Error("Invalid JSON Schema pointer.");
      }
      if (isSchemaObject(target)) pending.push({ schema: target, path: resource.path + fragment, resource });
    }
    for (const key of singleKeys) {
      if (isSchemaObject(schema[key])) pending.push({ schema: schema[key], path: `${path}/${key}`, resource });
    }
    for (const key of mapKeys) {
      const map = schema[key];
      if (isSchemaObject(map)) {
        for (const [name, child] of Object.entries(map)) {
          if (isSchemaObject(child)) pending.push({ schema: child, path: `${path}/${token(key)}/${token(name)}`, resource });
        }
      }
    }
    for (const key of arrayKeys) {
      const array = schema[key];
      if (Array.isArray(array)) {
        for (const [index, child] of array.entries()) {
          if (isSchemaObject(child)) pending.push({ schema: child, path: `${path}/${key}/${index}`, resource });
        }
      }
    }
  }
  return paths;
}

/** The caller owns a detached schema snapshot, which this function may normalize. */
export function compileOutputSchema(
  schema: Record<string, unknown>, AjvClass: typeof Ajv,
): ValidateFunction {
  const referencePaths = prepareSchemaPositions(schema);
  const options: Options = {
    logger: false, strict: false, strictNumbers: true, ownProperties: true,
    validateFormats: false, coerceTypes: false, removeAdditional: false, useDefaults: false,
    ignoreKeywordsWithRef: outputSchemaDialect(schema.$schema) === "draft7",
  };
  const validator = new AjvClass(options);
  if (containsExactKeyword(schema)) {
    validator.addKeyword({
      keyword: "x-apcore-exact", schemaType: "object", errors: false, compile: exactCompiler(schema),
    });
  }
  preserveEvaluations(validator);
  validator.removeKeyword("multipleOf").addKeyword({
    keyword: "multipleOf", type: "number", schemaType: "number", errors: false,
    validate: (divisor: number, value: number) => exactMultiple(value, divisor),
  });
  validator.removeKeyword("const").addKeyword({
    keyword: "const", errors: false, validate: jsonEqual,
  });
  validator.removeKeyword("enum").addKeyword({
    keyword: "enum", schemaType: "array", errors: false,
    validate: (allowed: unknown[], value: unknown) => allowed.some(item => jsonEqual(item, value)),
  });
  validator.removeKeyword("uniqueItems").addKeyword({
    keyword: "uniqueItems", type: "array", schemaType: "boolean", errors: false,
    validate: (enabled: boolean, values: unknown[]) => !enabled || jsonUnique(values),
  });
  const rootId = typeof schema.$id === "string" ? schema.$id : "urn:apcore-mcp:output-schema";
  const indexedSchema = schema.$id === undefined ? { ...schema, $id: rootId } : schema;
  const validate = validator.compile(indexedSchema);
  // Force compilation of unused reference-bearing schemas as well as active branches.
  for (const path of referencePaths) {
    validator.compile({ $ref: `${rootId.split("#")[0]}#${path}` });
  }
  if ("$async" in validate && validate.$async) throw new Error("Output validation requires a synchronous schema.");
  return validate;
}
