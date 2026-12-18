/** In-memory pack catalog manager with rollback and lifecycle state. */

import crypto from "node:crypto";
import { PackError, canonicalizeJson } from "./canonical-json.js";
import { verifyEnvelope } from "./signature.js";

const SAFE_INTEGER = 9_007_199_254_740_991;
const KNOWN_CATALOG = new Set(["schema_version", "source_id", "channel", "scope", "sequence", "issued_at", "expires_at", "packs", "signature", "revoked_packs"]);
const KNOWN_PACK = new Set(["id", "publisher_id", "kind", "version", "sequence", "compat_range", "issued_at", "expires_at", "artifact", "permissions"]);
const KNOWN_ARTIFACT = new Set(["format", "path", "sha256", "size_bytes", "encrypted", "plaintext_sha256"]);

function fail(code: string, message = code): never {
  throw new PackError(code, message);
}
function sha(text: string): string {
  return crypto.createHash("sha256").update(text).digest("hex");
}
function safeInt(value: unknown): number {
  if (typeof value !== "number" || !Number.isSafeInteger(value) || value < 0 || value > SAFE_INTEGER) fail("PACK_INVALID_MANIFEST", "unsafe integer");
  return value;
}
const CLOCK_SKEW_MS = 60_000;

function timestamp(value: unknown): number {
  const time = typeof value === "string" ? Date.parse(value) : NaN;
  if (!Number.isFinite(time)) fail("PACK_INVALID_MANIFEST", "invalid timestamp");
  return time;
}

function timeWindow(issuedAt: unknown, expiresAt: unknown): readonly [number, number] {
  const issued = timestamp(issuedAt);
  const expires = timestamp(expiresAt);
  if (issued >= expires) fail("PACK_INVALID_MANIFEST", "invalid window");
  return [issued, expires];
}

function withinWindow(now: number, [issued, expires]: readonly [number, number]): boolean {
  return now >= issued - CLOCK_SKEW_MS && now <= expires + CLOCK_SKEW_MS;
}

function unsignedHash(document: Record<string, any>): string {
  const payload = { ...document };
  delete payload.signature;
  return sha(canonicalizeJson(JSON.stringify(payload)));
}
function entryHash(entry: Record<string, any>): string {
  const payload = Object.fromEntries(Object.entries(entry).filter(([key]) => !key.startsWith("_")));
  return sha(canonicalizeJson(JSON.stringify(payload)));
}
function versionTuple(text: string): [number, number, number, boolean] {
  const [core, pre] = text.split("-", 2);
  const parts = core.split(".").map(Number);
  while (parts.length < 3) parts.push(0);
  return [parts[0]!, parts[1]!, parts[2]!, Boolean(pre)];
}
function compatible(host: string, range: string): boolean {
  const h = versionTuple(host);
  if (h[3]) return h.slice(0, 3).join(".") === "0.2.0" && range.includes(`=${host}`);
  for (const clause of range.split(/\s+/)) {
    if (clause.startsWith(">=")) {
      const low = versionTuple(clause.slice(2));
      if (h[0] < low[0] || (h[0] === low[0] && (h[1] < low[1] || (h[1] === low[1] && h[2] < low[2])))) return false;
    } else if (clause.startsWith("<")) {
      const high = versionTuple(clause.slice(1));
      if (h[0] > high[0] || (h[0] === high[0] && (h[1] > high[1] || (h[1] === high[1] && h[2] >= high[2])))) return false;
    }
  }
  return true;
}

export class PackManager {
  readonly sources: Record<string, any>[];
  hostApiVersion: string;
  private _nowUtcOverride: string | undefined;
  sourceOverrides: Record<string, any>;
  allowedNamespaces: string[] | null;
  catalogWatermarks = new Map<string, [number, string]>();
  entryWatermarks = new Map<string, [number, string]>();
  candidates: Record<string, any> = {};
  staged: Record<string, any> = {};
  selected: Record<string, any> = {};
  installed: Record<string, Set<string>> = {};
  installOrder: string[] = [];
  history: Record<string, Record<number, any>> = {};
  pinnedSources = new Set<string>();
  private readonly leaseDigests = new Map<string, readonly string[]>();
  get leaseNames(): Readonly<Record<string, readonly string[]>> { return Object.fromEntries(this.leaseDigests); }
  leases = 0;
  offline = false;
  offlinePolicy = "strict";
  indexCorrupted = false;
  lockBlocked = false;
  evidenceKey = "active";
  revokedVersions = new Set<string>();

  constructor(options: {
    sources: Record<string, any>[];
    hostApiVersion?: string;
    nowUtc?: string;
    sourceOverrides?: Record<string, any>;
    allowedNamespaces?: string[] | null;
  }) {
    this.sources = options.sources;
    this.hostApiVersion = options.hostApiVersion ?? "0.2.0";
    if (options.nowUtc !== undefined) this.setClock(options.nowUtc);
    this.sourceOverrides = options.sourceOverrides ?? {};
    this.allowedNamespaces = options.allowedNamespaces ?? null;
  }

  get nowUtc(): string {
    return this._nowUtcOverride ?? new Date().toISOString();
  }

  set nowUtc(nowUtc: string) {
    this.setClock(nowUtc);
  }

  setClock(nowUtc: string): void {
    timestamp(nowUtc);
    this._nowUtcOverride = nowUtc;
  }

  private assertEntryWindow(entry: Record<string, unknown>, now = timestamp(this.nowUtc)): void {
    if (!withinWindow(now, timeWindow(entry.issued_at, entry.expires_at))) fail("PACK_MANIFEST_EXPIRED");
  }

  private source(sourceId: string): Record<string, any> {
    const base = this.sources.find((item) => item.source_id === sourceId);
    if (!base) fail("PACK_INVALID_MANIFEST", "unknown source");
    return { ...base, ...this.sourceOverrides };
  }

  check(catalogJson: string, options: { sourceId?: string; saveCandidate?: string } = {}): Record<string, any> {
    const sourceId = options.sourceId ?? "official";
    const source = this.source(sourceId);
    if (this.pinnedSources.size > 0 && !this.pinnedSources.has(sourceId)) {
      return { candidate_count: 0, diagnostic_error: "PACK_SOURCE_CONFLICT" };
    }
    let document: any;
    try {
      document = JSON.parse(canonicalizeJson(catalogJson));
    } catch (error) {
      if (error instanceof PackError) throw error;
      fail("PACK_INVALID_MANIFEST", String(error));
    }
    for (const key of Object.keys(document)) if (!KNOWN_CATALOG.has(key)) fail("PACK_INVALID_MANIFEST", `unknown catalog field ${key}`);
    if (document.source_id !== sourceId || document.channel !== source.channel || document.scope !== source.scope) fail("PACK_INVALID_MANIFEST", "source context mismatch");
    verifyEnvelope(document, source, "catalog", this.sourceOverrides);
    if (document.schema_version !== "1.0") fail("PACK_INVALID_MANIFEST", "schema version");
    const catalogSeq = safeInt(document.sequence);
    const now = timestamp(this.nowUtc);
    const catalogWindow = timeWindow(document.issued_at, document.expires_at);
    if (!withinWindow(now, catalogWindow)) fail("PACK_MANIFEST_EXPIRED");
    const unsigned = unsignedHash(document);
    const previous = this.catalogWatermarks.get(sourceId);
    if (previous) {
      if (catalogSeq < previous[0]) fail("PACK_ROLLBACK_DETECTED");
      if (catalogSeq === previous[0] && unsigned !== previous[1]) fail("PACK_SEQUENCE_CONFLICT");
    }
    this.catalogWatermarks.set(sourceId, [catalogSeq, unsigned]);
    const packs = document.packs;
    if (!Array.isArray(packs)) fail("PACK_INVALID_MANIFEST", "packs");
    const seen = new Set<string>();
    const candidates: any[] = [];
    let diagnostic: string | undefined;
    for (const entry of packs) {
      if (!entry || typeof entry !== "object" || Object.keys(entry).some((key) => !KNOWN_PACK.has(key))) fail("PACK_INVALID_MANIFEST", "unknown pack field");
      const packId = entry.id;
      if (typeof packId !== "string" || !packId.includes("/")) fail("PACK_INVALID_MANIFEST", "pack id");
      if (seen.has(packId)) fail("PACK_INVALID_MANIFEST", "duplicate pack id");
      seen.add(packId);
      if (packId.split("/", 1)[0] !== entry.publisher_id) fail("PACK_INVALID_MANIFEST", "publisher namespace");
      if (this.allowedNamespaces && !this.allowedNamespaces.includes(entry.publisher_id)) {
        diagnostic = "PACK_NAMESPACE_DENIED";
        continue;
      }
      const entrySeq = safeInt(entry.sequence);
      const artifact = entry.artifact;
      if (!artifact || typeof artifact !== "object" || Object.keys(artifact).some((key) => !KNOWN_ARTIFACT.has(key))) fail("PACK_INVALID_MANIFEST", "artifact");
      safeInt(artifact.size_bytes);
      if (artifact.encrypted && !artifact.plaintext_sha256) fail("PACK_INVALID_MANIFEST", "missing plaintext digest");
      const entryWindow = timeWindow(entry.issued_at, entry.expires_at);
      const key = `${sourceId}\u0000${packId}`;
      const prevEntry = this.entryWatermarks.get(key);
      const digest = entryHash(entry);
      if (prevEntry) {
        if (entrySeq < prevEntry[0]) fail("PACK_ROLLBACK_DETECTED");
        if (entrySeq === prevEntry[0] && digest !== prevEntry[1]) fail("PACK_SEQUENCE_CONFLICT");
      }
      if (entrySeq > (prevEntry?.[0] ?? -1)) this.entryWatermarks.set(key, [entrySeq, digest]);
      if (!withinWindow(now, entryWindow)) {
        diagnostic = "PACK_MANIFEST_EXPIRED";
        continue;
      }
      if (!compatible(this.hostApiVersion, entry.compat_range ?? "")) {
        diagnostic = "PACK_INCOMPATIBLE_HOST";
        continue;
      }
      candidates.push(entry);
    }
    for (const revoked of document.revoked_packs ?? []) {
      const selected = this.selected[revoked.id];
      if (selected && selected.version === revoked.version) {
        if (revoked.sha256 && revoked.sha256 !== selected.artifact.sha256) continue;
        selected._revoked = true;
        this.revokedVersions.add(selected.version);
      }
    }
    if (options.saveCandidate && candidates.length > 0) {
      const candidate = {
        ...candidates[0], _evidence_key: document.signature?.key_id ?? "active",
        _source_id: sourceId, _catalog_issued_at: document.issued_at, _catalog_expires_at: document.expires_at,
      };
      this.candidates[options.saveCandidate] = candidate;
    }
    const result: Record<string, any> = {
      catalog_sequence: catalogSeq,
      catalog_unsigned_sha256: unsigned,
      candidate_count: candidates.length,
      watermarks_unchanged: Boolean(previous),
      revoked_versions: [...this.revokedVersions].sort(),
    };
    if (diagnostic) result.diagnostic_error = diagnostic;
    if (candidates.length > 0) {
      const candidate = candidates[0];
      result.candidate_sequence = candidate.sequence;
      result.entry_sequence = candidate.sequence;
      result.entry_sha256 = entryHash(candidate);
      result.candidate_action = this.selected[candidate.id]?.version === candidate.version ? "current" : "install";
    }
    if (Object.keys(this.selected).length > 0) result.selected_sequence = Object.values(this.selected)[0]!.sequence;
    return result;
  }

  stage(candidateRef: string, sourceId = "official"): Record<string, any> {
    const candidate = this.candidates[candidateRef];
    if (!candidate || candidate._source_id !== sourceId) fail("PACK_STALE_CANDIDATE");
    const key = `${sourceId}\u0000${candidate.id}`;
    if (this.entryWatermarks.get(key)?.[1] !== entryHash(candidate)) fail("PACK_STALE_CANDIDATE");
    const now = timestamp(this.nowUtc);
    if (!withinWindow(now, timeWindow(candidate._catalog_issued_at, candidate._catalog_expires_at))) {
      fail("PACK_MANIFEST_EXPIRED");
    }
    this.assertEntryWindow(candidate, now);
    if (!compatible(this.hostApiVersion, candidate.compat_range ?? "")) fail("PACK_INCOMPATIBLE_HOST");
    const stored = { ...candidate };
    this.staged[stored.id] = stored;
    this.history[stored.id] ??= {};
    this.history[stored.id]![stored.sequence] = stored;
    this.evidenceKey = stored._evidence_key ?? this.evidenceKey;
    this.installed[sourceId] ??= new Set();
    this.installed[sourceId]!.add(stored.artifact.sha256);
    if (!this.installOrder.includes(stored.artifact.sha256)) this.installOrder.push(stored.artifact.sha256);
    return this.state(sourceId);
  }

  activate(packId: string, sequence: number, consentGranted = false): Record<string, any> {
    const candidate = this.staged[packId];
    const watermark = this.entryWatermarks.get(`${candidate?._source_id ?? "official"}\u0000${packId}`)?.[0] ?? 0;
    if (sequence < watermark) fail("PACK_ROLLBACK_DETECTED");
    if (!candidate || candidate.sequence !== sequence) fail("PACK_STALE_CANDIDATE");
    this.assertEntryWindow(candidate);
    if (!compatible(this.hostApiVersion, candidate.compat_range ?? "")) fail("PACK_INCOMPATIBLE_HOST");
    if (!consentGranted && candidate.permissions?.length) fail("PACK_CONSENT_REQUIRED");
    const revokedKeys = new Set(this.source(candidate._source_id ?? "official").revoked_key_ids ?? []);
    if (revokedKeys.has(candidate._evidence_key)) fail("PACK_KEY_REVOKED");
    this.selected[packId] = candidate;
    this.pinnedSources.add(candidate._source_id ?? "official");
    return { selected_sequence: sequence };
  }

  rollback(packId: string, sequence: number, consentGranted = false): Record<string, any> {
    const candidate = this.history[packId]?.[sequence];
    if (!candidate) fail("PACK_STALE_CANDIDATE");
    if (candidate._revoked) fail("PACK_REVOKED");
    this.assertEntryWindow(candidate);
    const current = this.selected[packId];
    const currentPerms = new Set(current?.permissions ?? []);
    const added = (candidate.permissions ?? []).filter((perm: string) => !currentPerms.has(perm));
    if (added.length > 0 && !consentGranted) fail("PACK_CONSENT_REQUIRED");
    this.selected[packId] = candidate;
    const entrySequence = this.entryWatermarks.get(`${candidate._source_id ?? "official"}\u0000${packId}`)?.[0] ?? sequence;
    return { selected_sequence: sequence, entry_sequence: entrySequence };
  }

  disable(packId: string): void {
    delete this.selected[packId];
  }

  snapshot(packIds: string[]): Record<string, any> {
    if (this.indexCorrupted) fail("PACK_INDEX_CORRUPTED");
    if (this.lockBlocked) fail("PACK_LOCK_TIMEOUT");
    const now = timestamp(this.nowUtc);
    const digests: string[] = [];
    let stale = false;
    for (const packId of packIds) {
      const candidate = this.selected[packId];
      if (!candidate) fail("PACK_NOT_FOUND");
      if (candidate._revoked) fail("PACK_REVOKED");
      const [issued, expires] = timeWindow(candidate.issued_at, candidate.expires_at);
      if (now < issued - CLOCK_SKEW_MS) fail("PACK_MANIFEST_EXPIRED");
      const expired = now > expires;
      if (this.offline) {
        if (expired && this.offlinePolicy !== "allow_stale_offline") fail("PACK_MANIFEST_EXPIRED");
        if (this.offlinePolicy !== "allow_stale_offline") fail("PACK_DOWNLOAD_FAILED");
        stale = stale || expired;
      } else if (expired) {
        fail("PACK_MANIFEST_EXPIRED");
      }
      digests.push(candidate.artifact.sha256);
    }
    return { snapshot_digests: digests, snapshot_stale: stale };
  }

  acquireLease(name: string, packIds: string[]): Record<string, any> {
    const result = this.snapshot(packIds);
    if (this.leaseDigests.has(name)) fail("PACK_INVALID_MANIFEST", "a lease already exists for this name");
    this.leaseDigests.set(name, Object.freeze([...result.snapshot_digests]));
    this.leases++;
    return { ...result, lease_count: this.leases };
  }

  release(name: string): void {
    if (this.leaseDigests.delete(name)) {
      this.leases = Math.max(0, this.leases - 1);
    }
  }

  prune(referenced: string[] = []): Record<string, any> {
    if (this.indexCorrupted) fail("PACK_INDEX_CORRUPTED");
    const referencedSet = new Set([...referenced, ...Array.from(this.leaseDigests.values()).flat()]);
    const selected = new Set(Object.values(this.selected).map((candidate: any) => candidate.artifact.sha256));
    const present: string[] = [];
    const absent: string[] = [];
    for (const [sourceId, digests] of Object.entries(this.installed)) {
      const keep = new Set<string>();
      for (const digest of digests) {
        if (selected.has(digest) || referencedSet.has(digest)) {
          keep.add(digest);
          if (!present.includes(digest)) present.push(digest);
        } else {
          absent.push(digest);
        }
      }
      this.installed[sourceId] = keep;
    }
    return { present_digests: present, absent_digests: absent, lease_count: this.leases, revoked_versions: [...this.revokedVersions].sort() };
  }

  listState(): Record<string, any> {
    if (this.indexCorrupted) fail("PACK_INDEX_CORRUPTED");
    const present = this.installOrder.filter((digest) => Object.values(this.installed).some((digests) => digests.has(digest)));
    return {
      installed_sequences: Object.keys(this.history["acme/prompts-core"] ?? {}).map(Number).sort((a, b) => a - b),
      selected_sequence: this.selected["acme/prompts-core"]?.sequence ?? null,
      present_digests: present,
      package_count: present.length,
      lease_count: this.leases,
      evidence_key_id: this.evidenceKey,
    };
  }

  private state(sourceId: string): Record<string, any> {
    const present = this.installOrder.filter((digest) => this.installed[sourceId]?.has(digest));
    return {
      installed_sequences: Object.keys(this.history["acme/prompts-core"] ?? {}).map(Number).sort((a, b) => a - b),
      selected_sequence: this.selected["acme/prompts-core"]?.sequence ?? null,
      present_digests: present,
      package_count: present.length,
      entry_sequence: this.entryWatermarks.get(`${sourceId}\u0000acme/prompts-core`)?.[0] ?? null,
      evidence_key_id: this.evidenceKey,
    };
  }
}
