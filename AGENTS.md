# APCore Kit Repository Guidelines

## Project Context

`apcore-kit` is the modular host and application engineering suite built on top of [apcore](https://github.com/apstack/apcore). It ships one package per language — Python (`apcore-kit`), TypeScript (`apcore-kit`), and Rust (`apcore-kit`) — with a shared cross-SDK conformance corpus under `conformance/` and independent per-SDK releases.

`apcore-kit` re-exports `apcore` / `apcore-js` through its `core` entry point as the **exact same runtime objects and types** (never a copy), and provides the application-side host layers and caller surfaces (`mcp`, `a2a`, `cli`) so a capability defined once in APCore can be exposed across code, CLI, MCP, and A2A with identical governance.

## Authoritative Architecture, Core Contract & Migration Specs

Before designing or modifying architecture, dependencies, packaging, error codes, or cross-layer interfaces, read **both** the Kit specifications and the sibling Core `0.35` contracts:

### Kit Specifications (This Repository)

- [Kit 0.3 Layered Architecture Specification](docs/spec/0.3-layer-architecture.md) — Normative target architecture, acyclic consumer-to-dependency DAG, layer ownership, Option B npm install isolation contract, and schema/fixture ledger for `apcore-kit 0.3.0` paired with `apcore 0.35.0`.
- [Core 0.35 & Kit 0.3 Migration Guide](docs/migration/core-0.35-kit-0.3.md) — Resolvable paired release, bridge release order, compilable 3-language import/export mappings, deprecation guarantees, validation host checklists, and framework adapter dispositions.
- [Packs Scope & Boundaries](docs/packs/scope.md) — Frozen Phase 0 scope, non-goals, and three-track sub-package governance rules.
- [Toolkit Scope & Boundaries](docs/toolkit/scope.md) — Boundaries for stateless metadata extraction, formatting, and artifact generation.

### Required Sibling Core References (`apcore` Repository)

- [`apcore` 0.35 Core Contracts Specification](https://github.com/apstack/apcore/blob/main/docs/spec/0.35-core-contracts.md) (local sibling checkout: `../apcore/docs/spec/0.35-core-contracts.md`) — Authoritative Core contracts for P0-1 two-phase authorization & final-snapshot approval binding (§2), P0-2 audit side-effect & recovery semantics (§3), Registry generation leases & conditional replacement (§4), `CancelReason` & `Clock` (§5), and provisional pure-memory `perception/` stability rules (§6).
- [`apcore` 0.35 Migration Ledger](https://github.com/apstack/apcore/blob/main/docs/spec/0.35-migration-ledger.md) (local sibling checkout: `../apcore/docs/spec/0.35-migration-ledger.md`) — Authoritative Core symbol dispositions (§4), trusted `ErrorCodeRegistry` layer registration rules (§5), 19-schema disposition (§6), 104+1 fixture & 6 Phase 1 fixture gates (§7), protocol destination map (§8), and `1.0.0` freeze gates (§9).

## Current Baseline (0.3.0) vs Previous Generation (0.2.1)

Maintain strict separation between **shipped 0.3.0 code** and previous `0.2.1` reference pages:

| Track | `apcore-kit` Version | `apcore` / `apcore-js` Requirement | Status |
| --- | --- | --- | --- |
| **Current Stable 0.3** | `0.3.0` | `>=0.35.0,<0.36` / `^0.35.0` / `>=0.35.0, <0.36.0` | Live code in `python/`, `typescript/`, `rust/` and current documentation |
| **Previous Baseline** | `0.2.1` | `>=0.34.1,<0.35` / `^0.34.1` | Historical `0.2.1` surface feature pages |
| **Core 1.0 Freeze** | `0.3.x+` / follow-on | `>=1.0,<2` | Gated on at least two paired `0.35.x` / `0.3.x` release candidate cycles passing all validation host archetypes and cross-SDK conformance gates (C-1..C-5) |

- **Do NOT prematurely rewrite** existing `0.2.1` surface feature pages (`docs/mcp/features/*`, `docs/a2a/features/*`, `docs/cli/features/*`, `docs/toolkit/features/*`) with `0.3.0` APIs unless the corresponding code and tests land in the same change.
- When documenting `0.3.0` behavior on `0.2.1` reference pages, link to `docs/spec/0.3-layer-architecture.md` and `docs/migration/core-0.35-kit-0.3.md`.
- Preserve `docs/packs/` and `conformance/packs/` verbatim unless explicitly executing a Packs delivery task.

### Documentation Authority and Legacy Pages

- **Current authoritative documentation:** `README.md`, `docs/getting-started.md`, `docs/concepts.md`, `docs/choose-surface.md`, `docs/reference/packages.md`, `docs/spec/*.md` (current 0.3 specifications), `docs/migration/core-0.35-kit-0.3.md`, and each surface's `index.md`, `getting-started.md`, and `configuration.md`.
- **Historical 0.2.x reference:** PRD/SRS/technical-design/test-plan documents under `docs/mcp/`, `docs/cli/`, and `docs/a2a/spec/`, plus pre-0.3 feature pages, are retained for migration context only and carry a **Historical 0.2.x reference** banner. Do not treat their retired APIs (`mcp.pipeline`, `ExecutionStrategy`, `PipelineEngine`, `ExtensionManager`, declarative middleware, `Registry(extensions_dir=...)`, `apcore-js/full`, or old `apcore_mcp`/`apcore_a2a`/`apcore_toolkit` module paths) as current Kit APIs.
- **When updating docs:** keep quickstarts and `docs/spec/` aligned with the shipped code and tests; add a legacy banner instead of silently leaving contradictory old APIs in current pages.

## Core vs Kit Ownership Boundary

### Owned by `apcore` (Re-exported via `apcore-kit/core`)

`apcore` is a pure in-memory, zero-I/O, zero-heavy-dependency application-layer standard library with a reference runtime:

- Module standard (`Module`, `ModuleAnnotations`, `ModuleDescriptor`), in-memory JSON Schema validation, protocol-neutral `strict`, in-memory `$ref` resolution (including cycle and depth enforcement: `SCHEMA_CIRCULAR_REF` and `SCHEMA_MAX_DEPTH_EXCEEDED`), and `x-sensitive` redaction.
- `Context`, `Identity`, delegation, `CallBudget`, `CancelToken` (with `CancelReason`), `Clock`, and opaque `idempotency_key`.
- In-memory `Registry` (monotonic generations, generation-scoped ownership, conditional `commit_replace`, in-flight leases, `enabled`/`disabled` state) and pure `Lifecycle` / `ModuleReloader` interfaces.
- PEP `Executor`, thin `Observer` / `OutcomeObserver`, unified two-phase `Authorizer` (plus minimal stubs), `ApprovalHandler` (with single-use final-snapshot binding), and `AuditSink` (with pre-dispatch reservation and post-dispatch outcome/unknown-state recovery semantics).
- Opt-in pure-memory `perception/` trio: `ErrorHistory`, `UsageCollector`, and `ThresholdAlertObserver` (zero `StorageBackend`, zero `UsageExporter`, zero Prometheus, zero `MetricsCollector`, zero `EventEmitter`). Their snapshot projection types (`ErrorEntry`, `UsageSummary`, `AlertEvent`) are **provisional** in `0.35` until Gate C-5 validation before `1.0.0` freeze.
- Experimental / non-normative in Core 0.35: Profile L0, Core Wire Envelope / `KernelCapabilities`, `ResourceRequirements` / `SandboxEnforcer`, `concurrency: exclusive` / `stream_backpressure`, and `AuditSigner` hash-chain.

### Owned by `apcore-kit` (Target 0.3.0 Layers)

| Layer | Responsibility |
| --- | --- |
| `core` | Thin pure re-export of `apcore` / `apcore-js` preserving exact object and type identity. |
| `config` | Optional YAML + ENV `Config` bus, official `ACL` rule engine (implementing Core's two-phase `Authorizer`), and rejection of declared retired pipeline/middleware keys (zero `runtime` dependency). |
| `runtime` | Optional `AsyncTaskManager`, resilience primitives (`CircuitBreakerGuard`, `OuterRetryDriver`), minimal in-memory `EventEmitter`, and managed `hot_reload_drain` (`ManagedReloader`) accepting an injected candidate loader and calling public Core registry hooks only. |
| `ops` | Optional `sys_modules` (`health`, `manifest`, `usage`, `audit`, `identity`, `registration`, in-memory `Toggle`, and pure in-memory `system.control.update_config` — dropping disk-writing `overrides`), `MetricsCollector`, Prometheus renderer, `ContextLogger`, `UsageExporter` (consuming Core `perception/UsageCollector`), and optional storage/audit sink adapters. |
| `toolkit` | Optional authoring/metadata layer: deduplicated `BindingLoader` (scan `-> ScannedModule` and direct registration), shared lightweight `openai_strict` schema validator, file-based `SchemaLoader` & filesystem `$ref` resolver (handing loaded docs to Core for depth/cycle validation), minimal directory scanner, OpenAPI/Convention scanners, Output Writers, callback-based `prometheus-server`, formatters, and TS `compiler`/`node-api`. |
| `packs` | Optional Track C signed pure-data asset distribution engine (`docs/packs/`, Node-only export condition in TS), integrating with `toolkit` strictly via the metadata-only `ScannedModule` entry point while holding a `PackSnapshot` lease. |
| `app` | Explicit top-level host composition entry point (`create_app` / `AppBuilder`) wiring `core` plus opted-in host layers (`config`, `runtime`, `ops`, `toolkit`), and composing `ops` Prometheus rendering with `toolkit`'s callback-based HTTP listener. |
| `mcp`, `a2a`, `cli` | Optional caller surface projection layers with separate transport-only / in-memory `Registry` entry points, independently gated OpenAI converter entry point (`mcp`), and explicit host-assembly entry points. |

## Hard Architectural Guardrails

1. **Enforce the Acyclic Consumer-to-Dependency DAG**: Kit layers `MUST NOT` form import or feature cycles. `ops` and `toolkit` have zero edges between each other; `config` and `runtime` have zero edges in either direction; `toolkit` has zero edge to `mcp`/`a2a`/`cli`; `app` sits above host layers for full-stack wiring.
2. **Zero Private Cross-Repo Coupling**: Kit layers MUST interact with `apcore` strictly through public exported APIs and documented hooks (e.g., `ManagedReloader` MUST use public Core slot-qualified generation ownership, conditional replacement, lease-count, and drain APIs — never private fields).
3. **Trusted Error-Code Registration Across All Kit Layers**: Every Kit layer (`config`, `runtime`, `ops`, `toolkit`, `packs`) defining wire error codes MUST register them via Core's trusted, collision-checked `ErrorCodeRegistry` layer-registration path during layer initialization, without weakening rejection of collisions from application modules.
4. **Core `$ref` Depth & Cycle Enforcement**: Kit's `FileRefResolver` handles filesystem path containment and document loading only; cycle detection (`SCHEMA_CIRCULAR_REF`) and depth enforcement (`SCHEMA_MAX_DEPTH_EXCEEDED`) MUST remain enforced by Core's in-memory resolver.
5. **Mandatory Remote Governance & Audit Recovery Propagation**: Remote, network, multi-tenant, or gateway-exposed surfaces (`mcp` over HTTP or remote-gateway stdio, `a2a`, HTTP/REST) MUST enforce fail-closed governance with verified host identity on every assembly path and MUST reject an injected prebuilt `Executor` whose governed posture cannot be verified. Surfaces MUST propagate Core's 9-field single-use final-snapshot approval binding (`ExecutionPolicy` + live/registry OR-merge + `Authorizer`, including `version_slot`), Step 8 atomic lease acquisition and mutation re-entry rules, and full structured audit recovery fields (`audit_id`, `attempt_id`, `trace_id`, `idempotency_key`, `execution_state`, `executed`, `audit_status`, `module_outcome`, `module_error_code`, effective `retryable`) while preserving successful `fail_open` results.
6. **Transport-Only vs Host-Assembly Separation**: `mcp`, `a2a`, and `cli` MUST support dispatching against a pure in-memory `Registry` / `Executor` without requiring `config`, filesystem discovery, or `ops`; `mcp` MUST gate its OpenAI converter entry point independently of transport-only startup; host-assembly helpers opt into `config`/`toolkit`/`ops` explicitly.
7. **Anti-Bloat & Strict Install Isolation**:
   - In `0.3.0`, retire the 60+ Python forwarding stubs for non-Core modules, retire `core-*` passthrough extras/features (`core-config`, `core-discovery`, `core-events`, `core-events-file`, `core-observability`, `core-sys-modules`, `core-full`), and remove Rust's `notify-types = "=2.1.0"` pin.
   - Python base `dependencies` MUST contain only `apcore`; Rust `default = []` MUST gate direct authoring/YAML deps (`serde_yaml_ng`, `syn`, `ureq`, `walkdir`) behind `config`/`toolkit` features; TypeScript MUST enforce **Option B** (single package with verified optional `peerDependencies`, preserving non-retired Kit subpaths including Node-only `./packs` and all 3 `bin` entries, single-copy `apcore-js` identity protection, zero undeclared hoisted imports, deterministic missing-peer diagnostics, and npm/pnpm/Yarn tarball CI checks).
   - Never add external webhook subscribers, OS file-watching auto-reload, self-rolled OTLP tracing SDKs, disk-writing `overrides`, or dynamic directory reflection magic into `apcore-kit`.

## Cross-Language Parity Rules

- **Existing surfaces (`toolkit`, `mcp`, `a2a`, `cli`)** MUST maintain behavioral parity across Python, TypeScript, and Rust, pinned by shared fixtures in `conformance/`.
- **Frozen `packs` contracts** follow their documented Phase 0 rollout: TypeScript (Phase 1), Python (Phase 2), Rust (Phase 3, deferred per `docs/packs/srs.md`). The `all` extra/feature enables all shipped capabilities for that SDK.
- **New Kit host capabilities** MAY incubate product-first in one language before syncing the other two languages, provided shared file formats, error codes, and wire contracts freeze conformance fixtures before cross-SDK rollout.
- Keep `apcore-kit/core` and `apcore-kit/toolkit/browser` free of Node-only imports (`node:fs`, `node:crypto`, `js-yaml`, server stacks) at all times.

## Repository Layout

```text
apcore-kit/
├── AGENTS.md                  # Repository-wide AI agent guardrails (CLAUDE.md -> AGENTS.md)
├── python/                    # Python SDK (pyproject.toml, src/apcore_kit/, tests/, examples/)
├── typescript/                # TypeScript SDK (package.json, src/, tests/, examples/)
├── rust/                      # Rust SDK (Cargo.toml, src/, tests/, examples/)
├── conformance/               # Shared cross-SDK fixtures (toolkit, mcp, a2a, cli, packs; + 0.3 layers)
├── docs/                      # MkDocs Material documentation source
│   ├── spec/                  # Normative Kit specifications (RFC 2119)
│   ├── migration/             # Upgrade, release, and cross-version migration guides
│   ├── reference/             # Package, import, and conformance references
│   ├── toolkit/               # Toolkit docs
│   ├── mcp/                   # MCP surface docs
│   ├── a2a/                   # A2A surface docs
│   ├── cli/                   # CLI surface docs
│   └── packs/                 # Frozen Phase 0 Packs specs
├── scripts/                   # Release, staging, site-build, and verification tooling
├── migration/                 # Pre-unification package history
└── mkdocs.yml                 # MkDocs Material navigation and site config
```

## Build, Test, and Verification Commands

Run all commands from the repository root:

| Target | Install & Test | Package / Build |
| --- | --- | --- |
| **Python** | `uv sync --project python --locked --all-extras && uv run --project python --no-sync python -m pytest python/tests` | `uv build --project python --out-dir dist` |
| **TypeScript** | `pnpm --dir typescript install --frozen-lockfile && pnpm --dir typescript build && pnpm --dir typescript test` | `pnpm --dir typescript pack` |
| **Rust** | `cargo test --manifest-path rust/Cargo.toml --locked --all-features` | `staged_rust=$(mktemp -d) && python3 scripts/stage-rust-release.py "$staged_rust" && cargo +1.88.0 package --manifest-path "$staged_rust/Cargo.toml" --locked --all-features` |
| **Docs Site** | `scripts/build-site.sh _site` (runs `mkdocs build --strict` + link & version checks) | Static site in `_site/` |
| **Char Hygiene** | `apdev-rs check-chars python/src typescript/src rust/src rust/tests rust/examples` | Rejects CJK, full-width, and invisible/bidi characters |

## Documentation Conventions

- **English only**: Write all repository documentation, headings, tables, and comments strictly in English.
- **No internal or downstream product names**: Public `apcore-kit` documentation (specs, guides, scope docs, and agent guidelines) MUST NOT reference internal or downstream product names; describe validation scenarios and boundaries using generic, protocol-neutral host archetypes instead.
- **RFC 2119 keywords**: In normative specification documents under `docs/spec/`, use uppercase `MUST`, `MUST NOT`, `SHOULD`, `SHOULD NOT`, and `MAY`. Do not use lowercase "must"/"should" for normative requirements.
- **Naming**: Use `kebab-case.md` for documentation files and `snake_case.json` for conformance fixtures.
- **Navigation & Links**: Register every new page in `mkdocs.yml` `nav:` without breaking existing entries or anchors. Verify relative markdown links resolve cleanly.
- **Cross-Language Examples**: Use MkDocs Material tabbed blocks (`=== "Python"`, `=== "TypeScript"`, `=== "Rust"`) for user-facing API examples.
