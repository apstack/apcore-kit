/** Normalize JSON objects while preserving the order of arrays. */
export function canonicalJsonValue(value: unknown, omitUndefinedFields = false): unknown {
  if (value === null || typeof value === "string" || typeof value === "boolean" ||
      (typeof value === "number" && Number.isFinite(value))) return value;
  if (Array.isArray(value)) return Array.from(value, item => canonicalJsonValue(item, omitUndefinedFields));
  if (typeof value === "object" &&
      (Object.getPrototypeOf(value) === Object.prototype || Object.getPrototypeOf(value) === null)) {
    const record = value as Record<string, unknown>;
    return Object.fromEntries(Object.keys(record)
      .filter(key => !omitUndefinedFields || record[key] !== undefined)
      .sort().map(key => [key, canonicalJsonValue(record[key], omitUndefinedFields)]));
  }
  throw new Error("Expected a JSON value");
}
