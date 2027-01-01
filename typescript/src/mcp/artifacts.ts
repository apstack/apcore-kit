import { randomUUID } from "node:crypto";
import type { ResourceLink } from "@modelcontextprotocol/sdk/types.js";
import * as apcore from "apcore-js";
import { cachedSchemaCompiler } from "./schema-cache.js";
import { jsonSchemaToTypeBox, SchemaValidator, type ArtifactContent, type ArtifactRef, type ArtifactStore, type Identity } from "apcore-js";

export const ARTIFACT_URI_PREFIX = "apcore-artifact://";
const artifactIdPattern = /^[a-f0-9]{32}$/;
const mediaTypePattern = /^[a-zA-Z0-9!#$&^_.+-]+\/[a-zA-Z0-9!#$&^_.+-]+(?![\s\S])/;
const ARTIFACT_ASSERTIONS = ["x-artifact-ref", "x-media-types", "x-max-bytes"];
const SCHEMA_APPLICATORS = [
  "$ref", "$dynamicRef", "$recursiveRef", "allOf", "anyOf", "oneOf", "if", "then", "else",
  "dependentSchemas", "dependencies", "patternProperties",
];
const schemaValidator = new SchemaValidator(false);
const prepareArtifactSchema = cachedSchemaCompiler(field =>
  jsonSchemaToTypeBox({ type: "object", properties: { artifact: field }, required: ["artifact"] }),
);

/** @internal A declaration captured from Core before the selected invocation runs. */
export interface ArtifactOutputDeclaration {
  readonly schema: Record<string, unknown>;
  isCurrent(): boolean;
}

type ArtifactMetadata = { readonly name: string; readonly mimeType: string; readonly size: number };
type ResourceContent = { blob: string; mimeType: string };
type StoredArtifact = ArtifactMetadata & {
  readonly content: Buffer;
  readonly authority: string;
  readonly expiresAt: number;
};

function authority(identity: Identity): string {
  return JSON.stringify([identity.issuer ?? null, identity.type, identity.id,
    Array.from(identity.roles).sort(), identity.authorityKey?.() ?? null]);
}

/** Bounded in-process media storage owned by the embedding MCP host. */
export class MCPArtifactStore implements ArtifactStore {
  private readonly maxBytes: number;
  private readonly maxEntries: number;
  private readonly ttlMilliseconds: number;
  private readonly items = new Map<string, StoredArtifact>();

  constructor({ maxBytes = 8_388_608, maxEntries = 16, ttlSeconds = 300 } = {}) {
    if (!Number.isSafeInteger(maxBytes) || maxBytes < 1) {
      throw new TypeError("Artifact size limit must be a positive integer");
    }
    if (!Number.isSafeInteger(maxEntries) || maxEntries < 1) {
      throw new TypeError("Artifact entry limit must be a positive integer");
    }
    if (!Number.isFinite(ttlSeconds * 1000) || ttlSeconds <= 0) {
      throw new TypeError("Artifact expiry must be positive and finite");
    }
    this.maxBytes = maxBytes;
    this.maxEntries = maxEntries;
    this.ttlMilliseconds = ttlSeconds * 1000;
  }

  put(
    content: Uint8Array,
    { name, mimeType, owner }: { name: string; mimeType: string; owner: Identity },
  ): string {
    if (!(content instanceof Uint8Array) || content.length > this.maxBytes) {
      throw new TypeError("Artifact content must be bytes within the size limit");
    }
    if (name.length === 0 || Array.from(name).length > 200 ||
        name.includes("/") || name.includes(String.fromCharCode(92)) || /\p{C}/u.test(name)) {
      throw new TypeError("Artifact name must be a printable filename");
    }
    if (mimeType.length > 127 || !mediaTypePattern.test(mimeType)) {
      throw new TypeError("Artifact MIME type is invalid");
    }
    if (!owner.id) throw new TypeError("An authenticated artifact owner is required");

    const now = performance.now();
    for (const [key, item] of this.items) {
      if (item.expiresAt <= now) this.items.delete(key);
    }
    if (this.items.size >= this.maxEntries) throw new Error("Artifact store is full");

    const key = randomUUID().replaceAll("-", "");
    this.items.set(key, {
      content: Buffer.from(content), name, mimeType, size: content.length,
      authority: authority(owner), expiresAt: now + this.ttlMilliseconds,
    });
    return key;
  }

  describe(uri: string, identity: Identity | null): ArtifactMetadata | null {
    const artifact = this.find(uri, identity);
    return artifact === null ? null : {
      name: artifact.name, mimeType: artifact.mimeType, size: artifact.size,
    };
  }

  read(uri: string, identity: Identity | null): ResourceContent | null;
  read(id: string, identity: Identity, maxBytes: number): Promise<ArtifactContent | null>;
  read(idOrUri: string, identity: Identity | null, maxBytes?: number): ResourceContent | null | Promise<ArtifactContent | null> {
    if (maxBytes !== undefined) {
      const artifact = this.find(ARTIFACT_URI_PREFIX + idOrUri, identity);
      if (artifact === null || !Number.isSafeInteger(maxBytes) || maxBytes < artifact.size) {
        return Promise.resolve(null);
      }
      return Promise.resolve({
        ref: { id: idOrUri, media_type: artifact.mimeType, size_bytes: artifact.size },
        content: new Uint8Array(artifact.content),
      });
    }
    const artifact = this.find(idOrUri, identity);
    return artifact === null ? null : {
      blob: artifact.content.toString("base64"), mimeType: artifact.mimeType,
    };
  }

  private find(uri: string, identity: Identity | null): StoredArtifact | null {
    if (identity === null || !uri.startsWith(ARTIFACT_URI_PREFIX)) return null;
    const key = uri.slice(ARTIFACT_URI_PREFIX.length);
    if (key.length !== 32 || !artifactIdPattern.test(key)) return null;
    const artifact = this.items.get(key);
    if (!artifact) return null;
    if (artifact.expiresAt <= performance.now()) {
      this.items.delete(key);
      return null;
    }
    return artifact.authority === authority(identity) ? artifact : null;
  }
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === "object" && !Array.isArray(value);
}

function unambiguous(schema: Record<string, unknown>): boolean {
  return !schema["x-sensitive"] && !SCHEMA_APPLICATORS.some((key) => Object.hasOwn(schema, key));
}

/** @internal Resolve link metadata under the requesting identity without reading artifact bytes. */
export function projectArtifactLinks(
  store: MCPArtifactStore,
  output: Record<string, unknown>,
  schema: Record<string, unknown>,
  identity: Identity,
  declaration?: ArtifactOutputDeclaration,
): ResourceLink[] {
  try {
    if (declaration !== undefined && !declaration.isCurrent()) return [];
    const root = declaration?.schema ?? schema;
    if (root.type !== "object" || !unambiguous(root) || !isRecord(root.properties)) return [];
    // A null reference denotes a separately declared legacy opaque ID.
    const candidates = new Map<string, (ArtifactRef | null)[]>();
    for (const [name, field] of Object.entries(root.properties)) {
      if (!isRecord(field) || field["x-mcp-artifact"] !== true || !unambiguous(field) || !Object.hasOwn(output, name)) continue;
      const value = output[name];
      let reference: ArtifactRef | null = null;
      if (ARTIFACT_ASSERTIONS.some((key) => Object.hasOwn(field, key))) {
        if (declaration === undefined || typeof apcore.parseArtifactRef !== "function" ||
            (field.type !== undefined && field.type !== "object") || !isRecord(value) ||
            !Object.keys(field).every((key) => key === "type" || key === "title" || key === "description" || key.startsWith("x-"))) {
          continue;
        }
        try {
          const validationSchema = prepareArtifactSchema(field);
          if (!schemaValidator.validate({ artifact: value }, validationSchema).valid) continue;
          reference = apcore.parseArtifactRef(value);
        } catch {
          continue;
        }
      } else if (field.type !== "string") {
        continue;
      }
      const id = reference?.id ?? value;
      if (typeof id !== "string" || !artifactIdPattern.test(id)) continue;
      const declarations = candidates.get(id);
      if (declarations) declarations.push(reference);
      else candidates.set(id, [reference]);
    }

    const links: ResourceLink[] = [];
    for (const [id, declarations] of candidates) {
      const uri = ARTIFACT_URI_PREFIX + id;
      const artifact = store.describe(uri, identity);
      if (artifact !== null && declarations.some((reference) => reference === null ||
          (artifact.mimeType === reference.media_type && artifact.size === reference.size_bytes))) {
        links.push({ type: "resource_link", uri, ...artifact });
      }
    }
    return declaration !== undefined && !declaration.isCurrent() ? [] : links;
  } catch {
    // The optional projection cannot change a completed tool result.
    return [];
  }
}
