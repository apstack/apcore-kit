---
name: apcore-kit
description: >
  Build, integrate, or review host and application runtimes with apcore-kit 0.4
  across Python, TypeScript, and Rust. Use for the unified SDK's shared layers
  (core re-export, config and YAML ACL, runtime, ops, toolkit, packs, app) and
  callable surfaces (MCP, A2A, CLI), shared seams such as openai_strict and
  proxy plumbing, packaging extras/subpaths/Cargo features, and import fixes.
  For Core-only modules, schemas, and governance contracts, use the apcore skill.
license: Apache-2.0
---

# APCore Kit 0.4 — Unified SDK, Layers, and Shared Seams

`apcore-kit` is one package per language that contains the entire Kit: the Core
re-export, shared host layers, and caller-facing surfaces. It is not a collection of
separate adapter packages. The pre-0.3 distributions (`apcore-toolkit`,
`apcore-mcp`, `apcore-a2a`, `apcore-cli`) are retired; the command names
`apcore-mcp`, `apcore-a2a`, and `apcore-cli` remain.

## Current SDK shape

```text
apcore (Core)
  └─ core                 exact re-export: apcore_kit.core / apcore-kit/core / apcore_kit::core
       ├─ config          Config Bus + official YAML ACL rule engine
       ├─ runtime         AsyncTaskManager, EventEmitter, resilience, ManagedReloader
       ├─ ops             system.* modules, metrics/Prometheus, logging, usage export
       ├─ toolkit         shared metadata/authoring layer (may use config)
       │    ├─ discovery, scanners, OpenAPI extraction, writers, formatters
       │    └─ BindingLoader, SchemaLoader/FileRefResolver, shared openai_strict
       ├─ packs           signed pure-data assets (Python/TS; Rust deferred)
       ├─ app             explicit host composition: config + runtime + ops + toolkit
       └─ surfaces        mcp · a2a · cli (thin projections over Core + optional layers)
```

### Shared layers

| Layer | Responsibility | Shared role / boundary |
| --- | --- | --- |
| `core` | Re-exports the exact Core SDK objects | Identity with `apcore` / `apcore-js`; zero dependencies on other Kit layers |
| `config` | YAML/ENV Config Bus and official YAML ACL `Authorizer` | Shared by `toolkit`, `app`, and hosts; does not depend on `runtime`, `ops`, or surfaces |
| `runtime` | `AsyncTaskManager`, `EventEmitter`, `CircuitBreakerGuard`, `OuterRetryDriver`, `ManagedReloader` | Shared by `ops`, `app`, and host assemblies; does not depend on `config` or `toolkit` |
| `ops` | `system.*` modules, `MetricsCollector` / Prometheus renderer, `ContextLogger`, usage export | May use `config`/`runtime`; never imports `toolkit` or surfaces |
| `toolkit` | Scanners, discovery, OpenAPI extraction, display overlay, writers, bindings, schema loading, byte-identical formatters, shared `openai_strict`, device auth | Shared metadata/authoring layer consumed by `app` and all surfaces; may use `config`; never imports `runtime`, `ops`, `packs`, `app`, or surfaces |
| `packs` | Signed pure-data asset distribution and lifecycle | Python/TS opt-in; Rust defers Packs; toolkit integration is metadata-only (`ScannedModule`) |
| `app` | `create_app` / `createApp` / `AppBuilder` host composition | Composes `config`, `runtime`, `ops`, `toolkit`; zero-arg assembly does no implicit ACL discovery, config reads, or system-module registration |

### Caller surfaces

| Surface | Role | Entry points |
| --- | --- | --- |
| `mcp` | MCP server plus gated OpenAI converter; transport-only in-memory entry point and optional host assembly | `apcore_kit.mcp`, `apcore-kit/mcp`, `apcore-kit/mcp/openai`, `apcore_kit::mcp` (`mcp` / `mcp-host` / `mcp-openai`), `apcore-mcp` |
| `a2a` | A2A 1.0 server and client, Agent Card skills, task lifecycle and streaming | `apcore_kit.a2a`, `apcore-kit/a2a`, `apcore_kit::a2a` (`a2a` / `a2a-host`), `apcore-a2a` |
| `cli` | Typed commands, approval gates, output formats, shell completions; embedded projection for in-memory registries | `apcore_kit.cli`, `apcore-kit/cli`, `apcore-kit/cli/embedded`, `apcore_kit::cli` (`cli` / `cli-host`), `apcore-cli` |

## Shared seams and dependency rules

The canonical DAG is in the architecture spec; the rules that matter most:

- `core` depends only on `apcore` / `apcore-js`.
- `config` and `runtime` depend only on `core`; they never depend on each other.
- `ops` may use `config` and `runtime`; `toolkit` may use `config`.
- `packs` may use `toolkit` only through its metadata-only `ScannedModule` entry point.
- `app` may use `config`, `runtime`, `ops`, and `toolkit`; it must not import
  `packs`, `mcp`, `a2a`, or `cli`.
- `mcp`, `a2a`, and `cli` may use `core` and optionally `config`, `runtime`, `ops`, and
  `toolkit`; they must not depend on `app`, on each other, or on `packs`.
- No layer imports upward into a surface; no cycles; `ops` and `toolkit` never import
  each other; `config` and `runtime` never import each other.

Shared implementation seams to preserve:

1. **Toolkit is the common metadata/authoring dependency** for `app`, MCP, A2A, CLI,
   and framework integrations: discovery (`scan_extensions`, `create_discovery_registry`),
   `BindingLoader`, `SchemaLoader`/`FileRefResolver`, display overlays, OpenAPI
   extraction, surface formatters (`format_module` / `formatModule`), and
   `HTTPProxyRegistryWriter`. Surface formatting is byte-identical across SDKs.
2. **`openai_strict` is shared inside `toolkit`.** Both `BindingLoader` and MCP's
   OpenAI converter use the same lightweight strict-schema compatibility validator.
   The MCP OpenAI converter is independently gated (`apcore-kit/mcp/openai`,
   `mcp-openai` in Rust) so transport-only MCP does not eagerly pull `toolkit`.
3. **Ops and Toolkit meet only at the host/app callback boundary.** `ops` owns the
   Prometheus renderer; `toolkit` owns the callback-based HTTP listener. `app` (or a
   host) wires them; neither layer imports the other.
4. **Shared optional seams** include the OpenAPI/HTTP proxy backend plumbing
   (`openapi` / `http-proxy`), device authorization helpers in `toolkit`
   (`device-auth` in Rust), and the metadata-only `ScannedModule` bridge between
   `packs` and `toolkit`.
5. **Shared language internals** (private, not public API): Python `_internal/` and
   `_surface_format/`; TypeScript `internal/` (including `internal/surface-format`);
   Rust `internal`, `schema_projection`, `surface_format`, `tabular`, and
   `task_management`. Do not copy or reimplement these seams in a new layer.
6. **Transport-only entry points do not force host layers.** MCP, A2A, and CLI expose
   in-memory projection/dispatch against a supplied `Registry`/`Executor`; only
   explicit host assemblies/standalone binaries opt into `config`, discovery, and
   `ops`.

## Package and version facts

- Current pairing: `apcore-kit` **0.4.x** with `apcore` **0.35.x**
  (`apcore>=0.35.0,<0.36`).
- Upgrade Health readers before producers. Read counts under `summary`, metadata
  under `project` and detail errors from `error_count`. No calls means `unknown`.
- Generated CLI commands preserve JSON input on omission. A boolean without a
  default stays absent. Explicit flags override JSON and the last flag wins.
- One package name per language: `apcore-kit` on PyPI, npm, and crates.io.
- Core is re-exported as the exact same runtime objects:
  - Python `apcore_kit.core`
  - TypeScript `apcore-kit/core` (also `apcore-kit/core/perception` and
    `apcore-kit/core/context-keys`)
  - Rust `apcore_kit::core`

### Install snippets (exact extras/features are in the package reference)

```bash
# Python: base install is Core re-export only
pip install apcore-kit
pip install 'apcore-kit[toolkit]'         # toolkit + config + PyYAML + pydantic
pip install 'apcore-kit[app]'             # config + runtime + ops + toolkit
pip install 'apcore-kit[mcp,a2a,cli]'     # adapter surfaces
pip install 'apcore-kit[all]'             # all shipped optional layers/surfaces

# TypeScript: one package, optional peers, root exports Toolkit
npm install apcore-js apcore-kit

# Rust: default features are empty; enable layers/surfaces explicitly
cargo add apcore-kit --features toolkit
cargo add apcore-kit --features app
cargo add apcore-kit --features mcp,a2a,cli,openapi
cargo install apcore-kit --locked --features mcp-host,a2a-host,cli-host,openapi --bins
```

- **Python**: base dependencies contain only `apcore`; extras are `config`,
  `runtime`, `ops`, `toolkit`, `app`, `packs`, `mcp`, `a2a`, `cli`, `openapi`,
  `http-proxy`, `auth`, `json-schema`, and `all`. `toolkit` pulls `config`, `PyYAML`,
  and `pydantic`; `app` pulls `config`, `runtime`, `ops`, `toolkit`. Packs is Phase 2
  in Python.
- **TypeScript**: base `dependencies` is empty; `apcore-js` is a required peer and the
  rest are optional peers. Root `.` re-exports the Toolkit. Published subpaths include
  `./core`, `./core/context-keys`, `./core/perception`, `./config`, `./runtime`,
  `./ops`, `./toolkit`, `./toolkit/browser`, `./schema` (Node-only), `./packs` (Node-only), `./app`, `./mcp`,
  `./mcp/openai`, `./a2a`, `./cli`, and `./cli/embedded`. Browser/worker code must use
  `apcore-kit/core` and `apcore-kit/toolkit/browser`, never Node-only surfaces.
- **Rust**: `default = []`; feature-gated modules are `config`, `runtime`, `ops`,
  `toolkit`, `app`, surfaces `mcp`/`mcp-host`/`mcp-openai`, `a2a`/`a2a-host`,
  `cli`/`cli-host`, shared features `openapi`, `http-proxy`, `device-auth`,
  `prometheus-server`, and `all`. `packs` is deferred in Rust (no Cargo feature).
  `mcp-host` includes `mcp`, `config`, `runtime`, `ops`, `toolkit`, `http-proxy`, and
  `device-auth`; `a2a-host` includes `a2a`, `config`, `ops`, `toolkit`; `cli-host`
  includes `cli`, `config`, `toolkit`, `http-proxy`, `device-auth`; `app` includes
  `config`, `runtime`, `ops`, `toolkit`, `prometheus-server`.
  The `#[module]` macro in a Kit-only crate needs
  `crate = ::apcore_kit::core` (or an explicit `apcore` dependency).

## Retired or legacy paths — do not use

- Retired standalone distributions: `apcore-toolkit`, `apcore-mcp`, `apcore-a2a`,
  `apcore-cli`. (The binary names `apcore-mcp`, `apcore-a2a`, and `apcore-cli` are
  still current.)
- Retired module/package paths: `apcore_mcp`, `apcore_a2a`, `apcore_toolkit`,
  `apcore_cli`, `apcore-js/full`, and the Node-only Core passthrough subpaths
  `./core/{full,config,discovery,sys-modules,events,compiler,observability}`.
- Retired pipeline/middleware configuration (`mcp.pipeline`, `pipeline`, `middleware`,
  `mcp.middleware`, `ExecutionStrategy`, `Middleware`, `PipelineEngine`,
  `LegacyConfig`) — rejected with `CONFIG_INVALID`.
- Host layers imported from `apcore`; import them from `apcore-kit` instead.
- Docs pages marked **Historical 0.2.x reference** describe the old split-package
  model and retired APIs; use the current specifications under `docs/spec/` and the
  references in this skill.

## Common mistakes

- Treating MCP, A2A, CLI, or Toolkit as separate packages or old repo directories
  instead of layers/surfaces inside unified `apcore-kit`.
- Assuming the Python/Rust base install includes Toolkit; it does not. Enable
  `[toolkit]` / `features = ["toolkit"]` (or `[app]` / `features = ["app"]`).
- Importing `Config`, `AsyncTaskManager`, `system.*`, or toolkit helpers from
  `apcore`.
- Re-implementing validation, authorization, approvals, or audit inside a surface;
  governance always runs through Core's fixed PEP pipeline.
- Duplicating `openai_strict`, `format_module`, proxy plumbing, or discovery logic in
  a surface instead of using the shared Toolkit seam.
- Pulling Node-only TypeScript surface entries into browser/worker bundles or
  expecting `packs` in Rust.
- Editing generated reference snapshots by hand instead of `docs/` and running
  `scripts/gen_agent_assets.py`.

## Workflow

1. Read [`references/index.md`](references/index.md); load only the references
   needed for the task.
2. Decide whether the task needs Core-only, shared host layer(s), a caller surface,
   or explicit `app` composition.
3. Confirm the exact Python extra / TypeScript subpath / Rust feature and import path
   from [`references/overview/packages-and-imports.md`](references/overview/packages-and-imports.md).
4. Respect the dependency DAG and shared seams; keep governance in Core and use
   shared Toolkit/ops/runtime/config pieces rather than duplicating them.
5. Verify with the relevant SDK checks and `mkdocs build --strict` when docs change;
   regenerate references if a referenced page changed.

## References

- [Generated reference index](references/index.md) — organized into `overview/`,
  `layers/`, and `surfaces/` snapshots of current canonical docs.
- Canonical docs: <https://apcore-kit.apstack.org/>
- LLM documentation index: <https://apcore-kit.apstack.org/llms.txt>
- Per-surface full bundles: see the `llms-full.txt` links in that index
- Agent Skills discovery index:
  <https://apcore-kit.apstack.org/.well-known/agent-skills/index.json>
- Related Core skill:
  <https://apcore.apstack.org/.well-known/agent-skills/apcore/SKILL.md>
