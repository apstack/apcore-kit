# APCore Kit

APCore Kit provides the modular host layers (`config`, `runtime`, `ops`, `toolkit`, `packs`), an explicit top-level `app` composition entry point, and the callable surfaces (`mcp`, `a2a`, `cli`) for the [APCore runtime](https://apcore.apstack.org/). One package per language — Python, TypeScript, and Rust — with a shared conformance corpus and independent releases.

Rust defers the Packs feature. The Python and TypeScript Pack managers support reference lifecycle validation. Production Pack content and index operations require a host implementation that meets the [Packs contracts](docs/packs/srs.md).


The Kit re-exports Core, so one install is enough for an application. Core stays a separate package for code that only needs the runtime; the two share types and process-wide state.

**Define a capability once in APCore; expose it to AI clients (MCP), other agents (A2A), and terminals (CLI) with identical governance.**

[Install and first run](docs/getting-started.md) · [Documentation](https://apcore-kit.apstack.org/) · [Choose your surface](docs/choose-surface.md) · [Rename guide](docs/migration/rename-to-apcore-kit.md) · [Changelog](CHANGELOG.md)

## What's in here

| Surface | What it does | Documentation | Shared conformance |
| --- | --- | --- | --- |
| Core (`core`) | Re-exports `apcore` / `apcore-js` so one dependency reaches the runtime | [Packages and imports](docs/reference/packages.md#core-through-the-kit) | [Core conformance](https://github.com/apstack/apcore/tree/main/conformance) |
| Config (`config`) | YAML/ENV configuration bus, official ACL `Authorizer`, and rejection of declared retired pipeline/middleware keys | [Packages and imports](docs/reference/packages.md) | — |
| Runtime (`runtime`) | Async task management, resilience primitives (`CircuitBreakerGuard`, `OuterRetryDriver`), in-memory events, and managed reload | [Packages and imports](docs/reference/packages.md) | — |
| Ops (`ops`) | In-memory system modules, metrics and Prometheus rendering, structured logging, and usage export | [Packages and imports](docs/reference/packages.md) | — |
| App (`app`) | `create_app` host composition over opted-in `config`, `runtime`, `ops`, and `toolkit` | [Packages and imports](docs/reference/packages.md) | — |
| Schema compiler (TypeScript) | Builds standalone ESM checks for browsers and workers | [Schema compiler](docs/layers/schema-compiler.md) | TypeScript only |
| Toolkit | Scans capabilities into `ScannedModule` values, then writes, registers, or formats them | [Toolkit](https://apcore-kit.apstack.org/toolkit/) | [Fixtures](conformance/toolkit/) |
| MCP | Serves modules as Model Context Protocol tools and OpenAI functions | [MCP](https://apcore-kit.apstack.org/mcp/) | [Fixtures](conformance/mcp/) |
| A2A | Serves modules as an A2A 1.0 agent with skills, tasks, and streaming | [A2A](https://apcore-kit.apstack.org/a2a/) | [Fixtures](conformance/a2a/) |
| CLI | Projects modules into typed commands with approval gates and exit codes | [CLI](https://apcore-kit.apstack.org/cli/) | [Fixtures](conformance/cli/) |

New to the project? Read [how APCore Kit works](docs/concepts.md) for the mental model, or [install and run](docs/getting-started.md) in five minutes. For AI coding agents, use the [Agent Skill](https://apcore-kit.apstack.org/skills/) or [llms.txt](https://apcore-kit.apstack.org/llms.txt).

## Quick start

```bash
# Python
pip install 'apcore-kit[mcp,a2a,cli]>=0.4.2,<0.5'
apcore-cli --help

# TypeScript
npm install apcore-kit@^0.4.2 apcore-js@^0.35.0 commander@12 string-width@7 wrap-ansi@9
npm exec -- apcore-cli --help

# Rust
cargo install apcore-kit --version 0.4.2 --locked --features mcp-host,a2a-host,cli-host,openapi --bins
apcore-cli --help
```

APCore Kit **0.4.2** supports Core `>=0.35.0,<0.36` across all three SDKs. Before upgrading, review the [Health response migration](docs/reference/packages.md#health-response-migration) and [CLI input precedence](docs/cli/reference.md#module-execution-options). Import Core from `apcore_kit.core`, `apcore-kit/core`, or `apcore_kit::core`; see [packages and imports](docs/reference/packages.md) for layer extras, Cargo features, subpath exports, and install isolation.

**Amounts and large IDs.** Kit 0.4.2 with Core 0.35.1 supports [exact numeric strings](docs/concepts.md#exact-numeric-values) across CLI, MCP and A2A. Declare `x-apcore-exact` and send values such as `"1.20"` and `"9007199254740993"` as JSON strings. Core 0.35.0 remains compatible with unmarked modules.

## Repository layout

| Path | Contents |
| --- | --- |
| `python/` | Python SDK: `pyproject.toml`, `src/apcore_kit/{core,config,runtime,ops,toolkit,packs,app,mcp,a2a,cli}`, tests, examples |
| `typescript/` | TypeScript SDK: `package.json`, `src/{core,config,runtime,ops,toolkit,schema,packs,app,mcp,a2a,cli}`, tests, examples |
| `rust/` | Rust SDK: `Cargo.toml`, `src/{config,runtime,ops,toolkit,app,mcp,a2a,cli}`, binaries, tests, examples (Core is a re-export) |
| `conformance/` | Shared fixtures per surface, run by all three test suites |
| `docs/` | Documentation source (MkDocs Material) |
| `scripts/` | Release, staging, site-build, and verification tooling |
| `migration/` | Original repositories and version history for the individual packages |

## Develop from one checkout

Each SDK directory holds its package manifest, lockfile, and changelog; the package manifest defines that SDK's version. The commands below run from the repository root.

| Language | Install and test | Build a distribution |
| --- | --- | --- |
| Python | `uv sync --project python --locked --all-extras` then `uv run --project python --no-sync python -m pytest python/tests` | `uv build --project python --out-dir dist` |
| Rust | `cargo test --manifest-path rust/Cargo.toml --locked --all-features` | [Stage and package the crate](docs/migration/releasing.md#package-the-rust-sdk) |
| TypeScript | `pnpm --dir typescript install --frozen-lockfile`, `pnpm --dir typescript build`, `pnpm --dir typescript test` | `pnpm --dir typescript pack` |

Run `scripts/build-site.sh _site` with MkDocs Material installed to build the documentation; the script validates the landing page links, pins the displayed SDK versions, and generates each surface's `llms-full.txt`. The Core candidate workflow runs compatibility checks against a completed package verification run in the Core repository.

The [release workflow](docs/migration/releasing.md) accepts one or more SDK tags. [Original repositories and versions](migration/sources.tsv) provide the history for the individual packages.

## License

Apache-2.0. See [LICENSE](LICENSE).
