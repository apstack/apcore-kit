/** JSON names such as constructor, valueOf and toString are user data. */
export default function jsonEqual(a: unknown, b: unknown): boolean {
  if (a === b) return true;
  if (typeof a !== "object" || a === null || typeof b !== "object" || b === null) return false;
  if (Array.isArray(a)) {
    return Array.isArray(b) && a.length === b.length && a.every((item, i) => jsonEqual(item, b[i]));
  }
  if (Array.isArray(b)) return false;
  const left = Object.entries(a);
  return left.length === Object.keys(b).length
    && left.every(([key, item]) => Object.hasOwn(b, key) && jsonEqual(item, (b as Record<string, unknown>)[key]));
}

/** Keep primitive arrays linear without indexing string values into a plain object. */
export function jsonUnique(values: unknown[]): boolean {
  const scalars = new Set<unknown>();
  const objects: object[] = [];
  for (const value of values) {
    if (value !== null && typeof value === "object") {
      if (objects.some(item => jsonEqual(item, value))) return false;
      objects.push(value);
    } else {
      if (scalars.has(value)) return false;
      scalars.add(value);
    }
  }
  return true;
}
