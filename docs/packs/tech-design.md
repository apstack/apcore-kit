---
description: "Technical Design Document (TDD-APCORE-PACKS-001) for apcore-kit Packs, Toolkit remote capability routing, and CLI Agent SKILL.md safe synchronization."
---

# Technical Design: apcore-kit Packs

---

## 1. Document Information

| Field | Value |
| --- | --- |
| **Document ID** | TDD-APCORE-PACKS-001 |
| **Version** | 1.0 |
| **Status** | Phase 0 frozen — specification and fixture baseline reviewed |
| **Date** | 2026-12-07 |
| **Upstream SRS** | [SRS-APCORE-PACKS-001](srs.md) |
| **Scope Ref** | [Scope & Boundaries](scope.md) |

---

## 2. Architecture Overview

### Goals, Scope, and Design Decisions

This design implements the [SRS scope boundaries](srs.md#12-scope-boundaries-and-extension-seams) and the [Packs ownership model](scope.md). Packs owns signed data distribution and application release checks. Toolkit owns routing, and CLI owns skill synchronization. The TypeScript and Python implementations share the wire formats and fixture corpus. The default backend targets a local store on one host.

| Decision | Rationale |
| --- | --- |
| Commit trust state in `check()` before issuing candidates | A publisher can revoke an active version in a catalog that offers no installable update. Persisting the result during the check makes that revocation effective after restart. |
| Bind candidates to the issuing manager and retain the signed catalog as local evidence | Staging receives the precise entry accepted during the check. Activation and rollback can verify the evidence against the host's current trust configuration after restart. |
| Persist snapshot leases and use an exclusive-create lock | Snapshot acquisition and pruning can agree on which digests remain protected across processes. An abandoned lock requires quiescent recovery so another process cannot reclaim an active lock based on age. |
| Keep release checks on SemVer and use catalog/pack sequences for rollback protection | Application update ordering, host compatibility, and signed-state freshness use separate inputs. |

### 2.1 Component Architecture

```text
PackManager
  -> strict JSON, Ed25519, SHA-256 and catalog policy
  -> bounded transport, quarantine and extraction
  -> local store, mutation lock and persistent snapshot leases
  -> optional host hooks: decryptor, validator, signing input and storage

ReleaseChecker -> shared JSON and Ed25519 verification
Snapshot binding bridge -> Toolkit BindingLoader
Toolkit routing -> HTTPProxyRegistryWriter
CLI skill sync <- per-module SKILL.md from Toolkit format_module()
```

### Component Overview and Requirement Traceability

| Component | SRS requirements | Design |
| --- | --- | --- |
| Strict JSON, signed envelopes, and Ed25519 | FR-PACK-001, FR-PACK-002, NFR-PACK-004 | §4.1–§4.2 |
| Catalog policy and `PackManager` | FR-PACK-003, FR-PACK-005, NFR-PACK-002 | §4.3, §4.8, §5.3 |
| Bounded transport and extraction | FR-PACK-004 | §4.6–§4.7 |
| Local storage and snapshot leases | FR-PACK-005, NFR-PACK-003 | §3.1–§3.3, §4.4–§4.5, §4.8 |
| Host extension hooks and binding bridge | FR-PACK-006 | §5.2–§5.3 |
| `ReleaseChecker` | FR-PACK-007 | §3.4, §5.3 |
| Toolkit remote routing | FR-REMOTE-001, FR-REMOTE-002, FR-REMOTE-003 | §6.1 |
| CLI skill synchronization | FR-SKILL-001, FR-SKILL-002, FR-SKILL-003 | §6.2 |
| SDK packages, fixtures, and platform CI | NFR-PACK-001, NFR-PACK-004, NFR-PACK-005 | §2.2, §7, §8 |

### 2.2 Source Tree Layout per SDK

All SDKs keep `packs` isolated from the base entrypoint and from `toolkit/browser`.

#### TypeScript (`typescript/`)

- **Package export** to merge into `typescript/package.json`:
  ```json
  {
    "exports": {
      "./packs": {
        "types": "./dist/packs/index.d.ts",
        "node": "./dist/packs/index.js"
      }
    }
  }
  ```
  Marking `"node"` condition guarantees browser bundlers fail at build time rather than pulling Node-only `fs`/`crypto`/`zlib` modules into `apcore-kit/toolkit/browser`.
- **Runtime dependencies**: **0 new npm packages** (strictly Node.js `>=20.10` built-ins: `node:crypto`, `node:fs/promises`, `node:fs`, `node:path`, `node:os`, `node:zlib`, `node:url`, global `fetch`).
- **Source files**:
  ```text
  typescript/src/packs/
  ├── index.ts                # Public barrel exports
  ├── errors.ts               # PackError + PackErrorCode union
  ├── types.ts                # Wire types (snake_case) + SDK option/result types
  ├── canonical-json.ts       # Strict duplicate-key JSON parser + RFC 8785 JCS
  ├── ed25519.ts              # JWK validation, strict base64, domain-separated verify
  ├── semver.ts               # Zero-dep SemVer parser & compat_range evaluator
  ├── manifest.ts             # CatalogManifest / PackCatalogEntry strict validation
  ├── path-guard.ts           # Cross-platform path intersection & NFC/case guard
  ├── tar-gz.ts               # Bounded streaming gunzip + USTAR extractor
  ├── zip.ts                  # Central Directory authoritative ZIP extractor
  ├── downloader.ts           # Bounded HTTPS/file fetcher + same-origin resolver
  ├── atomic-fs.ts            # Cross-platform atomic write, Windows retry, symlink/junction checks
  ├── lock.ts                 # Local exclusive-create .lock mutex
  ├── storage.ts              # PackStorage interface + LocalFilePackStorage + index.json
  ├── manager.ts              # PackManager state machine & transaction coordinator
  ├── release-checker.ts      # Read-only ReleaseChecker with cooldown cache
  └── binding-bridge.ts       # loadBindingsFromSnapshot() -> toolkit BindingLoader

  typescript/src/toolkit/
  └── remote-routing.ts       # ExecutionTarget, ExecutionProvenance, routed proxy wrapper

  typescript/src/cli/
  └── skill-sync.ts           # SkillTarget, built-in presets, planSync/applySync/removeSkill
  ```

#### Python (`python/`)

- **Optional extra** in `python/pyproject.toml`:
  ```toml
  packs = [
      "cryptography>=41.0",
      "httpx>=0.24",
  ]
  ```
  Add `packs` to the `all` extra; keep base `dependencies` (`apcore`, `pydantic`, `PyYAML`) strictly untouched.
- **Source files**:
  ```text
  python/src/apcore_kit/packs/
  ├── __init__.py             # Public exports (raises clear ImportError hint if [packs] missing)
  ├── errors.py               # PackError + PackErrorCode enum
  ├── types.py                # TypedDict / dataclass models (wire snake_case)
  ├── canonical_json.py       # object_pairs_hook duplicate-key check + RFC 8785 JCS
  ├── ed25519.py              # cryptography Ed25519 verifier + JWK guard
  ├── semver.py               # Zero-dep SemVer parser & compat_range evaluator
  ├── manifest.py             # Strict CatalogManifest / PackCatalogEntry validator
  ├── path_guard.py           # Cross-platform path validation & NFC/case guard
  ├── extract.py              # Hardened tarfile + zipfile + json payload extractors
  ├── downloader.py           # Bounded httpx streaming fetcher + same-origin resolver
  ├── atomic_fs.py            # os.replace + Windows retry + lstat/reparse-point guard
  ├── lock.py                 # Portable O_CREAT|O_EXCL .lock mutex
  ├── storage.py              # PackStorage Protocol + LocalFilePackStorage + index.json
  ├── manager.py              # PackManager
  ├── release_checker.py      # ReleaseChecker
  └── binding_bridge.py       # load_bindings_from_snapshot() -> toolkit BindingLoader

  python/src/apcore_kit/toolkit/
  └── remote_routing.py       # ExecutionTarget, ExecutionProvenance, routed proxy wrapper

  python/src/apcore_kit/cli/
  └── skill_sync.py           # SkillTarget, presets, plan_sync/apply_sync/remove_skill
  ```

#### Rust (`rust/`, Phase 3 — Deferred)

- Feature flag in `rust/Cargo.toml`: `packs = ["dep:ed25519-dalek", "dep:sha2", "dep:flate2", "dep:tar", "dep:zip", "dep:reqwest", "dep:base64", "dep:unicode-normalization"]` (`default = []`).
- Module path: `rust/src/packs/mod.rs` (`apcore_kit::packs`).

#### Conformance (`conformance/`)

```text
conformance/packs/
├── README.md
├── phase0.sha256
└── fixtures/
    ├── canonical_json.json
    ├── ed25519_verify.json
    ├── anti_rollback_and_window.json
    ├── archive_safety.json
    └── lifecycle_state_machine.json

conformance/toolkit/fixtures/
└── remote_routing.json

conformance/cli/fixtures/
└── skill_sync.json
```

---

## 3. Persisted Local Schemas

All persisted files use UTF-8 encoding with LF (`\n`) line endings and strict `snake_case` keys.

### 3.1 `<pack_root>/index.json`

```json
{
  "schema_version": "1.0",
  "updated_at": "2026-12-06T12:00:00Z",
  "sources": {
    "official": {
      "highest_catalog_sequence": 42,
      "last_catalog_unsigned_sha256": "<64 lowercase hex>",
      "last_checked_at": "2026-12-06T12:00:00Z",
      "pack_watermarks": {
        "acme/prompts-core": {
          "highest_sequence": 12,
          "entry_sha256": "<64 lowercase hex>"
        }
      }
    }
  },
  "installed": {
    "acme/prompts-core": {
      "source_id": "official",
      "publisher_id": "acme",
      "selected_sequence": 12,
      "versions": {
        "12": {
          "catalog_evidence_sha256": "<64 lowercase hex>",
          "staged_at": "2026-12-06T12:00:00Z",
          "activated_at": "2026-12-06T12:00:05Z"
        }
      }
    }
  },
  "catalog_evidence": {
    "<64 lowercase hex>": "<base64 of the complete verified catalog JSON, including signature>"
  },
  "snapshot_leases": {
    "<uuid>": {
      "digests": ["<64 lowercase hex>"],
      "created_at": "2026-12-06T12:00:06Z"
    }
  },
  "revocations": [
    {
      "source_id": "official",
      "id": "acme/prompts-core",
      "version": "1.0.0",
      "sha256": "<optional 64 lowercase hex or null>",
      "reason": "Broken template variable reference",
      "revoked_at": "2026-12-05T12:00:00Z"
    }
  ]
}
```

The evidence map key is the SHA-256 of the decoded raw catalog bytes. Preserve the signature block and signed object, including when several staged versions share the evidence. This key is separate from the catalog's canonical unsigned watermark digest.

- Version keys are canonical decimal sequence strings. Each version resolves its authoritative entry from its evidence by source, pack ID, publisher and sequence. Derive selected, staged or previously selected state from the pointer and activation timestamp, and derive revocation separately from the committed records. A non-null selection references a version even when a revocation blocks its use.
- Validate the schema and index cross-references on every read. Missing evidence referenced by a version, a bad evidence digest, a dangling selection, or malformed or unsupported JSON yields `PACK_INDEX_CORRUPTED`. An absent index represents an empty store. Verify the signed evidence against current public keys and context before using a version for activation, rollback, or a new snapshot.
- Revocations are append-only with respect to the match key `(source_id, id, version, sha256_or_null)`. Keep the first record for each key. A source pin survives an empty version map. Lease digests may include versions that are no longer selected.

### 3.2 `<pack_root>/.lock`

```json
{
  "pid": 48120,
  "host": "workstation.local",
  "created_at": "2026-12-06T12:00:00.123Z",
  "owner_token": "<uuid>"
}
```

### 3.3 `<pack_root>/packages/<sha256>/.complete`

Written inside the quarantine directory right before promotion to `packages/<sha256>/`:

```json
{
  "schema_version": "1.0",
  "sha256": "<64 lowercase hex>",
  "encrypted": false,
  "plaintext_sha256": null,
  "format": "tar.gz",
  "completed_at": "2026-12-06T12:00:01Z"
}
```

A complete marker binds the directory to the wire digest, format, encryption flag and expected plaintext digest. A malformed marker, or a marker that disagrees with the expected interpretation of an existing digest, makes that directory ineligible for reuse.

### 3.4 `release.json` (for `ReleaseChecker`)

```json
{
  "schema_version": "1.0",
  "channel": "stable",
  "latest_version": "1.4.0",
  "issued_at": "2026-12-06T00:00:00Z",
  "expires_at": "2027-01-05T00:00:00Z",
  "release_notes_url": "https://example.com/releases/v1.4.0",
  "upgrade_hints": {
    "npm": "npm install -g my-app@1.4.0",
    "pip": "pip install --upgrade my-app==1.4.0",
    "brew": "brew upgrade my-app"
  },
  "signature": {
    "alg": "Ed25519",
    "key_id": "2026-q4-release",
    "sig": "<88-char padded base64>"
  }
}
```

The entire signature block is optional when the host omits public keys. With trusted release keys configured, require the full signature block and verify it with role `release`. Validate manifest channel and timestamps before comparing the application's `current_version` and the manifest's `latest_version` as SemVer strings. Apply the same verification to cache hits, and keep the cache associated with the configured manifest URL and channel. Build metadata does not participate in SemVer precedence.

---

## 4. Detailed Design

### 4.1 Strict Duplicate-Key JSON Parser & RFC 8785 Canonicalizer

1. **Duplicate-key rejection before trusting any JSON**:
   - **Python**: Decode strict UTF-8, reject duplicate decoded keys via `object_pairs_hook`, and reject `parse_constant` tokens. Preserve the original number tokens via parse hooks until field validation completes. Both SDKs reject lone surrogates and apply the same 64-level container nesting limit.
   - **TypeScript**: Native `JSON.parse()` silently overwrites duplicate keys. Implement a lightweight, zero-dependency recursive-descent strict JSON parser (`parseStrictJson(raw: string | Uint8Array)`) (~140 LOC) that:
     - Validates UTF-8 (via `new TextDecoder("utf-8", { fatal: true })` when given `Uint8Array`);
     - Rejects lone UTF-16 surrogates in decoded strings (`\uD800`–`\uDFFF` not forming a valid surrogate pair);
     - Maintains a per-object `Set<string>` of decoded keys and throws `PACK_INVALID_MANIFEST` immediately on any duplicate key (including Unicode-escape duplicates such as `{"a": 1, "\u0061": 2}`);
     - Preserves the original number tokens for exact schema checks and rejects container nesting beyond 64 levels.
2. **RFC 8785 Canonical Serialization (`canonicalizeJson(value)`)**:
   - `null` → `"null"`; `boolean` → `"true"` / `"false"`.
   - `number`:
     - Reject `!Number.isFinite(n)` (`NaN`, `±Infinity`).
     - Normalize `Object.is(n, -0)` → `"0"`.
     - **TypeScript**: `JSON.stringify(n)` natively matches ES2015 / RFC 8785 §3.2.2.3.
     - **Python**: Convert all numeric token forms to finite IEEE 754 binary64 and use an ECMAScript-compatible shortest-round-trip formatter. For example, `1000000000000000000000` serializes as `1e+21`. Preserve exact token information until schema validation so values such as `9007199254740993` and `1.0000000000000001` are rejected for `sequence` or `size_bytes` even when binary64 rounds them to an accepted integer. TypeScript applies the same field validation before using native numeric serialization.
   - `string`: Reject lone surrogates; escape `\"`, `\\`, `\b`, `\f`, `\n`, `\r`, `\t`, and control chars `< 0x20` as lowercase `\u00xx`; emit all other valid Unicode scalar values literally in UTF-8.
   - `array`: `[` + elements joined by `,` + `]`.
   - `object`: Sort keys ascending by **UTF-16 code-unit order**:
     - **TypeScript**: `keys.sort()` (JS `Array.prototype.sort` default lexicographic comparison compares UTF-16 code units — exact RFC 8785 §3.2.3 match!).
     - **Python**: `sorted(obj.keys(), key=lambda k: k.encode("utf-16-be"))` (exact RFC 8785 §3.2.3 match, handling astral plane code points `> U+FFFF` identically to JS UTF-16 surrogate pairs!).
     - Emit `{` + `"key":value` joined by `,` + `}` with zero whitespace.

### 4.2 Ed25519 Verification & Domain Separation

1. **JWK pre-validation** (checked at `SourceConfig` load and before every verification):
   - Require `kty === "OKP"`, `crv === "Ed25519"`, `alg === "Ed25519"`, valid `kid` matching `^[A-Za-z0-9._-]{1,100}$`, valid base64url `x` decoding to exactly 32 raw bytes.
   - If `"d"` is present (even if `undefined` or `null` key exists on object), immediately reject with `PACK_SIGNATURE_INVALID`.
   - If `use` is present, require `use === "sig"`.
2. **Strict signature Base64 check**:
   - Regex `^[A-Za-z0-9+/]{86}==$` (88 chars, padded standard Base64; 64 bytes = 86 base64 chars + `==`).
   - Decode and verify byte length is strictly `64` and re-encoding produces the exact original string (`PACK_SIGNATURE_INVALID`).
3. **Key lookup precedence**:
   - Check `source.revoked_key_ids?.includes(sig.key_id)` → `PACK_KEY_REVOKED`.
   - Find matching `kid` in `source.public_keys` → if missing, `PACK_KEY_UNKNOWN`.
4. **Signing input construction**:
   - Construct a deeply read-only unsigned view excluding just the top-level `signature`. Validate canonicalizability and schema before using it.
   - If a host-configured builder exists for this source and role, invoke it synchronously with that view and immutable verification context. A throw or invalid return yields `PACK_SIGNATURE_INVALID`. Otherwise concatenate the purpose prefix, role, literal `v1`, scope, and key ID with slash separators. Append one LF byte and the UTF-8 canonical unsigned JSON. The SRS defines the exact signing input in FR-PACK-002.
5. **Cryptographic verify**:
   - **TypeScript**: `crypto.createPublicKey({ key: jwk, format: "jwk" })` + `crypto.verify(null, signingInputBytes, publicKey, sigBytes)`.
   - **Python**: `Ed25519PublicKey.from_public_bytes(raw_32_bytes).verify(sig_bytes, signing_input_bytes)`.

### 4.3 Zero-Dependency SemVer & `compat_range` Evaluator

To avoid third-party SemVer libraries and guarantee 100% parity across TypeScript, Python, and future Rust:

- **Version syntax**: `MAJOR.MINOR.PATCH[-PRERELEASE][+BUILD]` (numeric non-negative integers without leading zeros).
- **Range syntax**:
  - Disjunction clauses separated by `||` (OR).
  - Within each clause, space-separated comparators (AND): `>=X.Y.Z`, `<=X.Y.Z`, `>X.Y.Z`, `<X.Y.Z`, `=X.Y.Z` (or bare `X.Y.Z`), `^X.Y.Z`, `~X.Y.Z`, or `*`.
  - Pre-release precedence follows SemVer 2.0.0 §11; a range matches a pre-release host version only when a comparator in the same clause specifies the same `MAJOR.MINOR.PATCH` tuple with a pre-release tag.
  - Malformed `compat_range` or `version` fails with `PACK_INVALID_MANIFEST`.

### 4.4 Local Lockfile Protocol (`.lock`)

Use an exclusive-create lock on a local filesystem for every index mutation and directory promotion or deletion. `list()` reads one committed index without a lock.

1. Check the root and its path components before attempting to lock. Use `fs.open(lockPath, "wx", 0o600)` or `os.open(lockPath, O_CREAT | O_EXCL | O_WRONLY, 0o600)`. On success, write the metadata from §3.2 with a unique `owner_token`, flush and close. If initialization fails, the creator cleans up its own incomplete lock before returning the error.
2. On `EEXIST`, wait with bounded jittered backoff until a monotonic deadline (default 10 seconds). Leave the existing lock in place regardless of its age, PID, hostname or contents. On timeout, return `PACK_LOCK_TIMEOUT`.
3. The owner releases exactly once in a `finally` block. Verify the owner token before unlinking. A missing or mismatched token leaves any replacement file in place and reports `PACK_LOCK_LOST`. Mutual exclusion depends on the rule that contenders never replace or remove an existing lock.
4. After an abandoned lock, stop all applications and workers using the root and confirm quiescence before removing the lock. Perform any abandoned lease and quarantine cleanup in that same maintenance window. Network filesystems and concurrent access from different hosts are outside the default backend's contract.

### 4.5 Cross-Platform Atomic File Replacement & Directory Promotion

1. **`writeFileAtomic(targetPath, bytes)`**:
   - Create temp file `.<basename>.<uuid>.tmp` in `path.dirname(targetPath)` (guarantees same filesystem / prevents `EXDEV`).
   - Write raw bytes in binary mode, flush and `fsync` the file descriptor, close descriptor.
   - On POSIX, `chmod(tmpPath, 0o644)`.
   - Replace target via `fs.rename(tmpPath, targetPath)` (Node) / `os.replace(tmpPath, targetPath)` (Python).
   - **Windows transient-lock retry**: If `process.platform === "win32"` / `sys.platform == "win32"` and the error code is `EPERM`, `EACCES`, or `EBUSY`, retry up to **5 times** with jittered exponential backoff totaling ≤ 500 ms (e.g., 20, 40, 80, 120, 180 ms).
   - On any failure, best-effort unlink `tmpPath` and rethrow.
2. **Immutable directory promotion (`promoteQuarantineToStore(quarantineDir, finalDir, sha256)`)** (called while holding `.lock`):
   - Write `.complete` marker inside `quarantineDir` first via `writeFileAtomic`.
   - If `finalDir` (`packages/<sha256>`) already exists:
     - Reuse the directory only if its complete marker matches `sha256`, format, encryption flag and plaintext digest. Finish quarantine verification and content validation before reuse. On reuse, discard the operation's quarantine and return the existing path.
     - An inconsistent marker fails promotion with `PACK_CONTENT_INVALID`. Preserve the existing directory for recovery. `prune()` can remove an unprotected orphan.
   - Rename `quarantineDir` → `finalDir` (with the same Windows `EPERM`/`EACCES`/`EBUSY` 5-attempt retry).

### 4.6 Bounded Streaming Downloader & Same-Origin Path Resolution

1. **Catalog URL validation**:
   - Parse with WHATWG `URL` / `urllib.parse.urlsplit`.
   - Reject embedded credentials (`url.username || url.password`) (`PACK_DOWNLOAD_FAILED`).
   - Require `https:` scheme unless `source.allow_file_urls === true` and scheme is `file:`.
2. **Artifact URL resolution**:
   - Validate `artifact.path` as a relative POSIX URL path. Reject empty or dot segments, schemes, absolute paths, backslashes, query/fragment delimiters, and escapes that would decode to a separator, dot segment, or another escape.
   - Resolve relative to the selected catalog/mirror URL's directory path (`new URL(artifact.path, catalogBaseDirUrl)`).
   - Assert same origin and containment below the selected catalog/mirror's directory using normalized path components. For opt-in `file:` sources, resolve the file path and require containment below the catalog directory.
3. **Redirect & streaming bounds**:
   - Configure manual redirect handling. Allow at most three same-origin HTTPS redirects, with artifact directory containment and credential checks repeated on every hop. Catalog-relative artifact resolution uses the final accepted catalog URL.
   - Check `Content-Length` when present, then count bytes and hash the body during streaming. Enforce the configured cap first and signed `size_bytes` second using the SRS error mapping. Verify the final wire digest before invoking any decryptor.
   - Enforce `download_timeout_ms` via `AbortSignal.timeout()` / `httpx.Timeout`.
4. **Mirror failover**:
   - Try `source.catalog_url`, then each entry in `source.mirrors` **only on transport/5xx errors** (`PACK_DOWNLOAD_FAILED`).
   - Cryptographic, manifest, expiry, or rollback failures (`PACK_SIGNATURE_INVALID`, `PACK_ROLLBACK_DETECTED`, etc.) fail immediately and **do not** silently mask an attack by retrying another mirror.

### 4.7 Safe Archive Extraction (`json`, `tar.gz`, `zip`)

#### A. Unified Cross-Platform Path Guard (`validateArchivePath`)

Applied to **every** archive entry (both `tar.gz` and `zip`) on Linux, macOS, and Windows:

1. Decode path as strict UTF-8; reject NUL (`0x00`) and ASCII control chars (`0x01–0x1F`) (`PACK_UNSAFE_PATH`).
2. Reject backslash `\`, leading `/`, Windows drive prefix `^[A-Za-z]:`, or UNC `^//` (`PACK_UNSAFE_PATH`).
3. Strip single trailing `/` for directory entries (remembering `isDir`). Reject empty path or leading/consecutive `//` or `.` / `..` segments (`PACK_UNSAFE_PATH`).
4. Require NFC normalization (`path === path.normalize("NFC")`) (`PACK_UNSAFE_PATH`).
5. Check UTF-16 code-unit length (default 180) and depth (default 16). On Windows, check the complete absolute destination, including both its planned quarantine and final package locations, against the 240-unit budget. Apply the same budget to store-managed lock, index and temporary paths before creation.
6. For each segment:
   - Reject Windows illegal chars `[<>:"|?*]` (`PACK_UNSAFE_PATH`).
   - Reject trailing `.` or space (`/[. ]$/`) (`PACK_UNSAFE_PATH`).
   - Reject Windows reserved device names (base name before first `.` matched case-insensitively against `^(CON|PRN|AUX|NUL|COM[1-9]|LPT[1-9])$`) (`PACK_UNSAFE_PATH`).
7. For every canonical path prefix, record its original spelling and whether it denotes an implicit directory, explicit directory or file. A matching implicit directory may become explicit once. A repeated explicit entry, differently spelled alias, or file/directory conflict yields `PACK_UNSAFE_PATH`. Reserve root `.complete` using the same case rule. A first creation uses exclusive open for files and non-recursive creation for directories, and treats unexpected existing paths as aliases.
8. For regular files, validate extension against `allowed_extensions` (case-insensitive match on `path.posix.extname(segment)`). Reject if not in allowlist (`PACK_UNSAFE_PATH`).

#### B. Zero-Dependency `tar.gz` Extractor (TypeScript) & Hardened `tarfile` (Python)

- Stream gzip decoding via `node:zlib` or Python's `gzip`. Inspect the raw 512-byte headers before any library can consume or reinterpret an extension header. Verify USTAR headers and checksums, accept regular files and directories, and reject all extension or special types with `PACK_UNSAFE_PATH`.
- Decode path fields strictly, validate the effective USTAR prefix and name, and enforce entry count, per-file and aggregate byte limits. Bound the decompressed stream using the file budget plus bounded header, block padding and end-marker overhead. Create each regular file exclusively in quarantine. Python may reuse `tarfile` parsing primitives for validated headers.

#### C. Zero-Dependency Authoritative `zip` Extractor (TypeScript) & Hardened `zipfile` (Python)

1. Validate the single-disk ZIP32 end record and Central Directory ranges and entry count. Reject ZIP64 sentinels, split archives, out-of-bounds or overlapping record/data ranges, and extra fields that replace names or sizes with `PACK_INVALID_MANIFEST`.
2. Validate each central entry's flags, compression method and path. Permit UTF-8 flag bit 11 and Deflate tuning bits 1–2 for method 8. Reject all other bits, including encryption (bit 0) and data descriptors (bit 3), with `PACK_INVALID_MANIFEST`. Decode names as ASCII without bit 11 and strict UTF-8 with it. Reject links and special files with `PACK_UNSAFE_PATH`.
3. Check each local header against its central entry before creating output. Raw filename disagreement yields `PACK_UNSAFE_PATH`. Flags, method, CRC32 or size disagreement yields `PACK_INVALID_MANIFEST`.
4. Enforce declared size caps, then copy stored data or stream the validated compressed range through a raw Deflate decoder. Count actual output first against configured entry and aggregate limits. Within those limits, fail promptly on an output size exceeding the declaration, and verify exact output length and CRC32 at end. Size or CRC32 mismatches yield `PACK_DIGEST_MISMATCH`.

#### D. Single-File `json` Payload Extractor

- Verify raw bytes match `artifact.sha256` (and after decryption, `plaintext_sha256` if encrypted).
- Parse with `parseStrictJson` to reject malformed JSON or duplicate keys (`PACK_INVALID_MANIFEST`).
- If the JSON payload itself contains a top-level `signature` block, verify it against the source's `public_keys` using `<role> = "pack"`.
- Write verified bytes to `quarantineDir/payload.json`.

### 4.8 Catalog, Activation, and Lease Transactions

1. **Check** validates the local index before network I/O, then fetches and verifies a catalog outside the lock. It then acquires the lock, reads the current index, rechecks the catalog window, and evaluates every watermark against that same index. Write the changed watermarks and append revocations atomically before returning eligible candidates. Classify eligible entries as `install` when there is no selection, `upgrade` when the entry sequence is newer than the selection, or `current` when it is already selected. A `current` entry can be restaged to refresh its signing evidence. Report exclusions separately. An unchanged commit may skip the index write.
2. **Stage** resolves candidate identity through manager-owned storage, such as a TypeScript `WeakMap` or Python weak-key map on identity-equal objects. The public fields are an immutable display view. The private record binds the fetch location, complete signed catalog, and entry to the issuing manager. Before downloading, and again under the lock at promotion, check revocations first for a recognized handle, then verify that catalog and entry watermarks match and that source pin, trust, windows, namespace and host compatibility still pass. A changed watermark yields `PACK_STALE_CANDIDATE`. Run decryption and validation outside the lock. Record the exact signed catalog evidence when staging succeeds, including on an idempotent restage with a fresh signature for the same entry.
3. **Activate and rollback** select an installed version by sequence. Resolve its catalog evidence, reverify the Ed25519 signature against currently trusted keys and recheck source, channel, scope, namespace, compatibility, entry validity, revocation and permission changes under the lock. Validate the complete marker against the signed artifact. Activation requires the current entry watermark. Rollback permits an older local sequence without lowering the watermark. Existing selections can still produce snapshots after newer watermarks are observed, subject to current trust, compatibility and revocation checks.
4. **Snapshot** verifies the selected versions and commits one persistent lease containing unique digests in the same locked transaction. Return only after the lease is committed. An empty selection needs no persisted lease. The handle's idempotent `release()` removes the lease under the lock and allows the caller to retry if removal fails. The handle and its package paths are valid only until release. The SDK leaves leases intact after a crash until quiescent maintenance.
5. **Prune** calculates the protected set from selected versions, persistent leases and caller-provided digests under the lock. Commit removal of unprotected version records and now-unused evidence first, then delete their directories while still holding the lock. A crash can leave unreferenced directories for a later prune. Leave quarantine owned by other operations untouched. Each staging attempt cleans up its own quarantine on ordinary failure.

### 4.9 Failure Boundaries

| Boundary | Handling |
| --- | --- |
| Catalog endpoint or mirror is unavailable | Try configured mirrors on transport failures. Verification and policy errors are returned directly. The existing index remains authoritative. |
| Local index is invalid or a required package is missing | Surface `PACK_INDEX_CORRUPTED` for invalid index state and `PACK_NOT_FOUND` for a target with no complete local version. Preserve files for recovery. |
| Decryption or content validation fails | Use the hook-specific code from FR-PACK-006, discard the attempt's quarantine and preserve the committed selection. |
| A lock could not be acquired or ownership was lost | Surface `PACK_LOCK_TIMEOUT` or `PACK_LOCK_LOST`, respectively. Preserve another owner's lock. Quiescent recovery is described in §4.4. |
| Release metadata is temporarily unavailable | Use only a cached document that passes the same trust, channel, and time-window checks. Surface validation and signature errors for a received document. |

---

## 5. Public API Design

Wire payloads and persisted JSON always use `snake_case`. Language SDKs expose idiomatic method and option names (`camelCase` in TypeScript, `snake_case` in Python).

### 5.1 Error Hierarchy

=== "TypeScript"

    ```typescript
    export type PackErrorCode =
      | "PACK_INVALID_MANIFEST"
      | "PACK_SIGNATURE_INVALID"
      | "PACK_KEY_UNKNOWN"
      | "PACK_KEY_REVOKED"
      | "PACK_MANIFEST_EXPIRED"
      | "PACK_ROLLBACK_DETECTED"
      | "PACK_SEQUENCE_CONFLICT"
      | "PACK_STALE_CANDIDATE"
      | "PACK_NOT_FOUND"
      | "PACK_INCOMPATIBLE_HOST"
      | "PACK_NAMESPACE_DENIED"
      | "PACK_SOURCE_CONFLICT"
      | "PACK_REVOKED"
      | "PACK_DOWNLOAD_FAILED"
      | "PACK_DIGEST_MISMATCH"
      | "PACK_ARCHIVE_LIMIT_EXCEEDED"
      | "PACK_UNSAFE_PATH"
      | "PACK_DECRYPTION_REQUIRED"
      | "PACK_DECRYPTION_FAILED"
      | "PACK_CONTENT_INVALID"
      | "PACK_CONSENT_REQUIRED"
      | "PACK_LOCK_TIMEOUT"
      | "PACK_LOCK_LOST"
      | "PACK_INDEX_CORRUPTED";

    export class PackError extends Error {
      readonly code: PackErrorCode;
      readonly details?: Record<string, unknown>;
      constructor(code: PackErrorCode, message: string, details?: Record<string, unknown>, options?: ErrorOptions);
    }
    ```

=== "Python"

    ```python
    class PackErrorCode(StrEnum):
        PACK_INVALID_MANIFEST = "PACK_INVALID_MANIFEST"
        PACK_SIGNATURE_INVALID = "PACK_SIGNATURE_INVALID"
        # ... the remaining PACK_* codes from the SRS ...
        PACK_INDEX_CORRUPTED = "PACK_INDEX_CORRUPTED"

    class PackError(Exception):
        code: PackErrorCode
        details: dict[str, Any]
        def __init__(self, code: PackErrorCode, message: str, details: dict[str, Any] | None = None) -> None: ...
    ```

### 5.2 Host Extension Hook Interfaces

Use Node's `node:crypto` for Ed25519 and SHA-256 in TypeScript. Use the optional `cryptography` package for Ed25519 and `hashlib` for SHA-256 in Python. The host supplies public trust configuration and implements optional product hooks, including access to its own crypto library or key service.

```text
SDK: verify the signed catalog and wire digest
  -> optional host decryptor: resolve keys and produce bounded plaintext
  -> SDK: verify the plaintext digest for encrypted artifacts and extract
  -> optional host validator: inspect verified content
  -> SDK: promote the artifact and commit the staged version
```

The signatures below describe callbacks supplied by trusted host code. Decryptors and validators receive detached immutable metadata and run outside the lock. A signing-input builder is registered by trusted local configuration for a particular source and role. It may run while a lock is held and must be synchronous, deterministic and free of I/O or reentry into Packs. Its bytes must cover the full unsigned object and the role, scope and key ID. It never decides whether a signature, key or source is accepted.

`PackStorage` is a trusted backend implementing the same safety contract as the default local store, including serialization of all index updates and atomic publication of the index and package directories. The two SDK signatures use their respective local I/O conventions. They both expose filesystem paths so the SDK can extract and validate contents.

=== "TypeScript"

    ```typescript
    export interface PayloadDecryptor {
      decrypt(
        ciphertext: Uint8Array,
        entry: ReadonlyPackEntry,
        maxPlaintextBytes: number,
      ): Promise<Uint8Array> | Uint8Array;
    }

    export interface ValidationResult {
      valid: boolean;
      errors?: string[];
    }

    export interface ContentValidator {
      validate(unpackedDir: string, entry: ReadonlyPackEntry): Promise<ValidationResult> | ValidationResult;
    }

    export type SigningInputBuilder = (
      role: "catalog" | "pack" | "release",
      context: SigningContext, // immutable source_id, purpose_prefix and scope
      unsignedObj: ReadonlyJsonObject,
      signature: Readonly<SignatureBlock>,
    ) => Uint8Array;

    export interface PackStorage {
      readonly rootDir: string;
      readIndex(): Promise<LocalPackIndex | null>;
      writeIndexAtomic(index: LocalPackIndex): Promise<void>;
      acquireLock(options?: LockOptions): Promise<LockHandle>;
      createQuarantineDir(): Promise<string>;
      removeQuarantineDir(dir: string): Promise<void>;
      promoteToStore(quarantineDir: string, sha256: string, marker: CompleteMarker): Promise<string>;
      getPackageDir(sha256: string): string;
      readCompleteMarker(sha256: string): Promise<CompleteMarker | null>;
      removePackage(sha256: string): Promise<void>;
      listPackageDigests(): Promise<string[]>;
    }
    ```

=== "Python"

    ```python
    class PayloadDecryptor(Protocol):
        def decrypt(
            self, ciphertext: bytes, entry: ReadOnlyPackEntry, max_plaintext_bytes: int
        ) -> bytes | Awaitable[bytes]: ...

    @dataclass(frozen=True)
    class ValidationResult:
        valid: bool
        errors: list[str] = field(default_factory=list)

    class ContentValidator(Protocol):
        def validate(self, unpacked_dir: Path, entry: ReadOnlyPackEntry) -> ValidationResult | Awaitable[ValidationResult]: ...

    SigningInputBuilder = Callable[
        [Literal["catalog", "pack", "release"], SigningContext, ReadOnlyJsonObject, SignatureBlock],
        bytes,
    ]

    class PackStorage(Protocol):
        @property
        def root_dir(self) -> Path: ...
        def read_index(self) -> LocalPackIndex | None: ...
        def write_index_atomic(self, index: LocalPackIndex) -> None: ...
        def acquire_lock(self, options: LockOptions | None = None) -> ContextManager[None]: ...
        def create_quarantine_dir(self) -> Path: ...
        def remove_quarantine_dir(self, directory: Path) -> None: ...
        def promote_to_store(self, quarantine_dir: Path, sha256: str, marker: CompleteMarker) -> Path: ...
        def get_package_dir(self, sha256: str) -> Path: ...
        def read_complete_marker(self, sha256: str) -> CompleteMarker | None: ...
        def remove_package(self, sha256: str) -> None: ...
        def list_package_digests(self) -> Sequence[str]: ...
    ```

### 5.3 `PackManager`, `ReleaseChecker`, and Helper Functions

`CheckResult` contains immutable `candidates` and `diagnostics`. A diagnostic identifies the affected pack and the reason it is ineligible, including applicable revocations of installed versions. Each candidate exposes the pack ID, signed version and sequence, action (`install`, `upgrade`, `current`), and consent assessment. Its identity is internal to the manager. A staged result identifies the pack ID, version, sequence and wire digest.

`PackSnapshot` exposes an immutable `entries` map of pack IDs to resolved version, sequence, digest, root path and staleness, plus `release()`. TypeScript's filesystem operations and release return promises. Python's `check()` and `stage()` are async and local filesystem operations and release are synchronous. `ReleaseChecker` is a separate interface with the inputs and result defined in FR-PACK-007.

=== "TypeScript"

    ```typescript
    export interface PackManagerOptions {
      packRoot: string;
      hostApiVersion: string;
      sources: SourceConfig[];
      offlinePolicy?: "strict" | "allow_stale_offline"; // default: "strict"
      offline?: boolean;                                 // honors APCORE_PACKS_OFFLINE
      clockSkewSeconds?: number;                         // default: 60
      limits?: Partial<ArchiveLimits>;
      allowedExtensions?: string[];                      // default: [".json",".yaml",".yml",".md",".txt",".toml"]
      decryptor?: PayloadDecryptor;
      contentValidator?: ContentValidator;
      storage?: PackStorage;
      now?: () => Date;                                  // injectable clock for deterministic tests
      fetchImpl?: typeof fetch;                          // injectable HTTP transport for tests
    }

    export interface PackSnapshot {
      readonly entries: Readonly<Record<string, SnapshotEntry>>;
      release(): Promise<void>;
    }

    declare const verifiedCandidateBrand: unique symbol;

    export interface VerifiedPackCandidate {
      readonly [verifiedCandidateBrand]: true;
      readonly packId: string;
      readonly version: string;
      readonly sequence: number;
      readonly action: "install" | "upgrade" | "current";
      readonly requiresConsent: boolean;
      readonly addedPermissions: readonly string[];
    }

    export interface CheckResult {
      readonly candidates: readonly VerifiedPackCandidate[];
      readonly diagnostics: readonly PackCheckDiagnostic[];
    }

    export interface SelectionOptions {
      readonly consentGranted?: boolean;
    }

    export class PackManager {
      constructor(options: PackManagerOptions);
      check(sourceId: string): Promise<CheckResult>;
      stage(candidate: VerifiedPackCandidate): Promise<StagedPackInfo>;
      activate(packId: string, sequence: number, options?: SelectionOptions): Promise<ActivePackInfo>;
      snapshot(packIds?: string[]): Promise<PackSnapshot>;
      rollback(packId: string, sequence: number, options?: SelectionOptions): Promise<ActivePackInfo>;
      disable(packId: string): Promise<void>;
      list(): Promise<PackListEntry[]>;
      prune(referencedDigests?: Iterable<string>): Promise<PruneResult>;
    }

    export function defaultPackRoot(appName: string): string;
    export function loadBindingsFromSnapshot(
      snapshot: PackSnapshot,
      packId: string,
      loaderOptions?: BindingLoadOptions,
    ): ScannedModule[];
    ```

=== "Python"

    ```python
    @dataclass(frozen=True, eq=False)
    class VerifiedPackCandidate:
        pack_id: str
        version: str
        sequence: int
        action: Literal["install", "upgrade", "current"]
        requires_consent: bool
        added_permissions: tuple[str, ...]

    @dataclass(frozen=True)
    class CheckResult:
        candidates: tuple[VerifiedPackCandidate, ...]
        diagnostics: tuple[PackCheckDiagnostic, ...]

    class PackManager:
        def __init__(
            self,
            *,
            pack_root: str | Path,
            host_api_version: str,
            sources: Sequence[SourceConfig],
            offline_policy: Literal["strict", "allow_stale_offline"] = "strict",
            offline: bool | None = None,
            clock_skew_seconds: int = 60,
            limits: ArchiveLimits | None = None,
            allowed_extensions: Sequence[str] | None = None,
            decryptor: PayloadDecryptor | None = None,
            content_validator: ContentValidator | None = None,
            storage: PackStorage | None = None,
            now: Callable[[], datetime] | None = None,
        ) -> None: ...

        async def check(self, source_id: str) -> CheckResult: ...
        async def stage(self, candidate: VerifiedPackCandidate) -> StagedPackInfo: ...
        def activate(self, pack_id: str, sequence: int, *, consent_granted: bool = False) -> ActivePackInfo: ...
        def snapshot(self, pack_ids: Sequence[str] | None = None) -> PackSnapshot: ...
        def rollback(self, pack_id: str, sequence: int, *, consent_granted: bool = False) -> ActivePackInfo: ...
        def disable(self, pack_id: str) -> None: ...
        def list(self) -> list[PackListEntry]: ...
        def prune(self, referenced_digests: Iterable[str] | None = None) -> PruneResult: ...

    class PackSnapshot(Protocol):
        @property
        def entries(self) -> Mapping[str, SnapshotEntry]: ...
        def release(self) -> None: ...

    def default_pack_root(app_name: str) -> Path: ...
    def load_bindings_from_snapshot(
        snapshot: PackSnapshot,
        pack_id: str,
        *,
        pattern: str = "*.binding.yaml",
        recursive: bool = True,
        strict: bool = True,
    ) -> list[ScannedModule]: ...
    ```

---

## 6. Companion Enhancements Design

### 6.1 Subsystem B: `toolkit` Remote Capability Routing (`remote-routing`)

- **Location**: `typescript/src/toolkit/remote-routing.ts` and `python/src/apcore_kit/toolkit/remote_routing.py`, re-exported from `apcore-kit/toolkit` and `apcore_kit.toolkit` (also safe for `apcore-kit/toolkit/browser` since it depends only on standard `fetch`/callbacks and zero Node-only modules).
- **Data contract**:
  ```typescript
  export type ExecutionTarget = "local" | "remote" | "auto";
  export type ExecutedOn = "local" | "remote" | "fallback";

  export interface ExecutionProvenance {
    target_requested: ExecutionTarget;
    executed_on: ExecutedOn;
    fallback_reason?: string;
  }

  export interface RoutedExecutionResult<T = unknown> {
    output: T;
    provenance: ExecutionProvenance;
  }
  ```
- **Default fallback classification rule** (pinned in `conformance/toolkit/fixtures/remote_routing.json`):
  - **Fallback-eligible in `auto` mode**:
    - Offline flag enabled (`offline: true`) → `fallback_reason: "offline_mode"`
    - No remote endpoint configured → `fallback_reason: "no_remote_endpoint"`
    - Network unreachable / DNS / connection refused / reset → `fallback_reason: "transport_unreachable"`
    - Transport deadline expiry → `fallback_reason: "transport_timeout"`
    - HTTP `503 Service Unavailable` → `fallback_reason: "remote_unavailable"`
  - For a failed remote attempt, apply the dispatch-safety check before using an eligible reason. A transport that can establish pre-dispatch failure may report it. Otherwise require an explicit host policy for operations that are safe across both handlers, including shared deduplication when used. Treat unknown dispatch state as possibly dispatched. A timeout, reset or HTTP response cannot establish pre-dispatch failure. Propagate caller cancellation directly.
  - **Never silently falls back (re-raised directly)**:
    - HTTP `400`, `401`, `403`, `404`, `409`, `422`, `429`
    - Domain/business errors (e.g., `ACL_DENIED`, `SCHEMA_VALIDATION_ERROR`, quota/billing failures)
    - HTTP `500` / `502` / `504` unless the caller explicitly enables those status codes and the dispatch-safety check passes.
- **Integration**: Wrap either an `HTTPProxyRegistryWriter`-produced handler or an async remote callable, pairing it with a `localHandler` / `fallbackHandler` and an optional `onProvenance(provenance)` observer. On success, include provenance in the result. On propagated failure, report the final handler via the observer or error metadata and preserve the original error. Set `fallback_reason` only when the fallback handler ran.

### 6.2 Subsystem C: `cli` Agent `SKILL.md` Safe Sync (`skill-sync`)

- **Location**: `typescript/src/cli/skill-sync.ts` and `python/src/apcore_kit/cli/skill_sync.py`, exported from `apcore-kit/cli` and `apcore_kit.cli`.
- **Built-in stable presets**:

  | `agent_id` | `project_rel_path` (template with `<skill_name>`) | `user_rel_path` (default) |
  | --- | --- | --- |
  | `claude` | `.claude/skills/<skill_name>` | `.claude/skills/<skill_name>` |
  | `codex` | `.agents/skills/<skill_name>` | `.agents/skills/<skill_name>` |
  | `gemini` | `.agents/skills/<skill_name>` | `.agents/skills/<skill_name>` |
  | `antigravity` | `.agents/skills/<skill_name>` | `.gemini/config/skills/<skill_name>` |

  Deduplication rule: when multiple selected `agent_id`s resolve to the identical canonical destination path (e.g., `codex` and `gemini` in project scope both map to `.agents/skills/<skill_name>/SKILL.md`), coalesce them into a single write entry listing all covering `agent_ids`.

- **Plan-before-Apply algorithm**:
  1. Normalize input content: accept `Uint8Array`/`bytes` or `string`; if `string`, encode UTF-8 preserving LF (`\n`). (Reject invalid `skill_name` containing `/`, `\`, `..`, NUL, or Windows reserved names.)
  2. Resolve every selected target (built-in + `extra_targets`) for `scope: "project" | "user"` using `os.homedir()` / `Path.home()` and `user_rel_path_by_os[platform]` when defined.
  3. **Full preflight validation pass (zero writes)**:
     - Walk each parent directory component from base root to target directory:
       - Call `lstat`; if symlink **or** (on Windows) reparse point / NTFS Junction → throw `SkillSyncError("SKILL_SYMLINK_REFUSED", ...)`.
       - If exists and not a directory → throw `SkillSyncError("SKILL_CONFLICT", ...)`.
     - Check final `SKILL.md` path via `lstat`:
       - If symlink or Windows reparse point → throw `SkillSyncError("SKILL_SYMLINK_REFUSED", ...)`.
       - If exists and not a regular file → throw `SkillSyncError("SKILL_CONFLICT", ...)`.
       - If exists, read raw bytes (`fs.readFile` / `Path.read_bytes()`); if byte-identical → mark action `"unchanged"`; else if `!force` → throw `SkillSyncError("SKILL_CONFLICT", ...)`; else mark action `"update"`.
       - If not exists → mark action `"create"`.
  4. **Apply pass** (`applySync`, skipped when `dryRun: true`):
     - Visit the coalesced entries in first-occurrence order from the requested target list.
     - For each `"create"` / `"update"` item, recheck the root, parent chain and expected destination state before creating directories. Recheck the resulting parent and destination before replacement. Write using `writeFileAtomic` (binary UTF-8 + LF, POSIX `0644`, Windows transient-lock retry).
     - A failure after apply begins stops further writes. Return or surface completed, failed and unattempted destinations. Each successful replacement remains in place. A caller retries by planning again.
  5. For registry export, call `format_module(..., style="skill")` once per module and pass each document to its own sync plan.
- **Windows NTFS Junction detection**:
  - **Python**: `os.lstat(path).st_file_attributes & stat.FILE_ATTRIBUTE_REPARSE_POINT` (available in Python 3.11+ on Windows).
  - **TypeScript**: `lstat.isSymbolicLink()` catches symlinks; for NTFS Directory Junctions where `lstat` may report `isDirectory()` in some Node/Windows versions, combine `fs.lstat` with `fs.readlink` probe (succeeds on junctions, throws `EINVAL` on normal directories) and `fs.realpath` containment verification.

---

## 7. Conformance Fixtures & Generator Design

### 7.1 Deterministic Fixture Generation

The fixture corpus in [SRS §8](srs.md#8-requirements-traceability-and-acceptance) captures portable inputs and expected outcomes. Use a deterministic Node generator and fixed Ed25519 seeds marked for testing only. Fixture generation performs no network I/O. SDK runners supply their own real filesystem in temporary roots and inject clocks, scripted HTTP responses, and fault barriers where needed.

- `scripts/gen-packs-fixtures.mjs` generates:
  1. `conformance/packs/fixtures/canonical_json.json` — `cases[]` with `{ id, raw_json?, input?, expected_canonical?, expected_error? }`. Use raw input strings for boundary number tokens, nested duplicate keys and invalid Unicode.
  2. `conformance/packs/fixtures/ed25519_verify.json` — fixed test JWKs (active key A, rotation key B, revoked key C, invalid private JWK with `d`) and signed envelopes covering all 15+ pass/fail vectors.
  3. `conformance/packs/fixtures/anti_rollback_and_window.json` — signed catalog inputs, source configuration, injected time, ordered operations, and assertions on results and committed state. Use original JSON strings for unsafe or fractional numeric tokens.
  4. `conformance/packs/fixtures/archive_safety.json` — base64-encoded miniature `tar.gz`, `zip`, and `json` payloads (valid archives, encrypted payload + fixed test XOR/AES key for mock `PayloadDecryptor`, exact-limit and limit+1 archives, traversal/backslash/UNC/reserved-name/NFC-collision/symlink/hardlink/encrypted-zip/CD-LFH-mismatch/zip-bomb payloads) with expected file map or `expected_error`.
  5. `conformance/packs/fixtures/lifecycle_state_machine.json` — ordered scenarios covering opaque candidate checks, durable revocation without staging, signing evidence across restart and rotation, two sequences sharing a digest, concurrent snapshot/prune, lease release, corrupt index, abandoned lock timeout and quiescent recovery. Express process and lock interleaving with named barriers.
  6. `conformance/toolkit/fixtures/remote_routing.json` — routing matrix cases asserting `executed_on`, `fallback_reason`, or propagated error.
  7. `conformance/cli/fixtures/skill_sync.json` — multi-target sync scenarios including LF binary idempotency, conflict/force, symlink/junction refusal, per-OS paths, zero writes on preflight failure, partial apply reporting, `dry_run`, and `remove`.

!!! warning "Source Character Policy (`apdev-rs check-chars`)"
    The repository CI enforces `apdev-rs check-chars` on `python/src`, `typescript/src`, `rust/src`, `rust/tests`, and `rust/examples` (rejecting CJK text and full-width forms in source trees). Keep all non-ASCII / CJK / Emoji test strings strictly inside the JSON files under `conformance/packs/fixtures/`, never hardcoded in SDK source files.

### 7.2 Fixture Acceptance

Each shared file has a version, a unique case ID per scenario, requirement references, concrete inputs, and an explicit result or error code. Regeneration must produce byte-identical UTF-8 JSON files with LF endings. Assert the exact state fields listed by a scenario. Ignore environment-specific paths, generated lease IDs, and timestamps when a scenario does not name them. Match platform-specific cases against actual platform capabilities, including a real NTFS junction on Windows.

The 2026-12-07 Phase 0 baseline pins all seven generated files in `conformance/packs/phase0.sha256`. Run `node scripts/gen-packs-fixtures.mjs --check` from the repository root to check generated bytes and the baseline. Change control is defined in [SRS §8.4](srs.md#84-change-control).

---

## 8. CI Matrix & Phased Implementation Checklist

### 8.1 Three-OS CI Matrix

Extend `.github/workflows/typescript.yml` and `.github/workflows/python.yml` with a dedicated cross-platform test job targeting:

- `ubuntu-latest`
- `macos-latest`
- `windows-latest`

The matrix job runs all `packs` and `skill_sync` unit + conformance tests (including real Windows NTFS Junction creation via `mklink /J` in `windows-latest` tests and POSIX symlink tests on Linux/macOS).

### 8.2 Implementation Checklist

#### Phase 0 — Specifications & Conformance Corpus
- [x] Draft `docs/packs/{index,scope,srs,tech-design}.md` and register the pages in `mkdocs.yml`.
- [x] Cross-reference the Toolkit scope.
- [x] Review the v1.0 requirements, host interfaces, and fixture expectations.
- [x] Generate all seven fixture files under `conformance/{packs,toolkit,cli}/fixtures/` with a deterministic generator.
- [x] Document fixture schema and runner expectations in `conformance/packs/README.md`.
- [x] Freeze the 216-case corpus in `conformance/packs/phase0.sha256` on 2026-12-07.

#### Phase 1 — TypeScript SDK (`apcore-kit/packs` + Companion Enhancements)
- [ ] Add `./packs` node-only subpath export to `typescript/package.json` (0 new runtime deps; verify `toolkit/browser` isolation test passes).
- [ ] Implement `typescript/src/packs/` modules (`canonical-json`, `ed25519`, `semver`, `manifest`, `path-guard`, `tar-gz`, `zip`, `downloader`, `atomic-fs`, `lock`, `storage`, `manager`, `release-checker`, `binding-bridge`).
- [ ] Implement `typescript/src/toolkit/remote-routing.ts` and export from `toolkit`.
- [ ] Implement `typescript/src/cli/skill-sync.ts` and export from `cli`.
- [ ] Wire Vitest conformance runners for all 7 fixture files and add 3-OS CI matrix to `.github/workflows/typescript.yml`.
- [ ] Pass `pnpm build`, `pnpm typecheck`, `pnpm lint`, `pnpm test`, and `apdev-rs check-chars`.

#### Phase 2 — Python SDK (`apcore-kit[packs]` + Companion Enhancements)
- [ ] Add `packs = ["cryptography>=41.0", "httpx>=0.24"]` optional extra to `python/pyproject.toml` (base `dependencies` unchanged).
- [ ] Implement `python/src/apcore_kit/packs/`, `toolkit/remote_routing.py`, and `cli/skill_sync.py`.
- [ ] Wire pytest conformance runners against the exact same 7 fixture files and add 3-OS CI matrix to `.github/workflows/python.yml`.
- [ ] Pass `ruff`, `mypy --strict`, `pytest`, and `apdev-rs check-chars`.

#### Phase 3 — Rust SDK (Deferred)
- [ ] Gate behind `features = ["packs"]` (`default = []`) in `rust/Cargo.toml`.
- [ ] Implement `rust/src/packs/`, remote routing, and skill sync against the frozen conformance fixtures.
- [ ] Verify 100% conformance green across Linux, macOS, and Windows.
