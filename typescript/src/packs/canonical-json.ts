/** Canonical JSON encoding for pack manifests. */

export class PackError extends Error {
  readonly code: string;
  constructor(code: string, message: string) {
    super(message);
    this.name = "PackError";
    this.code = code;
  }
}

const MAX_DEPTH = 64;

function scan(raw: string): void {
  let depth = 0;
  let inString = false;
  let escaped = false;
  let keyStart = -1;
  const stack: Array<{ keys: Set<string>; isObject: boolean; expectKey: boolean }> = [];
  for (let i = 0; i < raw.length; i++) {
    const ch = raw[i];
    if (inString) {
      if (escaped) escaped = false;
      else if (ch === "\\") escaped = true;
      else if (ch === '"') {
        inString = false;
        const frame = stack[stack.length - 1];
        if (frame?.isObject && frame.expectKey) {
          const key = JSON.parse(raw.slice(keyStart, i + 1)) as string;
          if (frame.keys.has(key)) throw new PackError("PACK_INVALID_MANIFEST", `duplicate key ${key}`);
          frame.keys.add(key);
          frame.expectKey = false;
        }
      }
      continue;
    }
    if (ch === '"') {
      inString = true;
      keyStart = i;
      continue;
    }
    if (ch === "{" || ch === "[") {
      depth++;
      if (depth > MAX_DEPTH) throw new PackError("PACK_INVALID_MANIFEST", "maximum depth exceeded");
      stack.push({ keys: new Set(), isObject: ch === "{", expectKey: ch === "{" });
      continue;
    }
    if (ch === "}" || ch === "]") {
      depth--;
      stack.pop();
      continue;
    }
    if (ch === ",") {
      const frame = stack[stack.length - 1];
      if (frame?.isObject) frame.expectKey = true;
    }
  }
}

function check(value: unknown): void {
  if (typeof value === "string") {
    for (let i = 0; i < value.length; i++) {
      const code = value.charCodeAt(i);
      if (code >= 0xd800 && code <= 0xdbff) {
        const next = value.charCodeAt(i + 1);
        if (next >= 0xdc00 && next <= 0xdfff) {
          i++;
          continue;
        }
        throw new PackError("PACK_INVALID_MANIFEST", "lone surrogate in string");
      }
      if (code >= 0xdc00 && code <= 0xdfff) {
        throw new PackError("PACK_INVALID_MANIFEST", "lone surrogate in string");
      }
    }
  } else if (Array.isArray(value)) {
    for (const item of value) check(item);
  } else if (value && typeof value === "object") {
    for (const [key, item] of Object.entries(value)) {
      check(key);
      check(item);
    }
  } else if (typeof value === "number" && !Number.isFinite(value)) {
    throw new PackError("PACK_INVALID_MANIFEST", "non-finite number");
  }
}

function dump(value: unknown): string {
  if (value === null) return "null";
  if (typeof value === "boolean") return value ? "true" : "false";
  if (typeof value === "string") return JSON.stringify(value);
  if (typeof value === "number") {
    if (!Number.isFinite(value)) throw new PackError("PACK_INVALID_MANIFEST", "non-finite number");
    return Object.is(value, -0) ? "0" : String(value);
  }
  if (Array.isArray(value)) return `[${value.map(dump).join(",")}]`;
  if (value && typeof value === "object") {
    const keys = Object.keys(value as Record<string, unknown>).sort();
    return `{${keys
      .map((key) => `${JSON.stringify(key)}:${dump((value as Record<string, unknown>)[key])}`)
      .join(",")}}`;
  }
  throw new PackError("PACK_INVALID_MANIFEST", "unsupported JSON value");
}

export function canonicalizeJson(rawJson: string): string {
  try {
    scan(rawJson);
    const value: unknown = JSON.parse(rawJson);
    check(value);
    return dump(value);
  } catch (error) {
    if (error instanceof PackError) throw error;
    throw new PackError("PACK_INVALID_MANIFEST", String(error));
  }
}
