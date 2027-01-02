---
description: "Reference for APCore Kit's unified packages: current SDK layers and surfaces, Python extras, TypeScript subpaths, Rust features, import paths, and CLI entry points."
---

# Packages and imports

`apcore-kit` is one package name per language (`apcore-kit`) that contains the
current layer structure: the `core` re-export, host layers (`config`, `runtime`,
`ops`, `toolkit`, `packs`, `app`), and caller surfaces (`mcp`, `a2a`, `cli`). The
pre-0.3 separate distributions (`apcore-toolkit`, `apcore-mcp`, `apcore-a2a`,
`apcore-cli`) are retired; the command names remain for compatibility.

The normative dependency DAG and isolation rules are in the
[APCore Kit 0.3 Layered Architecture Specification](../spec/0.3-layer-architecture.md).

## Packages and versions

| Language | Package | Registry | Runtime floor | Core package |
| --- | --- | --- | --- | --- |
| Python | `apcore-kit` | PyPI | Python 3.11+ | `apcore` |
| TypeScript | `apcore-kit` | npm | Node.js 20.10+ | `apcore-js` |
| Rust | `apcore-kit` | crates.io | Rust 1.88+ (edition 2021) | `apcore` |

APCore Kit **0.4.2** supports Core `>=0.35.0,<0.36` in all three SDKs. Each SDK
has its own release cycle. See the [changelog](../changelog.md) for changes since
0.3 and the [migration guide](../migration/unified-sdk.md) for earlier package names.

!!! info "0.4.0 packaging and install isolation"
    Kit 0.4.0 adds the TypeScript `./schema` entry, the extended embedded CLI,
    Rust schema-aware file verification and the [Health response migration](#health-response-migration).
    The layer boundaries introduced in 0.3 still apply.

    - **Passthrough retirement**: Python's 60+ non-Core forwarding stubs and
      `core-*` passthrough extras/features, and Rust's `notify-types` pin, are
      retired.
    - **Slim base**: Python base `dependencies` contain only `apcore`; TypeScript
      base `dependencies` are empty with optional peers; Rust `default = []`.
      Host layers and surfaces are opt-in through extras, subpaths, and Cargo
      features.
    - **Single package, layer isolation**: `toolkit` does not depend on
      `runtime`, `ops`, `packs`, `app`, or any surface; `ops` and `toolkit` do not
      depend on each other; `config` and `runtime` do not depend on each other;
      surfaces (`mcp`, `a2a`, `cli`) must not depend on `app` or on each other.
    - **TypeScript Option B npm isolation**: one `apcore-kit` package with
      optional `peerDependencies` (`peerDependenciesMeta.*.optional = true`),
      preserving all non-retired subpaths (including Node-only
      `apcore-kit/packs`) and the three `bin` commands, with single-copy
      `apcore-js` identity protection and deterministic missing-peer diagnostics.

APCore Kit depends on Core, so installing it installs a compatible Core. Declare
Core in your own manifest only when your code imports it directly. Use overlapping
ranges and verify the resolved graph: pip rejects incompatible requirements; npm
or Cargo may resolve separate Core copies. Your lockfile records the exact version
you build against.

## Layers, surfaces, and import paths

| Component | Python (`apcore_kit`) | TypeScript (`apcore-kit`) | Rust (`apcore_kit`) |
| --- | --- | --- | --- |
| Core re-export | `apcore_kit.core` | `apcore-kit/core` | `apcore_kit::core` |
| Core submodule | `apcore_kit.core.registry` | `apcore-kit/core/context-keys` | `apcore_kit::core::registry` |
| Config layer | `apcore_kit.config` | `apcore-kit/config` | `apcore_kit::config` (`config`) |
| Runtime layer | `apcore_kit.runtime` | `apcore-kit/runtime` | `apcore_kit::runtime` (`runtime`) |
| Ops layer | `apcore_kit.ops` | `apcore-kit/ops` | `apcore_kit::ops` (`ops`) |
| Toolkit layer | `apcore_kit.toolkit` | `apcore-kit` or `apcore-kit/toolkit` | `apcore_kit::toolkit` (`toolkit`) |
| [Schema compiler](../layers/schema-compiler.md) | — | `apcore-kit/schema` (Node build) | — |
| Toolkit browser/worker | — | `apcore-kit/toolkit/browser` | — |
| Packs layer | `apcore_kit.packs` (`packs` extra) | `apcore-kit/packs` (Node-only) | Deferred in Rust |
| App composition | `apcore_kit.app` | `apcore-kit/app` | `apcore_kit::app` (`app`) |
| MCP surface | `apcore_kit.mcp` | `apcore-kit/mcp` | `apcore_kit::mcp` (`mcp`; host `mcp-host`) |
| MCP OpenAI converter | `apcore_kit.mcp.converters.openai` | `apcore-kit/mcp/openai` | `apcore_kit::mcp` (`mcp-openai`) |
| A2A surface | `apcore_kit.a2a` | `apcore-kit/a2a` | `apcore_kit::a2a` (`a2a`; host `a2a-host`) |
| CLI surface | `apcore_kit.cli` | `apcore-kit/cli`, `apcore-kit/cli/embedded` | `apcore_kit::cli` (`cli`; host `cli-host`) |

The TypeScript package root re-exports the Toolkit, so `import { OpenAPIScanner } from
"apcore-kit"` works without the subpath. Server and command-line entry points are
kept out of the root so browser bundles never pull in Node-only code.

Python and Rust do not activate optional layer dependencies unless you enable the
matching extra or feature — see the next sections.

## Core through the Kit

`core` is the same Core, re-exported: classes, functions, exceptions, and process-wide
state are shared with `apcore`, `apcore-js`, and `apcore_kit::core`. Nothing requires you
to switch — importing `apcore` directly keeps working, including in a project that also
depends on the Kit.

| Language | Example |
| --- | --- |
| Python | `from apcore_kit.core import APCore, Registry`<br>`from apcore_kit.core.registry import Registry` |
| TypeScript | `import { APCore } from "apcore-kit/core"`<br>`import { Config } from "apcore-kit/config"` |
| Rust | `use apcore_kit::core::{APCore, Registry};` |

Three limits are deliberate:

- **Python forwards Core's public module tree**, including deep imports such as
  `apcore_kit.core.registry.registry`. The forwarding packages have their own import
  paths but export the original Core objects. The tree is generated from the locked
  Core by `scripts/gen-core-forwarders.py`; private paths such as `apcore._sync_bridge`
  are not mirrored.
- **TypeScript keeps only the portable mirrors.** `apcore-kit/core`,
  `apcore-kit/core/perception`, and `apcore-kit/core/context-keys` re-export
  `apcore-js`. The Node-only passthroughs (`./core/full`, `./core/config`,
  `./core/discovery`, `./core/sys-modules`, `./core/events`, `./core/compiler`,
  `./core/observability`) are retired in 0.3.0; import their replacements from
  `apcore-kit/config`, `apcore-kit/runtime`, `apcore-kit/ops`, and
  `apcore-kit/toolkit`.
- **Rust re-exports the crate** as `apcore_kit::core`, so `apcore_kit::core::…` is
  literally `apcore::…`. `core-macros` remains as the one Core feature forwarder;
  enable it when you use the `#[module]` macro through the Kit alias.

!!! warning "Rust's `#[module]` macro still defaults to `::apcore`"
    The upstream attribute macro expands to `::apcore::…`. In a crate without a direct
    `apcore` dependency, pass the path explicitly:

    ```rust
    #[apcore_kit::core::module(id = "app.echo", description = "Echo a string", crate = ::apcore_kit::core)]
    async fn echo(input: String) -> Result<String, apcore_kit::core::ModuleError> { Ok(input) }
    ```

    Adding `apcore` to the crate and keeping the default path also works.

## Python extras

The base `apcore-kit` install declares only `apcore>=0.35.0,<0.36`. Extras pull the
optional host layers and surface dependencies:

| Extra | Layer / surface | Adds |
| --- | --- | --- |
| `config` | Config Bus and YAML ACL | `PyYAML` |
| `runtime` | Async tasks, events, resilience, managed reload | No extra third-party dependencies |
| `ops` | System modules, metrics, logging, usage export | No extra third-party dependencies |
| `toolkit` | Shared metadata and authoring layer | `config`, `PyYAML`, `pydantic` |
| `app` | Explicit host composition | `config`, `runtime`, `ops`, `toolkit` |
| `packs` | Signed Pack distribution (Phase 2) | `cryptography`, `httpx` |
| `mcp` | MCP surface | `mcp`, `jsonschema`, `referencing`, `mcp-embedded-ui`, `PyJWT`, `starlette`, `uvicorn` |
| `a2a` | A2A surface | `a2a-sdk[http-server]`, `starlette`, `uvicorn`, `httpx`, `PyJWT` |
| `cli` | CLI surface | `click`, `cryptography`, `httpx`, `jsonschema`, `keyring`, `rich` |
| `openapi` | OpenAPI proxy backend | `toolkit`, `httpx` |
| `http-proxy` | HTTP proxy writer and proxy plumbing | `toolkit`, `httpx` |
| `auth` | Device authorization helpers | `toolkit`, `httpx` |
| `json-schema` | JSON Schema validation helpers | `jsonschema`, `referencing` |
| `all` | All optional extras | `app`, `mcp`, `a2a`, `cli`, `openapi`, `http-proxy`, `auth`, `json-schema`, `packs` |

```bash
pip install apcore-kit                     # Core re-export only
pip install 'apcore-kit[toolkit]'          # config + shared metadata Toolkit
pip install 'apcore-kit[app]'              # config/runtime/ops/toolkit composition
pip install 'apcore-kit[mcp,a2a,cli]'      # adapter surfaces
pip install 'apcore-kit[all]'              # all shipped optional layers/surfaces
```

In Python, configuration and discovery live in the Kit's `config` and `toolkit`
layers; surfaces are separate extras and do not force Core's retired extras.

## TypeScript subpath exports

The TypeScript package has no base runtime `dependencies`. `apcore-js` is a required
peer; all other peers are optional and surface-specific (`js-yaml`, `ajv`,
`@modelcontextprotocol/sdk`, `@a2a-js/sdk`, `commander`, and others). The root export
is the Toolkit; Node-only server and CLI entries stay out of it.

| Subpath | Layer / surface |
| --- | --- |
| `.` | Toolkit (root re-export) |
| `./core`, `./core/context-keys`, `./core/perception` | Core re-export mirrors |
| `./config` | Config Bus and YAML ACL |
| `./runtime` | Async tasks, events, resilience, managed reload |
| `./ops` | System modules, metrics, logging, usage export |
| `./toolkit`, `./toolkit/browser` | Shared metadata layer and browser-safe Toolkit |
| `./schema` | [Standalone validator compiler](../layers/schema-compiler.md) for Node builds with optional peers `ajv@^8.17.1` and `esbuild@0.28.2` |
| `./packs` | Signed Pack distribution (Node-only; Phase 1) |
| `./app` | Explicit host composition |
| `./mcp`, `./mcp/openai` | MCP surface and gated OpenAI converter |
| `./a2a` | A2A surface |
| `./cli`, `./cli/embedded` | CLI surface and [in-memory embedded projection](../cli/embedded.md) with Commander, string-width and wrap-ansi |

Browser and worker code should import from `apcore-kit/core` and
`apcore-kit/toolkit/browser`, never from Node-only surface entries.

## Rust features

The base crate re-exports Core as `apcore_kit::core` and enables no optional layers by
default (`default = []`). Cargo features enable layers, surfaces, and their host
assemblies:

| Feature | Enables |
| --- | --- |
| `core-macros` | Core's `#[module]` attribute macro (`apcore/macros`) |
| `config` | Config Bus and YAML ACL layer |
| `runtime` | Runtime layer (async tasks, events, resilience, reload) |
| `ops` | Ops layer (system modules, metrics, logging, usage) |
| `toolkit` | Shared metadata Toolkit layer (includes `config`) |
| `http-proxy` | `HTTPProxyRegistryWriter` and proxy plumbing (includes `toolkit`) |
| `device-auth` | Toolkit device authorization client (includes `toolkit`) |
| `prometheus-server` | Callback-based Prometheus HTTP listener (includes `toolkit`) |
| `app` | Host composition layer (includes `config`, `runtime`, `ops`, `toolkit`, `prometheus-server`) |
| `mcp` | MCP transport for in-memory registries and executors |
| `mcp-host` | MCP host assembly (includes `mcp`, `config`, `runtime`, `ops`, `toolkit`, `http-proxy`, `device-auth`, and the `apcore-mcp` binary) |
| `mcp-openai` | MCP OpenAI converter using Toolkit's shared `openai_strict` validator (`mcp` + `toolkit`) |
| `a2a` | A2A transport and client for in-memory registries and executors |
| `a2a-host` | A2A host assembly (includes `a2a`, `config`, `ops`, `toolkit`, and the `apcore-a2a` binary) |
| `cli` | CLI adapter for in-memory registries and executors |
| `cli-host` | Standalone `apcore-cli` binary with configuration and discovery (includes `cli`, `config`, `toolkit`, `http-proxy`, `device-auth`) |
| `openapi` | OpenAPI proxy backend (implies `http-proxy`) |
| `all` | All shipped Kit capabilities except `packs` |

```sh
cargo add apcore-kit --features toolkit
cargo add apcore-kit --features app
cargo add apcore-kit --features mcp,a2a,cli,openapi
cargo add apcore-kit --features core-macros
cargo install apcore-kit --locked --features mcp-host,a2a-host,cli-host,openapi --bins
```

`packs` is deferred in Rust and has no Cargo feature; Python and TypeScript ship
the Pack lifecycle surfaces under their `packs` extra/subpath.

## Command-line entry points

All three languages install the same three command names. The Python and TypeScript
packages install them automatically with the package; the Rust crate needs an explicit
feature-gated binary target in your build.

| Command | Purpose | Python | TypeScript | Rust |
| --- | --- | --- | --- | --- |
| `apcore-mcp` | MCP server | package script | package `bin` | `--features mcp-host --bin apcore-mcp` |
| `apcore-a2a` | A2A agent server | package script | package `bin` | `--features a2a-host,openapi --bin apcore-a2a` |
| `apcore-cli` | Module CLI | package script | package `bin` | `--features cli-host --bin apcore-cli` |

```sh
# Python — installed with the matching extra
pip install 'apcore-kit[mcp,a2a,cli]'
apcore-mcp --help

# TypeScript — run without a global install
npm exec -- apcore-mcp --help

# Rust — install all three binaries
cargo install apcore-kit --locked --features mcp-host,a2a-host,cli-host,openapi --bins
```

!!! note "Rust `apcore-mcp` serves OpenAPI backends"
    The standalone Rust MCP binary accepts `--from-openapi` and rejects
    `--extensions-dir`. To serve native Rust modules, build the server in code with
    `APCoreMCP::builder()`. See [MCP quickstart](../mcp/getting-started.md).

## Repository layout

| Path | Contents |
| --- | --- |
| [`python/`](https://github.com/apstack/apcore-kit/tree/main/python) | Python SDK: `pyproject.toml`, `src/apcore_kit/{core,config,runtime,ops,toolkit,packs,app,mcp,a2a,cli}` plus shared internals `_internal/`, `_surface_format/`, tests, examples |
| [`typescript/`](https://github.com/apstack/apcore-kit/tree/main/typescript) | TypeScript SDK: `package.json`, `src/{core,config,runtime,ops,toolkit,packs,app,mcp,a2a,cli}` plus shared `internal/`, tests, examples |
| [`rust/`](https://github.com/apstack/apcore-kit/tree/main/rust) | Rust SDK: `Cargo.toml`, feature-gated `src/{config,runtime,ops,toolkit,app,mcp,a2a,cli}` (`core` is a re-export), shared internal modules, binaries, tests, examples |
| [`conformance/`](https://github.com/apstack/apcore-kit/tree/main/conformance) | Shared fixtures per layer/surface, consumed by all three test suites |
| [`docs/`](https://github.com/apstack/apcore-kit/tree/main/docs) | This documentation site |
| [`scripts/`](https://github.com/apstack/apcore-kit/tree/main/scripts) | Release, staging, site-build, and downstream verification tooling |
| [`migration/`](https://github.com/apstack/apcore-kit/tree/main/migration) | Pre-unification repository map for historical lookups |

Examples for each surface live in `python/examples`, `typescript/examples`, and
`rust/examples`, each with a `cli`, `mcp`, and `a2a` directory.

## Build and test from a checkout

Run these from the repository root; each SDK directory owns its manifest and lockfile.

| Language | Install and test | Package |
| --- | --- | --- |
| Python | `uv sync --project python --locked --all-extras` then `uv run --project python --no-sync python -m pytest python/tests` | `uv build --project python --out-dir dist` |
| TypeScript | `pnpm --dir typescript install --frozen-lockfile`, `pnpm --dir typescript build`, `pnpm --dir typescript test` | `pnpm --dir typescript pack` |
| Rust | `cargo test --manifest-path rust/Cargo.toml --locked --all-features` | `staged_rust=$(mktemp -d)` then `python3 scripts/stage-rust-release.py "$staged_rust"` and `cargo +1.88.0 package --manifest-path "$staged_rust/Cargo.toml" --locked --all-features` |

The Rust crate stages shared fixtures and the A2A Explorer page before packaging; see
[Rust README](https://github.com/apstack/apcore-kit/blob/main/rust/README.md) and
[Release the SDKs](../migration/releasing.md).

Source trees in all three SDKs must pass `apdev-rs check-chars`, which allows ASCII
plus the emoji and technical-symbol ranges in its `base` charset and rejects CJK text,
full-width forms, and invisible or bidirectional control characters. The
`Source characters` workflow checks `python/src`, `typescript/src`, `rust/src`,
`rust/tests`, and `rust/examples`; run the same command locally after adding fixtures
that contain non-ASCII text:

```bash
cargo install --locked apdev-rs --version 0.2.4
apdev-rs check-chars python/src typescript/src rust/src rust/tests rust/examples
```

## See also

- [Install and first run](../getting-started.md) — the same matrix with install commands.
- [0.3 Layered Architecture Specification](../spec/0.3-layer-architecture.md) — normative DAG and layer boundaries.
- [Cross-SDK Conformance](../toolkit/reference/conformance.md) — what the fixture corpus pins.
- [Troubleshooting & FAQ](../troubleshooting.md) — version, import, and feature errors.

## Health response migration

**Upgrade readers before moving producers from 0.3.x to 0.4.0.** During a rolling upgrade, read the nested summary
when present and fall back to the response root on older hosts. For details,
prefer `error_count` and fall back to `error_calls` only if the new field is
absent. Zero is a valid count. The CLI table accepts both shapes. Its JSON output
preserves the host response. Older clients that require flat fields need an
update before switching producers.

All three SDKs follow the closed `sys-health-module` and `sys-health-summary` schemas.
Read `error_count` from `system.health.module`. For `system.health.summary`, use
`project.name`, `project.version` (nullable), and `summary.total_modules`.
The `healthy`, `degraded`, `error` and `unknown` counters live under `summary`.
The former flat counters, `overall_status`, `project_name` and `error_calls` are absent
from these health responses. `system.manifest.full` retains `project_name`.

Each summary row contains `module_id`, `status` and `error_rate`. Request the
detail module for call counts and latency. A module with no recorded calls is
`unknown`. Recorded errors at or above 10% produce `error`. Below that point,
a positive rate at or above the configurable threshold (default 1%) produces
`degraded`. Other observed modules are `healthy`. Use registry enablement or
Toggle state for availability. Setting `include_healthy` to false filters the
sorted rows while preserving all aggregate counts.
