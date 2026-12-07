#!/usr/bin/env node
import { createHash, createPrivateKey, createPublicKey, sign, verify } from "node:crypto";
import { mkdir, readFile, writeFile } from "node:fs/promises";
import { dirname } from "node:path";
import { fileURLToPath } from "node:url";

const root = new URL("../", import.meta.url);
const packId = "acme/prompts-core";
const now = "2026-12-07T12:00:00Z";
const invalid = "PACK_INVALID_MANIFEST";
const signatureInvalid = "PACK_SIGNATURE_INVALID";
const unsafe = "PACK_UNSAFE_PATH";
const limit = "PACK_ARCHIVE_LIMIT_EXCEEDED";
const mismatch = "PACK_DIGEST_MISMATCH";
const expired = "PACK_MANIFEST_EXPIRED";
const rollback = "PACK_ROLLBACK_DETECTED";
const conflict = "PACK_SEQUENCE_CONFLICT";
const consent = "PACK_CONSENT_REQUIRED";
const revoked = "PACK_REVOKED";
const stale = "PACK_STALE_CANDIDATE";
const notFound = "PACK_NOT_FOUND";
const sha256 = (bytes) => createHash("sha256").update(bytes).digest("hex");
const b64 = (bytes) => Buffer.from(bytes).toString("base64");

function canonical(value) {
  if (Array.isArray(value)) return "[" + value.map(canonical).join(",") + "]";
  if (value === null || typeof value !== "object") return JSON.stringify(value);
  return "{" + Object.keys(value).sort().map((key) =>
    JSON.stringify(key) + ":" + canonical(value[key])
  ).join(",") + "}";
}

// TEST-ONLY — NEVER USE IN PRODUCTION. The seeds are public and reproducible.
const keys = Object.fromEntries(["active", "rotation", "revoked", "untrusted"].map((kid) => {
  const seed = createHash("sha256").update("apcore-packs-conformance/v1/" + kid).digest();
  const key = createPrivateKey({
    key: Buffer.concat([Buffer.from("302e020100300506032b657004220420", "hex"), seed]),
    format: "der",
    type: "pkcs8",
  });
  const publicJwk = { ...createPublicKey(key).export({ format: "jwk" }), alg: "Ed25519", kid };
  return [kid, { key, publicJwk }];
}));

const source = {
  source_id: "official",
  catalog_url: "https://packs.example.test/stable/catalog.json",
  public_keys: ["active", "rotation", "revoked"].map((id) => keys[id].publicJwk),
  revoked_key_ids: ["revoked"],
  channel: "stable",
  scope: "global",
};

function signingBytes(unsigned, kid, role, config) {
  const prefix = [config.purpose_prefix ?? "apcore-packs", role, "v1", config.scope ?? "default", kid];
  return Buffer.from(prefix.join("/") + "\n" + canonical(unsigned));
}

function signed(unsigned, { kid = "active", role = "catalog", config = source } = {}) {
  const signature = sign(null, signingBytes(unsigned, kid, role, config), keys[kid].key);
  return { ...unsigned, signature: { alg: "Ed25519", key_id: kid, sig: b64(signature) } };
}

const payloads = {
  first: '{"prompt":"first"}\n',
  second: '{"prompt":"second"}\n',
};

function artifact(format, bytes, options = {}) {
  return {
    format,
    path: "artifacts/fixture." + (format === "tar.gz" ? "tar.gz" : format),
    sha256: sha256(bytes),
    size_bytes: Buffer.byteLength(bytes),
    encrypted: false,
    ...options,
  };
}

function entry(changes = {}, payload = "first") {
  return {
    id: packId,
    publisher_id: "acme",
    kind: "prompt-pack",
    version: "1.0.0",
    sequence: 10,
    compat_range: ">=0.2.0 <1.0.0",
    issued_at: "2026-12-06T00:00:00Z",
    expires_at: "2027-01-05T00:00:00Z",
    artifact: artifact("json", payloads[payload], { path: "artifacts/" + payload + ".json" }),
    permissions: [],
    ...changes,
  };
}

function catalog(changes = {}) {
  return {
    schema_version: "1.0",
    source_id: "official",
    channel: "stable",
    scope: "global",
    sequence: 20,
    issued_at: "2026-12-06T00:00:00Z",
    expires_at: "2026-12-20T00:00:00Z",
    packs: [entry()],
    ...changes,
  };
}

function suite(title, cases, fields = {}) {
  return { version: "1.0.0", title, ...fields, cases };
}

function canonicalCases() {
  const vectors = [
    ["ascii_object", '{"z":2,"a":"hello"}', '{"a":"hello","z":2}'],
    ["utf16_key_order", '{"\uE000":3,"\u{1F600}":2,"A":1}', '{"A":1,"\u{1F600}":2,"\uE000":3}'],
    ["unicode_preserved", '{"text":"e\u0301\u00e9\u{1F600}"}', '{"text":"e\u0301\u00e9\u{1F600}"}'],
    ["escaped_controls", String.raw`["\u0000","\b","\t","\n","\f","\r","\u001f","\/","\\","\""]`,
      String.raw`["\u0000","\b","\t","\n","\f","\r","\u001f","/","\\","\""]`],
    ["nested", ' { "y": [null, true, {"b":1,"a":0}], "x":false } ', '{"x":false,"y":[null,true,{"a":0,"b":1}]}'],
    ["numeric_keys", '{"2":2,"10":10,"1":1}', '{"1":1,"10":10,"2":2}'],
    ["negative_zero", '[-0,-0.0,0e10]', '[0,0,0]'],
    ["ordinary_rounding", '[333333333.33333329,4.50,2e-3]', '[333333333.3333333,4.5,0.002]'],
    ["decimal_thresholds", '[1e-7,1e-6,1e20,1000000000000000000000]', '[1e-7,0.000001,100000000000000000000,1e+21]'],
    ["binary64_extremes", '[5e-324,1.7976931348623157e308]', '[5e-324,1.7976931348623157e+308]'],
    ["binary64_rounding", '[9007199254740991,9007199254740992,9007199254740993]', '[9007199254740991,9007199254740992,9007199254740992]'],
    ["depth_64", "[".repeat(64) + "0" + "]".repeat(64), "[".repeat(64) + "0" + "]".repeat(64)],
    ["literal", 'null', 'null'],
    ["duplicate_key", '{"a":1,"a":2}', null],
    ["escaped_duplicate_key", String.raw`{"a":1,"\u0061":2}`, null],
    ["nested_duplicate_key", '{"x":[{"a":1,"a":2}]}', null],
    ["lone_high_surrogate", String.raw`"\ud800"`, null],
    ["lone_low_surrogate_key", String.raw`{"\udfff":0}`, null],
    ["nan", '[NaN]', null],
    ["infinity", '[Infinity]', null],
    ["numeric_overflow", '[1e309]', null],
    ["trailing_comma", '[1,]', null],
    ["depth_65", "[".repeat(65) + "0" + "]".repeat(65), null],
  ];
  return suite("Strict JSON and RFC 8785 canonical bytes", vectors.map(([id, raw_json, expected_canonical]) => {
    if (expected_canonical !== null && canonical(JSON.parse(raw_json)) !== expected_canonical) {
      throw new Error("Canonical reference mismatch: " + id);
    }
    return {
      id, requirements: ["FR-PACK-001", "FR-PACK-002", "NFR-PACK-004"], raw_json,
      ...(expected_canonical === null ? { expected_error: invalid } : { expected_canonical }),
    };
  }));
}

function signatureCases() {
  const payload = { payload: "fixture" };
  const release = {
    schema_version: "1.0", channel: "stable", latest_version: "1.4.0",
    issued_at: "2026-12-01T00:00:00Z", expires_at: "2027-01-01T00:00:00Z",
  };
  const good = signed(catalog());
  const replaceSig = (changes) => ({ ...good, signature: { ...good.signature, ...changes } });
  const privateJwk = { ...keys.active.publicJwk, d: keys.active.key.export({ format: "jwk" }).d };
  const { scope: _sourceScope, ...unscopedSource } = source;
  const { scope: _catalogScope, ...unscopedCatalog } = catalog();
  const alphabet = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
  const nonCanonical = good.signature.sig.slice(0, 85) + alphabet[alphabet.indexOf(good.signature.sig[85]) + 1] + "==";
  const vectors = [
    ["valid_catalog", good],
    ["valid_rotation", signed(catalog(), { kid: "rotation" })],
    ["valid_pack", signed(payload, { role: "pack" }), null, "pack"],
    ["valid_release", signed(release, { role: "release" }), null, "release"],
    ["valid_default_scope", signed(unscopedCatalog, { config: unscopedSource }), null, "catalog", {}, unscopedSource],
    ["tampered_data", { ...good, sequence: 21 }, signatureInvalid],
    ["wrong_scope", good, signatureInvalid, "catalog", { scope: "other" }],
    ["wrong_role", good, signatureInvalid, "pack"],
    ["wrong_purpose", good, signatureInvalid, "catalog", { purpose_prefix: "another-prefix" }],
    ["unknown_key", signed(catalog(), { kid: "untrusted" }), "PACK_KEY_UNKNOWN"],
    ["revoked_key_in_public_set", signed(catalog(), { kid: "revoked" }), "PACK_KEY_REVOKED"],
    ["private_jwk", good, signatureInvalid, "catalog", { public_keys: [privateJwk] }],
    ["wrong_alg", replaceSig({ alg: "Ed448" }), signatureInvalid],
    ["bad_key_bytes", good, signatureInvalid, "catalog", { public_keys: [{ ...keys.active.publicJwk, x: "AA" }] }],
    ["unpadded_signature", replaceSig({ sig: good.signature.sig.slice(0, -2) }), signatureInvalid],
    ["wrong_signature_length", replaceSig({ sig: b64(Buffer.alloc(63)) }), signatureInvalid],
    ["base64_nonzero_padding_bits", replaceSig({ sig: nonCanonical }), signatureInvalid],
    ["base64_whitespace", replaceSig({ sig: good.signature.sig.slice(0, 1) + "\n" + good.signature.sig.slice(1) }), signatureInvalid],
  ];
  return suite("Ed25519 signing input and verification", vectors.map(
    ([id, envelope, expected_error, role = "catalog", source_overrides = {}, source_config]) => {
      const config = { ...(source_config ?? source), ...source_overrides };
      const { signature, ...unsigned } = envelope;
      const input = signingBytes(unsigned, signature.key_id, role, config);
      if (!expected_error && !verify(null, input, keys[signature.key_id].key, Buffer.from(signature.sig, "base64"))) {
        throw new Error("Invalid positive signature fixture: " + id);
      }
      return {
        id, requirements: ["FR-PACK-002", "NFR-PACK-004", ...(role === "release" ? ["FR-PACK-007"] : [])],
        role, ...(source_config ? { source_config } : {}), source_overrides, envelope,
        ...(expected_error ? { expected_error } : { expected_signing_input_base64: b64(input) }),
      };
    },
  ), { source_config: source, notice: "Fixed Ed25519 test seeds. Never use these keys outside tests." });
}

const check = (catalog_ref, expect, fields = {}) => ({ op: "check", catalog_ref, ...fields, expect });
const stage = (candidate, expect = {}, fields = {}) => ({ op: "stage", candidate, ...fields, expect });
const select = (op, sequence, expect = {}, opts = {}) => ({ op, pack_id: packId, sequence, ...opts, expect });
const selectVersion = (sequence, expect = {}, opts = {}) => select("activate", sequence, expect, opts);
const snapshot = (expect = {}, opts = {}) => ({ op: "snapshot", pack_ids: [packId], ...opts, expect });
const release = (lease) => ({ op: "release", lease, expect: {} });
const error = (code, fields = {}) => ({ error: code, ...fields });

function catalogResources() {
  const next = entry({ version: "1.1.0", sequence: 11 }, "second");
  const sameDigest = entry({ version: "1.1.0", sequence: 11 });
  const oldPermission = entry({ permissions: ["workspace:read"] });
  const make = (name, value, options) => [name, JSON.stringify(signed(value, options))];
  const revokedPacks = [{ id: packId, version: "1.0.0", reason: "Fixture retirement", revoked_at: now }];
  const revocations = { sequence: 21, packs: [], revoked_packs: revokedPacks };
  const resources = Object.fromEntries([
    make("base", catalog()),
    make("base_resigned", catalog(), { kid: "rotation" }),
    make("next", catalog({ sequence: 21, packs: [next] })),
    make("next_same_digest", catalog({ sequence: 21, packs: [sameDigest] })),
    make("same_catalog_sequence_changed", catalog({ expires_at: "2026-12-21T00:00:00Z" })),
    make("same_entry_sequence_changed", catalog({ sequence: 21, packs: [oldPermission] })),
    make("lower_catalog", catalog({ sequence: 19 })),
    make("lower_entry", catalog({ sequence: 21, packs: [entry({ sequence: 9 })] })),
    make("omits_entry", catalog({ sequence: 21, packs: [] })),
    make("revokes_base", catalog(revocations)),
    make("revokes_other_digest", catalog({
      ...revocations, revoked_packs: [{ ...revokedPacks[0], sha256: "a".repeat(64) }],
    })),
    make("revokes_base_and_offers_next", catalog({ ...revocations, packs: [next] })),
    make("after_revocation_omits_entry", catalog({ sequence: 22, packs: [] })),
    make("base_requires_consent", catalog({ packs: [oldPermission] })),
    make("incompatible", catalog({ sequence: 21, packs: [entry({ compat_range: ">=2.0.0" })] })),
    make("prerelease_comparator", catalog({ packs: [entry({ compat_range: ">=0.2.0-rc.1 <1.0.0" })] })),
    make("catalog_invalid_window", catalog({ issued_at: now, expires_at: now })),
    make("entry_expired", catalog({ packs: [entry({ expires_at: "2026-12-07T11:58:59Z" })] })),
    make("entry_future", catalog({ packs: [entry({ issued_at: "2026-12-07T12:01:01Z" })] })),
    make("other_source", catalog({ source_id: "partner" })),
    make("preview", catalog({ channel: "preview" })),
    make("other_scope", catalog({ scope: "other" })),
    make("namespace_mismatch", catalog({ packs: [entry({ publisher_id: "other" })] })),
    make("duplicate_pack_id", catalog({ packs: [entry(), next] })),
    make("unknown_field", catalog({ unexpected: true })),
    make("max_sequence", catalog({ sequence: Number.MAX_SAFE_INTEGER, packs: [entry({ sequence: 0 })] })),
    make("missing_plaintext_digest", catalog({
      packs: [entry({ artifact: { ...entry().artifact, encrypted: true } })],
    })),
  ]);
  // Sign the parsed binary64 value and retain the original wire token for schema checks.
  // Losing the raw token would turn these inputs into valid integers.
  const base = catalog({ sequence: 1, packs: [] });
  resources.catalog_fraction_rounded = JSON.stringify(signed(base)).replace('"sequence":1', '"sequence":1.0000000000000001');
  const rounded = catalog({ packs: [entry({ sequence: 1 })] });
  resources.pack_fraction_rounded = JSON.stringify(signed(rounded)).replace('"sequence":1,', '"sequence":1.0000000000000001,');
  const tooLarge = catalog({ sequence: 9007199254740992, packs: [] });
  resources.catalog_unsafe_integer = JSON.stringify(signed(tooLarge)).replace('"sequence":9007199254740992', '"sequence":9007199254740993');
  const size = catalog({ packs: [entry({ artifact: { ...entry().artifact, size_bytes: 0 } })] });
  resources.size_fraction_rounded = JSON.stringify(signed(size)).replace('"size_bytes":0', '"size_bytes":1e-400');
  return resources;
}

const catalogJson = catalogResources();
const firstDigest = sha256(payloads.first);
const secondDigest = sha256(payloads.second);
const baseUnsignedDigest = sha256(canonical(catalog()));
const entryDigest = sha256(canonical(entry()));

const baseCheck = (fields = {}) => check("base", { candidate_sequence: 10 }, { save_candidate: "first", ...fields });
const nextCheck = (catalog_ref = "next") => check(catalog_ref, { candidate_sequence: 11 }, { save_candidate: "next" });
const installed = () => [baseCheck(), stage("first"), selectVersion(10, { selected_sequence: 10 })];
const upgraded = (catalog_ref = "next") => [...installed(), nextCheck(catalog_ref), stage("next"), selectVersion(11)];
const checkTime = (now_utc) => ({ op: "set_clock", now_utc });
const policyCase = (id, steps, overrides = {}) => ({
  id, requirements: ["FR-PACK-001", "FR-PACK-003"], ...overrides, steps,
});

function policyCases() {
  const vectors = [
    policyCase("commit_verified_catalog_and_entry", [check("base", {
      candidate_sequence: 10, candidate_action: "install", catalog_sequence: 20,
      catalog_unsigned_sha256: baseUnsignedDigest, entry_sequence: 10, entry_sha256: entryDigest,
    })]),
    policyCase("same_catalog_is_idempotent", [baseCheck(), check("base", { candidate_sequence: 10, watermarks_unchanged: true })]),
    policyCase("resigning_same_catalog_is_idempotent", [baseCheck(), check("base_resigned", {
      candidate_sequence: 10, watermarks_unchanged: true, catalog_unsigned_sha256: baseUnsignedDigest,
    })]),
    policyCase("higher_catalog_and_pack", [baseCheck(), check("next", { catalog_sequence: 21, entry_sequence: 11 })]),
    policyCase("lower_catalog_rejected", [baseCheck(), check("lower_catalog", error(rollback, { index_unchanged: true }))]),
    policyCase("lower_pack_rejects_catalog_commit", [baseCheck(), check("lower_entry", error(rollback, { index_unchanged: true }))]),
    policyCase("catalog_equivocation", [baseCheck(), check("same_catalog_sequence_changed", error(conflict, { index_unchanged: true }))]),
    policyCase("entry_permissions_equivocation", [baseCheck(), check("same_entry_sequence_changed", error(conflict, { index_unchanged: true }))]),
    policyCase("omitting_pack_preserves_watermark", [baseCheck(), check("omits_entry", { candidate_count: 0, entry_sequence: 10 })]),
    policyCase("different_source_context", [check("other_source", error(invalid))]),
    policyCase("stable_rejects_preview_catalog", [check("preview", error(invalid))]),
    policyCase("different_scope_context", [check("other_scope", error(invalid))]),
    policyCase("publisher_id_namespace_mismatch", [check("namespace_mismatch", error(invalid))]),
    policyCase("publisher_allowlist", [check("base", {
      candidate_count: 0, diagnostic_error: "PACK_NAMESPACE_DENIED", catalog_sequence: 20,
    })], { source_overrides: { allowed_namespaces: ["another"] } }),
    policyCase("catalog_duplicate_pack_id", [check("duplicate_pack_id", error(invalid))]),
    policyCase("catalog_unknown_field", [check("unknown_field", error(invalid))]),
    policyCase("catalog_invalid_window", [check("catalog_invalid_window", error(invalid))]),
    policyCase("catalog_before_issued_boundary", [checkTime("2026-12-05T23:58:59Z"), check("base", error(expired))]),
    policyCase("catalog_issued_boundary_inclusive", [checkTime("2026-12-05T23:59:00Z"), check("base", { candidate_sequence: 10 })]),
    policyCase("catalog_expiry_boundary_inclusive", [checkTime("2026-12-20T00:01:00Z"), check("base", { candidate_sequence: 10 })]),
    policyCase("catalog_after_expiry_boundary", [checkTime("2026-12-20T00:01:01Z"), check("base", error(expired))]),
    policyCase("out_of_window_entry_still_advances_watermark", [check("entry_expired", {
      entry_sequence: 10, candidate_count: 0, diagnostic_error: expired,
    })]),
    policyCase("entry_not_yet_valid", [check("entry_future", { candidate_count: 0, diagnostic_error: expired })]),
    policyCase("incompatible_host_still_advances_watermark", [check("incompatible", {
      catalog_sequence: 21, entry_sequence: 10, candidate_count: 0, diagnostic_error: "PACK_INCOMPATIBLE_HOST",
    })]),
    policyCase("prerelease_requires_explicit_same_tuple", [check("base", { candidate_count: 0, diagnostic_error: "PACK_INCOMPATIBLE_HOST" })],
      { manager_options: { host_api_version: "0.2.0-rc.2" } }),
    policyCase("prerelease_allowed_by_comparator", [check("prerelease_comparator", { candidate_sequence: 10 })],
      { manager_options: { host_api_version: "0.2.0-rc.2" } }),
    policyCase("exact_maximum_sequence_and_zero_sequence", [check("max_sequence", { catalog_sequence: Number.MAX_SAFE_INTEGER, candidate_sequence: 0 })]),
    ...["catalog_unsafe_integer", "catalog_fraction_rounded", "pack_fraction_rounded", "size_fraction_rounded", "missing_plaintext_digest"]
      .map((id) => policyCase(id, [check(id, error(invalid))])),
    policyCase("first_install_requires_consent", [
      check("base_requires_consent", { candidate_requires_consent: true, added_permissions: ["workspace:read"] }, { save_candidate: "first" }),
      stage("first"), selectVersion(10, error(consent)), selectVersion(10, { selected_sequence: 10 }, { consent_granted: true }),
    ]),
    policyCase("rollback_rechecks_permission_diff", [
      check("base_requires_consent", {}, { save_candidate: "first" }), stage("first"),
      selectVersion(10, {}, { consent_granted: true }), nextCheck(), stage("next"), selectVersion(11),
      select("rollback", 10, error(consent)), select("rollback", 10, { selected_sequence: 10, entry_sequence: 11 }, { consent_granted: true }),
    ]),
    policyCase("source_pin_survives_disable_and_prune", [
      ...installed(), { op: "disable", pack_id: packId, expect: {} }, { op: "prune", expect: { absent_digests: [firstDigest] } },
      check("other_source", { candidate_count: 0, diagnostic_error: "PACK_SOURCE_CONFLICT" }, { source_id: "partner" }),
    ]),
  ];
  return suite("Packs catalog policy and acceptance windows", vectors, {
    now_utc: now,
    host_api_version: "0.2.0",
    sources: [source, { ...source, source_id: "partner", catalog_url: "https://partner.example.test/stable/catalog.json" }],
    catalog_json: catalogJson,
    artifacts_utf8: Object.fromEntries(Object.entries(payloads).map(([name, contents]) => ["artifacts/" + name + ".json", contents])),
  });
}

function crc32(bytes) {
  let crc = 0xffffffff;
  for (const byte of bytes) {
    crc ^= byte;
    for (let bit = 0; bit < 8; bit++) {
      crc = (crc >>> 1) ^ ((crc & 1) ? 0xedb88320 : 0);
    }
  }
  return (crc ^ 0xffffffff) >>> 0;
}

// A final stored Deflate block suffices for the miniature archives and
// keeps fixture bytes independent of the zlib version on the generator host.
function storedDeflate(bytes) {
  if (bytes.length > 65535) throw new Error("Fixture exceeds one stored block");
  const header = Buffer.from([1, 0, 0, 0, 0]);
  header.writeUInt16LE(bytes.length, 1);
  header.writeUInt16LE(0xffff - bytes.length, 3);
  return Buffer.concat([header, bytes]);
}

function gzip(bytes) {
  const trailer = Buffer.alloc(8);
  trailer.writeUInt32LE(crc32(bytes), 0);
  trailer.writeUInt32LE(bytes.length, 4);
  return Buffer.concat([Buffer.from("1f8b08000000000000ff", "hex"), storedDeflate(bytes), trailer]);
}

function ustar(entries) {
  const blocks = [];
  for (const { name, contents = "", type = "0", link = "" } of entries) {
    const bytes = Buffer.from(contents);
    const header = Buffer.alloc(512);
    const octal = (offset, length, value) => header.write(value.toString(8).padStart(length - 1, "0"), offset, length - 1, "ascii");
    header.write(name, 0, 100);
    octal(100, 8, type === "5" ? 0o755 : 0o644);
    octal(108, 8, 0);
    octal(116, 8, 0);
    octal(124, 12, bytes.length);
    octal(136, 12, 0);
    header.fill(0x20, 148, 156);
    header.write(type, 156, 1, "ascii");
    header.write(link, 157, 100);
    header.write("ustar\0", 257, 6, "ascii");
    header.write("00", 263, 2, "ascii");
    header.write(header.reduce((sum, byte) => sum + byte, 0).toString(8).padStart(6, "0") + "\0 ", 148, 8, "ascii");
    blocks.push(header, bytes, Buffer.alloc((512 - bytes.length % 512) % 512));
  }
  return gzip(Buffer.concat([...blocks, Buffer.alloc(1024)]));
}

function zip(entries, { disk = 0, zip64 = false } = {}) {
  const local = [];
  const central = [];
  let localOffset = 0;
  for (const record of entries) {
    const {
      name, contents = "", flags = 0x800, method = 0, mode = 0o100644,
      extra = Buffer.alloc(0), local_name = name, local_flags = flags, local_method = method,
    } = record;
    const centralName = Buffer.from(name);
    const localName = Buffer.from(local_name);
    const bytes = Buffer.from(contents);
    const compressed = method === 8 ? storedDeflate(bytes) : bytes;
    const checksum = record.crc ?? crc32(bytes);
    const decodedSize = record.decoded_size ?? bytes.length;
    const localHeader = Buffer.alloc(30);
    localHeader.writeUInt32LE(0x04034b50, 0);
    localHeader.writeUInt16LE(20, 4);
    localHeader.writeUInt16LE(local_flags, 6);
    localHeader.writeUInt16LE(local_method, 8);
    localHeader.writeUInt16LE(0x21, 12);
    localHeader.writeUInt32LE(record.local_crc ?? checksum, 14);
    localHeader.writeUInt32LE(compressed.length, 18);
    localHeader.writeUInt32LE(record.local_size ?? decodedSize, 22);
    localHeader.writeUInt16LE(localName.length, 26);
    localHeader.writeUInt16LE(extra.length, 28);
    local.push(localHeader, localName, extra, compressed);

    const centralHeader = Buffer.alloc(46);
    centralHeader.writeUInt32LE(0x02014b50, 0);
    centralHeader.writeUInt16LE(0x314, 4);
    centralHeader.writeUInt16LE(20, 6);
    centralHeader.writeUInt16LE(flags, 8);
    centralHeader.writeUInt16LE(method, 10);
    centralHeader.writeUInt16LE(0x21, 14);
    centralHeader.writeUInt32LE(checksum, 16);
    centralHeader.writeUInt32LE(compressed.length, 20);
    centralHeader.writeUInt32LE(decodedSize, 24);
    centralHeader.writeUInt16LE(centralName.length, 28);
    centralHeader.writeUInt16LE(extra.length, 30);
    centralHeader.writeUInt32LE((mode << 16) >>> 0, 38);
    centralHeader.writeUInt32LE(localOffset, 42);
    central.push(centralHeader, centralName, extra);
    localOffset += localHeader.length + localName.length + extra.length + compressed.length;
  }
  const directory = Buffer.concat(central);
  const end = Buffer.alloc(22);
  end.writeUInt32LE(0x06054b50, 0);
  end.writeUInt16LE(disk, 4);
  end.writeUInt16LE(entries.length, 8);
  end.writeUInt16LE(zip64 ? 0xffff : entries.length, 10);
  end.writeUInt32LE(directory.length, 12);
  end.writeUInt32LE(localOffset, 16);
  return Buffer.concat([...local, directory, end]);
}

function archiveCase(id, format, bytes, { files, expected_error, artifact_overrides = {}, ...extra }) {
  const metadata = artifact(format, bytes, artifact_overrides);
  const signedCatalog = signed(catalog({ packs: [entry({ artifact: metadata })] }));
  if ((files === undefined) === (expected_error === undefined)) {
    throw new Error("Archive case requires files or an expected error: " + id);
  }
  const exercisesHook = metadata.encrypted || extra.decryptor !== undefined || extra.validator !== undefined;
  return {
    id, requirements: ["FR-PACK-004", ...(exercisesHook ? ["FR-PACK-006"] : [])],
    catalog_json: JSON.stringify(signedCatalog),
    wire_base64: b64(bytes), ...extra,
    ...(expected_error ? { expected_error } : { expected_files_utf8: files }),
  };
}

function archiveCases() {
  const json = (id, bytes, expectations) => archiveCase(id, "json", bytes, expectations);
  const tar = (id, entries, expectations) => archiveCase(id, "tar.gz", ustar(entries), expectations);
  const zipCase = (id, entries, expectations, zipOptions) => archiveCase(id, "zip", zip(entries, zipOptions), expectations);
  const txt = { name: "readme.txt", contents: "hello\n" };
  const jsonBytes = payloads.first;
  // This XOR transform is for the host-hook fixture only.
  const cipher = Buffer.from(Buffer.from(jsonBytes).map((byte) => byte ^ 0x5a));
  const encrypted = { encrypted: true, plaintext_sha256: sha256(jsonBytes) };
  const xor = { kind: "xor_byte", value: 0x5a };
  const signedPayload = JSON.stringify(signed({ name: "fixture" }, { role: "pack" }));
  const wireLen = Buffer.byteLength(jsonBytes);
  const cases = [
    json("json_preserves_wire_bytes", jsonBytes, { files: { "payload.json": jsonBytes } }),
    json("json_signed_payload", signedPayload, { files: { "payload.json": signedPayload } }),
    json("json_wrong_signature_role", JSON.stringify(signed({ name: "fixture" })), { expected_error: signatureInvalid }),
    json("json_duplicate_key", '{"a":1,"a":2}', { expected_error: invalid }),
    json("json_at_entry_and_unpacked_limits", jsonBytes, {
      limits: { max_entry_bytes: wireLen, max_unpacked_bytes: wireLen }, files: { "payload.json": jsonBytes },
    }),
    json("json_entry_limit_plus_one", jsonBytes, { limits: { max_entry_bytes: wireLen - 1 }, expected_error: limit }),
    json("wire_limit_plus_one", jsonBytes, { limits: { max_archive_bytes: wireLen - 1 }, expected_error: limit }),
    json("wire_size_mismatch", jsonBytes, { artifact_overrides: { size_bytes: wireLen - 1 }, expected_error: mismatch }),
    json("configured_bound_precedes_signed_size", jsonBytes, {
      limits: { max_archive_bytes: wireLen - 1 }, artifact_overrides: { size_bytes: wireLen - 1 }, expected_error: limit,
    }),
    json("wire_digest_mismatch_precedes_decryption", cipher, {
      artifact_overrides: { ...encrypted, sha256: "0".repeat(64) }, decryptor: xor,
      expected_hook_calls: { decryptor: 0 }, expected_error: mismatch,
    }),
    json("encrypted_exact_plaintext_limit", cipher, {
      artifact_overrides: encrypted, decryptor: xor, limits: { max_plaintext_bytes: wireLen },
      expected_hook_calls: { decryptor: 1 }, files: { "payload.json": jsonBytes },
    }),
    json("encrypted_without_hook", cipher, { artifact_overrides: encrypted, expected_error: "PACK_DECRYPTION_REQUIRED" }),
    json("encrypted_hook_failure", cipher, {
      artifact_overrides: encrypted, decryptor: { kind: "throw" },
      expected_error: "PACK_DECRYPTION_FAILED",
    }),
    json("encrypted_invalid_hook_return", cipher, {
      artifact_overrides: encrypted, decryptor: { kind: "invalid_return" },
      expected_error: "PACK_DECRYPTION_FAILED",
    }),
    json("encrypted_plaintext_cap", cipher, {
      artifact_overrides: encrypted, decryptor: xor, limits: { max_plaintext_bytes: wireLen - 1 },
      expected_error: limit,
    }),
    json("encrypted_plaintext_digest_mismatch", cipher, {
      artifact_overrides: { ...encrypted, plaintext_sha256: "0".repeat(64) }, decryptor: xor,
      validator: "accept", expected_hook_calls: { decryptor: 1, validator: 0 }, expected_error: mismatch,
    }),
    json("validator_accepts", jsonBytes, {
      validator: "accept", expected_hook_calls: { validator: 1 }, files: { "payload.json": jsonBytes },
    }),
    json("validator_rejects", jsonBytes, { validator: "reject", expected_error: "PACK_CONTENT_INVALID" }),
    json("validator_throws", jsonBytes, { validator: "throw", expected_error: "PACK_CONTENT_INVALID" }),
    tar("ustar_regular_and_directory", [{ name: "docs/", type: "5" }, { ...txt, name: "docs/readme.txt" }], {
      files: { "docs/readme.txt": txt.contents },
    }),
    tar("ustar_symlink_refused", [txt, { name: "link.txt", link: txt.name, type: "2" }], { expected_error: unsafe }),
    tar("ustar_hardlink_refused", [txt, { name: "link.txt", link: txt.name, type: "1" }], { expected_error: unsafe }),
    tar("ustar_pax_refused", [{ name: "pax.txt", type: "x" }, txt], { expected_error: unsafe }),
    tar("ustar_decompressed_budget", [txt], { limits: { max_entry_bytes: 5 }, expected_error: limit }),
    zipCase("zip32_store", [txt], { files: { "readme.txt": txt.contents } }),
    zipCase("zip32_deflate", [{ ...txt, method: 8 }], { files: { "readme.txt": txt.contents } }),
    zipCase("zip32_nfc_utf8", [{ ...txt, name: "caf\u00e9.txt" }], { files: { "caf\u00e9.txt": txt.contents } }),
    zipCase("zip32_ascii_unflagged", [{ ...txt, flags: 0 }], { files: { "readme.txt": txt.contents } }),
    zipCase("zip32_utf8_requires_flag", [{ ...txt, flags: 0, name: "caf\u00e9.txt" }], { expected_error: unsafe }),
    zipCase("zip_crc_disagreement", [{ ...txt, local_crc: 1 }], { expected_error: invalid }),
    zipCase("zip_size_disagreement", [{ ...txt, local_size: 1 }], { expected_error: invalid }),
    zipCase("zip_flags_disagreement", [{ ...txt, local_flags: 0 }], { expected_error: invalid }),
    zipCase("zip_local_filename_disagreement", [{ ...txt, local_name: "another.txt" }], { expected_error: unsafe }),
    zipCase("zip_crc_mismatch_after_decode", [{ ...txt, crc: 1 }], { expected_error: mismatch }),
    zipCase("zip_decoded_size_too_small", [{ ...txt, method: 8, decoded_size: 5 }], { expected_error: mismatch }),
    zipCase("zip_decoded_size_exceeds_configured_limit", [{ ...txt, method: 8, decoded_size: 5 }], {
      limits: { max_entry_bytes: 5 }, expected_error: limit,
    }),
    zipCase("zip_aggregate_limit", [txt, { ...txt, name: "other.txt" }], { limits: { max_unpacked_bytes: 11 }, expected_error: limit }),
    zipCase("zip_entry_count_limit", [txt, { ...txt, name: "other.txt" }], { limits: { max_entries: 1 }, expected_error: limit }),
    zipCase("zip_encryption_flag", [{ ...txt, flags: 0x801 }], { expected_error: invalid }),
    zipCase("zip_data_descriptor_flag", [{ ...txt, flags: 0x808 }], { expected_error: invalid }),
    zipCase("zip_unsupported_method", [{ ...txt, method: 12 }], { expected_error: invalid }),
    zipCase("zip64_marker", [txt], { expected_error: invalid }, { zip64: true }),
    zipCase("zip_multidisk", [txt], { expected_error: invalid }, { disk: 1 }),
    zipCase("zip_unix_symlink", [{ ...txt, mode: 0o120777 }], { expected_error: unsafe }),
    zipCase("zip_case_folded_implicit_directory", [
      { ...txt, name: "Docs/a.txt" }, { ...txt, name: "docs/b.txt" },
    ], { expected_error: unsafe }),
    zipCase("zip_duplicate_file", [txt, txt], { expected_error: unsafe }),
    zipCase("zip_file_directory_collision", [txt, { ...txt, name: "readme.txt/child.txt" }], { expected_error: unsafe }),
    zipCase("zip_windows_path_at_budget", [txt], {
      platforms: ["win32"], windows_package_file_path_units: 240, files: { "readme.txt": txt.contents },
    }),
    zipCase("zip_windows_path_over_budget", [txt], {
      platforms: ["win32"], windows_package_file_path_units: 241, expected_error: unsafe,
    }),
    zipCase("zip_default_extension_allowlist", [{ ...txt, name: "sample.csv" }], { expected_error: unsafe }),
    zipCase("zip_custom_extension_allowlist", [{ ...txt, name: "sample.CSV" }], {
      allowed_extensions: [".csv"], files: { "sample.CSV": txt.contents },
    }),
  ];
  for (const [id, name] of [
    ["dot_segment", "docs/./a.txt"], ["traversal", "../outside.txt"], ["absolute", "/absolute.txt"],
    ["drive", "C:/file.txt"], ["unc", "//server/share.txt"], ["backslash", "docs\\a.txt"],
    ["invalid_utf8", Buffer.from([0xff, 0x2e, 0x74, 0x78, 0x74])], ["null", "a\0.txt"],
    ["non_nfc", "cafe\u0301.txt"], ["reserved_device", "docs/CON.json"], ["root_marker", ".Complete/child.txt"],
    ["trailing_dot", "docs./a.txt"], ["trailing_space", "docs /a.txt"], ["illegal_char", "a?.txt"],
    ["path_too_deep", "d/".repeat(16) + "a.txt"], ["path_too_long", "a".repeat(177) + ".txt"],
  ]) {
    cases.push(zipCase("zip_path_" + id, [{ ...txt, name }], { expected_error: unsafe }));
  }
  return suite("Archive, integrity, quarantine, and host hooks", cases, {
    source_config: source, now_utc: now, host_api_version: "0.2.0",
  });
}

function lifecycleCases() {
  const disable = { op: "disable", pack_id: packId, expect: { selected_sequence: null } };
  const prune = (expect = {}, fields = {}) => ({ op: "prune", ...fields, expect });
  const restart = (manager_options = {}, source_overrides = {}) => ({ op: "restart", manager_options, source_overrides });
  const scenario = (id, steps, fields = {}) => ({
    id, requirements: ["FR-PACK-005"], ...fields, steps,
  });
  return suite("Packs installation and snapshot lifecycle", [
    scenario("staged_is_not_selected_after_restart", [
      baseCheck(), stage("first", { installed_sequences: [10], selected_sequence: null, present_digests: [firstDigest] }),
      restart(), snapshot(error(notFound)), selectVersion(10),
      snapshot({ snapshot_digests: [firstDigest], snapshot_stale: false }, { save_lease: "work" }), release("work"),
    ]),
    scenario("staging_update_leaves_selection_unchanged", [
      ...installed(), nextCheck(),
      stage("next", { selected_sequence: 10, installed_sequences: [10, 11] }),
    ]),
    scenario("empty_snapshot_creates_no_lease", [{ op: "snapshot", expect: { snapshot_digests: [], lease_count: 0 } }]),
    scenario("fabricated_candidate_rejected", [
      { op: "fabricate_candidate", save_candidate: "fake", pack_id: packId, sequence: 10 },
      stage("fake", error(stale, { network_requests: 0, package_count: 0 })),
    ]),
    scenario("foreign_candidate_rejected", [
      baseCheck(), { op: "open_peer", peer: "other" },
      stage("first", error(stale, { network_requests: 0 }), { manager: "other" }),
    ]),
    scenario("candidate_superseded_between_calls", [
      baseCheck(), nextCheck(), stage("first", error(stale, { network_requests: 0, absent_digests: [firstDigest] })),
    ]),
    scenario("catalog_changes_while_stage_is_in_flight", [
      baseCheck(), { op: "open_peer", peer: "other" },
      { op: "begin_stage", candidate: "first", barrier: "before_promotion_lock", save_operation: "downloaded" },
      check("next", { entry_sequence: 11 }, { manager: "other" }),
      { op: "finish_operation", operation: "downloaded", expect: error(stale, {
        selected_sequence: null, absent_digests: [firstDigest], quarantine_count: 0,
      }) },
    ]),
    scenario("revocation_commits_without_staging_and_survives_restart", [
      ...installed(),
      check("revokes_base", { candidate_count: 0, selected_sequence: 10, revoked_versions: ["1.0.0"] }),
      restart(), snapshot(error(revoked, { lease_count: 0 })),
      check("after_revocation_omits_entry", { revoked_versions: ["1.0.0"] }), snapshot(error(revoked)),
    ]),
    scenario("recognized_revoked_candidate_fails_as_revoked", [
      baseCheck(), check("revokes_base", { candidate_count: 0 }),
      stage("first", error(revoked, { network_requests: 0 })),
    ]),
    scenario("revocation_with_nonmatching_digest_leaves_selection_usable", [
      ...installed(), check("revokes_other_digest", { candidate_count: 0 }),
      snapshot({ snapshot_digests: [firstDigest] }, { save_lease: "work" }), release("work"),
    ]),
    scenario("existing_snapshot_survives_revocation_and_disable", [
      ...installed(), snapshot({ snapshot_digests: [firstDigest], lease_count: 1 }, { save_lease: "work" }),
      check("revokes_base", { selected_sequence: 10 }), disable,
      prune({ present_digests: [firstDigest], lease_count: 1 }), release("work"), release("work"),
      prune({ absent_digests: [firstDigest], lease_count: 0, revoked_versions: ["1.0.0"] }),
    ]),
    scenario("current_watermark_blocks_older_activation", [
      ...installed(), nextCheck(), stage("next"),
      selectVersion(10, error(rollback, { selected_sequence: 10 })),
      selectVersion(11, { selected_sequence: 11 }),
    ]),
    scenario("rollback_keeps_watermark", [
      ...upgraded(), select("rollback", 10, { selected_sequence: 10, entry_sequence: 11 }),
      selectVersion(10, error(rollback, { selected_sequence: 10 })),
      selectVersion(11, { selected_sequence: 11 }),
    ]),
    scenario("rollback_refuses_revoked_selection_target", [
      ...installed(), nextCheck("revokes_base_and_offers_next"), stage("next"), selectVersion(11),
      select("rollback", 10, error(revoked, { selected_sequence: 11 })),
    ]),
    scenario("distinct_sequences_share_one_digest", [
      ...upgraded("next_same_digest"),
      { op: "list", expect: { installed_sequences: [10, 11], selected_sequence: 11, present_digests: [firstDigest], package_count: 1 } },
      select("rollback", 10, { selected_sequence: 10, present_digests: [firstDigest] }),
    ]),
    scenario("snapshot_and_prune_across_managers", [
      ...installed(), { op: "open_peer", peer: "other" },
      snapshot({ snapshot_digests: [firstDigest], lease_count: 1 }, { save_lease: "work" }),
      nextCheck(), stage("next"), selectVersion(11),
      prune({ present_digests: [firstDigest, secondDigest] }, { manager: "other" }), release("work"),
      prune({ absent_digests: [firstDigest], present_digests: [secondDigest] }, { manager: "other" }),
    ]),
    scenario("snapshot_commits_lease_before_competing_prune", [
      ...installed(), { op: "open_peer", peer: "other" },
      { op: "begin_snapshot", pack_ids: [packId], barrier: "before_lease_index_replace", save_operation: "acquiring", save_lease: "work" },
      { op: "begin_prune", manager: "other", barrier: "waiting_for_store_lock", save_operation: "pruning" },
      { op: "finish_operation", operation: "acquiring", expect: { snapshot_digests: [firstDigest], lease_count: 1 } },
      { op: "finish_operation", operation: "pruning", expect: { present_digests: [firstDigest] } },
      disable, prune({ present_digests: [firstDigest] }), release("work"), prune({ absent_digests: [firstDigest] }),
    ]),
    scenario("caller_reference_preserves_disabled_package", [
      ...installed(), disable, prune({ present_digests: [firstDigest] }, { referenced_digests: [firstDigest] }),
      prune({ absent_digests: [firstDigest], entry_sequence: 10 }),
    ]),
    scenario("failed_snapshot_creates_no_partial_lease", [
      ...installed(), { op: "snapshot", pack_ids: [packId, "acme/missing"], expect: error(notFound, { lease_count: 0 }) },
    ]),
    scenario("stage_rechecks_catalog_expiry", [
      baseCheck(), checkTime("2026-12-20T00:01:01Z"), stage("first", error(expired, {
        absent_digests: [firstDigest], selected_sequence: null,
      })),
    ]),
    scenario("offline_strict_rejects_expired_entry", [
      ...installed(), restart({ offline: true }), checkTime("2027-01-05T00:01:01Z"),
      snapshot(error(expired, { network_requests: 0 })),
    ]),
    scenario("offline_stale_policy_keeps_verified_selection", [
      ...installed(), restart({ offline: true, offline_policy: "allow_stale_offline" }), checkTime("2027-01-05T00:01:01Z"),
      snapshot({ snapshot_stale: true, network_requests: 0 }, { save_lease: "work" }), release("work"),
    ]),
    scenario("past_catalog_expiry_entry_still_valid_locally", [
      ...installed(), checkTime("2026-12-20T00:01:01Z"),
      snapshot({ snapshot_stale: false, network_requests: 0 }, { save_lease: "work" }), release("work"),
    ]),
    scenario("restart_rechecks_current_key_revocations", [
      baseCheck(), stage("first"), restart({}, { revoked_key_ids: ["revoked", "active"] }),
      selectVersion(10, error("PACK_KEY_REVOKED", { selected_sequence: null, network_requests: 0 })),
    ]),
    scenario("restage_same_sequence_records_rotated_signature", [
      ...installed(), check("base_resigned", { candidate_action: "current" }, { save_candidate: "rotated" }),
      stage("rotated", { package_count: 1, selected_sequence: 10, evidence_key_id: "rotation" }),
      restart({}, { revoked_key_ids: ["revoked", "active"] }),
      snapshot({ snapshot_digests: [firstDigest], network_requests: 0 }, { save_lease: "work" }), release("work"),
    ]),
    scenario("offline_check_does_not_fetch", [
      baseCheck(), restart({ offline: true }), check("base", error("PACK_DOWNLOAD_FAILED", { network_requests: 0 })),
    ], { requirements: ["FR-PACK-005", "NFR-PACK-002"] }),
    scenario("corrupt_index_fails_closed_without_overwrite", [
      ...installed(), { op: "write_index", raw_json: '{"schema_version":' },
      { op: "list", expect: error("PACK_INDEX_CORRUPTED", { index_bytes_unchanged: true }) },
      check("next", error("PACK_INDEX_CORRUPTED", { index_bytes_unchanged: true, network_requests: 0 })),
      prune(error("PACK_INDEX_CORRUPTED", { present_digests: [firstDigest] })),
    ]),
    scenario("unknown_index_schema_fails_closed", [
      ...installed(), { op: "set_index_schema_version", schema_version: "999" },
      snapshot(error("PACK_INDEX_CORRUPTED", { index_bytes_unchanged: true, present_digests: [firstDigest] })),
    ]),
    scenario("abandoned_lock_requires_quiescent_recovery", [
      ...installed(), { op: "abandon_lock", age_seconds: 86400 },
      restart({ lock_timeout_ms: 25 }),
      snapshot(error("PACK_LOCK_TIMEOUT", { lock_unchanged: true })),
      { op: "quiescent_recovery" },
      snapshot({ snapshot_digests: [firstDigest] }, { save_lease: "work" }), release("work"),
    ]),
    scenario("orphan_after_promotion_is_prunable", [
      ...installed(), nextCheck(),
      { op: "crash_stage", candidate: "next", barrier: "after_promotion_before_index_replace" },
      restart(), { op: "list", expect: { selected_sequence: 10, installed_sequences: [10], present_digests: [firstDigest, secondDigest] } },
      { op: "quiescent_recovery" }, prune({ present_digests: [firstDigest], absent_digests: [secondDigest] }),
    ], { requirements: ["FR-PACK-005", "NFR-PACK-003"] }),
    scenario("crash_after_activation_replace_preserves_new_selection", [
      ...installed(), nextCheck(), stage("next"),
      { op: "crash_activate", pack_id: packId, sequence: 11, barrier: "after_index_replace_before_unlock" },
      restart(), { op: "list", expect: { selected_sequence: 11, installed_sequences: [10, 11] } },
      { op: "quiescent_recovery" },
      snapshot({ snapshot_digests: [secondDigest] }, { save_lease: "work" }), release("work"),
    ], { requirements: ["FR-PACK-005", "NFR-PACK-003"] }),
    scenario("crashed_job_retains_durable_lease", [
      ...installed(), snapshot({ lease_count: 1 }, { save_lease: "work" }),
      { op: "crash_job", lease: "work" }, restart(), disable,
      prune({ present_digests: [firstDigest], lease_count: 1 }),
      { op: "quiescent_recovery", abandon_leases: ["work"] },
      prune({ absent_digests: [firstDigest], lease_count: 0 }),
    ], { requirements: ["FR-PACK-005", "NFR-PACK-003"] }),
  ], {
    resources_from: "anti_rollback_and_window.json",
  });
}

function routingCases() {
  const routes = ["FR-REMOTE-001", "FR-REMOTE-002", "FR-REMOTE-003"];
  const calls = (remote, local, fallback) => ({ remote, local, fallback });
  const result = (id, input, executed_on, calls_observed, fallback_reason) => ({
    id, requirements: routes, input,
    expected: {
      output: executed_on + "-output",
      provenance: { target_requested: input.execution_target, executed_on, ...(fallback_reason ? { fallback_reason } : {}) },
      calls: calls_observed,
    },
  });
  const auto = (input = {}) => ({ execution_target: "auto", ...input });
  const fail = (id, input) => ({
    id, requirements: routes, input,
    expected: {
      propagate_remote_error: true,
      provenance: { target_requested: input.execution_target, executed_on: "remote" },
      calls: calls(1, 0, 0),
    },
  });
  const transport = (kind, dispatch_state = "unknown", fields = {}) => ({ kind, dispatch_state, ...fields });
  const http = (status) => transport("http", "possibly_dispatched", { status });
  return suite("Toolkit remote routing and safe fallback", [
    result("local_makes_no_network_request", { execution_target: "local" }, "local", calls(0, 1, 0)),
    result("remote_success", { execution_target: "remote" }, "remote", calls(1, 0, 0)),
    result("auto_remote_success", auto(), "remote", calls(1, 0, 0)),
    result("auto_offline", auto({ offline: true }), "fallback", calls(0, 0, 1), "offline_mode"),
    result("auto_endpoint_absent", auto({ endpoint_configured: false }), "fallback", calls(0, 0, 1), "no_remote_endpoint"),
    result("auto_dns_confirms_not_dispatched", auto({ remote_error: transport("dns", "not_dispatched") }),
      "fallback", calls(1, 0, 1), "transport_unreachable"),
    result("auto_timeout_repeatable", auto({ remote_error: transport("timeout"), repeatability: "safe_to_repeat" }),
      "fallback", calls(1, 0, 1), "transport_timeout"),
    result("auto_503_shared_deduplication", auto({ remote_error: http(503), repeatability: "shared_deduplication" }),
      "fallback", calls(1, 0, 1), "remote_unavailable"),
    fail("remote_only_propagates_transport", { execution_target: "remote", remote_error: transport("dns", "not_dispatched") }),
    fail("auto_timeout_unknown_dispatch", auto({ remote_error: transport("timeout") })),
    fail("auto_reset_unknown_dispatch", auto({ remote_error: transport("connection_reset") })),
    fail("auto_503_without_repeatability", auto({ remote_error: http(503) })),
    fail("auto_cancel_propagates_even_if_repeatable", auto({ remote_error: transport("caller_cancelled"), repeatability: "safe_to_repeat" })),
    fail("auto_500_default_propagates", auto({ remote_error: http(500), repeatability: "safe_to_repeat" })),
    fail("auto_502_explicit_status_still_requires_dispatch_safety", auto({ remote_error: http(502), fallback_on_status_codes: [502] })),
    fail("auto_business_error_propagates", auto({ remote_error: transport("business", "possibly_dispatched", { code: "ACL_DENIED" }) })),
    ...[400, 401, 403, 404, 409, 422, 429].map((status) =>
      fail("auto_http_" + status + "_propagates", auto({ remote_error: http(status), repeatability: "safe_to_repeat" }))
    ),
  ], { defaults: { endpoint_configured: true, offline: false, repeatability: "unknown" } });
}

function skillCases() {
  const body = "---\nname: hello\ndescription: Hello fixture\n---\n# Hello\n";
  const other = "previous contents\n";
  const path = ".agents/skills/hello/SKILL.md";
  const claude = ".claude/skills/hello/SKILL.md";
  const extra = ".test-agent/skills/hello/SKILL.md";
  const file = (name, content = body) => ({ [name]: content });
  const plan = (target, action, agent_ids) => ({ path: target, action, agent_ids });
  const item = (id, steps, initial = {}, fields = {}) => ({
    id, requirements: ["FR-SKILL-001", "FR-SKILL-002", "FR-SKILL-003"],
    ...fields, initial, steps,
  });
  const sync = (expect, options = {}) => ({ op: "sync", ...options, expect });
  const refuse = (expectedCode, original = {}) => error(expectedCode, { files_utf8: original, writes: 0 });
  const targets = [
    { agent_id: "test-agent", project_rel_path: ".test-agent/skills/<skill_name>", user_rel_path: ".test-agent/skills/<skill_name>",
      user_rel_path_by_os: { win32: "AppData/Local/test-agent/<skill_name>", darwin: "Library/Application Support/test-agent/<skill_name>" } },
  ];
  const opts = { agent_ids: ["test-agent"], extra_targets: targets };
  const link = (linkPath, kind) => ({ links: [{ path: linkPath, kind, target: "fixture-target" }] });
  const refused = "SKILL_SYMLINK_REFUSED";
  return suite("CLI SKILL.md sync planning, safety and results", [
    item("initial_write_exact_utf8_lf", [sync({ files_utf8: file(path), writes: 1, plan: [plan(path, "create", ["codex"])] })]),
    item("identical_bytes_noop", [sync({ files_utf8: file(path), writes: 0, plan: [plan(path, "unchanged", ["codex"])] })], { files_utf8: file(path) }),
    item("conflicting_contents_without_force", [sync(refuse("SKILL_CONFLICT", file(path, other)))], { files_utf8: file(path, other) }),
    item("force_replaces_conflicting_contents", [sync({ files_utf8: file(path), writes: 1 }, { force: true })], { files_utf8: file(path, other) }),
    item("crlf_file_is_not_byte_identical", [
      sync(refuse("SKILL_CONFLICT", file(path, body.replaceAll("\n", "\r\n")))),
      sync({ files_utf8: file(path), writes: 1 }, { force: true }),
    ], { files_utf8: file(path, body.replaceAll("\n", "\r\n")) }),
    item("shared_destination_is_coalesced", [sync({
      files_utf8: file(path), writes: 1, plan: [plan(path, "create", ["codex", "gemini"])],
    }, { agent_ids: ["codex", "gemini"] })]),
    item("extension_target_project_path", [sync({ files_utf8: file(extra), writes: 1 }, opts)]),
    item("user_path_default_on_linux", [sync({ files_utf8: file(extra), writes: 1 }, { ...opts, scope: "user" })], {}, { platforms: ["linux"] }),
    item("user_path_override_on_macos", [
      sync({ files_utf8: file("Library/Application Support/test-agent/hello/SKILL.md"), writes: 1 }, { ...opts, scope: "user" }),
    ], {}, { platforms: ["darwin"] }),
    item("user_path_override_on_windows", [
      sync({ files_utf8: file("AppData/Local/test-agent/hello/SKILL.md"), writes: 1 }, { ...opts, scope: "user" }),
    ], {}, { platforms: ["win32"] }),
    item("parent_symlink_refused", [sync(refuse(refused))], link(".agents/skills", "directory_symlink"), { platforms: ["linux", "darwin"] }),
    item("destination_symlink_refused", [sync(refuse(refused))], link(path, "file_symlink"), { platforms: ["linux", "darwin"] }),
    item("windows_parent_junction_refused", [sync(refuse(refused))], link(".agents/skills", "junction"), { platforms: ["win32"] }),
    item("preflight_rejects_entire_batch", [
      sync(refuse("SKILL_CONFLICT", file(claude, other)), { agent_ids: ["codex", "claude"] }),
    ], { files_utf8: file(claude, other) }),
    item("dry_run_reports_plan_without_writing", [sync({
      files_utf8: {}, writes: 0, plan: [plan(path, "create", ["codex"])],
    }, { dry_run: true })]),
    item("remove_keeps_unrelated_sibling", [
      sync({ files_utf8: { ...file(path), ...file(".agents/skills/hello/notes.txt", other) }, writes: 1 }),
      { op: "remove", expect: { files_utf8: file(".agents/skills/hello/notes.txt", other) } },
    ], { files_utf8: file(".agents/skills/hello/notes.txt", other) }),
    item("list_reports_installed_skill", [
      sync({ files_utf8: file(path), writes: 1 }), { op: "list", expect: { installed_paths: [path], writes: 0 } },
    ]),
    item("apply_stops_at_first_failure", [sync({
      files_utf8: file(path), writes: 1, completed_paths: [path], failed_path: claude, unattempted_paths: [extra],
    }, { agent_ids: ["codex", "claude", "test-agent"], extra_targets: targets, fail_before_replace: claude })]),
  ], { defaults: { scope: "project", agent_ids: ["codex"], skill_name: "hello", content_utf8: body, force: false } });
}

const outputs = [
  ["conformance/packs/fixtures/canonical_json.json", 15, canonicalCases],
  ["conformance/packs/fixtures/ed25519_verify.json", 15, signatureCases],
  ["conformance/packs/fixtures/anti_rollback_and_window.json", 24, policyCases],
  ["conformance/packs/fixtures/archive_safety.json", 32, archiveCases],
  ["conformance/packs/fixtures/lifecycle_state_machine.json", 20, lifecycleCases],
  ["conformance/toolkit/fixtures/remote_routing.json", 10, routingCases],
  ["conformance/cli/fixtures/skill_sync.json", 15, skillCases],
];

const args = process.argv.slice(2);
if (args.length > 1 || (args.length === 1 && args[0] !== "--check")) {
  throw new Error("Usage: node scripts/gen-packs-fixtures.mjs [--check]");
}

const checkOnly = args[0] === "--check";
let casesWritten = 0;
const staleFiles = [];
const checksums = [];
for (const [path, minimum, generate] of outputs) {
  const suite = generate();
  const ids = suite.cases.map((test) => test.id);
  if (ids.length < minimum || new Set(ids).size !== ids.length) {
    throw new Error("Missing or duplicate cases in " + path);
  }
  const content = JSON.stringify(suite, null, 2) + "\n";
  const target = fileURLToPath(new URL(path, root));
  if (checkOnly) {
    checksums.push(sha256(content) + "  " + path);
    try {
      if (!(await readFile(target)).equals(Buffer.from(content))) staleFiles.push(path);
    } catch (err) {
      if (err.code !== "ENOENT") throw err;
      staleFiles.push(path);
    }
  } else {
    await mkdir(dirname(target), { recursive: true });
    await writeFile(target, content, "utf8");
  }
  casesWritten += ids.length;
  console.log(path + ": " + ids.length + " cases");
}

if (staleFiles.length) {
  throw new Error("Regenerate stale fixtures: " + staleFiles.join(", "));
}
if (checkOnly) {
  const baseline = await readFile(new URL("conformance/packs/phase0.sha256", root), "utf8");
  if (baseline !== checksums.join("\n") + "\n") {
    throw new Error("Generated fixtures differ from the frozen Phase 0 checksums.");
  }
}
console.log((checkOnly ? "Verified " : "Generated ") + casesWritten + " cases across " + outputs.length + " files.");
