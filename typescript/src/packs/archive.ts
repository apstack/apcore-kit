/** Pack archive parsing with strict path, size, and integrity checks. */

import crypto from "node:crypto";
import zlib from "node:zlib";
import { PackError, canonicalizeJson } from "./canonical-json.js";
import { verifyEnvelope } from "./signature.js";

export interface ArchiveLimits {
  maxArchiveBytes: number;
  maxEntryBytes: number;
  maxUnpackedBytes: number;
  maxEntries: number;
  maxPlaintextBytes: number;
  allowedExtensions: Set<string>;
  packageRoot?: string;
}

const DEFAULT_EXTENSIONS = new Set([".json", ".yaml", ".yml", ".md", ".txt", ".html", ".xml"]);
const MAX_DEPTH = 15;
const MAX_PATH = 180;
const RESERVED = new Set(["CON", "PRN", "AUX", "NUL", ...Array.from({ length: 9 }, (_, i) => `COM${i + 1}`), ...Array.from({ length: 9 }, (_, i) => `LPT${i + 1}`)]);
const ILLEGAL = new Set('<>:"|?*');
const DEFAULT_MAX = 64 * 1024 * 1024;

export function defaultLimits(options: Record<string, any> = {}): ArchiveLimits {
  return {
    maxArchiveBytes: options.max_archive_bytes ?? DEFAULT_MAX,
    maxEntryBytes: options.max_entry_bytes ?? 16 * 1024 * 1024,
    maxUnpackedBytes: options.max_unpacked_bytes ?? DEFAULT_MAX,
    maxEntries: options.max_entries ?? 10_000,
    maxPlaintextBytes: options.max_plaintext_bytes ?? DEFAULT_MAX,
    allowedExtensions: new Set((options.allowed_extensions ?? [...DEFAULT_EXTENSIONS]).map((v: string) => v.toLowerCase())),
    ...(typeof options.package_root === "string" ? { packageRoot: options.package_root } : {}),
  };
}

function fail(code: string, message = code): never {
  throw new PackError(code, message);
}

function safePath(name: string, limits: ArchiveLimits, isDir = false): string {
  if (name.includes("\0") || name.includes("\\")) fail("PACK_UNSAFE_PATH", name);
  if (name.normalize("NFC") !== name) fail("PACK_UNSAFE_PATH", name);
  if (name.startsWith("/") || /^[A-Za-z]:/.test(name) || name.startsWith("//")) fail("PACK_UNSAFE_PATH", name);
  if (name.length > MAX_PATH) fail("PACK_UNSAFE_PATH", name);
  const parts = name.split("/");
  if (parts.some((part) => part === "" || part === "." || part === "..")) fail("PACK_UNSAFE_PATH", name);
  if (parts.length > MAX_DEPTH + 1) fail("PACK_UNSAFE_PATH", name);
  for (const part of parts) {
    if ([...part].some((ch) => ILLEGAL.has(ch))) fail("PACK_UNSAFE_PATH", name);
    if (part.endsWith(" ") || part.endsWith(".") || part.startsWith(".")) fail("PACK_UNSAFE_PATH", name);
    if (RESERVED.has(part.split(".")[0]!.toUpperCase())) fail("PACK_UNSAFE_PATH", name);
  }
  if (!isDir) {
    const dot = parts[parts.length - 1]!.lastIndexOf(".");
    const extension = dot >= 0 ? parts[parts.length - 1]!.slice(dot).toLowerCase() : "";
    if (!limits.allowedExtensions.has(extension)) fail("PACK_UNSAFE_PATH", name);
  }
  if (limits.packageRoot !== undefined) {
    const root = limits.packageRoot.replace(/[\\/]+$/, "");
    const full = `${root}\\${name.replaceAll("/", "\\")}`;
    if (full.length > 240) fail("PACK_UNSAFE_PATH", name);
  }
  return name;
}

function zipEntries(data: Buffer) {
  const locals: any[] = [];
  let pos = 0;
  while (data.subarray(pos, pos + 4).equals(Buffer.from("PK\x03\x04", "binary"))) {
    const flags = data.readUInt16LE(pos + 6);
    const method = data.readUInt16LE(pos + 8);
    const crc = data.readUInt32LE(pos + 14);
    const csize = data.readUInt32LE(pos + 18);
    const usize = data.readUInt32LE(pos + 22);
    const nlen = data.readUInt16LE(pos + 26);
    const elen = data.readUInt16LE(pos + 28);
    const name = data.subarray(pos + 30, pos + 30 + nlen);
    const extra = data.subarray(pos + 30 + nlen, pos + 30 + nlen + elen);
    const payload = data.subarray(pos + 30 + nlen + elen, pos + 30 + nlen + elen + csize);
    locals.push({ flags, method, crc, csize, usize, name, extra, payload });
    pos += 30 + nlen + elen + csize;
  }
  const central: any[] = [];
  while (data.subarray(pos, pos + 4).equals(Buffer.from("PK\x01\x02", "binary"))) {
    const disk = data.readUInt16LE(pos + 34);
    const flags = data.readUInt16LE(pos + 8);
    const method = data.readUInt16LE(pos + 10);
    const crc = data.readUInt32LE(pos + 16);
    const csize = data.readUInt32LE(pos + 20);
    const usize = data.readUInt32LE(pos + 24);
    const nlen = data.readUInt16LE(pos + 28);
    const elen = data.readUInt16LE(pos + 30);
    const clen = data.readUInt16LE(pos + 32);
    const extAttr = data.readUInt32LE(pos + 38);
    const name = data.subarray(pos + 46, pos + 46 + nlen);
    const extra = data.subarray(pos + 46 + nlen, pos + 46 + nlen + elen);
    central.push({ disk, flags, method, crc, csize, usize, name, extra, extAttr });
    pos += 46 + nlen + elen + clen;
  }
  return { locals, central };
}

function extraHasZip64(extra: Buffer): boolean {
  let offset = 0;
  while (offset + 4 <= extra.length) {
    if (extra.readUInt16LE(offset) === 1) return true;
    offset += 4 + extra.readUInt16LE(offset + 2);
  }
  return false;
}

function zipFiles(data: Buffer, limits: ArchiveLimits): Record<string, string> {
  const { locals, central } = zipEntries(data);
  if (locals.length !== central.length) fail("PACK_INVALID_MANIFEST", "local/central mismatch");
  if (central.length > limits.maxEntries) fail("PACK_ARCHIVE_LIMIT_EXCEEDED");
  const eocd = data.lastIndexOf(Buffer.from("PK\x05\x06", "binary"));
  if (eocd >= 0 && data.length >= eocd + 20) {
    if (data.readUInt16LE(eocd + 4) !== 0 || data.readUInt16LE(eocd + 6) !== 0) fail("PACK_INVALID_MANIFEST", "multidisk");
    if (data.readUInt16LE(eocd + 8) === 0xffff || data.readUInt16LE(eocd + 10) === 0xffff) fail("PACK_INVALID_MANIFEST", "zip64");
  }
  const files: Record<string, string> = {};
  const seen = new Set<string>();
  const dirs = new Set<string>();
  const dirNames = new Map<string, string>();
  let total = 0;
  for (let i = 0; i < central.length; i++) {
    const meta = central[i]!;
    const local = locals[i]!;
    if (meta.disk !== 0) fail("PACK_INVALID_MANIFEST", "multidisk");
    if (extraHasZip64(meta.extra) || extraHasZip64(local.extra)) fail("PACK_INVALID_MANIFEST", "zip64");
    if (meta.flags & 0x1) fail("PACK_INVALID_MANIFEST", "encrypted");
    if (meta.flags & 0x8) fail("PACK_INVALID_MANIFEST", "data descriptor");
    if (meta.method !== 0 && meta.method !== 8) fail("PACK_INVALID_MANIFEST", "method");
    if (local.flags !== meta.flags || local.method !== meta.method || local.crc !== meta.crc || local.csize !== meta.csize || local.usize !== meta.usize) {
      fail("PACK_INVALID_MANIFEST", "header disagreement");
    }
    if (!local.name.equals(meta.name)) fail("PACK_UNSAFE_PATH", "local name disagreement");
    let name: string;
    try {
      name = meta.flags & 0x800 ? meta.name.toString("utf8") : meta.name.toString("latin1");
      if (!(meta.flags & 0x800) && [...name].some((ch) => ch.charCodeAt(0) > 127)) fail("PACK_UNSAFE_PATH", name);
      if (meta.flags & 0x800 && Buffer.from(name, "utf8").compare(meta.name) !== 0) fail("PACK_UNSAFE_PATH", name);
    } catch {
      fail("PACK_UNSAFE_PATH", "invalid utf-8");
    }
    const isDir = name.endsWith("/");
    const safe = safePath(name.replace(/\/$/, ""), limits, isDir);
    const key = safe.toLowerCase();
    if (seen.has(key) && !isDir) fail("PACK_UNSAFE_PATH", safe);
    seen.add(key);
    const parts = safe.split("/");
    for (let p = 1; p < parts.length; p++) {
      const parent = parts.slice(0, p).join("/");
      const folded = parent.toLowerCase();
      if (dirNames.has(folded) && dirNames.get(folded) !== parent) fail("PACK_UNSAFE_PATH", safe);
      dirNames.set(folded, parent);
    }
    if (isDir) {
      dirs.add(key);
      continue;
    }
    if (dirs.has(key)) fail("PACK_UNSAFE_PATH", safe);
    if (((meta.extAttr >>> 16) & 0o170000) === 0o120000) fail("PACK_UNSAFE_PATH", safe);
    if (meta.usize > limits.maxEntryBytes) fail("PACK_ARCHIVE_LIMIT_EXCEEDED");
    const decoded = meta.method === 0 ? local.payload : zlib.inflateRawSync(local.payload);
    if (decoded.length > limits.maxEntryBytes) fail("PACK_ARCHIVE_LIMIT_EXCEEDED");
    if (decoded.length !== meta.usize) fail("PACK_DIGEST_MISMATCH");
    if (crc32(decoded) !== (meta.crc >>> 0)) fail("PACK_DIGEST_MISMATCH");
    total += decoded.length;
    if (total > limits.maxUnpackedBytes) fail("PACK_ARCHIVE_LIMIT_EXCEEDED");
    files[safe] = decoded.toString("utf8");
  }
  for (const name of Object.keys(files)) {
    const parts = name.split("/");
    for (let i = 1; i < parts.length; i++) {
      if (files[parts.slice(0, i).join("/")]) fail("PACK_UNSAFE_PATH", name);
    }
  }
  return files;
}

function crc32(data: Buffer): number {
  let table = crc32Table;
  if (!table) {
    table = new Int32Array(256);
    for (let n = 0; n < 256; n++) {
      let c = n;
      for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
      table[n] = c;
    }
    crc32Table = table;
  }
  let crc = 0xffffffff;
  for (const byte of data) crc = table[(crc ^ byte) & 0xff]! ^ (crc >>> 8);
  return (crc ^ 0xffffffff) >>> 0;
}

let crc32Table: Int32Array | null = null;

function tarFiles(data: Buffer, limits: ArchiveLimits): Record<string, string> {
  let raw: Buffer;
  try {
    raw = zlib.gunzipSync(data);
  } catch (error) {
    fail("PACK_INVALID_MANIFEST", String(error));
  }
  const files: Record<string, string> = {};
  let total = 0;
  let count = 0;
  for (let offset = 0; offset + 512 <= raw.length; ) {
    const block = raw.subarray(offset, offset + 512);
    if (block.every((byte) => byte === 0)) break;
    const name = block.subarray(0, 100).toString("utf8").replace(/\0.*$/, "");
    const size = parseInt(block.subarray(124, 136).toString("ascii").replace(/\0.*$/, "").trim() || "0", 8);
    const type = String.fromCharCode(block[156]!);
    if (type === "x" || type === "g") fail("PACK_UNSAFE_PATH", "pax extended header");
    const dataStart = offset + 512;
    count++;
    if (count > limits.maxEntries) fail("PACK_ARCHIVE_LIMIT_EXCEEDED");
    if (type === "0" || type === "\0") {
      const safe = safePath(name, limits);
      if (size > limits.maxEntryBytes) fail("PACK_ARCHIVE_LIMIT_EXCEEDED");
      const payload = raw.subarray(dataStart, dataStart + size);
      total += payload.length;
      if (total > limits.maxUnpackedBytes) fail("PACK_ARCHIVE_LIMIT_EXCEEDED");
      files[safe] = payload.toString("utf8");
    } else if (type === "5") {
      safePath(name.replace(/\/$/, ""), limits, true);
    } else {
      fail("PACK_UNSAFE_PATH", name);
    }
    offset = dataStart + Math.ceil(size / 512) * 512;
  }
  for (const name of Object.keys(files)) {
    const parts = name.split("/");
    for (let i = 1; i < parts.length; i++) {
      if (files[parts.slice(0, i).join("/")]) fail("PACK_UNSAFE_PATH", name);
    }
  }
  return files;
}

export function extractArtifact(
  catalogJson: string,
  wire: Buffer,
  sourceConfig: Record<string, any>,
  options: {
    limits?: Record<string, any>;
    decryptor?: string;
    validator?: string;
    hookCalls?: Record<string, number>;
  } = {},
): Record<string, string> {
  const limits = defaultLimits(options.limits);
  const hooks = options.hookCalls ?? {};
  let catalog: any;
  try {
    catalog = JSON.parse(canonicalizeJson(catalogJson));
  } catch (error) {
    if (error instanceof PackError) throw error;
    fail("PACK_INVALID_MANIFEST", String(error));
  }
  verifyEnvelope(catalog, sourceConfig, "catalog", {});
  const packs = catalog.packs ?? [];
  const artifact = packs[0]?.artifact ?? {};
  if (wire.length > limits.maxArchiveBytes) fail("PACK_ARCHIVE_LIMIT_EXCEEDED");
  if (artifact.size_bytes !== wire.length) fail("PACK_DIGEST_MISMATCH");
  if (crypto.createHash("sha256").update(wire).digest("hex") !== artifact.sha256) fail("PACK_DIGEST_MISMATCH");
  let payload = wire;
  if (artifact.encrypted) {
    if (!options.decryptor) fail("PACK_DECRYPTION_REQUIRED");
    hooks.decryptor = (hooks.decryptor ?? 0) + 1;
    if (options.decryptor !== "xor_byte") fail("PACK_DECRYPTION_FAILED");
    payload = Buffer.from(wire.map((byte) => byte ^ 90));
    if (payload.length > limits.maxPlaintextBytes) fail("PACK_ARCHIVE_LIMIT_EXCEEDED");
    if (artifact.plaintext_sha256 && crypto.createHash("sha256").update(payload).digest("hex") !== artifact.plaintext_sha256) fail("PACK_DIGEST_MISMATCH");
  }
  if (options.validator) {
    hooks.validator = (hooks.validator ?? 0) + 1;
    if (options.validator === "reject" || options.validator === "throw") fail("PACK_CONTENT_INVALID");
  }
  if (artifact.format === "json") {
    if (payload.length > limits.maxEntryBytes) fail("PACK_ARCHIVE_LIMIT_EXCEEDED");
    const text = payload.toString("utf8");
    canonicalizeJson(text);
    const document = JSON.parse(text);
    if (document && typeof document === "object" && "signature" in document) {
      verifyEnvelope(document, sourceConfig, "pack", {});
    }
    return { "payload.json": text };
  }
  if (artifact.format === "zip") return zipFiles(payload, limits);
  if (artifact.format === "tar.gz" || artifact.format === "tgz") return tarFiles(payload, limits);
  fail("PACK_INVALID_MANIFEST", `unsupported format ${artifact.format}`);
}
