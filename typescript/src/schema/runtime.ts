/** Browser-only helpers bundled into generated ESM. Keep them free of Node imports. */
interface Location {
  keyword: string;
  instancePath: string;
  schemaPath: string;
}
interface Params {
  limit?: number;
  multipleOf?: number;
  missingProperty?: string;
}
interface Issue extends Location {
  code: "SCHEMA_VALIDATION_ERROR";
  params: Params;
  missingProperty?: string;
}

type Check = ((this: number[], value: unknown) => boolean) & { errors?: (Location & {params: Params})[] | null };
type Run = (slot: number, value: unknown, detail: boolean) => boolean | {valid: boolean; errors: Issue[]};

export function runner(table: [Check, number[]][]): Run {
  return (slot, value, detail) => {
    const [check, bounds] = table[slot];
    try {
      const valid = check.call(bounds, value) === true;
      if (!detail) return valid;
      // Expose locations and selected schema-declared parameters. Never
      // copy raw values or arbitrary keyword parameters into diagnostics.
      const errors = (check.errors ?? []).map(({ keyword, instancePath, schemaPath, params }) => {
        const issue: Issue = { code: "SCHEMA_VALIDATION_ERROR", keyword, instancePath, schemaPath, params: {} };
        if (keyword === "required") issue.missingProperty = issue.params.missingProperty = params.missingProperty;
        if (typeof params.limit === "number") issue.params.limit = params.limit;
        if (typeof params.multipleOf === "number") issue.params.multipleOf = params.multipleOf;
        return issue;
      });
      return { valid, errors };
    } finally {
      check.errors = null;
    }
  };
}

function unknown(): never {
  throw Object.assign(new RangeError("Unknown schema ID"), { code: "UNKNOWN_SCHEMA" });
}

export function single(ids: string[], run: Run) {
  const index = new Map(ids.map((id, slot) => [id, slot]));
  return {
    validate: (id: string, value: unknown) => run(index.get(id) ?? unknown(), value, false),
    validateDetailed: (id: string, value: unknown) => run(index.get(id) ?? unknown(), value, true),
  };
}

type Chunk = {run: Run};
type Loader = () => Promise<Chunk>;

export function lazy(groups: [string[], Loader][]) {
  const index = new Map<string, [Loader, number]>();
  for (const [ids, load] of groups) ids.forEach((id, i) => index.set(id, [load, i]));
  const pending = new Map<Loader, Promise<Chunk>>();

  function fetchChunk(load: Loader) {
    let promise = pending.get(load);
    if (!promise) {
      promise = load().catch(cause => {
        pending.delete(load);
        throw Object.assign(new Error("Validator chunk failed to load", { cause }), { code: "CHUNK_LOAD_FAILED" });
      });
      pending.set(load, promise);
    }
    return promise;
  }

  async function check(id: string, value: unknown, detail: boolean) {
    const [load, slot] = index.get(id) ?? unknown();
    return (await fetchChunk(load)).run(slot, value, detail);
  }

  return {
    async preload(ids: string[]) {
      const loads = new Set(ids.map(id => (index.get(id) ?? unknown())[0]));
      await Promise.all(Array.from(loads, fetchChunk));
    },
    validate: (id: string, value: unknown) => check(id, value, false),
    validateDetailed: (id: string, value: unknown) => check(id, value, true),
  };
}
