---
description: "Reference for APCore Kit packages: registry names, versions, Python extras, Rust features, TypeScript subpaths, import paths, and CLI entry points."
---

# Packages and imports

One package name per language (`apcore-kit`) contains the Toolkit, the MCP, A2A, and CLI
adapters, and a `core` entry point that re-exports APCore itself. What you can import
depends on the extras, features, or subpaths you select.

## Packages and versions

| Language | Package | Registry | Runtime floor | Core package |
| --- | --- | --- | --- | --- |
| Python | `apcore-kit` | PyPI | Python 3.11+ | `apcore` |
| TypeScript | `apcore-kit` | npm | Node.js 20.10+ | `apcore-js` |
| Rust | `apcore-kit` | crates.io | Rust 1.88+ (edition 2021) | `apcore` |

All three packages target the paired **APCore 0.35 / APCore Kit 0.3** generation: stable releases accept Core `>=0.35.0,<0.36`, and prerelease candidates use the resolvable `0.35.0-rc.*` / `0.3.0-rc.*` pairing. Each language
package is versioned independently of Core and of the other two languages; see the
[migration guide](../migration/unified-sdk.md) and the per-language changelogs.

!!! info "0.3.0 Packaging & Install Isolation"
    The tables below reflect **`apcore-kit 0.3.0`** (`apcore>=0.35.0,<0.36`). In **`apcore-kit 0.3.0`** (paired with **`apcore 0.35.0`**, `>=0.35.0,<0.36`; prerelease candidates `>=0.35.0rc0,<0.36` / `>=0.35.0-rc.0 <0.36.0`), packaging enforces strict layer isolation:

    - **Passthrough retirement**: Python's 60+ non-Core forwarding stubs, `core-*` passthrough extras/features (`core-config`, `core-discovery`, `core-events`, `core-events-file`, `core-observability`, `core-sys-modules`, `core-full`), and Rust's `notify-types = "=2.1.0"` pin are retired.
    - **Slim base & native Kit layers**: Python base `dependencies` shrink to `apcore` only and Rust `default = []` gates `serde_yaml_ng`, `syn`, `ureq`, and `walkdir` behind `config`/`toolkit` features. Native optional layers (`config`, `runtime`, `ops`, `toolkit`, `packs` [Python/TS; Rust deferred], `app`, `mcp`, `a2a`, `cli`, `all`) replace passthroughs, and `mcp` / `a2a` expose transport-only entry points that serve an in-memory `Registry` without forcing `config`, discovery, or `ops`.
    - **TypeScript Option B npm install isolation**: In `0.2.1`, `@modelcontextprotocol/sdk`, `@modelcontextprotocol/node`, `@modelcontextprotocol/server`, `@a2a-js/sdk`, `express`, `commander`, `jsonwebtoken`, `mcp-embedded-ui`, `ajv`, and `js-yaml` were hard `dependencies` in `typescript/package.json` before `0.3.0` (subpath exports filter imports, not `npm install` downloads). Kit `0.3.0` locks **Option B** — a single `apcore-kit` package with optional `peerDependencies` (`peerDependenciesMeta.*.optional = true`), preserving all non-retired Kit subpaths (including Node-only `apcore-kit/packs`; retiring legacy `./core/{full,config,discovery,sys-modules,events,compiler,observability}` passthroughs) and all three `bin` commands, with single-copy `apcore-js` identity protection, zero undeclared hoisted imports, and deterministic missing-peer diagnostics verified across `npm`, `pnpm`, and `yarn`.

    See the [0.3 Layered Architecture Specification](../spec/0.3-layer-architecture.md) and the [Core 0.35 & Kit 0.3 Migration Guide](../migration/core-0.35-kit-0.3.md).

APCore Kit depends on Core, so installing it installs a compatible Core. Declare Core in
your own project only when your code imports it directly. Use overlapping ranges and
verify the resolved graph: pip rejects incompatible requirements; npm or Cargo may
resolve separate Core copies. Your lockfile records the exact version you build against.

## Import paths

| Component | Python | TypeScript | Rust |
| --- | --- | --- | --- |
| Core (re-export) | `apcore_kit.core` | `apcore-kit/core` | `apcore_kit::core` |
| Core submodule | `apcore_kit.core.registry` | `apcore-kit/core/discovery` | `apcore_kit::core::registry` |
| Toolkit | `apcore_kit.toolkit` | `apcore-kit` or `apcore-kit/toolkit` | `apcore_kit::toolkit` |
| Toolkit (browser/worker) | — | `apcore-kit/toolkit/browser` | — |
| MCP | `apcore_kit.mcp` | `apcore-kit/mcp` | `apcore_kit::mcp` |
| A2A | `apcore_kit.a2a` | `apcore-kit/a2a` | `apcore_kit::a2a` |
| CLI | `apcore_kit.cli` | `apcore-kit/cli` | `apcore_kit::cli` |

The TypeScript package root re-exports the Toolkit, so `import { OpenAPIScanner } from
"apcore-kit"` works without the subpath. Server and command-line entry points are
kept out of the root so browser bundles never pull in Node-only code.

Python and Rust do not import optional adapter modules unless you enable them — see the
next sections.

## Core through the Kit

`core` is the same Core, re-exported: classes, functions, exceptions, and process-wide
state are shared with `apcore`, `apcore-js`, and `apcore_kit::core`. Nothing requires you
to switch — importing `apcore` directly keeps working, including in a project that also
depends on the Kit.

| Language | Example |
| --- | --- |
| Python | `from apcore_kit.core import APCore, Registry`<br>`from apcore_kit.core.registry import Registry` |
| TypeScript | `import { APCore } from "apcore-kit/core"`<br>`import { Config } from "apcore-kit/core/config"` |
| Rust | `use apcore_kit::core::{APCore, Registry};` |

Three limits are deliberate:

- **Python forwards Core's public module tree**, including deep imports such as
  `apcore_kit.core.registry.registry`. The forwarding packages have their own import
  paths but export the original Core objects. The tree is generated from the locked
  Core by `scripts/gen-core-forwarders.py`; private paths such as `apcore._sync_bridge`
  are not mirrored.
- **TypeScript mirrors Core's export map.** `apcore-kit/core` is the portable entry;
  `apcore-kit/core/full`, `/config`, `/discovery`, `/sys-modules`, `/events`, and
  `/compiler` keep Core's `node`-only condition, so a browser bundle fails at build time
  rather than at runtime. `/core/observability` and `/core/context-keys` stay portable.
- **Rust re-exports the crate** as `apcore_kit::core`, so `apcore_kit::core::…` is
  literally `apcore::…`. Cargo resolves features per crate: enable the `core-*` features
  below to switch on Core capabilities, because a crate that does not depend on `apcore`
  cannot enable them itself.

!!! warning "Rust's `#[module]` macro still defaults to `::apcore`"
    The upstream attribute macro expands to `::apcore::…`. In a crate without a direct
    `apcore` dependency, pass the path explicitly:

    ```rust
    #[apcore_kit::core::module(id = "app.echo", description = "Echo a string", crate = ::apcore_kit::core)]
    async fn echo(input: String) -> Result<String, apcore_kit::core::ModuleError> { Ok(input) }
    ```

    Adding `apcore` to the crate and keeping the default path also works.

## Python extras

The base install contains Core and the Toolkit. Add an extra for each adapter or Core
capability you use.

| Extra | Adds |
| --- | --- |
| `core-config` | Core configuration (`apcore[config]`) |
| `core-discovery` | Core discovery (`apcore[discovery]`) |
| `core-events` | Core event subscribers (`apcore[events]`) |
| `core-observability` | Core OpenTelemetry exporters (`apcore[observability]`) |
| `core-full` | Every Core extra (`apcore[all]`) |
| `mcp` | MCP server (`mcp`), schema validation, embedded UI, Starlette/uvicorn, PyJWT |
| `a2a` | A2A server and client (`a2a-sdk[http-server]`), Starlette/uvicorn, httpx, PyJWT |
| `cli` | CLI runtime (Click, Rich), schema validation, keyring, cryptography, httpx |
| `openapi` | HTTP proxy support for OpenAPI backends |
| `http-proxy` | HTTP proxy support used by the Toolkit and adapters |
| `auth` | Device authorization helpers (`httpx`) |
| `json-schema` | JSON Schema validation helpers (`jsonschema`) |
| `all` | Every extra above |

```bash
pip install apcore-kit                     # Core + Toolkit
pip install 'apcore-kit[mcp]'              # + MCP
pip install 'apcore-kit[core-discovery]'   # + Core discovery
pip install 'apcore-kit[mcp,a2a,cli]'      # + all adapters
pip install 'apcore-kit[all]'              # everything
```

In Python, the MCP, A2A, and CLI extras declare `apcore[config,discovery]` because they use
Core's configuration and discovery features.

## Rust features

The base crate contains the Toolkit and re-exports Core. Features enable adapters,
binaries, optional Toolkit services, and Core capabilities.

| Feature | Enables |
| --- | --- |
| `core-config` | Core configuration (`apcore/config`) |
| `core-discovery` | Core discovery (`apcore/discovery`) |
| `core-events` | Core events (`apcore/events`) |
| `core-events-file` | Core's file event subscriber (`apcore/events-file`) |
| `core-macros` | Core's `#[module]` attribute macro (`apcore/macros`) |
| `core-observability` | Core OpenTelemetry support (`apcore/observability`) |
| `core-sys-modules` | Core system modules (`apcore/sys-modules`) |
| `core-full` | Core's `full` profile (`apcore/full`); enable `core-macros` separately |
| `mcp` | MCP adapter and the `apcore-mcp` binary |
| `a2a` | A2A adapter, client, and the `apcore-a2a` binary |
| `cli` | CLI adapter and the `apcore-cli` binary |
| `openapi` | OpenAPI proxy backend for MCP and A2A (implies `http-proxy`) |
| `http-proxy` | `HTTPProxyRegistryWriter` and proxy plumbing |
| `device-auth` | Toolkit device authorization client |
| `prometheus-server` | Standalone Prometheus HTTP listener |
| `all` | `mcp`, `a2a`, `cli`, `openapi`, `prometheus-server` |

The base crate leaves `http-proxy`, `device-auth`, and `prometheus-server` off. Enable
them explicitly when porting code from the pre-unification Toolkit crates.

```sh
cargo add apcore-kit --features mcp
cargo add apcore-kit --features mcp,a2a,cli,openapi
cargo add apcore-kit --features core-macros
cargo install apcore-kit --locked --features mcp,a2a,cli --bins
```

## Command-line entry points

All three languages install the same three command names. The Python and TypeScript
packages install them automatically with the package; the Rust crate needs an explicit
install or a binary target in your build.

| Command | Purpose | Python | TypeScript | Rust |
| --- | --- | --- | --- | --- |
| `apcore-mcp` | MCP server | package script | package `bin` | `--features mcp --bin apcore-mcp` |
| `apcore-a2a` | A2A agent server | package script | package `bin` | `--features a2a --bin apcore-a2a` |
| `apcore-cli` | Module CLI | package script | package `bin` | `--features cli --bin apcore-cli` |

```sh
# Python — installed with the matching extra
pip install 'apcore-kit[mcp,a2a,cli]'
apcore-mcp --help

# TypeScript — run without a global install
npm exec -- apcore-mcp --help

# Rust — install all three binaries
cargo install apcore-kit --locked --features mcp,a2a,cli --bins
```

!!! note "Rust `apcore-mcp` serves OpenAPI backends"
    The standalone Rust MCP binary accepts `--from-openapi` and rejects
    `--extensions-dir`. To serve native Rust modules, build the server in code with
    `APCoreMCP::builder()`. See [MCP quickstart](../mcp/getting-started.md).

## Repository layout

| Path | Contents |
| --- | --- |
| [`python/`](https://github.com/apstack/apcore-kit/tree/main/python) | Python SDK: `pyproject.toml`, `src/apcore_kit/{core,toolkit,mcp,a2a,cli}`, tests, examples |
| [`typescript/`](https://github.com/apstack/apcore-kit/tree/main/typescript) | TypeScript SDK: `package.json`, `src/{toolkit,mcp,a2a,cli}`, tests, examples |
| [`rust/`](https://github.com/apstack/apcore-kit/tree/main/rust) | Rust SDK: `Cargo.toml`, `src/{toolkit,mcp,a2a,cli}`, binaries (`core` is a re-export), tests, examples |
| [`conformance/`](https://github.com/apstack/apcore-kit/tree/main/conformance) | Shared fixtures per surface, consumed by all three test suites |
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
- [Cross-SDK Conformance](../toolkit/reference/conformance.md) — what the fixture corpus pins.
- [Troubleshooting & FAQ](../troubleshooting.md) — version, import, and feature errors.
