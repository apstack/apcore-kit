import { containsExactKeyword } from "../internal/exact-schema.js";
import { createHash } from "node:crypto";

export const hash = (s: string) => "sha256:" + createHash("sha256").update(s).digest("hex");
export const format = {
  manifestVersion: "1.0", runtimeAbi: 1, profile: "kit-preflight-1",
  schemaDialect: "2020-12", target: "esm", standalone: true, export: "validate",
} as const;

export type ArtifactFiles = Readonly<Record<string, string>>;
export type ArtifactManifest = typeof format & {
  compiler: {core: string; ajv: string; esbuild: string};
  split: "single" | "group" | "module";
  minify: boolean;
  strict: boolean;
  poolBounds: boolean;
  linkResources: boolean;
  templates: number;
  async: boolean;
  entries: {id: string; digest: string; dependencies: string[]}[];
  chunks: {name: string; file: string; imports: string[]; ids: string[]}[];
  files: Record<string,string>;
};

export class ArtifactError extends Error {
  constructor(readonly code: "INCOMPATIBLE_ARTIFACT" | "INVALID_ARTIFACT", message: string) {
    super(message);
    this.name = "ArtifactError";
  }
}

function requireValid(ok: unknown, message: string): asserts ok {
  if (!ok) throw new ArtifactError("INVALID_ARTIFACT", message);
}

function parse(files: ArtifactFiles, name: string) {
  try {
    const data = JSON.parse(files[name]);
    if (data && typeof data === "object" && !Array.isArray(data)) return data;
  } catch { /* Report a stable error without including the input. */ }
  throw new ArtifactError("INVALID_ARTIFACT", "Invalid " + name);
}

/**
 * Verify a complete build without executing its code. Pass the manifest digest
 * from a trusted release record when verifying artifacts from another source.
 * @throws ArtifactError for incompatible formats, missing files or corrupt data.
 */
export function verifyArtifacts(files: ArtifactFiles, expectedManifestDigest?: string): ArtifactManifest {
  if (expectedManifestDigest !== undefined) {
    requireValid(typeof files["manifest.json"] === "string" && hash(files["manifest.json"]) === expectedManifestDigest,
      "Manifest digest mismatch");
  }
  const m: ArtifactManifest = parse(files,"manifest.json");
  for (const key of Object.keys(format) as (keyof typeof format)[]) {
    if (m[key] !== format[key]) throw new ArtifactError("INCOMPATIBLE_ARTIFACT", "Unsupported " + key);
  }
  const single = m.split === "single";
  requireValid(["single","module","group"].includes(m.split) && m.async === !single
    && typeof m.minify === "boolean" && typeof m.strict === "boolean" && typeof m.poolBounds === "boolean" && typeof m.linkResources === "boolean"
    && [m.compiler?.ajv,m.compiler?.core,m.compiler?.esbuild].every(s => typeof s === "string" && s)
    && Array.isArray(m.entries) && m.entries.length && Array.isArray(m.chunks)
    && Number.isSafeInteger(m.templates) && m.templates > 0 && m.templates <= m.entries.length
    && m.files && typeof m.files === "object" && !Array.isArray(m.files), "Invalid manifest");
  const required = new Set(["validators.mjs","validators.d.mts","schemas.json","THIRD_PARTY_NOTICES.txt"]);
  const schemas = parse(files,"schemas.json");
  const ids = new Set<string>();
  for (const e of m.entries) {
    requireValid(typeof e?.id === "string" && e.id && !ids.has(e.id) && Object.hasOwn(schemas,e.id)
      && Array.isArray(e.dependencies) && (m.linkResources || !e.dependencies.length)
      && e.dependencies.every(id => typeof id === "string" && id !== e.id && Object.hasOwn(schemas,id))
      && hash(JSON.stringify(schemas[e.id])) === e.digest, "Invalid document entry");
    ids.add(e.id);
    if (m.profile === "kit-preflight-1" && containsExactKeyword(schemas[e.id])) {
      throw new ArtifactError(
        "INCOMPATIBLE_ARTIFACT",
        `Profile '${m.profile}' cannot validate schema '${e.id}' containing x-apcore-exact`,
      );
    }
  }
  requireValid(ids.size === Object.keys(schemas).length && (!single || m.chunks.length === 1), "Invalid catalog");
  for (const c of m.chunks) {
    requireValid(typeof c?.name === "string" && c.name && typeof c.file === "string"
      && (single ? c.file === "validators.mjs" : /^chunk-[a-f0-9]{24}\.mjs$/.test(c.file))
      && Array.isArray(c.imports) && (!single || !c.imports.length)
      && Array.isArray(c.ids) && c.ids.length && (m.split !== "module" || c.ids.length === 1), "Invalid chunk");
    required.add(c.file);
    for (const id of c.ids) requireValid(ids.delete(id), "Duplicate or unknown schema in chunk");
    for (const file of c.imports) {
      requireValid(typeof file === "string" && /^shared-[A-Z0-9]+\.mjs$/.test(file), "Invalid shared module");
      required.add(file);
    }
  }
  requireValid(!ids.size && Object.keys(m.files).length === required.size, "Incomplete manifest");
  requireValid(Object.keys(files).length === required.size + 1 && Object.hasOwn(files,"manifest.json"),
    "Unlisted or missing files");
  for (const file of required) {
    requireValid(Object.hasOwn(files,file) && typeof files[file] === "string" && hash(files[file]) === m.files[file],
      "Missing or changed " + file);
  }
  return m;
}

export function declarations(single: boolean) {
  const wrap = (type: string) => single ? type : "Promise<" + type + ">";
  return [
    'export interface ValidationIssue { code: "SCHEMA_VALIDATION_ERROR"; keyword: string; instancePath: string; schemaPath: string; params: { limit?: number; multipleOf?: number; missingProperty?: string }; missingProperty?: string }',
    "export interface ValidationResult { valid: boolean; errors: ValidationIssue[] }",
    "export declare function validate(id: string, value: unknown): " + wrap("boolean") + ";",
    "export declare function validateDetailed(id: string, value: unknown): " + wrap("ValidationResult") + ";",
    ...(single ? [] : ["export declare function preload(ids: readonly string[]): Promise<void>;"]),
    "",
  ].join("\n");
}
