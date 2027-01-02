const EXACT_SINGLE_SCHEMA_KEYS = [
  "items",
  "additionalItems",
  "contains",
  "additionalProperties",
  "unevaluatedProperties",
  "unevaluatedItems",
  "propertyNames",
  "not",
  "if",
  "then",
  "else",
  "contentSchema",
] as const;
const EXACT_MAP_SCHEMA_KEYS = [
  "properties",
  "patternProperties",
  "$defs",
  "definitions",
  "dependentSchemas",
  "dependencies",
] as const;
const EXACT_ARRAY_SCHEMA_KEYS = ["allOf", "anyOf", "oneOf", "prefixItems", "items"] as const;

export function containsExactKeyword(schema: unknown): boolean {
  if (!schema || typeof schema !== "object" || Array.isArray(schema)) return false;
  const pending: Record<string, unknown>[] = [schema as Record<string, unknown>];
  const seen = new Set<Record<string, unknown>>();
  while (pending.length > 0) {
    const node = pending.pop()!;
    if (seen.has(node)) continue;
    seen.add(node);
    if (Object.hasOwn(node, "x-apcore-exact")) return true;
    for (const key of EXACT_SINGLE_SCHEMA_KEYS) {
      const child = node[key];
      if (child && typeof child === "object" && !Array.isArray(child)) {
        pending.push(child as Record<string, unknown>);
      }
    }
    for (const key of EXACT_MAP_SCHEMA_KEYS) {
      const children = node[key];
      if (children && typeof children === "object" && !Array.isArray(children)) {
        for (const child of Object.values(children as Record<string, unknown>)) {
          if (child && typeof child === "object" && !Array.isArray(child)) {
            pending.push(child as Record<string, unknown>);
          }
        }
      }
    }
    for (const key of EXACT_ARRAY_SCHEMA_KEYS) {
      const children = node[key];
      if (Array.isArray(children)) {
        for (const child of children) {
          if (child && typeof child === "object" && !Array.isArray(child)) {
            pending.push(child as Record<string, unknown>);
          }
        }
      }
    }
  }
  return false;
}
