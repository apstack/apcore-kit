import { canonicalJsonValue } from "../internal/canonical-json.js";

const MAX_CACHED_SCHEMAS = 128;
const MAX_SCHEMA_BYTES = 64 * 1024;
type Schema = Record<string, unknown>;

/** Registry descriptors are detached on every call. Each compiler owns an
 * independent LRU keyed by the complete document, including local resources.
 * Only the private schema snapshot reaches the compiler. */
export function cachedSchemaCompiler<T extends object>(compile: (schema: Schema) => T): (schema: Schema) => T {
  const cache = new Map<string, T>();
  return (schema) => {
    // Optional TypeScript properties disappear in the advertised wire document.
    // Arrays, non-finite numbers and non-JSON values must still fail closed.
    const snapshot = canonicalJsonValue(schema, true) as Schema;
    const key = JSON.stringify(snapshot);
    const cached = cache.get(key);
    if (cached) {
      cache.delete(key);
      cache.set(key, cached);
      return cached;
    }

    const prepared = compile(snapshot);
    if (Buffer.byteLength(key) <= MAX_SCHEMA_BYTES) {
      if (cache.size >= MAX_CACHED_SCHEMAS) {
        const oldest = cache.keys().next();
        if (!oldest.done) cache.delete(oldest.value);
      }
      cache.set(key, prepared);
    }
    return prepared;
  };
}
