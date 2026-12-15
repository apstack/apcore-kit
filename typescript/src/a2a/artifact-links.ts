import { Part } from "@a2a-js/sdk";
import * as apcore from "apcore-js";
import {
  Executor,
  Identity,
  jsonSchemaToTypeBox,
  Registry,
  SchemaValidator,
  type ArtifactRef,
  type PipelineTrace,
} from "apcore-js";

const HOST = /^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?(?:\.[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?)*$/;
const ARTIFACT_ID = /^[A-Za-z0-9_-]{1,128}$/;
const MEDIA_TYPE = /^[A-Za-z0-9][A-Za-z0-9!#$&^_.+-]*\/[A-Za-z0-9][A-Za-z0-9!#$&^_.+-]*$/;
const ARTIFACT_ASSERTIONS = ["x-artifact-ref", "x-media-types", "x-max-bytes"];
const SCHEMA_APPLICATORS = [
  "$ref", "$dynamicRef", "$recursiveRef", "allOf", "anyOf", "oneOf", "if", "then", "else",
  "dependentSchemas", "dependencies", "patternProperties",
];
const schemaValidator = new SchemaValidator(false);
const guardedTraceMethods = new WeakSet<Executor["callWithTrace"]>();

/** Preserve trace provenance while enforcing the lifetime of an already-bound entry. */
export function guardArtifactTrace(executor: Executor, ensureOpen: () => void): Executor["callWithTrace"] {
  const callWithTrace = executor.callWithTrace;
  const guarded: Executor["callWithTrace"] = (...args) => {
    ensureOpen();
    return callWithTrace.apply(executor, args);
  };
  if (callWithTrace === Executor.prototype.callWithTrace) guardedTraceMethods.add(guarded);
  return guarded;
}

/** Download metadata issued by a trusted host. Expiry uses Unix seconds. */
export interface HostedArtifact {
  readonly url: string;
  readonly filename: string;
  readonly mediaType: string;
  readonly sizeBytes: number;
  readonly expiresAt: number;
}

export type ArtifactResolver = (opaqueId: string, identity: Identity) => Promise<HostedArtifact | null>;

// A null reference denotes a separately declared legacy opaque ID.
type ArtifactCandidates = Map<string, (ArtifactRef | null)[]>;

/** Opt in to hosted links without downloading their contents. */
export class ArtifactLinkPolicy {
  private readonly allowedHosts: ReadonlySet<string>;
  private readonly maxBytes: number;

  constructor(
    private readonly resolve: ArtifactResolver,
    allowedHosts: Iterable<string>,
    { maxBytes = 8_388_608 }: { maxBytes?: number } = {},
  ) {
    if (typeof resolve !== "function") throw new TypeError("Expected an artifact resolver");
    if (typeof allowedHosts === "string") throw new TypeError("Expected a collection of exact hostnames");
    const hosts = Array.from(allowedHosts, (host) => {
      if (typeof host !== "string" || host.length > 253 || !HOST.test(host.toLowerCase())) {
        throw new TypeError("Artifact links require exact allowed hostnames");
      }
      return host.toLowerCase();
    });
    if (!hosts.length) throw new TypeError("Artifact links require exact allowed hostnames");
    if (!Number.isSafeInteger(maxBytes) || maxBytes <= 0) {
      throw new RangeError("Artifact link size limit must be a positive integer");
    }
    this.allowedHosts = new Set(hosts);
    this.maxBytes = maxBytes;
  }

  /** @internal */
  async resolveDownloads(
    ids: readonly string[],
    identity: Identity,
    isActive: () => boolean,
    references?: ReadonlyMap<string, readonly (ArtifactRef | null)[]>,
  ): Promise<HostedArtifact[]> {
    const downloads: HostedArtifact[] = [];
    for (const id of ids) {
      if (!isActive()) return [];
      const declarations = references?.get(id);
      try {
        const metadata = await this.resolve(id, identity);
        if (metadata === null || typeof metadata !== "object") continue;
        const { url, filename, mediaType, sizeBytes, expiresAt } = metadata;
        if (declarations && !declarations.some((reference) => reference === null ||
            (reference.media_type === mediaType && reference.size_bytes === sizeBytes))) continue;
        const download = { url, filename, mediaType, sizeBytes, expiresAt };
        if (this.allows(download)) downloads.push(download);
      } catch {
        // Resolver failures cannot affect the result or expose signed URLs in diagnostics.
      }
    }
    return downloads;
  }

  private allows({ url, filename, mediaType, sizeBytes, expiresAt }: HostedArtifact): boolean {
    return Number.isSafeInteger(sizeBytes) && sizeBytes >= 0 && sizeBytes <= this.maxBytes &&
      Number.isFinite(expiresAt) && expiresAt > Date.now() / 1000 &&
      typeof filename === "string" && filename.length > 0 && Array.from(filename).length <= 200 &&
      filename !== "." && filename !== ".." && !/[\/\\\p{C}\p{Z}]/u.test(filename.replaceAll(" ", "")) &&
      typeof mediaType === "string" && mediaType.length <= 127 && MEDIA_TYPE.test(mediaType) &&
      this.allowsUrl(url);
  }

  private allowsUrl(url: string): boolean {
    if (typeof url !== "string" || url.length > 4096 || !/^[!-~]+$/.test(url) || /[\\#]/.test(url)) return false;
    const authority = /^https:\/\/([^/?#]+)/i.exec(url)?.[1]?.toLowerCase();
    if (authority === undefined) return false;
    try {
      const host = new URL(url).hostname;
      return this.allowedHosts.has(host) && (authority === host || authority === `${host}:443`);
    } catch {
      return false;
    }
  }
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === "object" && !Array.isArray(value);
}

function unambiguous(schema: Record<string, unknown>): boolean {
  return !schema["x-sensitive"] && !SCHEMA_APPLICATORS.some((key) => Object.hasOwn(schema, key));
}

function linkFields(schema: Record<string, unknown>): Array<{ name: string; canonical: boolean }> {
  if (schema.type !== "object" || !unambiguous(schema) || !isRecord(schema.properties)) return [];
  const fields = [];
  for (const [name, field] of Object.entries(schema.properties)) {
    if (!isRecord(field) || field["x-a2a-artifact"] !== true || !unambiguous(field)) continue;
    if (ARTIFACT_ASSERTIONS.some((key) => Object.hasOwn(field, key))) {
      if (typeof apcore.parseArtifactRef === "function" && (field.type === undefined || field.type === "object") &&
          Object.keys(field).every((key) => key === "type" || key === "title" || key === "description" || key.startsWith("x-"))) {
        fields.push({ name, canonical: true });
      }
    } else if (field.type === "string") {
      fields.push({ name, canonical: false });
    }
  }
  return fields;
}

function snapshotIdentity(identity: Identity): Identity {
  return new Identity(identity.id, identity.type, identity.roles, structuredClone(identity.attrs), {
    issuer: identity.issuer,
    scopes: identity.scopes,
    onBehalfOf: identity.onBehalfOf === undefined ? undefined : snapshotIdentity(identity.onBehalfOf),
  });
}

export function captureArtifactDeclaration(registry: unknown, executor: unknown, skillId: string, identity: Identity | null) {
  if (!(executor instanceof Executor) || !executor.isGoverned ||
    !(registry instanceof Registry) || executor.registry !== registry ||
    (executor.callWithTrace !== Executor.prototype.callWithTrace && !guardedTraceMethods.has(executor.callWithTrace)) ||
    !(identity instanceof Identity) ||
    typeof identity.id !== "string" || !identity.id) return null;
  try {
    const declaration = registry.captureOutputDeclaration(skillId);
    if (!declaration || declaration.streaming) return null;
    const fields = linkFields(declaration.schema);
    if (!fields.length) return null;
    const schema = jsonSchemaToTypeBox(declaration.schema);
    const principal = snapshotIdentity(identity);

    function candidates(output: Record<string, unknown>): ArtifactCandidates {
      const found: ArtifactCandidates = new Map();
      if (!schemaValidator.validate(output, schema).valid) return found;
      for (const { name, canonical } of fields) {
        if (!Object.hasOwn(output, name)) continue;
        const value = output[name];
        let reference: ArtifactRef | null = null;
        if (canonical) {
          try {
            reference = apcore.parseArtifactRef(value);
          } catch {
            continue;
          }
        }
        const id = reference?.id ?? value;
        if (typeof id !== "string" || !ARTIFACT_ID.test(id)) continue;
        const declarations = found.get(id);
        if (declarations) declarations.push(reference);
        else found.set(id, [reference]);
      }
      return found;
    }

    return { executor, principal, isCurrent: () => declaration.isCurrent(), candidates };
  } catch {
    return null;
  }
}

export type ArtifactDeclaration = NonNullable<ReturnType<typeof captureArtifactDeclaration>>;

/** @internal Project links only for a finalized governed dispatch under the captured registration. */
export async function hostedArtifactParts(
  policy: ArtifactLinkPolicy,
  capture: ArtifactDeclaration,
  output: Record<string, unknown>,
  trace: PipelineTrace,
  isActive: () => boolean,
): Promise<Part[]> {
  if (!trace.success || trace.strategyName !== "governed" || !capture.isCurrent()) return [];
  try {
    const candidates = capture.candidates(output);
    if (!candidates.size) return [];
    const downloads = await policy.resolveDownloads([...candidates.keys()], capture.principal, isActive, candidates);
    if (!downloads.length || !isActive() || !capture.isCurrent()) return [];
    if (JSON.stringify([...capture.candidates(output)]) !== JSON.stringify([...candidates])) return [];
    const now = Date.now() / 1000;
    return downloads.filter(({ expiresAt }) => expiresAt > now).map(({ url, filename, mediaType }) =>
      Part.fromJSON({ url, filename, mediaType }));
  } catch {
    return [];
  }
}
