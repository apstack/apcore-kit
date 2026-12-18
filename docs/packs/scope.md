---
description: "What APCore Kit Packs does and does not do: strict non-goals, host extension hooks, and the three-track governance model for APCore Kit sub-packages."
---

# Scope & Boundaries

This document records the responsibilities and deployment boundaries for `apcore-kit/packs` and the admission rules for optional capability sub-packages. The [Software Requirements Specification](srs.md) defines the observable behavior and [acceptance criteria](srs.md#83-acceptance-criteria).

---

## What `packs` Is

`packs` is a **cross-language, signed pure-data asset distribution engine** for local-first applications built on the APCore standard library. It handles the cryptographic envelope, bounded transport, safe extraction, content-addressed storage, and atomic lifecycle transitions for declarative assets such as prompts, agent skills, rulesets, metadata bundles, and `.binding.yaml` definitions.

**Core responsibilities:**

| Responsibility | Description |
| --- | --- |
| **Cryptographic envelope verification** | RFC 8785 Canonical JSON serialization (with duplicate-key rejection), domain-separated Ed25519 signature verification, multi-key rotation, and key revocation. |
| **Freshness & rollback protection** | Atomic catalog commits persist sequence watermarks and revocations before issuing staging candidates, including checks that find no installable update. Explicit offline policies govern expired installed entries. |
| **Source isolation & host compatibility** | `(source_id, publisher_id, id)` pinning, namespace allowlists, `compat_range` SemVer enforcement, and permission-escalation consent detection. |
| **Bounded quarantine & safe extraction** | Streaming download caps, SHA-256 verification (including dual `sha256` + `plaintext_sha256` for encrypted payloads), and cross-platform hostile-archive defense for `json`, `tar.gz`, and `zip`. |
| **Immutable store & job-scoped snapshots** | Content-addressed `packages/<sha256>/` directories, atomic local index updates and activation, and persistent snapshot leases that prevent pruning while a job holds a directory. |
| **Read-only release checking** | Cooldown-cached, optionally signed `ReleaseChecker` that compares SemVer versions and returns upgrade hints without downloading or mutating executables. |
| **Host extension seams** | Optional typed hooks for payload decryption, content validation, legacy signing input and storage. |

## Cryptography and Host Interfaces

Packs performs Ed25519 signature verification, SHA-256 digest checks, key revocation and signing-context checks. TypeScript uses Node's `node:crypto`. Python uses its optional `cryptography` dependency for Ed25519 and stdlib `hashlib` for SHA-256. Hosts configure the trusted public keys. Publishing and private signing key management belong to the publisher. Product-specific crypto libraries, key services and platform credential stores stay in host integrations.

| Host-provided interface | Responsibility |
| --- | --- |
| `PayloadDecryptor` | Required for encrypted artifacts. Implements the product's encryption format, key access and bounded decryption. Packs checks the ciphertext digest before invocation and the plaintext digest before extraction. |
| `ContentValidator` | Optionally checks business schemas or policy against a verified staging directory through a read-only callback. |
| `SigningInputBuilder` | Optionally supplies the exact signed bytes for a configured legacy source and role. Packs performs the Ed25519 verification and enforces key and context policy. |
| `PackStorage` | Optionally supplies a backend with equivalent atomicity, mutual exclusion and snapshot lease guarantees. The built-in backend supports processes sharing a local filesystem on one host. |

The host controls write access to the local pack root. It keeps each snapshot open until its job finishes and releases it explicitly. Abandoned locks or leases require quiescent maintenance. See the [normative hook contracts](srs.md#27-fr-pack-006-host-extension-hooks-and-apcore-integration) and [typed interfaces](tech-design.md#52-host-extension-hook-interfaces).

## Version and Sequence Fields

| Field | v1 contract |
| --- | --- |
| Application `current_version` and `latest_version` | SemVer strings passed to or returned by `ReleaseChecker` to compare application releases. |
| `host_api_version` and `compat_range` | The host's SemVer API version and the SemVer range declared by a signed pack entry. These control pack compatibility. |
| Signed pack `version` | The publisher's SemVer label for a pack release. |
| Catalog and pack `sequence` | Independent, monotonic integers for signed metadata rollback protection. Pack sequence also identifies an installed version within its pinned source. |

An integer application release counter is a possible future `ReleaseChecker` extension when a downstream publisher uses that scheme.

## Deployment and Trust Boundaries

Each application configures the trusted source and host policy for its local pack root. Processes sharing that root coordinate source configuration, storage locking, and snapshot lease ownership. Publishers sign catalogs externally. Remote endpoints deliver signed manifests and artifacts under the URL and transport rules in the [SRS](srs.md#25-fr-pack-004-bounded-quarantined-download-and-safe-extraction).

Toolkit owns remote capability routing. CLI owns synchronization into agent skill directories. The frozen v1.0 Phase 0 corpus captures expected behavior for both companion interfaces and Packs. Runtime verification is part of each SDK's delivery phase.

---

## What `packs` Is NOT (Strict Non-Goals)

To prevent dependency bloat, OS-specific fragility, and domain leakage, the following capabilities are **strictly out of scope**. Each boundary provides a minimal, well-defined extension seam instead:

| Excluded Capability | Why It Is Excluded | Reserved Seam |
| --- | --- | --- |
| **Application binary self-updaters** | Tightly coupled to desktop shells, OS code signing / notarization, Windows executable file locks, and package managers (`brew`, `npm`, `pip`, `winget`). Must remain physically isolated from data-pack trust roots. | Read-only `ReleaseChecker` compares SemVer and returns `upgrade_hints`; **never downloads or alters executables**. |
| **OS Keychain / credential vault integration** | Cross-OS behavior cannot be pinned by portable conformance fixtures; Node native bindings (`keytar`) introduce `node-gyp` C++ toolchain failures. | Host applications manage secrets and inject credentials or decryptors via callbacks. |
| **Commercial DRM / encrypted vaults / offline leases** | Business DRM threat models, licensing schemes, and key-derivation policies vary widely by product. | Optional `PayloadDecryptor` and `PackStorage` hooks; `packs` verifies both ciphertext `sha256` and decrypted `plaintext_sha256`. |
| **Domain-specific plugin hosts** | UI slots, pipeline orchestration, and domain extension hosts are inherently product-specific. | `packs` produces verified immutable directory snapshots (`PackSnapshot`) and metadata for the host to consume. |
| **Untrusted executable code sandboxes** | Relies on OS-level isolation primitives (containers, seccomp, AppContainer, Wasm runtimes). | `packs` processes **declarative data assets only** and never imports, evaluates, or executes code from a pack during staging or validation. |
| **Business-specific pack internal schemas** | Domain pack formats evolve independently across products. | `packs` validates only the signed envelope and byte integrity; hosts register a `ContentValidator` hook for domain schemas (e.g., Zod, Pydantic, JSON Schema). |

---

## APCore Kit Sub-Package Governance

To prevent `toolkit` from growing into an unbounded utility drawer — while avoiding disruptive renames of existing public packages — `apcore-kit` organizes all top-level components into **three architectural tracks**:

| Track | Role | Members | Boundary Characteristics |
| --- | --- | --- | --- |
| **Track A · Caller Surfaces** | Project `apcore.Registry` onto an external caller protocol and route calls back into `Executor`. | `mcp`, `a2a`, `cli` (future: `http`, `grpc`) | External protocol adapters; may ship CLI binaries (`apcore-*`); installed via language extras/features. |
| **Track B · Base Toolkit** | Stateless metadata pipeline and thin adapter primitives built around `ScannedModule`. | `toolkit` (scanners, schema utils, writers, `BindingLoader`, formatters, `HTTPProxyRegistryWriter`, `DeviceAuthClient`, Prometheus listener) | Default base install; compatible with `toolkit/browser`; **boundary frozen** — does not absorb stateful subsystems with independent persistence or local state machines. |
| **Track C · Optional Capability Sub-packages** | Cross-cutting local/application capabilities needed across multiple `apcore` apps that require byte-level cross-SDK consistency but are neither protocol surfaces nor metadata scanners. | `packs` (first standard member) | Independent state machine, dedicated error code prefix (no `APCORE_` prefix), dedicated `conformance/<name>/` suite, strict opt-in with zero base dependency bloat. |

### Admission Rules for New Capabilities

1. **Belongs in `toolkit`** (no new top-level directory) when the capability directly extends `ScannedModule`, `BindingLoader`, or `HTTPProxyRegistryWriter`, carries no independent persistent state machine, stays small (~< 500 lines per SDK), and preserves base-install lightness and `toolkit/browser` isolation.
   *Example*: Remote capability execution routing and observable fallback (`FR-REMOTE-001..003`).
2. **Belongs in an existing Caller Surface (`mcp` / `a2a` / `cli`)** when it serves a single surface's workflow.
   *Example*: Safe atomic `SKILL.md` synchronization into local AI coding agent directories (`FR-SKILL-001..003` in `cli`).
3. **Promotes to a Track C Optional Capability Sub-package** (like `packs`) **only when all four conditions hold**:
   - Possesses an independent domain model, persistent state machine, and dedicated subsystem error code prefix;
   - Requires cross-language byte-level or security-level parity worth maintaining a dedicated `conformance/<name>/fixtures/` corpus;
   - Serves **at least two** distinct downstream applications or workflows;
   - Enforces the **4-in-1 Opt-in Contract**:
     - Python optional extra `apcore-kit[<name>]` (never in base `dependencies`) → import `apcore_kit.<name>`;
     - TypeScript dedicated subpath `apcore-kit/<name>` (zero or minimal third-party deps; never pulled into `toolkit/browser`);
     - Rust Cargo feature `<name>` (`default = []`);
     - Dedicated `docs/<name>/` (including `scope.md`) and `conformance/<name>/`.
4. **Stays outside `apcore-kit`** (in host apps or separate repositories) when it binds tightly to an OS shell/package manager, embeds commercial DRM or product-specific workflows, or is still an unvalidated prototype.
5. **Phased multi-language delivery is permitted**: Track C sub-packages must freeze **shared conformance fixtures first**, then may roll out per language using `apcore-kit`'s independent per-SDK release tags (`kit/typescript/v*`, `kit/python/v*`, `kit/rust/v*`), with availability transparently tracked in `docs/<name>/index.md`.

---

## See Also

- [Packs Overview](index.md)
- [Software Requirements Specification (SRS)](srs.md)
- [Technical Design](tech-design.md)
- [Toolkit Scope & Boundaries](../toolkit/scope.md)
