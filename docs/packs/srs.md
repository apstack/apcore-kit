---
description: "Software Requirements Specification (SRS-APCORE-PACKS-001 v1.0) for APCore Kit Packs: signed pure-data pack distribution, remote capability routing with fallback, and safe Agent SKILL.md synchronization."
---

# Software Requirements Specification: apcore-kit Packs

---

## Document Information

| Field | Value |
| --- | --- |
| **Document ID** | SRS-APCORE-PACKS-001 |
| **Version** | 1.0 |
| **Status** | Phase 0 frozen — specification and fixture baseline reviewed |
| **Date** | 2026-12-07 |
| **Target Repository** | `apstack/apcore-kit` (Apache-2.0) |
| **Supported Platforms** | Windows 10/11 (x64 / ARM64) · macOS 13+ (Apple Silicon / Intel) · Linux (glibc / musl, including headless servers, Docker, and WSL) |
| **Delivery Cadence** | Phase 0: Conformance Fixtures → Phase 1: TypeScript → Phase 2: Python → Phase 3: Rust (deferred; wire protocol is Rust-friendly from day one) |

---

## 1. Introduction

### 1.1 Overall Description and Module Placement

This specification defines three coordinated additions to `apcore-kit` that cover asset hot-updates, hybrid local/remote capability routing, and AI coding agent skill synchronization for local-first APCore-based applications:

| Subsystem | Module Location | Opt-in Isolation | Core Problem Solved |
| --- | --- | --- | --- |
| **A. Signed Pack Distribution Engine** | `packs` (Track C optional capability sub-package) | Python: `apcore-kit[packs]`<br/>TypeScript: `apcore-kit/packs`<br/>Rust (Phase 3): `features = ["packs"]` | Fetching, Ed25519 verifying, anti-rollback guarding, safely extracting, digest-addressing, atomically activating/rolling back, and snapshotting signed pure-data packs (prompts, skills, rulesets, bindings), plus read-only application release checking. |
| **B. Remote Capability Proxy Routing & Fallback** | `toolkit` (thin enhancement) | Reuses existing `http-proxy` / `auth` channel | Transparent `local \| remote \| auto` execution routing for remote `apcore` capabilities with explicit, observable transport-only fallback. |
| **C. Agent `SKILL.md` Safe Sync Primitives** | `cli` (thin enhancement) | Reuses existing `cli` extra / feature | Safe, idempotent, atomic synchronization of `SKILL.md` files into one or more local AI coding agent directories. |

### 1.2 Scope Boundaries and Extension Seams

See [Scope & Boundaries](scope.md) for the package ownership and deployment boundaries.

| Out of scope | Owning party or supported interface |
| --- | --- |
| Application binary self-updates | The application or package manager performs installation. `ReleaseChecker` provides upgrade metadata under FR-PACK-007. |
| OS key stores, commercial DRM, encrypted vaults, and entitlement leases | The host manages credentials, licensing, and product-specific encryption. FR-PACK-006 defines `PayloadDecryptor` and `PackStorage`. |
| Domain plugin hosts and executable sandboxes | Hosts consume declarative assets through `PackSnapshot`. Staging and validation **MUST NEVER** import or execute code from the pack. |
| Product-specific payload schemas | The host can validate the extracted data with `ContentValidator` under FR-PACK-006. |
| Integer application release counters | The v1 release check uses SemVer. Signed catalog and pack sequences serve rollback protection. |
| Multi-host shared filesystem coordination | The built-in storage backend supports a locally shared root on a single host. |

---

## 2. Subsystem A: `apcore-kit/packs` Functional Requirements

### 2.1 Transaction Pipeline

```text
Verified catalog
  -> check() commits watermarks and revocations, then issues candidates
  -> stage(candidate) verifies and stores the artifact without activating it
  -> activate(pack_id, sequence) rechecks trust and switches the active version
  -> snapshot() pins the selected digests until release()
```

---

### 2.2 `FR-PACK-001`: Core Data Model and Wire Formats

All persisted state and network wire payloads **MUST** use `snake_case` field names. Signed objects with a defined envelope schema **MUST** reject unknown fields (`additionalProperties: false`). All timestamps **MUST** be RFC 3339 UTC strings (e.g., `2026-12-06T00:00:00Z`). All SHA-256 digests **MUST** be 64-character lowercase hexadecimal strings (`^[0-9a-f]{64}$`). Catalog and pack `sequence` and artifact `size_bytes` **MUST** be integers in `[0, 9007199254740991]`. Validate the JSON number's exact mathematical value for these fields before binary64 rounding can hide an out-of-range or fractional value. A catalog carries at most one current entry per pack ID.

**Identifier syntax constraints** (enforced identically across all SDKs):

- `source_id`, `publisher_id`, `kind`: `^[a-z0-9][a-z0-9._-]{0,63}$`
- `pack.id`: `^([a-z0-9][a-z0-9._-]{0,63})/([a-z0-9][a-z0-9._-]{0,63})$`
  - **Hard invariant**: the namespace prefix before `/` in `pack.id` **MUST** strictly equal `publisher_id`, preventing a publisher from impersonating another namespace.
- `key_id`: `^[A-Za-z0-9._-]{1,100}$`
- `artifact.path`: a relative POSIX URL path without a scheme, leading slash, backslash, query, fragment, empty segments or dot segments. Reject percent escapes that decode to a separator, dot segment or another escape. The result must remain below the directory of the final accepted catalog URL.

#### A. Trust Source Configuration (`SourceConfig`)

Configured locally by the host application; packs have no authority to declare or modify trust roots.

| Field | Type | Required | Constraints and Semantics |
| --- | --- | --- | --- |
| `source_id` | `string` | Yes | Stable source identifier (`^[a-z0-9][a-z0-9._-]{0,63}$`), **not** a URL. |
| `catalog_url` | `string` | Yes | Only `https://` URLs without embedded credentials (`user:pass@`) are allowed by default. `file://` URLs are allowed **only** when `allow_file_urls: true` is explicitly enabled for local development/testing. |
| `mirrors` | `string[]` | No | Same-trust-root mirror catalog URLs. Switching mirrors **does not** change `source_id` binding. |
| `public_keys` | `Ed25519PublicJwk[]` | Yes | At least one Ed25519 public JWK: `{ kty: "OKP", crv: "Ed25519", alg: "Ed25519", kid, x, use?: "sig" }`. **MUST reject any JWK containing private key field `d`.** |
| `revoked_key_ids` | `string[]` | No | Locally revoked key IDs; takes precedence over `public_keys`. |
| `allowed_namespaces` | `string[]` | No | Optional allowlist of permitted `publisher_id` namespaces for this source (strongly recommended for non-official third-party sources). |
| `channel` | `"stable" \| "preview"` | No | Default `"stable"`. A `"stable"` source **MUST NEVER** silently accept a `"preview"` catalog. |
| `purpose_prefix` | `string` | No | Domain-separation prefix for signatures; default `"apcore-packs"` (configurable for compatibility with existing signing services). |
| `scope` | `string` | No | Optional region or environment isolation tag (e.g., `"global"`, `"eu"`, `"cn"`). Included in the signed input to prevent cross-scope replay. Defaults to `"default"` when omitted. |
| `allow_file_urls` | `boolean` | No | Default `false`. Enables `file://` URLs for local development and tests. |
| `signing_input_builders` | Host callback map keyed by role | No | Locally configured compatibility hooks for `catalog`, `pack`, or `release`, where applicable. This is a host object field, never a JSON wire field. |

#### B. Signature Block (`SignatureBlock`)

```json
{
  "alg": "Ed25519",
  "key_id": "2026-q4-official",
  "sig": "<88-char padded standard base64 representing exactly 64 raw bytes>"
}
```

#### C. Signed Catalog Manifest (`CatalogManifest`)

| Object | Required fields | Optional fields and interpretation |
| --- | --- | --- |
| Catalog | `schema_version` is the string `"1.0"`. `source_id` is an identifier, `channel` is `stable` or `preview`, `sequence` is an exact integer, `issued_at` and `expires_at` are UTC timestamps, `packs` is an array of entries, and `signature` is a signature block. | `scope` is a string and defaults to `default` for context checks. `revoked_packs` is an array and defaults to an empty list for policy checks. |
| Pack entry | `id`, `publisher_id` and `kind` are identifiers, `version` is a SemVer string, `sequence` is an exact integer, `compat_range` is a SemVer range string, `issued_at` and `expires_at` are UTC timestamps, `artifact` is an object, and `permissions` is an array of strings. | `changelog` is an array of strings. |
| Artifact | `format` is `json`, `tar.gz` or `zip`, `path` is a relative URL path, `sha256` is a digest, `size_bytes` is an exact integer, and `encrypted` is a boolean. | `plaintext_sha256` is required for encrypted artifacts and omitted for unencrypted artifacts. |
| Revocation | `id` is a pack ID, `version` is a SemVer string, `reason` is a string, and `revoked_at` is a UTC timestamp. | `sha256` scopes the revocation to one artifact. Omission covers the whole version. |

Reject missing, ill-typed, or unknown fields with `PACK_INVALID_MANIFEST`. Signature-block verification and artifact URL policy failures use the specific codes in FR-PACK-002 and FR-PACK-004. Apply optional wire-field defaults when interpreting the verified data. The signed object and watermark digest preserve which fields were present on the wire.

```json
{
  "schema_version": "1.0",
  "source_id": "official",
  "channel": "stable",
  "scope": "global",
  "sequence": 42,
  "issued_at": "2026-12-06T00:00:00Z",
  "expires_at": "2027-01-05T00:00:00Z",
  "packs": [
    {
      "id": "acme/prompts-core",
      "publisher_id": "acme",
      "kind": "prompt-pack",
      "version": "1.2.0",
      "sequence": 12,
      "compat_range": ">=0.1.0 <1.0.0",
      "issued_at": "2026-12-06T00:00:00Z",
      "expires_at": "2027-06-06T00:00:00Z",
      "artifact": {
        "format": "tar.gz",
        "path": "packs/acme/prompts-core/1.2.0.tar.gz",
        "sha256": "<64 lowercase hex of wire bytes>",
        "size_bytes": 184320,
        "encrypted": false
      },
      "permissions": [],
      "changelog": ["Refresh prompt templates for v1.2"]
    }
  ],
  "revoked_packs": [
    {
      "id": "acme/prompts-core",
      "version": "1.0.0",
      "sha256": "<optional 64 lowercase hex>",
      "reason": "Broken template variable reference",
      "revoked_at": "2026-12-05T12:00:00Z"
    }
  ],
  "signature": {
    "alg": "Ed25519",
    "key_id": "2026-q4-official",
    "sig": "<88-char padded base64>"
  }
}
```

#### D. Supported Artifact Payload Formats

- **Single-file JSON payload (`artifact.format = "json"`)**: Allows a remote artifact to be a self-contained JSON document (optionally carrying its own `signature`). After verifying the digest (and the signature when present), store the verified plaintext bytes verbatim at `packages/<sha256>/payload.json`.
- **Archive directory payloads (`artifact.format = "tar.gz" | "zip"`)**: Both `.tar.gz` and `.zip` are supported natively across Windows, macOS, and Linux. An archive root may optionally contain a descriptive `pack.json`, but **all authoritative metadata (`id`, `publisher_id`, `version`, `sequence`, `compat_range`, `permissions`) MUST come exclusively from the verified `CatalogManifest` entry**. Self-declared metadata inside the archive is never trusted for security decisions.

---

### 2.3 `FR-PACK-002`: Cryptography and Canonical JSON Contract

All SDKs **MUST** produce byte-identical canonical JSON and signing inputs, aligned with RFC 8785 (JSON Canonicalization Scheme, JCS):

1. **Canonical JSON rules**:
   - Accept only valid JSON values. Parse every JSON number as IEEE 754 binary64 for JCS, including integer literals, and reject overflow to a non-finite value. Apply the separate exact integer field constraints in FR-PACK-001.
   - Reject `NaN`, `Infinity`, `-Infinity`, and lone UTF-16 surrogates (`U+D800..U+DFFF`).
   - Serialize `-0` as `0` and format numbers according to ES2015 / RFC 8785 §3.2.2.3 shortest round-trip decimal representation.
   - Sort object keys ascending by UTF-16 code-unit order (RFC 8785 §3.2.3), with no extraneous whitespace after `:` or `,`.
   - Reject duplicate object keys at every depth and reject more than 64 nested array or object levels, counting the outermost container as level 1. Validate unknown fields against the applicable envelope schema. A signed single-file pack may carry application-defined payload fields.
2. **Domain-separated signing input**:
   - Construct `unsigned_obj` by removing only the top-level `signature` property from the parsed object.
   - Compute the UTF-8 byte sequence:
     ```text
     <purpose_prefix>/<role>/v1/<scope>/<key_id>\n<canonical_json(unsigned_obj)>
     ```
     where:
     - `<purpose_prefix>` defaults to `"apcore-packs"` (from `SourceConfig.purpose_prefix`);
     - `<role>` is `"catalog"`, `"pack"`, or `"release"` (used by `ReleaseChecker`);
     - `<scope>` is `SourceConfig.scope` or `"default"` if omitted;
     - `<key_id>` is `signature.key_id`;
     - The separator is a single LF byte (`0x0A`).
   - A host may explicitly configure a deterministic signing-input builder for a legacy source and role as specified in FR-PACK-006. The SDK continues to enforce strict parsing, key selection and revocation, Ed25519 verification, and signed context binding.
3. **Ed25519 verification hard rules**:
   - Reject `signature.alg !== "Ed25519"` (`PACK_SIGNATURE_INVALID`).
   - Reject non-canonical Base64 for `signature.sig`: it **MUST** be strict standard Base64 with `=` padding (exactly 88 characters), round-tripping cleanly to exactly 64 raw bytes (`PACK_SIGNATURE_INVALID`).
   - Reject any `key_id` present in `SourceConfig.revoked_key_ids` (`PACK_KEY_REVOKED`) before looking up `public_keys`.
   - Reject unknown `key_id` not present in `SourceConfig.public_keys` (`PACK_KEY_UNKNOWN`).
   - Reject any JWK in `public_keys` that contains private key parameter `d` (`PACK_SIGNATURE_INVALID`).
   - Reject an Ed25519 public JWK whose `x` fails Base64url decoding or yields a value other than 32 bytes (`PACK_SIGNATURE_INVALID`).
   - Support multiple active public keys per source for zero-downtime key rotation.

---

### 2.4 `FR-PACK-003`: Anti-Rollback, Time Windows, Compatibility, and Source Pinning

1. **Catalog context binding** (prevents cross-source, cross-channel, and cross-scope replay):
   - After cryptographic verification succeeds, **MUST** assert:
     - `manifest.source_id === source_config.source_id`
     - `manifest.channel === (source_config.channel ?? "stable")`
     - `(manifest.scope ?? "default") === (source_config.scope ?? "default")`
   - Any mismatch **MUST** fail with `PACK_INVALID_MANIFEST`.
2. **Monotonic sequences and catalog commit**:
   - Under the mutation lock, `check()` validates against the latest index and commits the accepted catalog watermark, all observed pack watermarks, and all revocations in one atomic update before returning candidates. This applies even if no candidate is compatible or eligible for staging. A rejected catalog leaves the index unchanged.
   - Use SHA-256 of the RFC 8785 canonical unsigned catalog for the per-source watermark and SHA-256 of the RFC 8785 canonical full entry for the per-`(source_id, pack_id)` watermark. Entry identity includes permissions and artifact metadata. Re-signing an unchanged catalog with another trusted key preserves its watermark identity.
   - A lower sequence yields `PACK_ROLLBACK_DETECTED`. An equal sequence with the same canonical digest is idempotent. An equal sequence with a different canonical digest yields `PACK_SEQUENCE_CONFLICT`. Omission, key rotation, disable, and prune preserve watermarks.
   - Record signed revocations by source, pack ID, version, and optional artifact digest. Without a digest the revocation covers every artifact for that source, pack ID and version. Revocations are cumulative, apply immediately to matching installed and future candidates, and are retained across later catalogs and restarts. If a match is currently selected, keep its selection so new snapshots fail with `PACK_REVOKED` until an explicit disable, rollback, or activation of an eligible replacement.
3. **Time windows and offline staleness policy**:
   - `expires_at` **MUST** be strictly later than `issued_at` (`PACK_INVALID_MANIFEST`).
   - `check()` enforces the catalog window and reports `PACK_MANIFEST_EXPIRED` in diagnostics for excluded out-of-window entries. `stage()` enforces both catalog and entry windows at promotion. `activate()` and `rollback()` enforce the stored entry window. A window fails if `now > expires_at + clock_skew_seconds` (default `60`) or `now < issued_at - clock_skew_seconds`; actions targeting that entry fail with `PACK_MANIFEST_EXPIRED`.
   - When reading locally activated packs offline (`snapshot()`), support two explicit policies:
     - `strict`: reject expired packs with `PACK_MANIFEST_EXPIRED`.
     - `allow_stale_offline`: allow an expired entry with `stale: true` only in configured offline mode. Both policies reject entries that are not yet valid, revoked packs, and invalid or revoked signing keys. Catalog expiry governs online catalog acceptance. Installed artifacts use the signed entry's window for local operations.
4. **Host API compatibility (`compat_range`)**:
   - The host declares `host_api_version` (SemVer string, e.g., `"0.2.0"`) when constructing `PackManager`.
   - `check()` excludes entries with incompatible ranges and reports `PACK_INCOMPATIBLE_HOST` in diagnostics.
   - Every `stage()` and `activate()` **MUST** evaluate `entry.compat_range` against `host_api_version` and reject mismatches with `PACK_INCOMPATIBLE_HOST`.
5. **Source pinning and namespace enforcement**:
   - Record `(source_id, publisher_id, id)` for every installed pack and require the ID's first path segment to equal `publisher_id`.
   - If `source_config.allowed_namespaces` is non-empty, exclude entries whose `publisher_id` is outside the allowlist from `check().candidates` and report `PACK_NAMESPACE_DENIED` in diagnostics. An otherwise valid catalog still commits its trust state. Staging an entry that fails the namespace guard returns the same code.
   - Once a pack is staged, pin its ID to that source in the store. A later `check()` for another source excludes entries for that ID and reports `PACK_SOURCE_CONFLICT` in diagnostics. Stage and activate enforce the same pin. Disable and prune preserve the pin. Source migration is outside this API.
6. **Permission escalation consent**:
   - Compare the target's `permissions[]` with the selected version's permissions, using the empty set if no version is selected.
   - `check()` reports `requires_consent` and `added_permissions[]` as of its index commit. `activate()` and `rollback()` repeat the comparison under the lock and require explicit `consent_granted` (`consentGranted` in TypeScript) for any added permission, including on first install. Without consent, fail with `PACK_CONSENT_REQUIRED`.

---

### 2.5 `FR-PACK-004`: Bounded Quarantined Download and Safe Extraction

Every remote artifact is treated as hostile input until verified and safely extracted.

#### A. Bounded I/O Defaults (Configurable, Safe by Default)

| Limit | Default | Error Code on Violation |
| --- | --- | --- |
| `max_manifest_bytes` | `64 KiB` (65,536 B) | `PACK_ARCHIVE_LIMIT_EXCEEDED` |
| `max_archive_bytes` | `64 MiB` (67,108,864 B) | `PACK_ARCHIVE_LIMIT_EXCEEDED` |
| `max_entry_bytes` | `16 MiB` (16,777,216 B) | `PACK_ARCHIVE_LIMIT_EXCEEDED` |
| `max_unpacked_bytes` | `128 MiB` (134,217,728 B) | `PACK_ARCHIVE_LIMIT_EXCEEDED` |
| `max_plaintext_bytes` | `64 MiB` (67,108,864 B) | `PACK_ARCHIVE_LIMIT_EXCEEDED` |
| `max_entries` | `10,000` | `PACK_ARCHIVE_LIMIT_EXCEEDED` |
| `max_path_depth` | `16` | `PACK_UNSAFE_PATH` |
| `max_rel_path_len` | `180` UTF-16 code units | `PACK_UNSAFE_PATH` |
| `download_timeout_ms` | `30,000` | `PACK_DOWNLOAD_FAILED` |

#### B. Network Boundaries

- Enforce the manifest byte cap during `check()` and the artifact byte cap during `stage()`. Count streamed bytes incrementally. A configured bound violation yields `PACK_ARCHIVE_LIMIT_EXCEEDED`. A mismatch with the signed `artifact.size_bytes` within that bound yields `PACK_DIGEST_MISMATCH`. The configured bound takes precedence when both are exceeded.
- Reject plaintext `http://` URLs by default (`PACK_DOWNLOAD_FAILED`).
- Follow at most three same-origin HTTPS redirects. Artifact URLs, including redirects, must remain below the selected catalog or mirror's directory. Reject unauthorized schemes, credentials, origins, or artifact paths with `PACK_DOWNLOAD_FAILED`.
- Download requests **MUST NOT** transmit user business content, local file paths, or device tracking identifiers.

#### C. Quarantine, Integrity Verification, and Cross-Platform Safe Extraction

1. **Quarantine staging**: Download into `<pack_root>/quarantine/<uuid>/` on the **same filesystem/volume** as `<pack_root>/packages/`.
2. **Dual integrity verification (Encrypt-then-Verify)**:
   - First verify downloaded wire bytes match both `artifact.size_bytes` and `artifact.sha256`. On mismatch, clean up quarantine immediately and fail with `PACK_DIGEST_MISMATCH`.
   - If `artifact.encrypted === true`:
     - `artifact.plaintext_sha256` **MUST** be present and valid 64-char lowercase hex (`PACK_INVALID_MANIFEST` if missing).
     - If no `PayloadDecryptor` hook is configured, fail immediately with `PACK_DECRYPTION_REQUIRED`.
     - Invoke the host decryptor only after wire size and digest verification. Enforce `max_plaintext_bytes` on its result and verify `artifact.plaintext_sha256` before parsing or extraction. Enforce the single-file entry and unpacked-byte limits on JSON payloads.
   - For an unencrypted artifact, omit `plaintext_sha256`.
3. **Strictest cross-platform per-entry extraction validation** (enforced identically on Linux, macOS, and Windows so any pack accepted on one OS extracts safely on all three):
   - Path separators **MUST** be POSIX `/`. Strip at most one trailing slash for a directory. Reject backslashes, absolute or drive paths, empty, `.` or `..` segments, NUL, ASCII controls, and invalid UTF-8 (`PACK_UNSAFE_PATH`). Reserve the first path segment `.complete` case-insensitively, including when it would be an implicit directory.
   - Reject Windows illegal filename characters (`< > : " | ? *`), path segments ending with `.` or space (`"foo."`, `"foo "`), and Windows reserved device names (`CON`, `PRN`, `AUX`, `NUL`, `COM1–COM9`, `LPT1–LPT9`, including with any extension such as `CON.json`, case-insensitively) (`PACK_UNSAFE_PATH`).
   - Enforce depth and UTF-16 relative length on every OS. On Windows, enforce a conservative 240 UTF-16 code-unit absolute path limit on store-managed paths, including the actual root, quarantine, digest directory and temporary file names. This v1 limit applies with or without Windows long-path support. Reject over-budget paths with `PACK_UNSAFE_PATH` before creating the affected output.
   - **Case and Unicode collision rejection**: Require NFC-normalized UTF-8 paths. Track every path prefix using default Unicode lowercase on NFC strings, including implicit directories. Reject duplicate explicit entries, differently spelled prefixes with the same key, and file/directory conflicts. A file or directory that already exists on its first planned creation is a destination alias and yields `PACK_UNSAFE_PATH`.
   - Reject symbolic links, hard links, block/char devices, FIFOs, and sockets; permit **only regular files and directories** (`PACK_UNSAFE_PATH`).
   - **Archive profiles**:
     1. Accept gzip-compressed USTAR with regular files and directories. Reject GNU extensions, PAX headers, and other unsupported tar entry types with `PACK_UNSAFE_PATH`.
     2. Accept single-disk ZIP32 with Store (0) or Deflate (8), and UTF-8 filenames (ASCII when the UTF-8 flag is absent). Reject ZIP64, data descriptors (general-purpose bit 3), ZIP encryption, and unsupported flags, methods or extra fields that replace names or sizes with `PACK_INVALID_MANIFEST`. Use the Central Directory as the authoritative entry list. Verify that local filenames match byte-for-byte (`PACK_UNSAFE_PATH`), and that flags, method, size and CRC declarations agree (`PACK_INVALID_MANIFEST`). Reject non-regular/non-directory entries and link metadata (`PACK_UNSAFE_PATH`).
     3. Count actual output bytes while extracting. Bound violations yield `PACK_ARCHIVE_LIMIT_EXCEEDED`. For ZIP, a decoded-size or CRC32 mismatch within the configured bounds yields `PACK_DIGEST_MISMATCH`.
   - Reject single-file decompressed size exceeding `max_entry_bytes`, total decompressed bytes exceeding `max_unpacked_bytes`, or total entries exceeding `max_entries` (`PACK_ARCHIVE_LIMIT_EXCEEDED`).
   - Enforce `allowed_extensions` file allowlist (default: `[".json", ".yaml", ".yml", ".md", ".txt", ".toml"]`, matched case-insensitively on the final extension). Hosts may supply custom extensions (e.g., static media assets); path traversal, reserved names, symlinks, and size bounds remain unconditionally enforced under any custom list.
4. **Host content validation**: Invoke the optional read-only `ContentValidator` after extraction and before promotion. On rejection or callback failure, delete the operation's quarantine directory and fail with `PACK_CONTENT_INVALID`.

---

### 2.6 `FR-PACK-005`: Immutable Storage, State Machine, Atomic Activation, and Task Snapshots

#### A. Standard Local Directory Layout

```text
<pack_root>/
├── index.json              # Atomically written local registry (schema_version: "1.0")
├── .lock                   # Exclusive-create mutex for a local filesystem
├── packages/
│   └── <sha256>/           # Content-addressed immutable directory (contains .complete marker)
└── quarantine/
    └── <tmp-id>/           # Isolated staging area (auto-cleaned on failure; invisible to readers)
```

!!! warning "Fail-Closed Index Corruption Protection"
    If `index.json` exists on disk but cannot be read or parsed, fails schema validation, or carries an unsupported `schema_version`, every index operation **MUST** fail with `PACK_INDEX_CORRUPTED`. Preserve the index and package directories for recovery.

#### B. Pack Lifecycle State Machine

Version records are keyed by pack ID and signed sequence. Distinct versions may share the same artifact digest. The index records one selected sequence per pack ID and a separate revocation history.

| Action | State transition |
| --- | --- |
| `stage(candidate)` | Adds a verified staged version. The selected sequence stays unchanged. |
| `activate(pack_id, sequence)` or `rollback(pack_id, sequence)` | Selects the eligible target version atomically. The previously selected version is retained as a local version. |
| `disable(pack_id)` | Clears the selected sequence. Retains staged and previously selected versions. |
| `check()` commits a revocation | Makes all matching versions ineligible for selection and new snapshots. Existing snapshot leases continue pinning their directories. |

#### C. Public `PackManager` Operations

| Operation | Behavior and Key Invariants |
| --- | --- |
| `check(source_id)` | Fetches and verifies one source's catalog, commits trust state, then returns `CheckResult` with manager-issued candidates and diagnostics. It writes only the index and lock files. A catalog failure yields no candidates. |
| `stage(candidate)` | Accepts only a live opaque candidate issued by this manager after a successful `check()`. Reject a fabricated or foreign handle with `PACK_STALE_CANDIDATE`. For a recognized handle, an applicable revocation yields `PACK_REVOKED`; otherwise a superseded watermark yields `PACK_STALE_CANDIDATE`. Validate trust before download and again under the lock before promotion. Publish the immutable directory and record the staged sequence with its verifiable catalog evidence. The selected sequence stays unchanged. |
| `activate(pack_id, sequence, options?)` | Under the lock, require an installed complete version matching the current pack watermark. An older unrevoked target yields `PACK_ROLLBACK_DETECTED`. Verify the stored signed catalog using current source configuration, check pinning, compatibility, the entry window, revocations, and consent, then atomically change the selected sequence. |
| `snapshot(pack_ids?)` | Under the lock, resolve and verify each requested or selected version, write a durable lease for its digests, and return an immutable mapping of `pack_id` to `{ version, sequence, sha256, root_path, stale }` with an idempotent `release()`. A revoked selection fails with `PACK_REVOKED`. An explicitly requested unselected pack fails with `PACK_NOT_FOUND`. Lease acquisition is all-or-nothing. |
| `rollback(pack_id, sequence, options?)` | Selects a locally staged sequence below the pack watermark with the same checks and consent as activation, with an explicit exception to the watermark equality rule. Leaves all watermarks intact. |
| `disable(pack_id)` | Clears the selection while retaining the stored versions, source pin, revocations, and leases. |
| `list()` | Reads the committed index offline without taking a lease. Includes installed, selected, and revoked state. |
| `prune(referenced_digests?)` | Under the lock, retain selected versions, live lease digests, and caller-supplied digests. Remove other package directories and their index version records. Preserve trust watermarks, pins, and revocations. Unowned quarantine cleanup is an offline maintenance operation. |

All processes sharing a local pack root must use the same locking and lease protocol and coordinated source trust configuration. The host holds a snapshot until all reads finish, then calls `release()` in a `finally` block or equivalent. Leases survive process crashes and never expire automatically. An operator may remove abandoned lease records only during quiescent maintenance after confirming all processes that could use the root have stopped. Active workloads keep access to an already acquired snapshot during future updates and revocations.

#### D. Rejected Lifecycle Transitions

| Attempt | Result | Committed state |
| --- | --- | --- |
| Check rejects a catalog or any of its watermarks | The applicable error in §5. No candidates are issued. | Index and package directories remain unchanged. |
| Stage receives a fabricated, foreign, or superseded candidate | `PACK_STALE_CANDIDATE`. A recognized candidate whose version is now revoked yields `PACK_REVOKED`. | No version or directory is published. |
| Activate an older, unrevoked sequence that remains installed | `PACK_ROLLBACK_DETECTED`. An explicit eligible `rollback()` can select it. | Selection and watermarks remain unchanged. |
| Activate or roll back to an unavailable, revoked, or incompatible version | `PACK_NOT_FOUND`, `PACK_REVOKED`, or `PACK_INCOMPATIBLE_HOST`, as applicable. | Selection and watermarks remain unchanged. |
| Activate or roll back with new permissions and no explicit consent | `PACK_CONSENT_REQUIRED`. | Selection and watermarks remain unchanged. |
| Snapshot requests an unselected or revoked pack | `PACK_NOT_FOUND` or `PACK_REVOKED`, respectively. | No lease is committed, including for other requested packs. |
| Repeat release of a successfully released snapshot | Idempotent success. | No additional mutation. |

---

### 2.7 `FR-PACK-006`: Host Extension Hooks and `apcore` Integration

Packs owns strict parsing, canonical serialization, Ed25519 verification, SHA-256 verification, trust policy, archive bounds, and activation. It uses the SDK's standard or optional crypto dependencies specified in §7. The host supplies trusted public keys and owns any product-specific encryption library, platform key store, or key service used by its decryptor. Publishers sign externally and retain their private signing keys outside Packs.

| Interface | Contract |
| --- | --- |
| `PayloadDecryptor` (optional) | `decrypt(ciphertext, entry, max_plaintext_bytes) -> bytes` receives digest-verified ciphertext, an immutable signed entry, and the output cap. It owns decryption, key retrieval, and any encryption-envelope authentication. It must bound output while decrypting. The SDK rejects an oversized result with `PACK_ARCHIVE_LIMIT_EXCEEDED`, a callback failure or invalid return with `PACK_DECRYPTION_FAILED`, and a plaintext digest mismatch with `PACK_DIGEST_MISMATCH`. A missing hook for an encrypted pack yields `PACK_DECRYPTION_REQUIRED`. |
| `ContentValidator` (optional) | `validate(unpacked_dir, entry) -> ValidationResult` receives a verified quarantine directory for read-only inspection. It must leave the directory unchanged and complete all reads before returning. A result with `valid: true` allows staging to proceed. `valid: false`, an invalid result, or a callback failure yields `PACK_CONTENT_INVALID`. |
| `SigningInputBuilder` (optional) | A host-configured deterministic adapter per source and allowed role, receiving the read-only unsigned object, verification context, and signature metadata and returning bytes. It must cover the entire unsigned object and bind role, scope and key ID. It must complete synchronously without I/O, configuration changes, or calls back into the manager. Failure yields `PACK_SIGNATURE_INVALID`. If configured, only those bytes are verified for that source and role. |
| `PackStorage` (optional) | The default is `LocalFilePackStorage`. A host backend must preserve the same atomic index, mutual exclusion, path containment, immutable promotion, and lease semantics. Its package and quarantine directories must be accessible to the SDK's filesystem operations. |
| `load_bindings_from_snapshot` (optional bridge) | Reads `.binding.yaml` inside a held snapshot using the Toolkit metadata loader and returns `ScannedModule` values. The host retains the snapshot lease while using its paths. |

Decryption and content validation may be synchronous or asynchronous. Run them outside the store lock on immutable entry data. Callback errors exposed by the SDK must omit secrets, ciphertext, and plaintext. Hosts must prevent concurrent mutation of the store or quarantine tree by other code.

---

### 2.8 `FR-PACK-007`: Read-Only Application Version Checker (`ReleaseChecker`)

`ReleaseChecker` is strictly **read-only version comparison plus upgrade hints** — it never downloads binaries or mutates executables.

In v1 the current and latest application versions are SemVer strings. Report `update_available: true` exactly when the latest version has higher SemVer precedence. The host supplies its application version, and Packs separately uses `host_api_version` for compatibility and signed `sequence` values for rollback protection. An integer application-version comparison rule is reserved for a future version of the release protocol.

- **Inputs**:
  - `current_version` (SemVer)
  - `release_manifest_url` (`https://`, or `file://` if `allow_file_urls: true`)
  - `channel` (`"stable" | "preview"`, default `"stable"`)
  - `public_keys` (optional; when provided, requires and verifies a `release.json` signature using FR-PACK-002 with role `release`). A host may supply revoked key IDs, scope, purpose prefix and a legacy signing-input builder for this role. This configuration is separate from pack catalog sources.
  - `cache_path` (optional local JSON cache path)
  - `check_interval_seconds` (default `86400`, 24-hour cooldown)
- **Output**: `ReleaseCheckResult { current_version, latest_version, update_available, channel, release_notes_url?, upgrade_hints?: Record<install_method, string>, checked_at, from_cache }`.
- **Hard rules**:
  1. **MUST NEVER** perform implicit network requests during CLI startup or `--help`; checks execute only on explicit invocation or opt-in periodic schedule.
  2. Require the manifest channel to match the configured channel. Reject a prerelease `latest_version` on the stable channel and reject invalid input or manifest versions with `PACK_INVALID_MANIFEST`.
  3. Network errors or timeouts **MUST** return a structured error or safely fall back to cached metadata without blocking host startup. An invalid fresh manifest or failed signature verification must surface as an error. Cached metadata must meet the same channel, time-window and verification rules as a fresh manifest.

---

## 3. Subsystem B: `apcore-kit/toolkit` Remote Capability Routing and Fallback

Extends `HTTPProxyRegistryWriter` and `DeviceAuthClient` to support hybrid local/cloud execution without duplicating proxy plumbing.

### `FR-REMOTE-001`: Execution Routing Modes

Define `execution_target: "local" | "remote" | "auto"`:

- `local`: Invoke only the local handler; trigger zero network requests.
- `remote`: Invoke only the remote `apcore` HTTP endpoint (reusing `HTTPProxyRegistryWriter` transport and `auth_header_factory`); propagate structured errors directly.
- `auto`: Use the registered fallback handler when offline or when no endpoint is configured. After a remote attempt, fallback requires both an eligible transport failure and assurance that the request was never dispatched or that repeating the operation across both handlers is safe. Unknown dispatch state defaults to propagating the remote failure. A timeout, connection reset or HTTP `503` alone provides no assurance.

### `FR-REMOTE-002`: Explicit Observable Fallback

- Every routed invocation **MUST** attach or emit observable provenance metadata:
  ```json
  {
    "target_requested": "auto",
    "executed_on": "fallback",
    "fallback_reason": "transport_timeout"
  }
  ```
  where `executed_on` is `"local" | "remote" | "fallback"` and identifies the final handler invoked. On failure, expose the same provenance through the invocation's error metadata or observer while preserving the original propagated error. A failed remote handler can report `executed_on: "remote"` even when the transport establishes that the request never left the host. Include `fallback_reason` only when the fallback handler is invoked.
- Business and authorization failures, including `400`, `401`, `403`, `404`, `409`, `422` and `429`, must propagate. Caller cancellation also propagates. The transport may establish failure before dispatch, or the host may opt in for operations known to be repeatable end-to-end or protected by shared deduplication.

### `FR-REMOTE-003`: Cross-Language Conformance

Routing decisions, fallback-eligible error classification, and `execution_provenance` shapes **MUST** be pinned by `conformance/toolkit/fixtures/remote_routing.json` and executed identically by TypeScript and Python test suites.

---

## 4. Subsystem C: `apcore-kit/cli` Agent `SKILL.md` Safe Sync

Provides portable, atomic, symlink-safe synchronization of `SKILL.md` files across multiple AI coding agent directories.

### `FR-SKILL-001`: Data-Driven Target Directory Model

- Define `SkillTarget`:
  ```text
  {
    agent_id: string,
    project_rel_path: string,
    user_rel_path: string,
    user_rel_path_by_os?: { win32?: string, darwin?: string, linux?: string },
    filename?: string  // default "SKILL.md"
  }
  ```
- User-scope paths **MUST** resolve via cross-platform home directory lookup (`os.homedir()` in Node, `Path.home()` in Python — natively honoring `%USERPROFILE%` on Windows and `$HOME` on POSIX), with optional per-OS overrides for tools whose user directories differ across Windows (`AppData/Roaming/...`), macOS (`Library/Application Support/...`), and Linux (`~/.config/...`).
- Ship a minimal, stable built-in preset set covering standard locations (`claude`, `.agents/skills/` convention targets such as `codex`, `gemini`, `antigravity`).
- Accept caller-supplied `extra_targets` to add or override arbitrary agent/IDE directories without hardcoding fast-changing third-party IDE paths into cross-language conformance fixtures.

### `FR-SKILL-002`: Safe Atomic Write and Idempotency Invariants

1. **Plan-before-Apply**: Validate every destination path before creating directories or writing any byte. If any target fails validation, abort the entire batch leaving zero partial writes.
2. **Symlink and Windows NTFS Junction refusal**: Inspect **every parent directory segment and the destination file** with `lstat`. Refuse symbolic links on all OSes and refuse NTFS directory junctions / reparse points (`FILE_ATTRIBUTE_REPARSE_POINT`) on Windows with `SKILL_SYMLINK_REFUSED`.
3. **Binary UTF-8 + LF idempotency and conflict protection**: Read and write `SKILL.md` strictly in binary mode as UTF-8 with LF (`\n`) line endings (preventing implicit CRLF translation on Windows). If existing bytes match exactly, mark the target `unchanged` and skip writing. If the target exists with differing content and `force: true` is not set, fail with `SKILL_CONFLICT`.
4. **Cross-platform atomic replace**: Write to a temporary file inside the target's parent directory, set POSIX mode `0644` on POSIX systems (do not assert POSIX mode bits on Windows), atomically replace (`os.replace` / `fs.rename`, with bounded retry on Windows `EPERM`/`EACCES`/`EBUSY`), clean up temporary files on error, and never touch unrelated sibling files.
5. **Application results**: Apply destinations in the order of first occurrence in the requested target list after coalescing duplicates. Revalidate each planned destination just before writing it. Preflight errors leave every destination untouched. After apply starts, each replacement is atomic independently. Stop on the first failure and report completed, failed, and unattempted destinations so callers can retry with a fresh plan.

### `FR-SKILL-003`: Standard Operations

- Expose `plan_sync(...)` (supports dry-run preview), `apply_sync(...)`, `list_installed(...)`, and `remove_skill(...)` (removes only managed skill files, never unrelated directories or sibling files).
- Generate each `SKILL.md` with `toolkit.format_module(module, style="skill")` (`formatModule(module, { style: "skill" })` in TypeScript), then plan and sync that module's file.

---

## 5. Cross-Language Error Catalogue

Following `apcore`'s error naming convention (short subsystem prefixes without an `APCORE_` prefix), all SDKs **MUST** raise structured errors carrying these deterministic machine error codes:

| Error Code | Subsystem | Trigger Condition |
| --- | --- | --- |
| `PACK_INVALID_MANIFEST` | `packs` | Malformed JSON, duplicate keys, unknown fields, missing required fields, invalid identifier/SemVer, context mismatch (`source_id`/`channel`/`scope`), or invalid ZIP flags. |
| `PACK_SIGNATURE_INVALID` | `packs` | Non-Ed25519 `alg`, non-canonical Base64, signature length ≠ 64 B, verification failure, invalid Ed25519 public-key bytes, or private key field `d` in JWK. |
| `PACK_KEY_UNKNOWN` | `packs` | `key_id` is not present in `SourceConfig.public_keys`. |
| `PACK_KEY_REVOKED` | `packs` | `key_id` matches `SourceConfig.revoked_key_ids`. |
| `PACK_MANIFEST_EXPIRED` | `packs` | Current time is outside `[issued_at - skew, expires_at + skew]`, or offline `strict` policy encounters an expired pack. |
| `PACK_ROLLBACK_DETECTED` | `packs` | Catalog or pack `sequence` is less than the locally recorded high-water mark during a check or ordinary activation. |
| `PACK_SEQUENCE_CONFLICT` | `packs` | Catalog or pack `sequence` equals the local high-water mark and its canonical catalog or entry digest differs. |
| `PACK_STALE_CANDIDATE` | `packs` | Candidate is foreign, fabricated or no longer matches the current catalog and pack watermark. |
| `PACK_NOT_FOUND` | `packs` | An operation requiring a selected or installed version cannot resolve a complete local version. |
| `PACK_INCOMPATIBLE_HOST` | `packs` | Host `host_api_version` does not satisfy `compat_range`. |
| `PACK_NAMESPACE_DENIED` | `packs` | `publisher_id` is not in `SourceConfig.allowed_namespaces`. |
| `PACK_SOURCE_CONFLICT` | `packs` | Attempt to install or activate a pack from a different `source_id` than the currently installed pack with the same `id`. |
| `PACK_REVOKED` | `packs` | Attempt to stage, activate, roll back to, or snapshot a revoked pack version. |
| `PACK_DOWNLOAD_FAILED` | `packs` | Offline mode, network error, timeout, disallowed URL, or prohibited redirect. |
| `PACK_DIGEST_MISMATCH` | `packs` | Signed wire size or digest, plaintext digest, or ZIP decoded size or CRC32 does not match. |
| `PACK_ARCHIVE_LIMIT_EXCEEDED` | `packs` | Manifest, archive, entry, total unpacked size, or entry count exceeds configured bounds. |
| `PACK_UNSAFE_PATH` | `packs` | Path traversal, backslash, absolute/drive/UNC path, symlink/hardlink/special file, Windows reserved name or illegal char, length/depth limit, NFC/case collision, or disallowed file extension. |
| `PACK_DECRYPTION_REQUIRED` | `packs` | `artifact.encrypted === true` but no `PayloadDecryptor` hook is registered. |
| `PACK_DECRYPTION_FAILED` | `packs` | Registered `PayloadDecryptor` threw an error or failed to decrypt. |
| `PACK_CONTENT_INVALID` | `packs` | Content validator rejected or failed, or an existing digest directory has an incompatible complete marker. |
| `PACK_CONSENT_REQUIRED` | `packs` | New pack version adds `permissions[]` entries without explicit caller consent. |
| `PACK_LOCK_TIMEOUT` | `packs` | Timed out waiting to acquire `<pack_root>/.lock`. |
| `PACK_LOCK_LOST` | `packs` | A lock handle no longer owns the file when releasing it. |
| `PACK_INDEX_CORRUPTED` | `packs` | Local `index.json` is unreadable, invalid JSON, schema-invalid, or has an unsupported `schema_version` (fail-closed). |
| `SKILL_SYMLINK_REFUSED` | `cli/skill` | Target file or any parent directory is a symbolic link or Windows NTFS Junction. |
| `SKILL_CONFLICT` | `cli/skill` | Target `SKILL.md` exists with differing bytes and `force` is not enabled. |

### 5.1 Permission Matrix

These are local SDK calls. The structured codes above are returned to the caller. For remote capability invocation, the remote service retains responsibility for authorization and its errors propagate to the host.

| Actor | Allowed operation and data scope | Denial |
| --- | --- | --- |
| Configured catalog signer | Catalogs for the configured source, channel, and scope, with entries from permitted namespaces | `PACK_SIGNATURE_INVALID`, `PACK_KEY_UNKNOWN`, `PACK_KEY_REVOKED`, or `PACK_INVALID_MANIFEST` for failed trust or context. Disallowed namespaces yield `PACK_NAMESPACE_DENIED`. |
| Host application | Stage a candidate issued by its own manager for a matching current catalog and a pack pinned to the same source | `PACK_STALE_CANDIDATE`, `PACK_SOURCE_CONFLICT`, or `PACK_REVOKED` when the corresponding guard fails. |
| Host application granting consent | Activate or roll back to an eligible local version. Consent applies to the newly requested permissions for that call. | `PACK_CONSENT_REQUIRED` when permissions would increase without consent. |
| Application job holding a snapshot | Read the verified pack directories selected by its live snapshot lease | Acquisition fails with `PACK_NOT_FOUND` or `PACK_REVOKED` as specified in §2.6. The host ends access when it releases the lease. |

---

## 6. Cross-Platform Compatibility Invariants (Windows / macOS / Linux)

Because `packs` and `skill_sync` operate directly on the local filesystem, the following six invariants are **mandatory** across all implementations:

| Dimension | POSIX (macOS / Linux) | Windows 10/11 | Mandatory Unified Requirement |
| --- | --- | --- | --- |
| **1. Atomic replace & directory promotion** | `rename()` replaces existing targets even with open read handles. | `os.rename()` fails if target exists; `os.replace()` / `fs.rename()` can transiently throw `EPERM`/`EACCES`/`EBUSY` under AV scanners or concurrent readers. | (a) Place all temp files and `quarantine/` on the **same volume/directory tree** as `packages/` (prevents `EXDEV`); (b) Python **MUST** use `os.replace()` (never `os.rename()`); (c) On Windows `EPERM`/`EACCES`/`EBUSY`, perform **bounded jittered retry** (up to 5 attempts, total ≤ 500 ms); (d) Write `.complete` inside staged dir before promoting `packages/<sha256>/`; if target already exists with valid `.complete`, reuse idempotently and clean up quarantine. |
| **2. Inter-process mutex (`.lock`)** | Exclusive create on a local filesystem. | Exclusive create on a local filesystem. | Create `.lock` with `O_CREAT \| O_EXCL`. A competing process waits up to `lock_timeout_ms` (default 10 s), then fails with `PACK_LOCK_TIMEOUT`. Existing locks are never reclaimed automatically. Require manual recovery while all processes using that local root are stopped. Network and shared multi-host filesystems are outside the built-in storage contract. |
| **3. Paths, reserved names & case collisions** | Destination filesystems may differ in case and Unicode behavior. | Apply the v1 full absolute path budget. | Enforce the wire-path checks from §2.5 on every OS and the Windows full-path budget against the actual destination. |
| **4. Symlinks & reparse points** | `lstat` detects symlinks. | Also supports unprivileged NTFS Directory Junctions. | Check `lstat` on every path segment; on Windows also reject `FILE_ATTRIBUTE_REPARSE_POINT` (Junctions) and assert `realpath` remains strictly within the allowed root. |
| **5. Default local pack root** | macOS: `~/Library/Application Support/<app>`<br/>Linux: `$XDG_DATA_HOME/<app>` (fallback `~/.local/share/<app>`) | `%LOCALAPPDATA%\<app>` (never Roaming `%APPDATA%`) | Callers pass `pack_root` explicitly; also provide `default_pack_root(app_name)` following OS conventions and supporting `APCORE_PACKS_ROOT` and `APCORE_PACKS_OFFLINE` environment overrides. |
| **6. Line endings & POSIX mode bits** | LF (`\n`); `0644`/`0700` effective. | Text mode defaults to CRLF (`\r\n`); `chmod` largely a no-op. | (a) Signing inputs, Canonical JSON, `index.json`, and `SKILL.md` **MUST** use binary UTF-8 + LF (`\n`); (b) Never assert exact POSIX mode bits on Windows in runtime or tests (apply `0644`/`0700` on POSIX only). |

---

## 7. Non-Functional Requirements

1. **NFR-PACK-001 — Optional packaging**:
   - **TypeScript (`apcore-kit/packs`)**: Uses Node.js `>=20.10` built-ins, including `node:crypto` for Ed25519 and SHA-256. The design targets zero new npm runtime dependencies and keeps Packs out of `apcore-kit/toolkit/browser`.
   - **Python (`apcore-kit[packs]`)**: Uses `cryptography>=41.0` for Ed25519, stdlib `hashlib` for SHA-256, and `httpx>=0.24` for transport. These optional dependencies live in the `[packs]` extra. Base dependencies remain `apcore`, `pydantic`, and `PyYAML`.
   - **Rust (Phase 3)**: Gated behind `features = ["packs"]`, with `default = []`.
2. **NFR-PACK-002 — Offline local operations**:
   - `list()`, `snapshot()`, `release()`, `activate()`, `rollback()`, `disable()`, and `prune()` **MUST** operate 100% offline. In configured offline mode `check()` and `stage()` fail with `PACK_DOWNLOAD_FAILED` without requesting a catalog or artifact.
   - Constructing `PackManager` **MUST NOT** initiate network calls or mutate the filesystem until an explicit operation is invoked.
3. **NFR-PACK-003 — Crash consistency**:
   - Every write to `index.json` **MUST** follow: temp file in same directory → flush / `fsync` → cross-platform atomic replace.
   - A process crash before an index replace preserves the old committed state. A crash after replacement preserves the new committed state. A promoted but unindexed directory may remain for later pruning. A process that dies holding the lock can require quiescent recovery before the next mutating operation or new snapshot.
4. **NFR-PACK-004 — Portable wire and persisted data**:
   - Every wire and persisted field has a single unambiguous JSON type (no ad-hoc string-or-object polymorphism).
   - All cryptographic and canonicalization boundaries are locked by static JSON fixtures under `conformance/`.
5. **NFR-PACK-005 — Three-OS CI gate**:
   - Tests for `packs` and `skill_sync` **MUST** execute in CI across **`ubuntu-latest`, `macos-latest`, and `windows-latest`** to mechanically prevent path, lockfile, reparse-point, and CRLF regressions.

---

## 8. Requirements Traceability and Acceptance

### 8.1 Shared Conformance Fixtures

| Fixture File | Coverage | Minimum Cases |
| --- | --- | --- |
| `conformance/packs/fixtures/canonical_json.json` | ASCII, non-ASCII / Unicode / Emoji, key sorting by UTF-16 code unit, nested arrays/objects, `-0` and boundary numbers, rejection of `NaN`/lone surrogates/duplicate keys | ≥ 15 |
| `conformance/packs/fixtures/ed25519_verify.json` | Valid signatures, 1-byte tamper, wrong `scope`/`purpose_prefix`/`role`, non-canonical Base64, unknown `kid`, revoked `kid`, dual-key rotation, rejection of private JWK containing `d` | ≥ 15 |
| `conformance/packs/fixtures/anti_rollback_and_window.json` | Canonical catalog and entry watermarks, equal-sequence metadata conflicts, re-signing, exact safe-integer bounds before rounding, expiry and clock skew, context replay, namespace and pinning, first-install and rollback consent | ≥ 24 |
| `conformance/packs/fixtures/archive_safety.json` | Valid USTAR, ZIP32 and JSON, ciphertext and plaintext bounds and digests, validator failures, exact limits, unsafe paths and implicit-directory collisions, Windows absolute path budgets, disallowed ZIP flags including data descriptors, local/central header disagreement, decoded size/CRC mismatches | ≥ 32 |
| `conformance/packs/fixtures/lifecycle_state_machine.json` | Fabricated, foreign and superseded candidates, stage/activate races, checkout of signed evidence after restart and key revocation, revocation committed without staging, distinct sequences sharing a digest, snapshot/prune race and release, lock contention and quiescent recovery, index corruption and crash recovery | ≥ 20 |
| `conformance/toolkit/fixtures/remote_routing.json` | Routing modes, pre-dispatch fallback, timeouts/503 with and without repeatability assurance, caller cancellation and business error propagation, provenance | ≥ 10 |
| `conformance/cli/fixtures/skill_sync.json` | Initial write, binary LF idempotent skip, conflict refusal, `force` overwrite, parent/file symlink & Windows NTFS Junction refusal, per-OS path overrides, multi-target preflight failure (zero partial writes), `dry_run`, `remove` | ≥ 15 |

### 8.2 Phased Delivery Roadmap

| Phase | Deliverables | Exit Milestone |
| --- | --- | --- |
| **Phase 0 · Specs & Fixtures** | Review this specification and freeze the approved behavior with all seven fixture files and the deterministic generator. | Completed on 2026-12-07. The frozen corpus contains 216 cases with recorded SHA-256 checksums. |
| **Phase 1 · TypeScript SDK** | Implement `typescript/src/packs/` (`apcore-kit/packs`), `toolkit` remote routing, and `cli` skill sync; pass 100% conformance across Linux, macOS, and Windows CI. | TypeScript SDK green on 3-OS matrix; ready for release. |
| **Phase 2 · Python SDK** | Implement `python/src/apcore_kit/packs/` (`[packs]` extra) plus `toolkit` remote routing and `cli` skill sync; pass the identical 100% conformance suite on 3-OS CI. | Python SDK green on 3-OS matrix; ready for release. |
| **Phase 3 · Rust SDK (Deferred)** | After TS and Python stabilize in production, implement `rust/src/packs/` (`features = ["packs"]`) and companion enhancements against the frozen conformance corpus. | Rust SDK passes 100% conformance on 3-OS matrix. |

### 8.3 Acceptance Criteria

This specification derives from the [Packs scope](scope.md). The [technical design](tech-design.md) maps the requirements below to components and interfaces. Shared fixtures capture cross-SDK expectations. Package inspection and SDK tests verify the remaining acceptance criteria.

| Requirement | Given / When | Required outcome and evidence |
| --- | --- | --- |
| FR-PACK-001 | A signed envelope contains invalid fields, identifiers, or out-of-range numbers. Parse the original JSON. | Reject with `PACK_INVALID_MANIFEST`; exact integer validation runs before rounding can change the result. Verify with the canonical JSON and policy fixtures. |
| FR-PACK-002 | A signed object is verified with the configured context, or with a changed field, role, or key. | Valid vectors verify. Rejected vectors report the specified signature or key code. Canonical bytes match the shared JSON and Ed25519 fixtures. |
| FR-PACK-003 | A new catalog repeats or changes a watermark, falls outside its window, or revokes an installed pack. | Respect the time and sequence rules. A rejected catalog leaves the old index intact. An accepted revocation survives restart even with no staging. Verify with policy and lifecycle fixtures. |
| FR-PACK-004 | Valid, malformed, or over-budget artifacts are staged. | Publish only verified, safely extracted bytes. Rejected artifacts leave the committed index and package store intact and clean their own quarantine. Verify with archive fixtures. |
| FR-PACK-005 | A job holds a snapshot while activation, pruning, or restart occurs. | Preserve its leased digests until release. Invalid transitions return the specified code and preserve committed state. Verify with lifecycle fixtures on a local filesystem. |
| FR-PACK-006 | An encrypted pack requires a decryptor, or a hook succeeds or fails. | Invoke the decryptor only after wire verification, verify plaintext before validation, and surface the corresponding hook error. Verify with archive and signature fixtures and an SDK binding-bridge test. |
| FR-PACK-007 | A release check receives valid, equal, older, or invalid SemVer releases and a valid or invalid cache. | Report updates only for greater SemVer precedence. Enforce channel, freshness, and configured trust rules. Verify with SDK release-check tests and the signature-role fixtures. |
| FR-REMOTE-001, FR-REMOTE-002, FR-REMOTE-003 | A routing request succeeds, has a pre-dispatch failure, or fails after dispatch may have occurred. | Assert handler calls, exact provenance on success and failure, and propagation of unsafe or ineligible failures against the shared routing fixture. |
| FR-SKILL-001, FR-SKILL-002, FR-SKILL-003 | A sync batch resolves destinations and encounters unchanged bytes, conflicting paths, or an apply error. | Assert target plans, resulting LF bytes, preserved unrelated files, and completed/failed/unattempted destinations against the shared skill-sync fixture. |
| NFR-PACK-001 | Build each SDK package and inspect its public entry points and dependency metadata. | Python keeps Packs dependencies in its extra. TypeScript adds no new runtime dependency and its browser Toolkit bundles without Packs. Any Rust implementation keeps the feature opt-in. |
| NFR-PACK-002 | Inject recording transport and filesystem adapters, construct a manager, and invoke each local operation. | Construction performs zero I/O. Local operations make zero network calls. Offline `check()` and `stage()` fail before requesting data. |
| NFR-PACK-003 | Inject failure before and after index replacement, promotion, and package deletion. | The committed index is entirely old or entirely new. Any orphan is eligible for later cleanup. Verify with lifecycle fixtures. |
| NFR-PACK-004 | Read the same fixtures in each SDK and compare wire values, error codes and canonical bytes. | Verify the exact fixture expectations. Binary comparisons include the signing-input LF and the expected UTF-8 output. |
| NFR-PACK-005 | Run the Packs and skill-sync suites on Windows, macOS, and Linux. | The three CI jobs pass. The Windows job exercises native junction handling. |

### 8.4 Change Control

Keep issued requirement IDs stable. Any change to a signed field, storage invariant, error code, or observable behavior must update the applicable requirement, design mapping, and expected fixture outcome together. A change to frozen fixture bytes requires an explicit baseline review and a corresponding checksum update. SDK phases provide runtime acceptance evidence.
