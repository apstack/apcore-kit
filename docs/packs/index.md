---
description: "Overview of APCore Kit Packs: signed pure-data pack distribution, Ed25519 verification, anti-rollback, bounded safe extraction, immutable digest storage, atomic activation, task snapshots, and read-only release checking."
---

# Packs

**Signed pure-data asset distribution for APCore applications: verify, quarantine, safely extract, store by SHA-256 digest, and atomically activate declarative packs across Windows, macOS, and Linux.**

`packs` is an optional capability sub-package inside `apcore-kit` (Track C under the [sub-package governance model](scope.md#apcore-kit-sub-package-governance)). It solves asset hot-updates for local-first APCore-based applications — distributing prompts, skills, rulesets, schemas, and `.binding.yaml` bundles without bundling application self-updaters or untrusted executable code.

!!! note "Development Status (Phase 0 Frozen)"
    The **v1.0 specification and Phase 0 fixture corpus** were frozen on 2026-12-07 after review against the [acceptance criteria](srs.md#83-acceptance-criteria). The baseline contains 216 cases in seven files. The SDK entry points below are planned. Delivery follows a conformance-first rollout:
    **Phase 0 (Specs & Conformance Fixtures)** → **Phase 1 (TypeScript)** → **Phase 2 (Python)** → **Phase 3 (Rust, deferred)**.
    Wire formats and error semantics are designed to be Rust-friendly from day one.

---

## Language Availability

| Component / Enhancement | Package Location | TypeScript | Python | Rust |
| --- | --- | --- | --- | --- |
| Signed Pack Distribution (`packs`) | `apcore-kit/packs` · `apcore-kit[packs]` · `features = ["packs"]` | Planned (Phase 1) | Planned (Phase 2) | Deferred (Phase 3) |
| Remote Capability Routing & Fallback | `toolkit` thin enhancement | Planned (Phase 1) | Planned (Phase 2) | Deferred (Phase 3) |
| Agent `SKILL.md` Safe Sync | `cli` thin enhancement | Planned (Phase 1) | Planned (Phase 2) | Deferred (Phase 3) |

---

## Planned Install & Import Paths

Opt-in isolation ensures base `apcore-kit` installations incur zero extra runtime dependencies:

=== "TypeScript"

    ```bash
    npm install apcore-kit
    ```

    ```typescript
    import { PackManager, ReleaseChecker } from "apcore-kit/packs";
    ```

    Requires Node.js 20.10+. Built strictly on native `node:crypto`, `fetch`, `node:zlib`, and `node:fs/promises` with **zero additional third-party runtime dependencies** and complete isolation from `apcore-kit/toolkit/browser`.

=== "Python"

    ```bash
    pip install 'apcore-kit[packs]'
    ```

    ```python
    from apcore_kit.packs import PackManager, ReleaseChecker
    ```

    Requires Python 3.11+. Reuses `cryptography>=41.0` and `httpx>=0.24` inside the `[packs]` extra; base `dependencies` stay unchanged.

=== "Rust (Deferred)"

    ```toml
    [dependencies]
    apcore-kit = { version = "<future-release-with-packs>", features = ["packs"] }
    ```

    ```rust
    use apcore_kit::packs::{PackManager, ReleaseChecker};
    ```

    Feature-gated behind `packs` (`default = []`).

---

## Transaction Pipeline

Every remote pack passes through an isolated, fail-closed pipeline before any running workload can observe it:

```text
Catalog and artifact source
  -> check(): verify catalog, commit watermarks and revocations
  -> stage(candidate): verify bytes, extract safely, store by digest
  -> activate(pack_id, sequence): recheck local trust and select a version
  -> snapshot(): pin package directories
  -> release(): end the job's lease
```

---

## Core Components

| Component | Responsibility |
| --- | --- |
| `PackManager` | Issues verified staging candidates, selects installed versions by sequence, and manages persistent snapshot leases over a local digest-addressed store. |
| Canonical JSON & Ed25519 Verifier | RFC 8785 (JCS) canonical serialization with strict duplicate-key rejection, domain-separated Ed25519 verification, multi-key rotation, and key revocation. |
| Safe Archive Extractor | Bounded streaming download and extraction for single-file `json`, `tar.gz`, and `zip` payloads using the strictest Windows/macOS/Linux path intersection. |
| `LocalFilePackStorage` | Immutable `packages/<sha256>/`, atomic `index.json` updates and exclusive-create locking for a local filesystem. |
| `ReleaseChecker` | Compares application SemVer strings such as `1.4.0` and returns upgrade hints. Supports cooldown caching and optional Ed25519 verification. |
| `load_bindings_from_snapshot` | Optional bridge reading `.binding.yaml` files through the Toolkit's `BindingLoader` while the snapshot is held. |

Packs performs Ed25519 and SHA-256 checks. Applications supply trusted public keys and may register `PayloadDecryptor`, `ContentValidator`, `SigningInputBuilder`, or `PackStorage` implementations. Encrypted artifacts require the decryptor. Ordinary signed, unencrypted packs work with the default SDK behavior. See [Cryptography and Host Interfaces](scope.md#cryptography-and-host-interfaces).

Catalogs and packs carry integer `sequence` watermarks for rollback protection. The host also supplies a SemVer `host_api_version` for pack compatibility. Application release checks use their own SemVer input. See [Version and Sequence Fields](scope.md#version-and-sequence-fields).

---

## Companion Enhancements

Two companion enhancements are planned in the existing Toolkit and CLI surfaces:

- **Remote Capability Proxy Routing (`toolkit`)** — Adds observable local, remote and automatic routing. After a failed remote attempt, fallback requires an eligible error and assurance that the operation can safely run locally. See [SRS §3](srs.md#3-subsystem-b-apcore-kittoolkit-remote-capability-routing-and-fallback).
- **Agent `SKILL.md` Safe Sync (`cli`)** — Preflights all destinations, writes each file atomically, and reports partial results on apply failures. Use `format_module(..., style="skill")` to generate one file per module. See [SRS §4](srs.md#4-subsystem-c-apcore-kitcli-agent-skillmd-safe-sync).

---

## Conceptual Usage

These functions illustrate the proposed API. Pass your trusted public key and a job callback. The example stops for host consent when a candidate adds permissions and keeps the snapshot pinned until the callback finishes.

=== "TypeScript"

    ```typescript
    import { PackManager, defaultPackRoot, loadBindingsFromSnapshot } from "apcore-kit/packs";

    async function runWithPrompts(
      publicKeyX: string,
      runJob: (modules: ReturnType<typeof loadBindingsFromSnapshot>) => Promise<void>,
    ): Promise<void> {
      const packId = "acme/prompts-core";
      const manager = new PackManager({
        packRoot: defaultPackRoot("myapp"),
        hostApiVersion: "0.2.0",
        sources: [{
          source_id: "official",
          catalog_url: "https://packs.example.com/stable/catalog.json",
          public_keys: [
            { kty: "OKP", crv: "Ed25519", alg: "Ed25519", kid: "2026-q4-official", x: publicKeyX },
          ],
          channel: "stable",
          scope: "global",
        }],
      });

      const result = await manager.check("official");
      const candidate = result.candidates.find(entry => entry.packId === packId);
      if (candidate && candidate.action !== "current") {
        if (candidate.requiresConsent) {
          throw new Error(`Consent required for: ${candidate.addedPermissions.join(", ")}`);
        }
        const staged = await manager.stage(candidate);
        await manager.activate(packId, staged.sequence);
      }

      const snapshot = await manager.snapshot([packId]);
      try {
        await runJob(loadBindingsFromSnapshot(snapshot, packId));
      } finally {
        await snapshot.release();
      }
    }
    ```

=== "Python"

    ```python
    from apcore_kit.packs import PackManager, default_pack_root, load_bindings_from_snapshot

    async def run_with_prompts(public_key_x, run_job):
        pack_id = "acme/prompts-core"
        manager = PackManager(
            pack_root=default_pack_root("myapp"),
            host_api_version="0.2.0",
            sources=[{
                "source_id": "official",
                "catalog_url": "https://packs.example.com/stable/catalog.json",
                "public_keys": [{
                    "kty": "OKP", "crv": "Ed25519", "alg": "Ed25519",
                    "kid": "2026-q4-official", "x": public_key_x,
                }],
                "channel": "stable",
                "scope": "global",
            }],
        )

        result = await manager.check("official")
        candidate = next((entry for entry in result.candidates if entry.pack_id == pack_id), None)
        if candidate and candidate.action != "current":
            if candidate.requires_consent:
                permissions = ", ".join(candidate.added_permissions)
                raise RuntimeError("Consent required for: " + permissions)
            staged = await manager.stage(candidate)
            manager.activate(pack_id, staged.sequence)

        snapshot = manager.snapshot([pack_id])
        try:
            await run_job(load_bindings_from_snapshot(snapshot, pack_id))
        finally:
            snapshot.release()
    ```

---

## Documentation Map

| Document | Purpose |
| --- | --- |
| [Scope & Boundaries](scope.md) | What `packs` owns, strict non-goals, host extension seams, and APCore Kit's three-track sub-package governance rules. |
| [Software Requirements (SRS)](srs.md) | Required behavior, legal and rejected lifecycle transitions, permissions, errors, and acceptance criteria for Packs and its companion enhancements. |
| [Technical Design](tech-design.md) | Requirement-to-component mapping, SDK interfaces, storage and recovery, and the Phase 0 fixture contract. |

## Related

- [Toolkit Scope & Boundaries](../toolkit/scope.md) — Why stateless metadata stays in `toolkit` while stateful pack distribution lives in `packs`.
- [Binding Loader](../toolkit/features/binding-loader.md) — Parses `.binding.yaml` files loaded from pack snapshots.
- [Surface Formatting](../toolkit/features/formatting.md) — Generates one `SKILL.md` body per module for CLI skill sync.
- [Cross-SDK Conformance](../toolkit/reference/conformance.md) — Shared fixture conventions across Python, TypeScript, and Rust.
